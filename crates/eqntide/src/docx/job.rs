//! Bounded parallel preparation and deterministic assembly of mixed equations.
//!
//! story XML -> source items -> chunks of 128 -> shared encoder -> DOM/package

mod prepare;
mod sources;

use super::consts::*;
use super::ole_xml::*;
use super::options::*;
use super::package::*;
use super::to_omml::{build_rel_map, collect_referenced_rids};
use crate::error::{Error, Result};
use crate::xml::{Element, Node};
use prepare::{prepare_item, PreparedOutcome};
use rayon::prelude::*;
pub(super) use sources::{collect_items, lift_converted_runs, WorkItem};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

const CHUNK_SIZE: usize = 128;

/// The preview picture of one equation, in whichever format was chosen.
pub(super) struct Picture {
    pub(super) data: Vec<u8>,
    pub(super) ext: &'static str,
    pub(super) content_type: &'static str,
    pub(super) width_pt: f32,
    pub(super) height_pt: f32,
    pub(super) depth_pt: f32,
}

/// Mutable state for converting equations across one `.docx` XML part.
pub(super) struct Job {
    pub(super) doc_root: Element,
    pub(super) rels_root: Element,
    pub(super) ct_root: Element,
    pub(super) ct_overrides: HashSet<String>,
    pub(super) pkg: Package,
    pub(super) existing_ids: HashSet<String>,
    pub(super) next_ole_rid: usize,
    pub(super) next_img_rid: usize,
    pub(super) ole_index: usize,
    pub(super) img_index: usize,
    pub(super) opts: Options,
    pub(super) only_nidooffice_complex: bool,
    pub(super) summary: ConversionSummary,
}

impl Job {
    /// Prepare and assemble mixed equation sources in bounded document-order chunks.
    pub(super) fn convert_part_equations_with_diagnostics(
        &mut self,
        xml_path: &str,
        items: &[WorkItem],
        cancel: Option<&AtomicBool>,
        diagnostics: &mut Vec<EquationDiagnostic>,
    ) -> Result<(HashSet<String>, HashSet<Vec<usize>>)> {
        let rel_map = build_rel_map(&self.rels_root, xml_path);
        let mut shape_ids = self
            .doc_root
            .iter()
            .into_iter()
            .flat_map(|element| {
                [
                    element.attr(None, "id"),
                    element.attr(Some(NS_O), "spid"),
                    element.attr(None, "ShapeID"),
                ]
            })
            .flatten()
            .map(str::to_owned)
            .collect();
        let mut next_shape_index = 1025;
        let mut retired = HashSet::new();
        let mut replacements = HashSet::new();
        for chunk in items.chunks(CHUNK_SIZE) {
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err(Error::Cancelled);
            }
            let part_paths = sources::chunk_part_paths(chunk, &self.doc_root, &rel_map);
            let cache = self.pkg.load_transient_batch(part_paths)?;
            let lookup = PartLookup {
                pkg: &self.pkg,
                cache: &cache,
            };
            let prepared: Vec<_> = chunk
                .par_iter()
                .map(|item| {
                    let element = element_at(&self.doc_root, &item.path)
                        .ok_or_else(|| Error::Xml("equation disappeared".into()))?;
                    prepare_item(
                        item,
                        element,
                        &lookup,
                        &rel_map,
                        self.opts,
                        self.only_nidooffice_complex,
                        cancel,
                    )
                })
                .collect();
            drop(cache);
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return Err(Error::Cancelled);
            }
            for (item, result) in chunk.iter().zip(prepared) {
                let outcome = result?;
                if matches!(outcome, PreparedOutcome::NotAnEquation) {
                    continue;
                }
                self.summary.found += 1;
                let eq_num = self.summary.found;
                match outcome {
                    PreparedOutcome::NotAnEquation => unreachable!(),
                    PreparedOutcome::Skipped(reason) => {
                        self.summary.skipped += 1;
                        log::warn!("Equation {eq_num}: {reason}");
                    }
                    PreparedOutcome::Failed(mut diagnostic) => {
                        self.summary.errors += 1;
                        diagnostic.equation_index = eq_num;
                        diagnostic.part_name = xml_path.to_owned();
                        log::error!("Equation {eq_num} ({xml_path}): {}", diagnostic.message);
                        diagnostics.push(*diagnostic);
                    }
                    PreparedOutcome::Converted {
                        ole_bin,
                        preview,
                        fallback,
                        alt_text,
                        rids,
                    } => {
                        let shape_id = allocate_shape_id(&mut shape_ids, &mut next_shape_index);
                        self.assemble_converted(
                            &shape_id,
                            &item.target_path,
                            ole_bin,
                            preview,
                            fallback.as_deref(),
                            alt_text.as_deref(),
                        )?;
                        replacements.insert(item.target_path.clone());
                        retired.extend(rids);
                    }
                }
            }
        }
        let remaining = collect_referenced_rids(&self.doc_root);
        retired.retain(|rid| !remaining.contains(rid));
        Ok((retired, replacements))
    }

    fn new_rel_id(&mut self) -> String {
        loop {
            let rid = format!("rIdOle{}", self.next_ole_rid);
            self.next_ole_rid += 1;
            if self.existing_ids.insert(rid.clone()) {
                return rid;
            }
        }
    }

    fn new_img_rel_id(&mut self) -> String {
        loop {
            let rid = format!("rIdImg{}", self.next_img_rid);
            self.next_img_rid += 1;
            if self.existing_ids.insert(rid.clone()) {
                return rid;
            }
        }
    }

    fn assemble_converted(
        &mut self,
        shape_id: &str,
        target_path: &[usize],
        ole_bin: Vec<u8>,
        preview: Option<Picture>,
        omath_fallback: Option<&Element>,
        alt_text: Option<&str>,
    ) -> Result<()> {
        // 5. Store the .bin in the docx embeddings
        while self
            .pkg
            .contains(&format!("word/embeddings/oleObject{}.bin", self.ole_index))
        {
            self.ole_index += 1;
        }
        let bin_name = format!("word/embeddings/oleObject{}.bin", self.ole_index);
        self.pkg.set(&bin_name, ole_bin);
        let target = format!("embeddings/oleObject{}.bin", self.ole_index);
        self.ole_index += 1;

        // 6. Add relationship
        let rel_id = self.new_rel_id();
        add_relationship(&mut self.rels_root, &rel_id, REL_OLEOBJECT, &target);

        // 7. Add content type for .bin
        ensure_content_type_indexed(
            &mut self.ct_root,
            &mut self.ct_overrides,
            &format!("/{bin_name}"),
            CT_OLEOBJECT,
        );

        // 8. Replace the equation node in the document tree.
        let alt = match preview {
            Some(picture) => {
                let mut img_name = format!("word/media/equation{}.{}", self.img_index, picture.ext);
                while self.pkg.contains(&img_name) {
                    self.img_index += 1;
                    img_name = format!("word/media/equation{}.{}", self.img_index, picture.ext);
                }
                self.img_index += 1;
                self.pkg.set(&img_name, picture.data);
                let img_rid = self.new_img_rel_id();
                add_relationship(
                    &mut self.rels_root,
                    &img_rid,
                    REL_IMAGE,
                    &img_name["word/".len()..],
                );
                ensure_default_extension(&mut self.ct_root, picture.ext, picture.content_type);
                let obj_id = new_object_id();
                make_object_run_with_alt(
                    &rel_id,
                    &img_rid,
                    shape_id,
                    &obj_id,
                    picture.width_pt,
                    picture.height_pt,
                    picture.depth_pt,
                    alt_text,
                )
            }
            None => {
                let obj_id = new_object_id();
                let omath = omath_fallback.ok_or_else(|| {
                    Error::Xml("missing omath fallback for equation without preview".into())
                })?;
                make_ole_xml(&rel_id, shape_id, &obj_id, 914_400, 457_200, omath)
            }
        };

        let (&slot, holder_path) = target_path
            .split_last()
            .ok_or_else(|| Error::Xml("equation target path is empty".into()))?;
        let holder = element_at_mut(&mut self.doc_root, holder_path)
            .ok_or_else(|| Error::Xml("equation has no parent".into()))?;
        let target_slot = holder
            .children
            .get_mut(slot)
            .ok_or_else(|| Error::Xml("equation target slot out of bounds".into()))?;
        *target_slot = Node::Element(alt);

        self.summary.converted += 1;
        let eq_num = self.summary.found;
        log::info!("Equation {eq_num}: converted → {bin_name}");
        Ok(())
    }
}

/// Look up an immutable [`Element`] at `path` (sequence of child indices) beneath `root`.
pub(super) fn element_at<'a>(root: &'a Element, path: &[usize]) -> Option<&'a Element> {
    let mut cur = root;
    for &i in path {
        match cur.children.get(i)? {
            Node::Element(child_el) => cur = child_el,
            _ => return None,
        }
    }
    Some(cur)
}

/// Look up a mutable [`Element`] at `path` (sequence of child indices) beneath `root`.
pub(super) fn element_at_mut<'a>(root: &'a mut Element, path: &[usize]) -> Option<&'a mut Element> {
    let mut cur = root;
    for &i in path {
        match cur.children.get_mut(i)? {
            Node::Element(child_el) => cur = child_el,
            _ => return None,
        }
    }
    Some(cur)
}

fn allocate_shape_id(existing_ids: &mut HashSet<String>, next_index: &mut usize) -> String {
    loop {
        let shape_id = format!("_x0000_i{}", *next_index);
        *next_index += 1;
        if existing_ids.insert(shape_id.clone()) {
            return shape_id;
        }
    }
}
