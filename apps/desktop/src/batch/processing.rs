//! Processing conversion stages.

use super::*;

/// Internal conversion stage helper.
pub(super) fn convert_item_with_cancel(
    item: &BatchItem,
    target: &str,
    font_pt: Option<f32>,
    overwrite: bool,
    timestamp: &str,
    stop: Option<&AtomicBool>,
) -> BatchItemOutcome {
    if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return BatchItemOutcome::Cancelled;
    }
    let output = item_output_path(item, target, overwrite, timestamp);
    if !overwrite && output.exists() {
        return BatchItemOutcome::Finished {
            result: Err(format!("Output already exists: {}", output.display())),
            diagnostics: Vec::new(),
        };
    }
    let parent = output
        .parent()
        .filter(|parent_path| !parent_path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if let Err(err) = std::fs::create_dir_all(parent) {
        return BatchItemOutcome::Finished {
            result: Err(err.to_string()),
            diagnostics: Vec::new(),
        };
    }
    let temp = match tempfile::Builder::new()
        .prefix(".eqntide-")
        .suffix(".docx")
        .tempfile_in(parent)
    {
        Ok(temp_file) => temp_file,
        Err(err) => {
            return BatchItemOutcome::Finished {
                result: Err(err.to_string()),
                diagnostics: Vec::new(),
            };
        }
    };
    // Close the staging file handle before `convert_document` atomically writes to it,
    // avoiding sharing violations on Windows FAT32/exFAT/SMB volumes while retaining RAII cleanup.
    let temp_path = temp.into_temp_path();
    let (mut response, diagnostics) =
        match eqntide::service::convert_document_with_cancel_and_diagnostics(
            &eqntide::service::ConvertDocumentRequest {
                input_path: item.input.to_string_lossy().into_owned(),
                output_path: Some(temp_path.to_string_lossy().into_owned()),
                target: target.into(),
                preview: eqntide::PreviewFormat::Emf,
                font_pt,
                ..Default::default()
            },
            stop,
        ) {
            Ok((converted, diagnostics)) => (ConvertDocumentResponse::from(converted), diagnostics),
            Err(err) if err.kind == eqntide::service::ServiceErrorKind::Cancelled => {
                return BatchItemOutcome::Cancelled
            }
            Err(err) => {
                return BatchItemOutcome::Finished {
                    result: Err(err.to_string()),
                    diagnostics: Vec::new(),
                };
            }
        };
    if stop.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return BatchItemOutcome::Cancelled;
    }
    if overwrite {
        if let Err(err) = temp_path.persist(&output) {
            return BatchItemOutcome::Finished {
                result: Err(err.to_string()),
                diagnostics,
            };
        }
    } else if let Err(err) = temp_path.persist_noclobber(&output) {
        return BatchItemOutcome::Finished {
            result: Err(err.to_string()),
            diagnostics,
        };
    }
    response.output_path = output.to_string_lossy().into_owned();
    BatchItemOutcome::Finished {
        result: Ok(response),
        diagnostics,
    }
}

/// Internal conversion stage helper.
pub(super) fn process_items_sequential(
    items: &[(usize, BatchItem)],
    target: &str,
    font_pt: Option<f32>,
    overwrite: bool,
    timestamp: &str,
    stop: &AtomicBool,
    mut on_item: impl FnMut(
        usize,
        Result<crate::batch::ConvertDocumentResponse, String>,
        Vec<eqntide::docx::EquationDiagnostic>,
    ),
) {
    for (orig_idx, item) in items {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if let BatchItemOutcome::Finished {
            result,
            diagnostics,
        } = convert_item_with_cancel(item, target, font_pt, overwrite, timestamp, Some(stop))
        {
            on_item(*orig_idx, result, diagnostics);
        }
    }
}
