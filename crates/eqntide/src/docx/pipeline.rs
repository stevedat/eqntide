//! Entry points for normalizing mixed equations inside a `.docx` to MathType OLE objects.
//!
//! ```text
//! input `.docx` (path or &[u8])
//!   │
//!   ▼
//! Package::open / Package::read
//!   │
//!   ▼
//! convert_package_with_cancel
//!   ├── discover_content_parts (document.xml, headers, footers, footnotes, endnotes)
//!   ├── Job::convert_part_equations_with_diagnostics (OMML / OLE / metafile ─▶ MathML ─▶ MTEF ─▶ OLE + EMF/PNG)
//!   ├── sanitize_document_baselines
//!   ├── retire obsolete relationships and clean unreferenced source parts
//!   └── write updated XML, rels, and [Content_Types].xml back to Package
//!   │
//!   ▼
//! Package::write / Package::write_to_file_atomic
//! ```

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Error, Result};
use crate::xml;

use super::consts::*;
use super::job::*;
use super::options::*;
use super::package::*;

// ── Public Entry Points ──────────────────────────────────────────────────────

/// Convert every supported equation in `input_path` and write `output_path`.
///
/// Returns a [`ConversionSummary`] describing how many equations were found,
/// converted, skipped and failed. The output `.docx` is always written, even
/// when some equations fail to convert (failed equations are left as their
/// original form).
pub fn convert(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
) -> Result<ConversionSummary> {
    convert_with(input_path, output_path, &Options::default())
}

/// Like [`convert`], with explicit [`Options`].
pub fn convert_with(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    options: &Options,
) -> Result<ConversionSummary> {
    convert_with_cancel(input_path, output_path, options, None)
}

/// Like [`convert_with`], supporting cooperative cancellation before writing output.
pub fn convert_with_cancel(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    options: &Options,
    cancel: Option<&AtomicBool>,
) -> Result<ConversionSummary> {
    let (summary, _) = convert_with_diagnostics(input_path, output_path, options, cancel)?;
    Ok(summary)
}

/// Like [`convert_with_cancel`], returning structured per-equation failure diagnostics.
pub fn convert_with_diagnostics(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    options: &Options,
    cancel: Option<&AtomicBool>,
) -> Result<(ConversionSummary, Vec<EquationDiagnostic>)> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(Error::Cancelled);
    }
    let package = Package::open(input_path.as_ref())?;
    let (mut package, summary, diagnostics) =
        convert_package_with_cancel_and_diagnostics(package, options, false, cancel)?;
    package.write_to_file_atomic(output_path.as_ref(), cancel)?;
    log::info!("Saved → {}", output_path.as_ref().display());
    Ok((summary, diagnostics))
}

/// Convert every supported equation in a `.docx` held in memory.
///
/// Returns the new `.docx` bytes and a [`ConversionSummary`]. The output is
/// always produced, even when some equations fail to convert (failed equations
/// are left as their original form).
pub fn convert_bytes(input: &[u8]) -> Result<(Vec<u8>, ConversionSummary)> {
    convert_bytes_with(input, &Options::default())
}

/// Like [`convert_bytes`], with explicit [`Options`].
pub fn convert_bytes_with(input: &[u8], options: &Options) -> Result<(Vec<u8>, ConversionSummary)> {
    convert_bytes_with_cancel(input, options, None)
}

/// Like [`convert_bytes_with`], supporting cooperative cancellation.
pub fn convert_bytes_with_cancel(
    input: &[u8],
    options: &Options,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, ConversionSummary)> {
    let (bytes, summary, _) = convert_bytes_with_diagnostics(input, options, cancel)?;
    Ok((bytes, summary))
}

/// Like [`convert_bytes_with_cancel`], returning structured per-equation failure diagnostics.
pub fn convert_bytes_with_diagnostics(
    input: &[u8],
    options: &Options,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, ConversionSummary, Vec<EquationDiagnostic>)> {
    convert_bytes_filtered_with_diagnostics(input, options, false, cancel)
}

pub(super) fn convert_bytes_nidooffice_complex_with_diagnostics(
    input: &[u8],
    options: &Options,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, ConversionSummary, Vec<EquationDiagnostic>)> {
    convert_bytes_filtered_with_diagnostics(input, options, true, cancel)
}

fn convert_bytes_filtered_with_diagnostics(
    input: &[u8],
    options: &Options,
    only_nidooffice_complex: bool,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, ConversionSummary, Vec<EquationDiagnostic>)> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(Error::Cancelled);
    }
    let package = Package::read(input)?;
    let (package, summary, diagnostics) = convert_package_with_cancel_and_diagnostics(
        package,
        options,
        only_nidooffice_complex,
        cancel,
    )?;
    Ok((package.write()?, summary, diagnostics))
}

// ── Package Conversion Pipeline ──────────────────────────────────────────────

fn convert_package_with_cancel_and_diagnostics(
    mut package: Package,
    options: &Options,
    only_nidooffice_complex: bool,
    cancel: Option<&AtomicBool>,
) -> Result<(Package, ConversionSummary, Vec<EquationDiagnostic>)> {
    if !package.contains(DOC_XML_PATH) {
        return Err(Error::MissingPart(DOC_XML_PATH.into()));
    }

    let ct_root = package
        .load_xml(CT_PATH)?
        .ok_or_else(|| Error::MissingPart(CT_PATH.into()))?;
    let ct_overrides = collect_override_part_names(&ct_root);

    let (ole_index, img_index) = next_package_part_indices(&package);

    let styles_root = package.load_xml("word/styles.xml")?;
    let styles = super::font_size::DocumentFontStyles::from_root(styles_root.as_ref());
    let parts = discover_content_parts(&package);

    let mut job = Job {
        doc_root: xml::Element::new(None, None, "root"),
        rels_root: xml::Element::new(None, None, "root"),
        ct_root,
        ct_overrides,
        pkg: package,
        existing_ids: HashSet::new(),
        next_ole_rid: 1,
        next_img_rid: 1,
        ole_index,
        img_index,
        opts: *options,
        only_nidooffice_complex,
        summary: ConversionSummary::default(),
    };

    let mut candidate_files_to_remove = HashSet::new();
    let mut diagnostics = Vec::new();

    for xml_path in parts {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(Error::Cancelled);
        }
        let Some(doc_root) = job.pkg.load_xml(&xml_path)? else {
            continue;
        };
        let mut paths = Vec::new();
        collect_items(&doc_root, &mut Vec::new(), &mut paths, &styles);
        if paths.is_empty() && xml_path != DOC_XML_PATH {
            continue;
        }

        let rels_path = rels_path_for(&xml_path);
        let rels_root = match job.pkg.load_xml(&rels_path)? {
            Some(root) => root,
            None => xml::parse(EMPTY_RELS)?,
        };
        let existing_ids: HashSet<String> = rels_root
            .elements()
            .filter_map(|child| child.attr(None, "Id").map(str::to_owned))
            .collect();

        job.doc_root = doc_root;
        job.rels_root = rels_root;
        job.existing_ids = existing_ids;
        job.next_ole_rid = 1;
        job.next_img_rid = 1;
        let rel_map = super::to_omml::build_rel_map(&job.rels_root, &xml_path);

        let (retired, replacements) = job.convert_part_equations_with_diagnostics(
            &xml_path,
            &paths,
            cancel,
            &mut diagnostics,
        )?;

        let has_changes = !replacements.is_empty() || !retired.is_empty();
        if !has_changes && xml_path != DOC_XML_PATH {
            job.doc_root = xml::Element::new(None, None, "root");
            job.rels_root = xml::Element::new(None, None, "root");
            continue;
        }

        for rid in &retired {
            if let Some(path) = rel_map.get(rid) {
                candidate_files_to_remove.insert(path.clone());
            }
        }
        if !retired.is_empty() {
            job.rels_root.children.retain(|node| match node {
                xml::Node::Element(element) if element.local == "Relationship" => element
                    .attr(None, "Id")
                    .is_none_or(|rid| !retired.contains(rid)),
                _ => true,
            });
        }
        lift_converted_runs(&mut job.doc_root, &replacements);
        super::ole_xml::sanitize_document_baselines(&mut job.doc_root);
        job.pkg.set(&xml_path, xml::to_bytes(&job.doc_root));
        if has_changes {
            job.pkg.set(&rels_path, xml::to_bytes(&job.rels_root));
        }

        // Release finished XML DOMs immediately before loading the next part.
        job.doc_root = xml::Element::new(None, None, "root");
        job.rels_root = xml::Element::new(None, None, "root");
    }

    log::info!("Found {} equation(s)", job.summary.found);

    let Job {
        ct_root,
        mut pkg,
        summary,
        ..
    } = job;
    pkg.set(CT_PATH, xml::to_bytes(&ct_root));

    super::to_omml::cleanup_unreferenced_files(&mut pkg, &candidate_files_to_remove)?;
    Ok((pkg, summary, diagnostics))
}

fn next_package_part_indices(package: &Package) -> (usize, usize) {
    let mut ole_index = 1;
    let mut img_index = 1;
    for name in package.part_names() {
        if let Some(number) = name
            .strip_prefix("word/embeddings/oleObject")
            .and_then(|suffix| suffix.strip_suffix(".bin"))
            .and_then(|number| number.parse::<usize>().ok())
        {
            ole_index = ole_index.max(number.saturating_add(1));
        }
        if let Some(number) = name
            .strip_prefix("word/media/equation")
            .and_then(|suffix| suffix.split_once('.'))
            .and_then(|(number, _)| number.parse::<usize>().ok())
        {
            img_index = img_index.max(number.saturating_add(1));
        }
    }
    (ole_index, img_index)
}

fn discover_content_parts(package: &Package) -> Vec<String> {
    let mut parts = Vec::new();
    if package.contains(DOC_XML_PATH) {
        parts.push(DOC_XML_PATH.to_owned());
    }
    for name in package.part_names() {
        if name == DOC_XML_PATH {
            continue;
        }
        if let Some(rest) = name.strip_prefix("word/") {
            if !rest.contains('/')
                && rest.ends_with(".xml")
                && (rest.starts_with("header")
                    || rest.starts_with("footer")
                    || rest == "footnotes.xml"
                    || rest == "endnotes.xml")
            {
                parts.push(name);
            }
        }
    }
    parts
}

fn rels_path_for(xml_path: &str) -> String {
    match xml_path.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{xml_path}.rels"),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod legacy_tests;

#[cfg(test)]
mod smart_tests;
