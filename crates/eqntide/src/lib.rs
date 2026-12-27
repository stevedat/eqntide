//! Smart conversion to Word OMML or Modern MathType OLE objects in `.docx` files.
//!
//! Pure Rust engine: no Word, no MathType,
//! no Python/lxml/XSLT, no COM — it runs anywhere.
//!
//! ```no_run
//! // Mixed equations -> Modern MathType OLE
//! let summary = eqntide::convert("input.docx", "output_mathtype.docx")?;
//! println!("{}/{} converted to MathType", summary.converted, summary.found);
//!
//! // MathType OLE / WMF -> OMML
//! let rev = eqntide::convert_to_omml("output_mathtype.docx", "output_omml.docx")?;
//! println!("{}/{} converted to OMML", rev.converted, rev.found);
//! # Ok::<(), eqntide::Error>(())
//! ```
//!
//! # Pipeline
//!
//! ```text
//! .docx -> OMML / OLE / WMF / EMF -> MathML
//!            omml / mtef decoders       |
//!                                      +-> MTEF 5 -> OLE + EMF/PNG -> .docx
//!                                      |       Modern MathType target
//!                                      +-> OMML (<m:oMath>)        -> .docx
//!                                              Native OMML target
//!
//! docx:: pipelines preserve failures, stream ZIP entries, and remove orphaned parts.
//! Existing OMML stays untouched when the target is native OMML.
//! ```
//!
//! # Modules
//!
//! | Module          | Role                                                    |
//! |-----------------|---------------------------------------------------------|
//! | [`docx`]        | `.docx` package handling, Flat OPC, and batch pipelines |
//! | [`service`]     | snippet, batch, and document conversion services   |
//! | [`diagnostics`] | privacy-safe error report bundle export and retention   |
//! | [`omml`]        | OMML ⇄ MathML                                           |
//! | [`mtef`]        | MathML ⇄ MTEF binary                                    |
//! | [`ole`]         | OLE compound file & WMF wrapper/extractor for MTEF      |
//! | [`render`]      | preview picture (layout grouped by MathType palettes)   |
//! | [`symbols`]     | shared symbol tables (one module per MathType palette)  |
//! | [`mathml`]      | the intermediate MathML tree                            |
//! | [`xml`]         | small XML tree used for the `.docx` parts               |

#![forbid(unsafe_code)]

pub mod catalog;
pub mod config;
pub mod diagnostics;
pub mod docx;
pub mod error;
pub mod latex;
pub mod mathml;
pub mod mathml_to_latex;
pub mod mtef;
pub mod ole;
pub mod omml;
pub mod render;
pub mod service;
pub mod symbols;
pub mod version;
pub mod xml;

pub use docx::{
    base64_decode, base64_encode, convert, convert_bytes, convert_bytes_nidooffice_hybrid,
    convert_bytes_nidooffice_hybrid_with_diagnostics, convert_bytes_to_omml,
    convert_bytes_to_omml_with, convert_bytes_to_omml_with_diagnostics, convert_bytes_with,
    convert_bytes_with_diagnostics, convert_nidooffice_hybrid,
    convert_nidooffice_hybrid_with_diagnostics, convert_to_omml, convert_to_omml_with,
    convert_to_omml_with_diagnostics, convert_with, convert_with_diagnostics,
    extract_docx_equations, extract_docx_equations_bytes, flat_opc_to_mathml, mathml_to_alt_text,
    mathml_to_flat_opc, needs_mathtype_for_nidooffice, nidooffice_mathtype_reason,
    parse_latex_in_docx, parse_latex_in_docx_bytes, ConversionSummary, EmbedMode,
    EquationDiagnostic, ExtractOptions, ExtractedEquation, FlatOpcMode, NidoOfficeOptions,
    NidoOfficeSummary, Options, ParseLatexOptions, PreviewFormat, ToOmmlOptions,
};
pub use error::{Error, Result};
pub use latex::{
    clean_ai_latex, mend_latex_for_preview, normalize_and_verify_latex, parse_latex_for_preview,
    VerifiedLatex,
};
pub use mathml::MathNode;
pub use mathml_to_latex::mathml_to_latex;
pub use mtef::decode::{mtef_to_mathml, ole_to_mathml};
pub use mtef::encode::mathml_to_mtef_bytes;
pub use mtef::{
    check_mathtype_unsupported, check_mathtype_unsupported_latex, make_equation_native,
};
pub use ole::{extract_mtef_from_emf, extract_mtef_from_ole, extract_mtef_from_wmf, make_ole};
pub use omml::decode::omml_to_mathml;
pub use omml::encode::{apply_math_font, apply_math_font_size, mathml_to_omml, mathml_to_omml_xml};
pub use omml::{check_omml_unsupported, check_omml_unsupported_latex};
pub use render::emf::{render_emf, render_emf_with_mtef};
pub use render::svg::{render_svg, SvgPreview};
pub use render::{render_alpha_at, render_alpha_fit, render_preview, AlphaMask, Preview};

/// Crate version (also what `--version` prints).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Convenience helper: convert a MathType OLE `.bin` payload directly to an `<m:oMath>` XML string.
pub fn ole_to_omml_xml(ole_data: &[u8]) -> Result<String> {
    let mathml = ole_to_mathml(ole_data)
        .ok_or_else(|| Error::InvalidMtef("could not decode MTEF from OLE data".into()))?;
    mathml_to_omml_xml(&mathml)
}

/// Convenience helper: convert a WMF image containing embedded MathType MTEF data directly to an `<m:oMath>` XML string.
pub fn wmf_to_omml_xml(wmf_data: &[u8]) -> Result<String> {
    let mtef = extract_mtef_from_wmf(wmf_data)
        .ok_or_else(|| Error::InvalidMtef("no MathType MTEF found in WMF data".into()))?;
    let mathml = mtef_to_mathml(&mtef)
        .ok_or_else(|| Error::InvalidMtef("could not decode MTEF from WMF data".into()))?;
    mathml_to_omml_xml(&mathml)
}

/// Convenience helper: convert an EMF image containing embedded MathType MTEF data directly to an `<m:oMath>` XML string.
pub fn emf_to_omml_xml(emf_data: &[u8]) -> Result<String> {
    let mtef = extract_mtef_from_emf(emf_data)
        .ok_or_else(|| Error::InvalidMtef("no MathType MTEF found in EMF data".into()))?;
    let mathml = mtef_to_mathml(&mtef)
        .ok_or_else(|| Error::InvalidMtef("could not decode MTEF from EMF data".into()))?;
    mathml_to_omml_xml(&mathml)
}
