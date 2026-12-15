//! Batch DOCX conversion orchestration, folder-tree presentation, and worker subprocess I/O.
//!
//! Supported conversion modes live in [`TARGETS`]. Conversions stage into a
//! sibling temporary file before atomic commit so interrupted or failed runs
//! never corrupt inputs or leave stray artifacts. When invoked outside unit
//! tests, [`run_items`] spawns `eqntide-desktop --batch-worker` and exchanges
//! newline-delimited JSON messages with [`run_worker_stdio`] so the OS reclaims
//! memory when the batch completes.

mod conversion;
mod diagnostics;
mod directory;
mod model;
mod output;
mod processing;
mod protocol;
mod tree;
mod worker;
#[cfg(not(test))]
mod worker_client;
mod worker_loop;
#[cfg(test)]
use conversion::*;
use diagnostics::*;
use directory::*;
pub(crate) use model::*;
pub(crate) use output::*;
use processing::*;
pub(crate) use protocol::ConvertDocumentResponse;
use protocol::*;
pub(crate) use tree::*;
pub(crate) use worker::*;
#[cfg(not(test))]
use worker_client::*;
use worker_loop::*;

use crate::{Event, EventSender as Sender};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io::{BufRead, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{SystemTime, UNIX_EPOCH},
};

/// Supported batch conversion targets as `(id, display_label)` pairs.
pub(crate) const TARGETS: &[(&str, &str)] = &[
    ("omml", "To OMML"),
    ("mathtype", "To Modern MathType"),
    ("nidooffice", "NidoOffice Smart"),
];

/// Spawn a background worker thread (or subprocess outside tests) to convert `items`.
#[allow(dead_code)]
pub(crate) fn run_items(
    items: Vec<(usize, BatchItem)>,
    target: String,
    font_pt: Option<f32>,
    overwrite: bool,
    timestamp: String,
    stop: Arc<AtomicBool>,
    tx: Sender<Event>,
) {
    run_items_with_error_report_dir(items, target, font_pt, overwrite, timestamp, stop, tx, None);
}

/// Spawn a background worker thread (or subprocess outside tests) to convert `items`,
/// exporting `OMML <-> MathType` errors into a single consolidated report bundle.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_items_with_error_report_dir(
    items: Vec<(usize, BatchItem)>,
    target: String,
    font_pt: Option<f32>,
    overwrite: bool,
    timestamp: String,
    stop: Arc<AtomicBool>,
    tx: Sender<Event>,
    custom_error_report_dir: Option<PathBuf>,
) {
    std::thread::spawn(move || {
        let mut report = batch_report_session(&target, font_pt, custom_error_report_dir.as_deref());

        #[cfg(not(test))]
        let ran_worker = run_via_worker_subprocess(
            &items,
            &target,
            font_pt,
            overwrite,
            &timestamp,
            &stop,
            &tx,
            &mut report,
        );
        #[cfg(test)]
        let ran_worker = false;

        if !ran_worker {
            process_items_sequential(
                &items,
                &target,
                font_pt,
                overwrite,
                &timestamp,
                &stop,
                |orig_idx, res, diagnostics| {
                    if let Some(item) = items
                        .iter()
                        .find(|(idx, _)| *idx == orig_idx)
                        .map(|(_, item)| item)
                    {
                        record_batch_item_outcome(&mut report, item, &res, &diagnostics);
                    }
                    let _ = tx.send(Event::Batch(orig_idx, res));
                },
            );
        }
        if let Some(bundle_dir) = report.as_ref().and_then(|session| session.bundle_dir()) {
            let _ = tx.send(Event::BatchReportSaved(bundle_dir.to_path_buf()));
        }
        let _ = tx.send(Event::BatchDone);
    });
}

enum BatchItemOutcome {
    Finished {
        result: Result<crate::batch::ConvertDocumentResponse, String>,
        diagnostics: Vec<eqntide::docx::EquationDiagnostic>,
    },
    Cancelled,
}

#[cfg(test)]
mod tests;
