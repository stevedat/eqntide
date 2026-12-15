//! Delimited LaTeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) scanner and OMML converter for `.docx` files.
//!
//! Scans contiguous plain-text `<w:r>` runs inside every paragraph across `document.xml`,
//! headers, footers, footnotes, and endnotes, replacing valid delimited LaTeX spans with
//! native `<m:oMath>` (or `<m:oMathPara>` for standalone display equations) while leaving
//! escaped currency (`\$`), formatting runs, drawings, and non-math prose intact.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Error, Result};
use crate::latex::{parse_latex_to_mathml, scan_delimited_latex, DEFAULT_MAX_MATCH_LEN};
use crate::omml::decode::NS_M;
use crate::omml::encode::{apply_math_font, apply_math_font_size, mathml_to_omml};
use crate::xml::{self, Element, Node, XML_NS};

use super::consts::*;
use super::options::{ConversionSummary, EquationDiagnostic};
use super::package::Package;

/// Options controlling delimited LaTeX parsing in `.docx` stories.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseLatexOptions {
    /// Optional math font name applied to generated `<m:oMath>` runs (defaults to `"Cambria Math"`).
    pub math_font: Option<String>,
    /// Optional explicit equation font size in points; `None` lets Office inherit paragraph sizing.
    pub font_pt: Option<f32>,
}

impl Default for ParseLatexOptions {
    fn default() -> Self {
        Self {
            math_font: Some("Cambria Math".into()),
            font_pt: None,
        }
    }
}

/// Parse delimited LaTeX spans in `input_path` into native OMML equations and write `output_path`.
pub fn parse_latex_in_docx(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    options: &ParseLatexOptions,
    cancel: Option<&AtomicBool>,
) -> Result<(ConversionSummary, Vec<EquationDiagnostic>)> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(Error::Cancelled);
    }
    let package = Package::open(input_path.as_ref())?;
    let (mut package, summary, diagnostics) = parse_latex_in_package(package, options, cancel)?;
    package.write_to_file_atomic(output_path.as_ref(), cancel)?;
    Ok((summary, diagnostics))
}

/// Parse delimited LaTeX spans in an in-memory `.docx` package into native OMML equations.
pub fn parse_latex_in_docx_bytes(
    input: &[u8],
    options: &ParseLatexOptions,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, ConversionSummary, Vec<EquationDiagnostic>)> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(Error::Cancelled);
    }
    let package = Package::read(input)?;
    let (package, summary, diagnostics) = parse_latex_in_package(package, options, cancel)?;
    Ok((package.write()?, summary, diagnostics))
}

pub(super) fn parse_latex_in_package(
    mut package: Package,
    options: &ParseLatexOptions,
    cancel: Option<&AtomicBool>,
) -> Result<(Package, ConversionSummary, Vec<EquationDiagnostic>)> {
    if !package.contains(DOC_XML_PATH) {
        return Err(Error::MissingPart(DOC_XML_PATH.into()));
    }

    let parts = super::to_omml::discover_content_parts(&package);
    let mut summary = ConversionSummary::default();
    let mut diagnostics = Vec::new();

    for xml_path in parts {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(Error::Cancelled);
        }
        let Some(mut root) = package.load_xml(&xml_path)? else {
            continue;
        };
        let mut part_changed = false;
        rewrite_paragraphs_recursive(
            &mut root,
            &xml_path,
            options,
            &mut summary,
            &mut diagnostics,
            &mut part_changed,
        );
        if part_changed {
            package.set(&xml_path, xml::to_bytes(&root));
        }
    }

    Ok((package, summary, diagnostics))
}

fn rewrite_paragraphs_recursive(
    element: &mut Element,
    part_name: &str,
    options: &ParseLatexOptions,
    summary: &mut ConversionSummary,
    diagnostics: &mut Vec<EquationDiagnostic>,
    changed: &mut bool,
) {
    if element.is(NS_W, "p") {
        if rewrite_paragraph(element, part_name, options, summary, diagnostics) {
            *changed = true;
        }
        return;
    }
    for child in &mut element.children {
        if let Node::Element(child_el) = child {
            rewrite_paragraphs_recursive(
                child_el,
                part_name,
                options,
                summary,
                diagnostics,
                changed,
            );
        }
    }
}

struct PlainRunSlice {
    rpr: Option<Element>,
    text: String,
    utf16_start: usize,
    utf16_end: usize,
}

fn is_plain_text_run(el: &Element) -> bool {
    if !el.is(NS_W, "r") {
        return false;
    }
    let mut has_text = false;
    for child in &el.children {
        if let Node::Element(child_el) = child {
            if child_el.is(NS_W, "rPr") {
                continue;
            }
            if child_el.is(NS_W, "t") {
                has_text = true;
                continue;
            }
            return false;
        }
    }
    has_text
}

fn extract_run_text(run: &Element) -> (Option<Element>, String) {
    let mut rpr = None;
    let mut text = String::new();
    for child in &run.children {
        if let Node::Element(child_el) = child {
            if child_el.is(NS_W, "rPr") && rpr.is_none() {
                rpr = Some(child_el.clone());
            } else if child_el.is(NS_W, "t") {
                for t_child in &child_el.children {
                    if let Node::Text(chunk) = t_child {
                        text.push_str(chunk);
                    }
                }
            }
        }
    }
    (rpr, text)
}

fn make_text_run(rpr: Option<&Element>, text: &str) -> Element {
    let mut run = Element::new(Some(NS_W), Some("w"), "r");
    if let Some(props) = rpr {
        run.push(props.clone());
    }
    let mut t = Element::new(Some(NS_W), Some("w"), "t");
    if text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace) {
        t.set_attr(Some(XML_NS), Some("xml"), "space", "preserve");
    }
    t.children.push(Node::Text(text.to_owned()));
    run.push(t);
    run
}

fn utf16_to_byte_offset(text: &str, target_utf16: usize) -> usize {
    let mut utf16 = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if utf16 >= target_utf16 {
            return byte_idx;
        }
        utf16 += ch.len_utf16();
    }
    text.len()
}

fn emit_text_runs(
    slices: &[PlainRunSlice],
    utf16_from: usize,
    utf16_to: usize,
    out: &mut Vec<Node>,
) {
    if utf16_from >= utf16_to {
        return;
    }
    for slice in slices {
        let seg_start = utf16_from.max(slice.utf16_start);
        let seg_end = utf16_to.min(slice.utf16_end);
        if seg_start >= seg_end {
            continue;
        }
        let local_start = utf16_to_byte_offset(&slice.text, seg_start - slice.utf16_start);
        let local_end = utf16_to_byte_offset(&slice.text, seg_end - slice.utf16_start);
        let piece = &slice.text[local_start..local_end];
        if !piece.is_empty() {
            out.push(Node::Element(make_text_run(slice.rpr.as_ref(), piece)));
        }
    }
}

fn rewrite_paragraph(
    para: &mut Element,
    part_name: &str,
    options: &ParseLatexOptions,
    summary: &mut ConversionSummary,
    diagnostics: &mut Vec<EquationDiagnostic>,
) -> bool {
    let original_children = std::mem::take(&mut para.children);
    let mut new_children: Vec<Node> = Vec::with_capacity(original_children.len());
    let mut para_changed = false;

    // Count non-pPr sibling elements to know whether a single display formula occupies the whole paragraph.
    let total_content_elements = original_children
        .iter()
        .filter(|node| matches!(node, Node::Element(el) if !el.is(NS_W, "pPr")))
        .count();

    let mut idx = 0usize;
    while idx < original_children.len() {
        let is_plain =
            matches!(&original_children[idx], Node::Element(el) if is_plain_text_run(el));
        if !is_plain {
            new_children.push(original_children[idx].clone());
            idx += 1;
            continue;
        }

        let group_start = idx;
        let mut slices = Vec::new();
        let mut combined = String::new();
        let mut utf16_cursor = 0usize;

        while idx < original_children.len() {
            let Node::Element(run) = &original_children[idx] else {
                break;
            };
            if !is_plain_text_run(run) {
                break;
            }
            let (rpr, text) = extract_run_text(run);
            let utf16_len = text.encode_utf16().count();
            slices.push(PlainRunSlice {
                rpr,
                text: text.clone(),
                utf16_start: utf16_cursor,
                utf16_end: utf16_cursor + utf16_len,
            });
            combined.push_str(&text);
            utf16_cursor += utf16_len;
            idx += 1;
        }
        let group_len = idx - group_start;
        let matches = scan_delimited_latex(&combined, DEFAULT_MAX_MATCH_LEN);
        if matches.is_empty() {
            new_children.extend_from_slice(&original_children[group_start..idx]);
            continue;
        }

        let is_sole_content_group = group_len == total_content_elements;
        let mut cursor_utf16 = 0usize;
        let mut group_changed = false;
        let mut group_out: Vec<Node> = Vec::new();

        for matched in &matches {
            summary.found += 1;
            let eq_idx = summary.found;
            let parsed = parse_latex_to_mathml(&matched.latex).and_then(|math| {
                if let Some(reason) = crate::omml::check_omml_unsupported(&math) {
                    return Err(Error::Xml(format!("{reason} is not supported in OMML")));
                }
                let mut omml = mathml_to_omml(&math)?;
                if let Some(font) = options
                    .math_font
                    .as_deref()
                    .filter(|f| !f.trim().is_empty())
                {
                    apply_math_font(&mut omml, font);
                }
                if let Some(pt) = options.font_pt {
                    apply_math_font_size(&mut omml, pt);
                }
                Ok(omml)
            });

            match parsed {
                Ok(omml) => {
                    emit_text_runs(&slices, cursor_utf16, matched.utf16_start, &mut group_out);
                    let is_display_delim = matches!(matched.delimiter.as_str(), "$$" | r"\[");
                    let whole_para_display = is_sole_content_group
                        && is_display_delim
                        && matches.len() == 1
                        && combined[..utf16_to_byte_offset(&combined, matched.utf16_start)]
                            .trim()
                            .is_empty()
                        && combined[utf16_to_byte_offset(&combined, matched.utf16_end)..]
                            .trim()
                            .is_empty();

                    if whole_para_display {
                        // Drop whitespace-only leading text when emitting a display oMathPara.
                        group_out.clear();
                        let mut omath_para = Element::new(Some(NS_M), Some("m"), "oMathPara");
                        omath_para.push(omml);
                        group_out.push(Node::Element(omath_para));
                        cursor_utf16 = utf16_cursor;
                    } else {
                        group_out.push(Node::Element(omml));
                        cursor_utf16 = matched.utf16_end;
                    }
                    summary.converted += 1;
                    group_changed = true;
                }
                Err(err) => {
                    summary.errors += 1;
                    diagnostics.push(EquationDiagnostic {
                        equation_index: eq_idx,
                        part_name: part_name.to_owned(),
                        stage: "parse_latex".to_owned(),
                        message: err.to_string(),
                        payload_kind: Some("latex".to_owned()),
                        text_payload: Some(matched.raw.clone()),
                        binary_payload: None,
                    });
                }
            }
        }

        if group_changed {
            emit_text_runs(&slices, cursor_utf16, utf16_cursor, &mut group_out);
            new_children.extend(group_out);
            para_changed = true;
        } else {
            new_children.extend_from_slice(&original_children[group_start..idx]);
        }
    }

    para.children = new_children;
    para_changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docx::test_support::source_package;

    #[test]
    fn parses_inline_and_display_latex_across_split_runs_and_preserves_escaped_currency() {
        let input = source_package(
            r#"<w:r><w:t xml:space="preserve">Giá \$5 và nghiệm </w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>$x = \frac{-b \pm </w:t></w:r><w:r><w:t>\sqrt{b^2-4ac}}{2a}$ trong $\mathbb{R}$.</w:t></w:r></w:p><w:p><w:r><w:t>$$\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}$$</w:t></w:r>"#,
        );
        let (out_bytes, summary, diagnostics) =
            parse_latex_in_docx_bytes(&input, &ParseLatexOptions::default(), None).unwrap();
        assert_eq!(summary.found, 3);
        assert_eq!(summary.converted, 3);
        assert_eq!(summary.errors, 0);
        assert!(diagnostics.is_empty());

        let mut pkg = Package::read(&out_bytes).unwrap();
        let root = pkg.load_xml(DOC_XML_PATH).unwrap().unwrap();
        assert_eq!(
            root.iter()
                .into_iter()
                .filter(|el| el.is(NS_M, "oMath"))
                .count(),
            3
        );
        assert_eq!(
            root.iter()
                .into_iter()
                .filter(|el| el.is(NS_M, "oMathPara"))
                .count(),
            1
        );
        let out_str = xml::to_string(&root);
        assert!(out_str.contains(r"Giá \$5 và nghiệm "));
    }
}
