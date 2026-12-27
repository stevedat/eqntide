//! NidoOffice-optimized Smart Hybrid DOCX conversion and structured equation extraction.
//!
//! Visual verification with NidoOffice (`nidooffice render` + `nidooffice docs check`) shows:
//! - Standard equations render natively and remain directly editable as `<m:oMath>` (OMML).
//! - Complex constructs (`menclose`, `mmultiscripts`, labeled arrows, stacked accents, double
//!   brackets, or OMML-unsupported math) render significantly more accurately as visible
//!   MathType OLE objects with STIX Two Math EMF/PNG previews (`EmbedMode::Preview`).
//! - `<mc:AlternateContent>` wrappers (`--omml-fallback`) are skipped/blank in NidoOffice and
//!   must be unwrapped into direct OMML or visible MathType objects.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::error::{Error, Result};
use crate::latex::{scan_delimited_latex, DEFAULT_MAX_MATCH_LEN};
use crate::mtef::decode::{mtef_to_mathml, ole_to_mathml};
use crate::ole::{extract_mtef_from_emf, extract_mtef_from_wmf};
use crate::omml::decode::{omml_to_mathml, NS_M};
use crate::xml::{Element, Node};
use crate::MathNode;

use super::consts::*;
use super::options::{
    ConversionSummary, EmbedMode, EquationDiagnostic, Options, PreviewFormat, ToOmmlOptions,
};
use super::package::{Package, PartLookup};
use super::parse_latex::{parse_latex_in_docx_bytes, ParseLatexOptions};
use super::to_omml::{
    build_rel_map, collect_imagedata_rids, discover_content_parts, find_mathtype_ole_in_subtree,
    get_r_attr, preferred_metafile_math, rels_path_for_part,
};

/// Options for NidoOffice Smart Hybrid conversion.
#[derive(Debug, Clone, PartialEq)]
pub struct NidoOfficeOptions {
    /// Preview image format for complex equations upgraded to MathType (`Emf` or `Png`).
    pub preview: PreviewFormat,
    /// Fixed equation font size in points, or `None` for contextual Auto sizing.
    pub font_pt: Option<f32>,
    /// Math font applied to editable OMML runs (defaults to `"Cambria Math"`).
    pub math_font: Option<String>,
    /// Also scan and convert delimited LaTeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) in paragraphs.
    pub parse_latex: bool,
}

impl Default for NidoOfficeOptions {
    fn default() -> Self {
        Self {
            preview: PreviewFormat::Emf,
            font_pt: None,
            math_font: Some("Cambria Math".into()),
            parse_latex: true,
        }
    }
}

/// Summary returned by NidoOffice Smart Hybrid conversion.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NidoOfficeSummary {
    /// Total equations discovered across the document (including parsed LaTeX spans).
    pub found: usize,
    /// Total equations modified/upgraded across all passes.
    pub converted: usize,
    /// Delimited LaTeX spans converted from plain text paragraphs.
    pub parsed_latex: usize,
    /// Legacy MathType / AlternateContent equations converted to editable native OMML.
    pub converted_omml: usize,
    /// Complex equations promoted to crisp visible MathType OLE + EMF/PNG.
    pub converted_mathtype: usize,
    /// Existing native OMML equations preserved as directly editable OMML.
    pub kept_omml: usize,
    /// Equations skipped because they were empty or unsupported.
    pub skipped: usize,
    /// Equations that failed conversion (original content preserved).
    pub errors: usize,
}

impl From<NidoOfficeSummary> for ConversionSummary {
    fn from(value: NidoOfficeSummary) -> Self {
        Self {
            found: value.found,
            converted: value.converted,
            skipped: value.skipped,
            errors: value.errors,
        }
    }
}

/// Options for extracting equations from a `.docx` package.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtractOptions {
    /// Also include unparsed delimited LaTeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) found in text runs.
    pub include_delimited_latex: bool,
}

/// One equation extracted from a `.docx` package in document order.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ExtractedEquation {
    /// 1-based equation index across the document.
    pub index: usize,
    /// Package XML part containing the equation (e.g. `"word/document.xml"`).
    pub part: String,
    /// 0-based top-level block index in `word/document.xml` (matches `nidooffice docs read`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paragraph_index: Option<usize>,
    /// Source container kind (`"omml"`, `"mathtype_ole"`, `"metafile"`, `"alternate_content"`, `"delimited_latex"`).
    pub source_kind: String,
    /// Decoded LaTeX representation when decoding succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latex: Option<String>,
    /// Decoded MathML representation when decoding succeeded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mathml: Option<String>,
    /// Natural spoken accessibility alt-text derived from the equation AST.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    /// Recommended NidoOffice representation (`"omml"` or `"mathtype"`).
    pub nidooffice_recommended: String,
    /// Explanation when `"mathtype"` is recommended over native OMML for NidoOffice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nidooffice_reason: Option<String>,
    /// `true` when wrapped in `<mc:AlternateContent>`, which NidoOffice skips/renders blank.
    pub hidden_in_nidooffice: bool,
    /// Decoding error message if this equation could not be decoded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Return a human-readable reason if `math` should be rendered as MathType rather than native OMML in NidoOffice.
pub fn nidooffice_mathtype_reason(math: &MathNode) -> Option<&'static str> {
    if let Some(reason) = crate::omml::check_omml_unsupported(math) {
        return Some(reason);
    }
    inspect_nidooffice_complexity(math)
}

/// Return `true` when `math` renders more faithfully as visible MathType EMF/PNG than native OMML in NidoOffice.
pub fn needs_mathtype_for_nidooffice(math: &MathNode) -> bool {
    nidooffice_mathtype_reason(math).is_some()
}

fn inspect_nidooffice_complexity(node: &MathNode) -> Option<&'static str> {
    match node.tag.as_str() {
        "menclose" => return Some("menclose (boxed/cancel/notation)"),
        "mmultiscripts" => return Some("mmultiscripts (prescripts/tensors)"),
        "mover" | "munder" | "munderover" => {
            if let Some(base) = node.children.first() {
                if matches!(base.tag.as_str(), "mover" | "munder" | "munderover") {
                    return Some("stacked accents/overbars");
                }
                if is_arrow_node(base) {
                    return Some("labeled arrow (xrightarrow/xleftarrow)");
                }
            }
        }
        "mo" if contains_special_double_bracket(&node.text) => {
            return Some("double-bracket delimiter");
        }
        _ => {}
    }
    for child in &node.children {
        if let Some(reason) = inspect_nidooffice_complexity(child) {
            return Some(reason);
        }
    }
    None
}

fn is_arrow_node(node: &MathNode) -> bool {
    if node.tag == "mo" && contains_arrow_glyph(&node.text) {
        return true;
    }
    node.tag == "mrow" && node.children.len() == 1 && is_arrow_node(&node.children[0])
}

fn contains_arrow_glyph(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch,
            '←'..='⇿' | '⟵'..='⟿' | '⤀'..='⥿'
        )
    })
}

fn contains_special_double_bracket(text: &str) -> bool {
    text.chars()
        .any(|ch| matches!(ch, '⟦' | '⟧' | '⟪' | '⟫' | '⦇' | '⦈'))
}

/// Convert a `.docx` file with NidoOffice Smart Hybrid mode and write atomically to `output_path`.
pub fn convert_nidooffice_hybrid(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    options: &NidoOfficeOptions,
) -> Result<NidoOfficeSummary> {
    let (summary, _) =
        convert_nidooffice_hybrid_with_diagnostics(input_path, output_path, options, None)?;
    Ok(summary)
}

/// Like [`convert_nidooffice_hybrid`], supporting cancellation and returning per-equation diagnostics.
pub fn convert_nidooffice_hybrid_with_diagnostics(
    input_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
    options: &NidoOfficeOptions,
    cancel: Option<&AtomicBool>,
) -> Result<(NidoOfficeSummary, Vec<EquationDiagnostic>)> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(Error::Cancelled);
    }
    let bytes = std::fs::read(input_path.as_ref())?;
    let (out_bytes, summary, diagnostics) =
        convert_bytes_nidooffice_hybrid_with_diagnostics(&bytes, options, cancel)?;
    let mut pkg = Package::read(&out_bytes)?;
    pkg.write_to_file_atomic(output_path.as_ref(), cancel)?;
    Ok((summary, diagnostics))
}

/// Convert an in-memory `.docx` with NidoOffice Smart Hybrid mode.
pub fn convert_bytes_nidooffice_hybrid(
    input: &[u8],
    options: &NidoOfficeOptions,
) -> Result<(Vec<u8>, NidoOfficeSummary)> {
    let (bytes, summary, _) =
        convert_bytes_nidooffice_hybrid_with_diagnostics(input, options, None)?;
    Ok((bytes, summary))
}

/// Like [`convert_bytes_nidooffice_hybrid`], returning structured per-equation diagnostics.
pub fn convert_bytes_nidooffice_hybrid_with_diagnostics(
    input: &[u8],
    options: &NidoOfficeOptions,
    cancel: Option<&AtomicBool>,
) -> Result<(Vec<u8>, NidoOfficeSummary, Vec<EquationDiagnostic>)> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(Error::Cancelled);
    }

    let mut diagnostics = Vec::new();
    let mut working = input.to_vec();
    let mut parsed_latex = 0usize;
    let mut latex_errors = 0usize;

    // Pass 0: Optional delimited LaTeX ($...$, $$...$$, \(...\), \[...\]) -> OMML
    if options.parse_latex {
        let (next_bytes, parse_summary, parse_diags) = parse_latex_in_docx_bytes(
            &working,
            &ParseLatexOptions {
                math_font: options.math_font.clone(),
                font_pt: options.font_pt,
            },
            cancel,
        )?;
        working = next_bytes;
        parsed_latex = parse_summary.converted;
        latex_errors = parse_summary.errors;
        diagnostics.extend(parse_diags);
    }

    // Pass 1: Normalize all MathType / legacy OLE / metafile / AlternateContent -> clean OMML
    let omml_opts = ToOmmlOptions {
        math_font: options.math_font.clone(),
        font_pt: options.font_pt,
    };
    let (after_omml, omml_summary, omml_diags) =
        super::to_omml::convert_bytes_to_omml_with_diagnostics(&working, &omml_opts, cancel)?;
    diagnostics.extend(omml_diags);

    // Count total OMML equations present before selective MathType promotion.
    let total_omml_after_pass1 = count_omml_equations(&after_omml)?;

    // Pass 2: Promote ONLY NidoOffice-complex equations (and any remaining OLEs) to crisp visible MathType
    let mt_opts = Options {
        mode: EmbedMode::Preview,
        font_pt: options.font_pt,
        preview: options.preview,
        retypeset_modern: true,
    };
    let (final_bytes, mt_summary, mt_diags) =
        super::pipeline::convert_bytes_nidooffice_complex_with_diagnostics(
            &after_omml,
            &mt_opts,
            cancel,
        )?;
    diagnostics.extend(mt_diags);

    let converted_mathtype = mt_summary.converted;
    let kept_omml = total_omml_after_pass1.saturating_sub(converted_mathtype);
    let found = total_omml_after_pass1
        .saturating_add(omml_summary.errors)
        .saturating_add(omml_summary.skipped)
        .saturating_add(latex_errors);
    let converted = parsed_latex
        .saturating_add(omml_summary.converted)
        .saturating_add(converted_mathtype)
        .min(found.max(parsed_latex.max(omml_summary.converted.max(converted_mathtype))));

    let summary = NidoOfficeSummary {
        found,
        converted,
        parsed_latex,
        converted_omml: omml_summary.converted,
        converted_mathtype,
        kept_omml,
        skipped: omml_summary.skipped.saturating_add(mt_summary.skipped),
        errors: latex_errors
            .saturating_add(omml_summary.errors)
            .saturating_add(mt_summary.errors),
    };

    Ok((final_bytes, summary, diagnostics))
}

fn count_omml_equations(docx_bytes: &[u8]) -> Result<usize> {
    let mut pkg = Package::read(docx_bytes)?;
    let mut count = 0usize;
    for part in discover_content_parts(&pkg) {
        if let Some(root) = pkg.load_xml(&part)? {
            count += root
                .iter()
                .into_iter()
                .filter(|el| el.is(NS_M, "oMath"))
                .count();
        }
    }
    Ok(count)
}

/// Extract all equations from a `.docx` file on disk in document order.
pub fn extract_docx_equations(
    input_path: impl AsRef<Path>,
    options: &ExtractOptions,
) -> Result<Vec<ExtractedEquation>> {
    let bytes = std::fs::read(input_path.as_ref())?;
    extract_docx_equations_bytes(&bytes, options)
}

/// Extract all equations from an in-memory `.docx` package in document order.
pub fn extract_docx_equations_bytes(
    input: &[u8],
    options: &ExtractOptions,
) -> Result<Vec<ExtractedEquation>> {
    let mut pkg = Package::read(input)?;
    if !pkg.contains(DOC_XML_PATH) {
        return Err(Error::MissingPart(DOC_XML_PATH.into()));
    }

    let parts = discover_content_parts(&pkg);
    let empty_cache = std::collections::HashMap::new();
    let mut extracted = Vec::new();
    for part in parts {
        let Some(root) = pkg.load_xml(&part)? else {
            continue;
        };
        let rels_path = rels_path_for_part(&part);
        let rel_map = match pkg.load_xml(&rels_path)? {
            Some(rels_root) => build_rel_map(&rels_root, &part),
            None => std::collections::HashMap::new(),
        };
        let lookup = PartLookup {
            pkg: &pkg,
            cache: &empty_cache,
        };

        if part == DOC_XML_PATH {
            if let Some(body) = root.find(NS_W, "body") {
                let mut block_idx = 0usize;
                for child in &body.children {
                    if let Node::Element(block_el) = child {
                        if block_el.is(NS_W, "sectPr") {
                            continue;
                        }
                        collect_extracted_from_element(
                            block_el,
                            &part,
                            Some(block_idx),
                            &lookup,
                            &rel_map,
                            options,
                            &mut extracted,
                        );
                        block_idx += 1;
                    }
                }
            }
        } else {
            collect_extracted_from_element(
                &root,
                &part,
                None,
                &lookup,
                &rel_map,
                options,
                &mut extracted,
            );
        }
    }
    Ok(extracted)
}

fn collect_extracted_from_element(
    el: &Element,
    part: &str,
    paragraph_index: Option<usize>,
    lookup: &PartLookup<'_>,
    rel_map: &std::collections::HashMap<String, String>,
    options: &ExtractOptions,
    out: &mut Vec<ExtractedEquation>,
) {
    if (el.is(NS_MC, "AlternateContent") || el.local == "AlternateContent")
        && (!find_mathtype_ole_in_subtree(el).is_empty()
            || el.iter().into_iter().any(|child| child.is(NS_M, "oMath")))
    {
        let decoded = decode_alternate_content(el, lookup, rel_map);
        push_extracted(
            out,
            part,
            paragraph_index,
            "alternate_content",
            true,
            decoded,
        );
        return;
    }

    if el.is(NS_M, "oMath") {
        let decoded = omml_to_mathml(el);
        push_extracted(out, part, paragraph_index, "omml", false, decoded);
        return;
    }

    if el.is(NS_W, "object") && !find_mathtype_ole_in_subtree(el).is_empty() {
        let decoded = decode_ole_element(el, lookup, rel_map);
        push_extracted(out, part, paragraph_index, "mathtype_ole", false, decoded);
        return;
    }

    if (el.is(NS_W, "pict") || el.is(NS_W, "drawing"))
        && find_mathtype_ole_in_subtree(el).is_empty()
        && !collect_imagedata_rids(el).is_empty()
    {
        if let Some(decoded) = decode_metafile_element(el, lookup, rel_map) {
            push_extracted(out, part, paragraph_index, "metafile", false, decoded);
            return;
        }
    }

    if options.include_delimited_latex && el.is(NS_W, "p") {
        let mut plain = String::new();
        for child in &el.children {
            if let Node::Element(run) = child {
                if run.is(NS_W, "r") {
                    for rc in &run.children {
                        if let Node::Element(t) = rc {
                            if t.is(NS_W, "t") {
                                for tc in &t.children {
                                    if let Node::Text(s) = tc {
                                        plain.push_str(s);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        for matched in scan_delimited_latex(&plain, DEFAULT_MAX_MATCH_LEN) {
            let decoded = crate::latex::parse_latex_to_mathml(&matched.latex);
            push_extracted(
                out,
                part,
                paragraph_index,
                "delimited_latex",
                false,
                decoded,
            );
        }
    }

    for child in &el.children {
        if let Node::Element(child_el) = child {
            collect_extracted_from_element(
                child_el,
                part,
                paragraph_index,
                lookup,
                rel_map,
                options,
                out,
            );
        }
    }
}

fn decode_alternate_content(
    el: &Element,
    lookup: &PartLookup<'_>,
    rel_map: &std::collections::HashMap<String, String>,
) -> Result<MathNode> {
    if !find_mathtype_ole_in_subtree(el).is_empty() {
        if let Ok(math) = decode_ole_element(el, lookup, rel_map) {
            return Ok(math);
        }
    }
    if let Some(omath) = el
        .find(NS_MC, "Fallback")
        .and_then(|branch| {
            branch
                .iter()
                .into_iter()
                .find(|child| child.is(NS_M, "oMath"))
        })
        .or_else(|| el.iter().into_iter().find(|child| child.is(NS_M, "oMath")))
    {
        return omml_to_mathml(omath);
    }
    Err(Error::InvalidOle(
        "AlternateContent contains neither decodable OLE nor fallback OMML".into(),
    ))
}

fn decode_ole_element(
    el: &Element,
    lookup: &PartLookup<'_>,
    rel_map: &std::collections::HashMap<String, String>,
) -> Result<MathNode> {
    let oles = find_mathtype_ole_in_subtree(el);
    let ole = oles
        .first()
        .ok_or_else(|| Error::InvalidOle("missing OLEObject".into()))?;
    let rid =
        get_r_attr(ole, "id").ok_or_else(|| Error::InvalidOle("OLEObject missing r:id".into()))?;
    let img_rids = collect_imagedata_rids(el);
    if let Some(meta_math) = preferred_metafile_math(&img_rids, rid, lookup, rel_map) {
        return Ok(meta_math);
    }
    let target = rel_map
        .get(rid)
        .ok_or_else(|| Error::InvalidOle(format!("unresolved OLE relationship '{rid}'")))?;
    let ole_bytes = lookup
        .get(target)
        .ok_or_else(|| Error::MissingPart(target.clone()))?;
    ole_to_mathml(ole_bytes)
        .ok_or_else(|| Error::InvalidMtef(format!("could not decode MTEF from '{target}'")))
}

fn decode_metafile_element(
    el: &Element,
    lookup: &PartLookup<'_>,
    rel_map: &std::collections::HashMap<String, String>,
) -> Option<Result<MathNode>> {
    for rid in collect_imagedata_rids(el) {
        let path = rel_map.get(&rid)?;
        let lower = path.to_ascii_lowercase();
        if !lower.ends_with(".emf") && !lower.ends_with(".wmf") {
            continue;
        }
        let bytes = lookup.get(path)?;
        let mtef = if lower.ends_with(".emf") {
            extract_mtef_from_emf(bytes)
        } else {
            extract_mtef_from_wmf(bytes)
        };
        if let Some(mtef_bytes) = mtef {
            return Some(mtef_to_mathml(&mtef_bytes).ok_or_else(|| {
                Error::InvalidMtef(format!("failed to decode MTEF from '{path}'"))
            }));
        }
    }
    None
}

fn push_extracted(
    out: &mut Vec<ExtractedEquation>,
    part: &str,
    paragraph_index: Option<usize>,
    source_kind: &str,
    hidden_in_nidooffice: bool,
    decoded: Result<MathNode>,
) {
    let index = out.len() + 1;
    match decoded {
        Ok(math) => {
            let reason = nidooffice_mathtype_reason(&math);
            let spoken = super::speech::mathml_to_alt_text(&math);
            out.push(ExtractedEquation {
                index,
                part: part.to_owned(),
                paragraph_index,
                source_kind: source_kind.to_owned(),
                latex: Some(math.to_latex()),
                mathml: Some(math.to_xml()),
                alt_text: (!spoken.is_empty()).then_some(spoken),
                nidooffice_recommended: if reason.is_some() {
                    "mathtype".to_owned()
                } else {
                    "omml".to_owned()
                },
                nidooffice_reason: reason.map(str::to_owned),
                hidden_in_nidooffice,
                error: None,
            });
        }
        Err(err) => {
            out.push(ExtractedEquation {
                index,
                part: part.to_owned(),
                paragraph_index,
                source_kind: source_kind.to_owned(),
                latex: None,
                mathml: None,
                alt_text: None,
                nidooffice_recommended: "mathtype".to_owned(),
                nidooffice_reason: Some("decode error".to_owned()),
                hidden_in_nidooffice,
                error: Some(err.to_string()),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docx::test_support::source_package;
    use crate::latex::parse_latex_to_mathml;

    #[test]
    fn classifies_simple_vs_complex_nidooffice_math() {
        let simple = parse_latex_to_mathml(r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}").unwrap();
        assert!(!needs_mathtype_for_nidooffice(&simple));

        let boxed = parse_latex_to_mathml(r"\boxed{x} + \cancel{y}").unwrap();
        assert!(needs_mathtype_for_nidooffice(&boxed));

        let arrow = parse_latex_to_mathml(r"A \xrightarrow{f} B").unwrap();
        assert!(needs_mathtype_for_nidooffice(&arrow));

        let double_bar = parse_latex_to_mathml(r"\overline{\overline{z}}").unwrap();
        assert!(needs_mathtype_for_nidooffice(&double_bar));
    }

    #[test]
    fn hybrid_keeps_simple_omml_promotes_complex_and_unwraps_alternate_content() {
        let input = source_package(
            r#"<w:r><w:t>Simple: $x^2 + y^2 = r^2$</w:t></w:r></w:p><w:p><w:r><w:t>Complex: $A \xrightarrow{f} B + \boxed{x}$</w:t></w:r>"#,
        );
        let (out_bytes, summary, diags) = convert_bytes_nidooffice_hybrid_with_diagnostics(
            &input,
            &NidoOfficeOptions::default(),
            None,
        )
        .unwrap();
        assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");
        assert_eq!(summary.parsed_latex, 2);
        assert_eq!(summary.kept_omml, 1);
        assert_eq!(summary.converted_mathtype, 1);
        assert_eq!(summary.errors, 0);

        let extracted =
            extract_docx_equations_bytes(&out_bytes, &ExtractOptions::default()).unwrap();
        assert_eq!(extracted.len(), 2);
        assert_eq!(extracted[0].source_kind, "omml");
        assert_eq!(extracted[0].paragraph_index, Some(0));
        assert!(!extracted[0].hidden_in_nidooffice);
        assert_eq!(extracted[1].source_kind, "mathtype_ole");
        assert_eq!(extracted[1].paragraph_index, Some(1));
        assert!(!extracted[1].hidden_in_nidooffice);

        // Also verify AlternateContent created by --omml-fallback is unwrapped cleanly.
        let (fallback_bytes, _) = super::super::pipeline::convert_bytes_with(
            &out_bytes,
            &Options {
                mode: EmbedMode::OmmlFallback,
                ..Options::default()
            },
        )
        .unwrap();
        let before_extract =
            extract_docx_equations_bytes(&fallback_bytes, &ExtractOptions::default()).unwrap();
        assert!(before_extract.iter().any(|eq| eq.hidden_in_nidooffice));

        let (cleaned_bytes, _, _) = convert_bytes_nidooffice_hybrid_with_diagnostics(
            &fallback_bytes,
            &NidoOfficeOptions::default(),
            None,
        )
        .unwrap();
        let after_extract =
            extract_docx_equations_bytes(&cleaned_bytes, &ExtractOptions::default()).unwrap();
        assert!(after_extract.iter().all(|eq| !eq.hidden_in_nidooffice));
    }
}
