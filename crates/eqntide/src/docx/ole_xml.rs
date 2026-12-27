//! Builders for the XML that embeds a MathType OLE object in `document.xml`.

use std::sync::OnceLock;

use crate::ole::PROG_ID;
use crate::xml::{self, Element, Node};

use super::consts::*;

const MAX_DEPTH: usize = 256;
const SHAPETYPE_XML: &str = r#"<v:shapetype xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" id="_x0000_t75" coordsize="21600,21600" o:spt="75" o:preferrelative="t" path="m@4@5l@4@11@9@11@9@5xe" filled="f" stroked="f"><v:stroke joinstyle="miter"/><v:formulas><v:f eqn="if lineDrawn pixelLineWidth 0"/><v:f eqn="sum @0 1 0"/><v:f eqn="sum 0 0 @1"/><v:f eqn="prod @2 1 2"/><v:f eqn="prod @3 21600 pixelWidth"/><v:f eqn="prod @3 21600 pixelHeight"/><v:f eqn="sum @0 0 1"/><v:f eqn="prod @6 1 2"/><v:f eqn="prod @7 21600 pixelWidth"/><v:f eqn="sum @8 21600 0"/><v:f eqn="prod @7 21600 pixelHeight"/><v:f eqn="sum @10 21600 0"/></v:formulas><v:path o:extrusionok="f" gradientshapeok="t" o:connecttype="rect"/><o:lock v:ext="edit" aspectratio="t"/></v:shapetype>"#;

/// Generate an Office OLE object identifier within the signed 32-bit range.
pub(super) fn new_object_id() -> String {
    let value = 1 + uuid::Uuid::new_v4().as_u128() % i32::MAX as u128;
    format!("_{value}")
}

/// Build an `mc:AlternateContent` element that offers:
///
/// * `mc:Choice` — the MathType OLE object (used when Word can call MathType)
/// * `mc:Fallback` — the original OMML equation (used when MathType is absent;
///   keeps the equation visible in all environments)
///
/// ```text
/// <mc:AlternateContent>
///   <mc:Choice Requires="mtype">
///     <w:r><w:object ...>
///       <v:shape ... o:ole=""/>
///       <o:OLEObject ProgID="Equation.DSMT4" ... r:id="..."/>
///     </w:object></w:r>
///   </mc:Choice>
///   <mc:Fallback><m:oMath> ... original equation ... </m:oMath></mc:Fallback>
/// </mc:AlternateContent>
/// ```
///
/// `Requires="mtype"` references a custom namespace that no standard Word build
/// recognises. Per ECMA-376 MCE rules an unknown `Requires` selects the
/// `Fallback`, so Word always renders the OMML (equations stay visible) while
/// MathType, which scans the raw XML for `Equation.DSMT*` OLE objects, still
/// finds the embedded binary.
pub fn make_ole_xml(
    rel_id: &str,
    shape_id: &str,
    obj_id: &str,
    width_emu: u64,
    height_emu: u64,
    omml_fallback: &Element,
) -> Element {
    // Convert EMU to twips (1 inch = 914400 EMU = 1440 twips).
    let dxa_w = (width_emu * 1440 / 914_400).max(100);
    let dxa_h = (height_emu * 1440 / 914_400).max(100);

    let mut ac = Element::new(Some(NS_MC), Some("mc"), "AlternateContent");

    // ── Primary: MathType OLE ────────────────────────────────────────────────
    let mut choice =
        Element::new(Some(NS_MC), Some("mc"), "Choice").with_nsdecl(Some("mtype"), MTYPE_NS);
    choice.set_attr(None, None, "Requires", "mtype");

    let mut wr = Element::new(Some(NS_W), Some("w"), "r");
    let mut wobj = Element::new(Some(NS_W), Some("w"), "object");
    wobj.set_attr(Some(NS_W), Some("w"), "dxaOrig", &dxa_w.to_string());
    wobj.set_attr(Some(NS_W), Some("w"), "dyaOrig", &dxa_h.to_string());
    let shape_type_id = format!("{shape_id}_type");
    wobj.push(shapetype(&shape_type_id));

    let mut vshape = Element::new(Some(NS_V), Some("v"), "shape");
    vshape.set_attr(None, None, "id", shape_id);
    vshape.set_attr(None, None, "type", &format!("#{shape_type_id}"));
    vshape.set_attr(
        None,
        None,
        "style",
        &format!(
            "width:{:.1}pt;height:{:.1}pt",
            dxa_w as f64 / 20.0,
            dxa_h as f64 / 20.0
        ),
    );
    vshape.set_attr(Some(NS_O), Some("o"), "ole", "");

    let mut oleobj = Element::new(Some(NS_O), Some("o"), "OLEObject");
    oleobj.set_attr(None, None, "Type", "Embed");
    oleobj.set_attr(None, None, "ProgID", PROG_ID);
    oleobj.set_attr(None, None, "ShapeID", shape_id);
    oleobj.set_attr(None, None, "DrawAspect", "Content");
    oleobj.set_attr(None, None, "ObjectID", obj_id);
    oleobj.set_attr(Some(NS_R), Some("r"), "id", rel_id);

    wobj.push(vshape);
    wobj.push(oleobj);
    wr.push(wobj);
    choice.push(wr);

    // ── Fallback: original OMML (always visible) ─────────────────────────────
    let mut fallback = Element::new(Some(NS_MC), Some("mc"), "Fallback");
    fallback.push(omml_fallback.clone());

    ac.push(choice);
    ac.push(fallback);
    ac
}

/// Build the `w:r` Word writes for an inline MathType equation:
///
/// ```text
/// <w:r>
///   <w:rPr><w:position w:val="-8"/></w:rPr>          ← aligns the picture's baseline
///   <w:object w:dxaOrig=".." w:dyaOrig="..">
///     <v:shapetype id=".._type" …/>
///     <v:shape id=".." type="#.._type" style="width:..pt;height:..pt" o:ole="">
///       <v:imagedata r:id="rIdImgN" o:title=""/>      ← the preview picture
///     </v:shape>
///     <o:OLEObject Type="Embed" ProgID="Equation.DSMT4" … r:id="rIdOleN"/>
///   </w:object>
/// </w:r>
/// ```
pub fn make_object_run(
    ole_rid: &str,
    img_rid: &str,
    shape_id: &str,
    obj_id: &str,
    width_pt: f32,
    height_pt: f32,
    depth_pt: f32,
) -> Element {
    make_object_run_with_alt(
        ole_rid, img_rid, shape_id, obj_id, width_pt, height_pt, depth_pt, None,
    )
}

/// Like [`make_object_run`], optionally embedding natural spoken accessibility `alt` text on `<v:shape>`.
#[allow(clippy::too_many_arguments)]
pub fn make_object_run_with_alt(
    ole_rid: &str,
    img_rid: &str,
    shape_id: &str,
    obj_id: &str,
    width_pt: f32,
    height_pt: f32,
    depth_pt: f32,
    alt_text: Option<&str>,
) -> Element {
    let dxa_w = ((width_pt * 20.0).round() as i64).max(1);
    let dxa_h = ((height_pt * 20.0).round() as i64).max(1);
    // Half-points; negative lowers the picture so its baseline meets the text's.
    let position = -((depth_pt * 2.0).round() as i64);

    let mut run = Element::new(Some(NS_W), Some("w"), "r");
    if position != 0 {
        let mut rpr = Element::new(Some(NS_W), Some("w"), "rPr");
        let mut pos = Element::new(Some(NS_W), Some("w"), "position");
        pos.set_attr(Some(NS_W), Some("w"), "val", &position.to_string());
        rpr.push(pos);
        run.push(rpr);
    }

    let mut obj = Element::new(Some(NS_W), Some("w"), "object");
    obj.set_attr(Some(NS_W), Some("w"), "dxaOrig", &dxa_w.to_string());
    obj.set_attr(Some(NS_W), Some("w"), "dyaOrig", &dxa_h.to_string());
    let shape_type_id = format!("{shape_id}_type");
    obj.push(shapetype(&shape_type_id));

    let mut shape = Element::new(Some(NS_V), Some("v"), "shape");
    shape.set_attr(None, None, "id", shape_id);
    shape.set_attr(None, None, "type", &format!("#{shape_type_id}"));
    shape.set_attr(
        None,
        None,
        "style",
        &format!(
            "width:{:.1}pt;height:{:.1}pt",
            dxa_w as f64 / 20.0,
            dxa_h as f64 / 20.0
        ),
    );
    if let Some(alt) = alt_text.map(str::trim).filter(|s| !s.is_empty()) {
        shape.set_attr(None, None, "alt", alt);
    }
    shape.set_attr(Some(NS_O), Some("o"), "ole", "");
    let mut img = Element::new(Some(NS_V), Some("v"), "imagedata");
    img.set_attr(Some(NS_R), Some("r"), "id", img_rid);
    img.set_attr(Some(NS_O), Some("o"), "title", "");
    shape.push(img);
    obj.push(shape);

    let mut ole = Element::new(Some(NS_O), Some("o"), "OLEObject");
    ole.set_attr(None, None, "Type", "Embed");
    ole.set_attr(None, None, "ProgID", PROG_ID);
    ole.set_attr(None, None, "ShapeID", shape_id);
    ole.set_attr(None, None, "DrawAspect", "Content");
    ole.set_attr(None, None, "ObjectID", obj_id);
    ole.set_attr(Some(NS_R), Some("r"), "id", ole_rid);
    obj.push(ole);

    run.push(obj);
    run
}

/// Build a zero-width reset run with `w:position w:val="0"` and text U+200C (ZWNJ).
pub fn make_reset_run() -> Element {
    let mut reset_run = Element::new(Some(NS_W), Some("w"), "r");
    let mut rpr = Element::new(Some(NS_W), Some("w"), "rPr");
    let mut pos = Element::new(Some(NS_W), Some("w"), "position");
    pos.set_attr(Some(NS_W), Some("w"), "val", "0");
    rpr.push(pos);
    reset_run.push(rpr);
    let mut text_elem = Element::new(Some(NS_W), Some("w"), "t");
    text_elem.children.push(Node::Text("\u{200c}".to_string()));
    reset_run.push(text_elem);
    reset_run
}

/// Recursively sanitize corrupted baselines and cleanup legacy artifacts across the document XML:
/// 1. Removes any `<w:position>` from paragraph properties `<w:pPr><w:rPr>` to prevent
///    paragraph-wide baseline leakage to newly typed text or new lines.
/// 2. Removes any negative `<w:position>` from plain text runs (`<w:r>` without math/drawing/shape/pict)
///    that may have leaked from previously adjacent equations.
/// 3. Removes legacy synthetic zero-width reset runs (`<w:r>` with `<w:position w:val="0"/>`
///    containing only U+200C ZWNJ) without disturbing legitimate ZWNJ characters in prose.
pub fn sanitize_document_baselines(el: &mut Element) {
    sanitize_document_baselines_at(el, 0);
}

fn sanitize_document_baselines_at(el: &mut Element, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    if el.is(NS_W, "pPr") || el.local == "pPr" {
        for child in &mut el.children {
            if let Node::Element(rpr) = child {
                if rpr.is(NS_W, "rPr") || rpr.local == "rPr" {
                    rpr.children.retain(|node| {
                        !matches!(
                            node,
                            Node::Element(elem) if elem.is(NS_W, "position") || elem.local == "position"
                        )
                    });
                }
            }
        }
    }
    if el.is(NS_W, "r") || el.local == "r" {
        let has_text = el.children.iter().any(
            |node| matches!(node, Node::Element(elem) if elem.is(NS_W, "t") || elem.local == "t"),
        );
        let has_math_or_shape = el.children.iter().any(|node| {
            matches!(
                node,
                Node::Element(elem)
                    if elem.local == "object"
                        || elem.local == "drawing"
                        || elem.local == "oMath"
                        || elem.local == "shape"
                        || elem.local == "pict"
                        || elem.local == "AlternateContent"
            )
        });

        // Remove negative leaked positions from non-math text runs.
        if has_text && !has_math_or_shape {
            for child in &mut el.children {
                if let Node::Element(rpr) = child {
                    if rpr.is(NS_W, "rPr") || rpr.local == "rPr" {
                        rpr.children.retain(|node| {
                            if let Node::Element(elem) = node {
                                if elem.is(NS_W, "position") || elem.local == "position" {
                                    if let Some(val) = elem
                                        .attr(Some(NS_W), "val")
                                        .or_else(|| elem.attr(None, "val"))
                                    {
                                        if let Ok(num) = val.parse::<i32>() {
                                            if num < 0 {
                                                return false;
                                            }
                                        }
                                    }
                                }
                            }
                            true
                        });
                    }
                }
            }
        }
    }

    // Recurse into children up to MAX_DEPTH.
    for child in &mut el.children {
        if let Node::Element(child_el) = child {
            sanitize_document_baselines_at(child_el, depth + 1);
        }
    }

    // Remove legacy synthetic reset runs (`w:position="0"` + ZWNJ-only text) while
    // leaving ordinary prose runs (including legitimate ZWNJ orthography) untouched.
    if el.is(NS_W, "p") || el.local == "p" {
        el.children
            .retain(|child| !matches!(child, Node::Element(run) if is_legacy_zwnj_reset_run(run)));
    }
}

fn is_legacy_zwnj_reset_run(run: &Element) -> bool {
    if !(run.is(NS_W, "r") || run.local == "r") {
        return false;
    }
    let has_other_content = run.children.iter().any(|item| match item {
        Node::Element(elem) => elem.local != "rPr" && elem.local != "t",
        _ => true,
    });
    if has_other_content {
        return false;
    }
    let has_zero_position = run.children.iter().any(|item| match item {
        Node::Element(rpr) if rpr.is(NS_W, "rPr") || rpr.local == "rPr" => {
            rpr.children.iter().any(|prop| match prop {
                Node::Element(pos) if pos.is(NS_W, "position") || pos.local == "position" => {
                    pos.attr(Some(NS_W), "val")
                        .or_else(|| pos.attr(None, "val"))
                        == Some("0")
                }
                _ => false,
            })
        }
        _ => false,
    });
    if !has_zero_position {
        return false;
    }
    let mut saw_zwnj = false;
    for item in &run.children {
        if let Node::Element(text_elem) = item {
            if text_elem.is(NS_W, "t") || text_elem.local == "t" {
                for node in &text_elem.children {
                    match node {
                        Node::Text(text) => {
                            if text.chars().any(|ch| ch != '\u{200c}') {
                                return false;
                            }
                            if !text.is_empty() {
                                saw_zwnj = true;
                            }
                        }
                        _ => return false,
                    }
                }
            }
        }
    }
    saw_zwnj
}

fn shapetype(shape_type_id: &str) -> Element {
    static SHAPETYPE: OnceLock<Element> = OnceLock::new();
    let mut shape_type = SHAPETYPE
        .get_or_init(|| {
            let mut element =
                xml::parse(SHAPETYPE_XML.as_bytes()).expect("static shapetype is well-formed");
            element.nsdecls.clear();
            element
        })
        .clone();
    shape_type.set_attr(None, None, "id", shape_type_id);
    shape_type
}

#[cfg(test)]
mod tests;
