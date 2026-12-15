//! Transport-independent conversion inputs and outputs owned by the engine.

use std::borrow::Cow;
use std::fmt;

use crate::docx::{EmbedMode, PreviewFormat};

/// Original equation content exposed to diagnostic adapters.
#[derive(Clone, Debug)]
pub enum DiagnosticPayload {
    /// A labeled textual equation representation.
    Text(String, String),
    /// A named binary equation representation.
    Binary(String, Vec<u8>),
}

macro_rules! format_kind {
    ($name:ident, $summary:literal, {$($variant:ident => $text:literal),+ $(,)?}) => {
        #[doc = $summary]
        #[derive(Clone, Debug, PartialEq, Eq)]
        pub enum $name {
            $(#[doc = concat!("The `", $text, "` representation.")] $variant,)+
            /// An unrecognized hint retained for validation and input autodetection.
            Other(String),
        }
        impl $name {
            /// Return the format identifier used by conversion dispatch.
            pub fn as_str(&self) -> &str {
                match self { $(Self::$variant => $text,)+ Self::Other(raw) => raw }
            }
        }
        impl From<String> for $name {
            fn from(raw: String) -> Self {
                match raw.as_str() { $($text => Self::$variant,)+ _ => Self::Other(raw) }
            }
        }
        impl From<&str> for $name {
            fn from(raw: &str) -> Self { Self::from(raw.to_owned()) }
        }
        impl fmt::Display for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(self.as_str())
            }
        }
    };
}

format_kind!(EquationFormat, "An equation input hint or requested output representation.", {
    Auto => "auto", Latex => "latex", Mathml => "mathml", Omml => "omml",
    FlatOpc => "flat_opc", FlatOpcOmml => "flat_opc_omml",
    FlatOpcMathtype => "flat_opc_mathtype", OleBase64 => "ole_base64",
    EmfBase64 => "emf_base64", WmfBase64 => "wmf_base64", PngBase64 => "png_base64",
    Emf => "emf", Png => "png", Svg => "svg", Mathtype => "mathtype", Picture => "picture",
    PptxOmml => "pptx_omml",
});
format_kind!(DocumentTarget, "A smart document conversion target.", {
    Omml => "omml", Mathtype => "mathtype", NidoOffice => "nidooffice",
});
format_kind!(FlatOpcSelection, "The equation-container family selected for Flat OPC extraction.", {
    OMaths => "omaths", InlineShapes => "inline_shapes",
});

/// Engine-owned ConvertDocumentRequest conversion data.
#[derive(Clone, Debug)]
pub struct ConvertDocumentRequest {
    /// Input document path.
    pub input_path: String,
    /// Requested or completed output document path.
    pub output_path: Option<String>,
    /// Smart document conversion target.
    pub target: DocumentTarget,
    /// MathType preview representation.
    pub preview: PreviewFormat,
    /// Point size override; document conversions also accept contextual Auto.
    pub font_pt: Option<f32>,
    /// Optional math font used for the OMML target.
    pub math_font: Option<String>,
    /// MathType embedding policy.
    pub embed_mode: EmbedMode,
    /// Whether existing modern MathType equations are re-typeset.
    pub retypeset_modern: bool,
}

/// Engine-owned ConvertDocumentResponse conversion data.
#[derive(Clone, Debug)]
pub struct ConvertDocumentResponse {
    /// Number of found equations.
    pub found: usize,
    /// Number of converted equations.
    pub converted: usize,
    /// Number of skipped equations.
    pub skipped: usize,
    /// Number of errors equations.
    pub errors: usize,
    /// Requested or completed output document path.
    pub output_path: String,
}

/// Engine-owned ConvertSnippetRequest conversion data.
#[derive(Clone, Debug)]
pub struct ConvertSnippetRequest<'input> {
    /// Encoded equation input.
    pub data: Cow<'input, str>,
    /// Input format hint with the existing autodetection precedence.
    pub from: EquationFormat,
    /// Requested output representation.
    pub to: EquationFormat,
    /// Point size override; document conversions also accept contextual Auto.
    pub font_pt: f32,
}

/// Encoded artifact representation produced by equation conversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactKind {
    /// Vector EMF preview.
    Emf,
    /// Raster PNG preview.
    Png,
    /// Single-slide presentation package.
    Pptx,
}

impl ArtifactKind {
    /// Filename extension for publishing this representation.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Emf => "emf",
            Self::Png => "png",
            Self::Pptx => "pptx",
        }
    }
}

/// Encoded content whose storage lifetime belongs to its caller.
#[derive(Clone, Debug)]
pub struct GeneratedArtifact {
    /// Encoded representation.
    pub kind: ArtifactKind,
    /// Complete encoded content, moved to its consumer without copying.
    pub bytes: Vec<u8>,
    /// Whether publication failure is optional for this conversion result.
    pub best_effort: bool,
}

/// Converted equation content, metrics, and optional encoded artifacts.
#[derive(Clone, Debug, Default)]
pub struct ConvertSnippetResponse {
    /// Converted textual or base64 representation.
    pub result: String,
    /// Canonical output mode when metadata is returned.
    pub target_mode: Option<String>,
    /// Encoded artifacts for a caller to consume or publish.
    pub artifacts: Vec<GeneratedArtifact>,
    /// Native Office math XML when produced.
    pub omml: Option<String>,
    /// MathML representation when produced.
    pub mathml: Option<String>,
    /// LaTeX representation when produced.
    pub latex: Option<String>,
    /// Equation width in points.
    pub width_pt: Option<f32>,
    /// Equation height in points.
    pub height_pt: Option<f32>,
    /// Equation depth below the baseline in points.
    pub depth_pt: Option<f32>,
}

/// Engine-owned ConvertFlatOpcBatchRequest conversion data.
#[derive(Clone, Debug)]
pub struct ConvertFlatOpcBatchRequest<'input> {
    /// Flat OPC package to inspect.
    pub flat_opc: Cow<'input, str>,
    /// Equation containers to extract.
    pub target_kind: FlatOpcSelection,
    /// Optional expected container count.
    pub expected_count: Option<usize>,
}

/// Engine-owned ConvertFlatOpcBatchResponse conversion data.
#[derive(Clone, Debug)]
pub struct ConvertFlatOpcBatchResponse {
    /// Number of extracted equation containers.
    pub extracted_count: usize,
    /// Results in document order.
    pub items: Vec<FlatOpcBatchItem>,
    /// Whether extraction differs from the expected container count.
    pub mismatch: bool,
}

/// Engine-owned FlatOpcBatchItem conversion data.
#[derive(Clone, Debug)]
pub struct FlatOpcBatchItem {
    /// Whether the container carries an equation.
    pub is_equation: bool,
    /// Whether the item was decoded successfully.
    pub ok: bool,
    /// LaTeX representation when produced.
    pub latex: Option<String>,
    /// Failure details for an unsuccessful item.
    pub error: Option<String>,
}

impl Default for ConvertDocumentRequest {
    fn default() -> Self {
        Self {
            input_path: String::new(),
            output_path: None,
            target: DocumentTarget::Mathtype,
            preview: PreviewFormat::Emf,
            font_pt: None,
            math_font: None,
            embed_mode: EmbedMode::Preview,
            retypeset_modern: true,
        }
    }
}
