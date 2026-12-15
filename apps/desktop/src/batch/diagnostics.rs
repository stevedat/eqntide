//! Diagnostics conversion stages.

use super::*;

/// Internal conversion stage helper.
pub(super) fn batch_report_session(
    target: &str,
    font_pt: Option<f32>,
    custom_error_report_dir: Option<&Path>,
) -> Option<eqntide::diagnostics::BatchReportSession> {
    if cfg!(test) && custom_error_report_dir.is_none() {
        return None;
    }
    let (operation, target_mode, report_font_pt) = match target {
        "omml" => ("convert-omml", "omml", font_pt),
        "mathtype" => ("convert-mathtype", "mathtype", font_pt),
        "nidooffice" => ("convert-nidooffice", "nidooffice", font_pt),
        _ => return None,
    };
    Some(eqntide::diagnostics::BatchReportSession::from_override(
        custom_error_report_dir,
        eqntide::diagnostics::ReportContext {
            operation: operation.to_owned(),
            runner: Some("desktop-batch".to_owned()),
            target_mode: Some(target_mode.to_owned()),
            font_pt: report_font_pt,
        },
    ))
}

/// Internal conversion stage helper.
pub(super) fn record_batch_item_outcome(
    report: &mut Option<eqntide::diagnostics::BatchReportSession>,
    item: &BatchItem,
    result: &Result<crate::batch::ConvertDocumentResponse, String>,
    diagnostics: &[eqntide::docx::EquationDiagnostic],
) {
    let Some(session) = report.as_mut() else {
        return;
    };
    match result {
        Ok(outcome) => {
            for diag in diagnostics {
                session.record_equation_diagnostic(&item.input, diag);
            }
            if outcome.errors > 0 && diagnostics.is_empty() {
                session.record(eqntide::diagnostics::ReportEntry {
                    stage: "convert_document".to_owned(),
                    message: format!("{} equation(s) failed to convert", outcome.errors),
                    document_name: Some(eqntide::diagnostics::safe_document_name(&item.input)),
                    part_name: None,
                    equation_index: None,
                    status: None,
                    source: Some("desktop-batch".to_owned()),
                    text_payload_label: None,
                    text_payload: None,
                    binary_payload: None,
                });
            }
        }
        Err(err) => {
            session.record(eqntide::diagnostics::ReportEntry {
                stage: "convert_document".to_owned(),
                message: err.clone(),
                document_name: Some(eqntide::diagnostics::safe_document_name(&item.input)),
                part_name: None,
                equation_index: None,
                status: None,
                source: Some("desktop-batch".to_owned()),
                text_payload_label: None,
                text_payload: None,
                binary_payload: None,
            });
        }
    }
}
