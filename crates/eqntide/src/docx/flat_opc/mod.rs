//! Single-equation and batch Flat OPC (`pkg:package`) packager and parser.
//!
//! Provides conversion between [`MathNode`] (MathML) and Word Flat OPC XML
//! (`<pkg:package>`) as used by Word Add-ins (`Office.CoercionType.Ooxml`,
//! `getSelection().getOoxml()`) and WPS Office.
//!
//! ```text
//! Single equation:
//!   MathNode ──► mathml_to_flat_opc(_with_metrics) ──► <pkg:package> (OMML or OLE+EMF)
//!   <pkg:package> / snippet ──► flat_opc_to_mathml ──► MathNode
//!
//! Bulk document extraction (`batch_extract`):
//!   <pkg:package> ──► streaming part filter (skips styles/theme/docProps)
//!                 ──► document-order OMath / InlineShape collection
//!                 ──► Rayon parallel decode ──► FlatOpcBatchExtractOutcome
//! ```
//!
//! # Modes
//!
//! * [`FlatOpcMode::ModernOmml`]: Packages the equation as native Word OMML
//!   (`<m:oMath>`) inside `/word/document.xml`.
//! * [`FlatOpcMode::ModernMathtypeOleEmf`]: Packages the equation as a modern
//!   MathType 7 OLE object (`Equation.DSMT4`) with embedded MTEF 5.0 binary
//!   in `/word/embeddings/oleObject1.bin` and a vector EMF preview carrying
//!   an `EMR_COMMENT` MTEF payload in `/word/media/equation1.emf`.

mod base64;
mod builders;
mod decode;
mod package;
pub use base64::{base64_decode, base64_encode};
use builders::*;
use decode::*;
pub use package::mathml_to_flat_opc;
pub(crate) use package::mathml_to_flat_opc_with_metrics;

mod batch_extract;

use std::collections::HashMap;

use crate::error::{Error, Result};
use crate::mathml::MathNode;
use crate::mtef::decode::{mtef_to_mathml, ole_to_mathml};
use crate::mtef::encode::mathml_to_mtef_bytes;
use crate::mtef::make_equation_native;
use crate::ole::{extract_mtef_from_emf, extract_mtef_from_wmf, make_ole};
use crate::omml::decode::{omml_to_mathml, NS_M};
use crate::omml::encode::{apply_math_font, mathml_to_omml};
use crate::render::emf::render_emf_with_mtef;
use crate::xml::{self, Element, Node};

use super::consts::*;
use super::ole_xml::new_object_id;
use super::to_omml::{build_rel_map, collect_imagedata_rids};

pub use batch_extract::extract_flat_opc_equations_in_order;

/// Open Packaging Conventions (Flat OPC) XML namespace.
pub const NS_PKG: &str = "http://schemas.microsoft.com/office/2006/xmlPackage";

/// Legacy Open Packaging Conventions XML namespace emitted by older Word/WPS hosts.
pub const NS_PKG_LEGACY: &str = "http://schemas.microsoft.com/office/2006/xml/packaging";

/// Content type for package relationships XML.
pub const CT_RELATIONSHIPS: &str = "application/vnd.openxmlformats-package.relationships+xml";

/// Content type for main document XML.
pub const CT_DOCUMENT: &str =
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";

/// Content type for vector EMF pictures.
pub const CT_EMF: &str = "image/x-emf";

/// Relationship type for main office document.
pub const REL_OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Target equation packaging mode for single-equation Flat OPC XML generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatOpcMode {
    /// Modern native Word OMML equation (`<m:oMath>`).
    ModernOmml,
    /// Modern MathType 7 OLE object (`Equation.DSMT4`) + vector EMF with MTEF 5.0 comment.
    ModernMathtypeOleEmf,
}

impl FlatOpcMode {
    /// Alias for [`FlatOpcMode::ModernMathtypeOleEmf`].
    pub const MODERN_MATH_TYPE: FlatOpcMode = FlatOpcMode::ModernMathtypeOleEmf;
}

/// Target container kind for bulk Flat OPC equation extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlatOpcTargetKind {
    /// Native Word OMML equations (`<m:oMath>`).
    OMaths,
    /// Inline shape containers (`<w:object>`, `<w:pict>`, `<w:drawing>` with `<wp:inline>`).
    InlineShapes,
}

/// Explicit equation format preference when decoding a Flat OPC package or XML snippet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlatOpcInputKind {
    /// Auto-detect using the legacy priority (`metafile -> ole -> omml` for packages).
    Auto,
    /// Extract native Word OMML (`<m:oMath>`), ignoring MathType binary/OLE parts.
    Omml,
    /// Extract MathType metafile/OLE (`Equation.DSMT4` / embedded MTEF), ignoring `<m:oMath>`.
    Mathtype,
}

/// Diagnostic payload captured when a confirmed equation inside a Flat OPC batch fails to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatOpcDiagnosticPayload {
    /// Binary payload (`(filename, bytes)`, e.g. `("ole.bin", ...)` or `("equation.emf", ...)`).
    Binary(String, Vec<u8>),
    /// XML payload (`(label, xml_string)`, e.g. `("omml", ...)` or `("xml", ...)`).
    Text(String, String),
}

/// Per-container outcome produced by [`extract_flat_opc_equations_in_order`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatOpcExtractedItem {
    /// Whether the container was identified as an equation (vs ordinary picture/shape/OLE).
    pub is_equation: bool,
    /// Whether decoding to LaTeX succeeded.
    pub ok: bool,
    /// Decoded LaTeX expression when `ok == true`.
    pub latex: Option<String>,
    /// Diagnostic error message when `is_equation && !ok`.
    pub error: Option<String>,
    /// Optional binary or XML payload captured for diagnostic reporting when `is_equation && !ok`.
    pub diagnostic_payload: Option<FlatOpcDiagnosticPayload>,
}

/// Result of [`extract_flat_opc_equations_in_order`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatOpcBatchExtractOutcome {
    /// Extracted container count matched `expected_count` (or `expected_count` was `None`).
    Ok {
        /// Total containers extracted in document order.
        extracted_count: usize,
        /// Per-container classification and decode results in exact document order.
        items: Vec<FlatOpcExtractedItem>,
    },
    /// Extracted container count differed from `expected_count`; decoding was skipped.
    Mismatch {
        /// Number of containers extracted from `word/document.xml`.
        extracted_count: usize,
    },
}

/// Packaged Flat OPC XML paired with rendered equation dimensions when available.
#[derive(Debug, Clone)]
pub(crate) struct FlatOpcPackageOutput {
    pub xml: String,
    pub width_pt: Option<f32>,
    pub height_pt: Option<f32>,
    pub depth_pt: Option<f32>,
}

/// Parsed `<pkg:part>` payload shared between single-equation and batch Flat OPC extractors.
#[derive(Clone)]
pub(super) struct PartData {
    pub(super) content_type: String,
    pub(super) xml_data: Option<Element>,
    pub(super) binary_data: Option<Vec<u8>>,
}

/// Parse a Flat OPC (`pkg:package`) XML string or raw Word XML selection snippet into MathML ([`MathNode`]).
///
/// Supports:
/// * Full Flat OPC packages with `<m:oMath>`.
/// * Full Flat OPC packages with MathType OLE (`oleObject*.bin`).
/// * Full Flat OPC packages with vector EMF or WMF images containing embedded MTEF (`AppsMFCC`).
/// * Direct `<m:oMath>` or `<w:p>` selection snippets as a fallback.
pub fn flat_opc_to_mathml(xml_str: &str) -> Result<MathNode> {
    flat_opc_to_mathml_with_kind(xml_str, FlatOpcInputKind::Auto)
}

/// Parse a Flat OPC (`pkg:package`) XML string or raw Word XML selection snippet into MathML
/// ([`MathNode`]), using `kind` to disambiguate mixed packages containing both OMML and MathType.
pub(crate) fn flat_opc_to_mathml_with_kind(
    xml_str: &str,
    kind: FlatOpcInputKind,
) -> Result<MathNode> {
    let root = xml::parse(xml_str.as_bytes())?;

    if root.is(NS_PKG, "package") || root.is(NS_PKG_LEGACY, "package") || root.local == "package" {
        extract_from_package(&root, kind)
    } else {
        extract_from_raw_snippet(&root, kind)
    }
}

/// Normalize a Flat OPC part name by stripping any leading `/`.
pub(super) fn normalize_part_name(name: &str) -> String {
    name.strip_prefix('/').unwrap_or(name).to_owned()
}

/// Return `true` when a lowercased normalized part path is non-content metadata skipped during extraction.
pub(super) fn is_bloated_part_name(normalized_lower_name: &str) -> bool {
    let file_name = normalized_lower_name
        .rsplit('/')
        .next()
        .unwrap_or(normalized_lower_name);
    matches!(
        file_name,
        "styles.xml"
            | "styleswitheffects.xml"
            | "numbering.xml"
            | "fonttable.xml"
            | "settings.xml"
            | "websettings.xml"
    ) || normalized_lower_name.starts_with("word/theme/")
        || normalized_lower_name.starts_with("docprops/")
        || normalized_lower_name.starts_with("customxml/")
}

/// Look up a package part by canonical lowercase path, falling back to a suffix match.
pub(super) fn find_package_part<'a>(
    parts: &'a HashMap<String, PartData>,
    canonical_name: &str,
    suffix: &str,
) -> Option<&'a PartData> {
    parts.get(canonical_name).or_else(|| {
        parts
            .iter()
            .find(|(name, _)| name.ends_with(suffix))
            .map(|(_, part)| part)
    })
}

/// Build the `rId -> target path` map from `word/_rels/document.xml.rels`.
pub(super) fn document_relationships(parts: &HashMap<String, PartData>) -> HashMap<String, String> {
    find_package_part(parts, "word/_rels/document.xml.rels", "document.xml.rels")
        .and_then(|part| part.xml_data.as_ref())
        .map(|rels| build_rel_map(rels, "word/document.xml"))
        .unwrap_or_default()
}

/// Resolve the decoded binary payload of a part referenced by `relationship_id`.
pub(super) fn related_binary<'a>(
    parts: &'a HashMap<String, PartData>,
    relationships: &HashMap<String, String>,
    relationship_id: &str,
) -> Option<&'a [u8]> {
    let target = relationships.get(relationship_id)?;
    let name = normalize_part_name(target).to_ascii_lowercase();
    parts.get(&name)?.binary_data.as_deref()
}

#[cfg(test)]
mod tests;
