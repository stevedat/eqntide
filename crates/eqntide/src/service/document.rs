//! Document conversion and structured failure diagnostics.

use super::*;

/// Convert a `.docx` document using engine-owned target and format options.
///
/// An omitted `output_path` modifies the input file in place; interactive callers
/// should supply a distinct output path.
pub fn convert_document(
    req: &ConvertDocumentRequest,
) -> std::result::Result<ConvertDocumentResponse, ServiceError> {
    convert_document_with_cancel(req, None)
}

/// Like [`convert_document`], supporting cooperative cancellation via `cancel`.
pub fn convert_document_with_cancel(
    req: &ConvertDocumentRequest,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> std::result::Result<ConvertDocumentResponse, ServiceError> {
    convert_document_with_cancel_and_diagnostics(req, cancel).map(|(response, _)| response)
}

/// Like [`convert_document_with_cancel`], also returning structured per-equation failure
/// diagnostics for both smart document targets.
pub fn convert_document_with_cancel_and_diagnostics(
    req: &ConvertDocumentRequest,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> std::result::Result<(ConvertDocumentResponse, Vec<EquationDiagnostic>), ServiceError> {
    if req.input_path.contains('\0')
        || req
            .output_path
            .as_deref()
            .is_some_and(|path| path.contains('\0'))
    {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "invalid null byte in path",
        ));
    }
    if req
        .font_pt
        .is_some_and(|points| !points.is_finite() || !(1.0..=200.0).contains(&points))
    {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "font_pt must be a finite number between 1.0 and 200.0",
        ));
    }
    if !matches!(req.target.as_str(), "omml" | "mathtype" | "nidooffice") {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            format!("unknown document target '{}'", req.target),
        ));
    }
    let input = std::path::Path::new(&req.input_path);
    if !input.exists() {
        return Err(ServiceError::new(
            ServiceErrorKind::NotFound,
            format!("input file does not exist: {}", input.display()),
        ));
    }
    if !input
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
    {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "only .docx files are supported for document conversion",
        ));
    }
    let output = req.output_path.as_deref().unwrap_or(&req.input_path);
    if !std::path::Path::new(output)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("docx"))
    {
        return Err(ServiceError::new(
            ServiceErrorKind::InvalidInput,
            "output_path must have a .docx extension",
        ));
    }
    let preview = req.preview;
    let (summary, diagnostics) = match req.target.as_str() {
        "omml" => convert_to_omml_with_diagnostics(
            input,
            output,
            &ToOmmlOptions {
                font_pt: req.font_pt,
                math_font: req
                    .math_font
                    .clone()
                    .or_else(|| ToOmmlOptions::default().math_font),
            },
            cancel,
        ),
        "mathtype" => convert_with_diagnostics(
            input,
            output,
            &Options {
                font_pt: req.font_pt,
                preview,
                mode: req.embed_mode,
                retypeset_modern: req.retypeset_modern,
            },
            cancel,
        ),
        "nidooffice" => convert_nidooffice_hybrid_with_diagnostics(
            input,
            output,
            &NidoOfficeOptions {
                preview,
                font_pt: req.font_pt,
                math_font: req
                    .math_font
                    .clone()
                    .or_else(|| NidoOfficeOptions::default().math_font),
                parse_latex: true,
            },
            cancel,
        )
        .map(|(summary, diagnostics)| (ConversionSummary::from(summary), diagnostics)),
        other => {
            return Err(ServiceError::new(
                ServiceErrorKind::InvalidInput,
                format!("unknown document target '{other}'"),
            ))
        }
    }
    .map_err(|err| match err {
        crate::Error::Cancelled => {
            ServiceError::new(ServiceErrorKind::Cancelled, "document conversion cancelled")
        }
        other => ServiceError::new(
            ServiceErrorKind::Execution,
            format!("document conversion error: {other}"),
        ),
    })?;
    Ok((
        ConvertDocumentResponse {
            found: summary.found,
            converted: summary.converted,
            skipped: summary.skipped,
            errors: summary.errors,
            output_path: output.into(),
        },
        diagnostics,
    ))
}
