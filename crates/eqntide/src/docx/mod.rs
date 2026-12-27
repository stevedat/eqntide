//! Smart target-oriented equation conversion pipelines for `.docx` files.
//!
//! * **To Modern MathType** ([`convert`], [`convert_with`], [`convert_bytes`], [`convert_bytes_with`]):
//!   Finds OMML, legacy Equation Editor, metafile, and MathType equations in a `.docx`, converts each to a MathType OLE
//!   object (`Equation.DSMT4`), and writes a new `.docx` with those objects
//!   embedded in place of the original equations, removing orphaned source parts.
//! * **To OMML** ([`convert_to_omml`], [`convert_to_omml_with`], [`convert_bytes_to_omml`], [`convert_bytes_to_omml_with`]):
//!   Finds every MathType OLE object (`Equation.DSMT4`, `Equation.3`, `Equation.2`)
//!   and standalone WMF/EMF equations in a `.docx`, converts each to an `<m:oMath>`
//!   element, and removes orphaned `.bin` and preview image files.
//!
//! ```text
//! mixed story XML -> document-order collection -> chunks of 128
//!   +-> OMML / legacy OLE / MathType / MTEF metafile -> Modern MathType
//!   +-> legacy OLE / MathType / MTEF metafile        -> OMML
//!   +-> failed or excluded sources                -> unchanged
//! rewritten stories + relationships -> orphan cleanup -> atomic DOCX output
//! ```
//!
//! | Module       | Responsibility                                            |
//! |--------------|-----------------------------------------------------------|
//! | `options`    | [`Options`], [`ToOmmlOptions`], [`EmbedMode`], [`ConversionSummary`] |
//! | `consts`     | namespaces, relationship types, package part names        |
//! | `ole_xml`    | XML that embeds an OLE object (`w:object`, `v:shape`, …)  |
//! | `package`    | zip entries, relationships and content types              |
//! | `job`        | job/{sources, prepare}: mixed sources → MathML → OLE + picture |
//! | `pipeline`   | public `convert*` entry points (mixed equations → Modern MathType)          |
//! | `to_omml`    | public `convert_to_omml*` entry points (MathType → OMML)  |
//! | `flat_opc`   | single-equation & bulk Flat OPC (`pkg:package`) packager/parser |

mod consts;
mod discovery;
mod flat_opc;
mod font_size;
mod job;
mod nidooffice;
mod ole_xml;
mod options;
mod package;
mod parse_latex;
mod pipeline;
mod speech;
mod to_omml;

pub use discovery::{collect_docx_files_recursive, is_docx_file};

pub use flat_opc::{
    base64_decode, base64_encode, extract_flat_opc_equations_in_order, flat_opc_to_mathml,
    mathml_to_flat_opc, FlatOpcBatchExtractOutcome, FlatOpcDiagnosticPayload, FlatOpcExtractedItem,
    FlatOpcMode, FlatOpcTargetKind,
};
pub(crate) use flat_opc::{
    flat_opc_to_mathml_with_kind, mathml_to_flat_opc_with_metrics, FlatOpcInputKind,
};
pub use nidooffice::{
    convert_bytes_nidooffice_hybrid, convert_bytes_nidooffice_hybrid_with_diagnostics,
    convert_nidooffice_hybrid, convert_nidooffice_hybrid_with_diagnostics, extract_docx_equations,
    extract_docx_equations_bytes, needs_mathtype_for_nidooffice, nidooffice_mathtype_reason,
    ExtractOptions, ExtractedEquation, NidoOfficeOptions, NidoOfficeSummary,
};
pub use ole_xml::{
    make_object_run, make_object_run_with_alt, make_ole_xml, make_reset_run,
    sanitize_document_baselines,
};
pub use options::{
    ConversionSummary, EmbedMode, EquationDiagnostic, Options, PreviewFormat, ToOmmlOptions,
    DEFAULT_FONT_PT,
};
pub use package::{add_relationship, ensure_content_type, ensure_default_extension};
pub use parse_latex::{parse_latex_in_docx, parse_latex_in_docx_bytes, ParseLatexOptions};
pub use pipeline::{
    convert, convert_bytes, convert_bytes_with, convert_bytes_with_cancel,
    convert_bytes_with_diagnostics, convert_with, convert_with_cancel, convert_with_diagnostics,
};
pub use speech::mathml_to_alt_text;
pub use to_omml::{
    convert_bytes_to_omml, convert_bytes_to_omml_with, convert_bytes_to_omml_with_cancel,
    convert_bytes_to_omml_with_diagnostics, convert_to_omml, convert_to_omml_with,
    convert_to_omml_with_cancel, convert_to_omml_with_diagnostics,
};

#[cfg(test)]
mod perf_tests;

#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub mod test_support;
