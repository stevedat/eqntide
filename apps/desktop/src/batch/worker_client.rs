//! Worker client conversion stages.

use super::*;

#[cfg(not(test))]
#[allow(clippy::too_many_arguments)]
/// Internal conversion stage helper.
pub(super) fn run_via_worker_subprocess(
    items: &[(usize, BatchItem)],
    target: &str,
    font_pt: Option<f32>,
    overwrite: bool,
    timestamp: &str,
    stop: &Arc<AtomicBool>,
    tx: &Sender<Event>,
    report: &mut Option<eqntide::diagnostics::BatchReportSession>,
) -> bool {
    use std::io::BufReader;
    use std::process::{Command, Stdio};
    use std::sync::Mutex;
    use std::time::Duration;

    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Ok(mut child) = Command::new(exe)
        .arg("--batch-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };

    let Some(mut child_stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    let Some(child_stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };

    let req = WorkerRequest {
        items: items.to_vec(),
        target: target.to_owned(),
        font_pt,
        overwrite,
        timestamp: timestamp.to_owned(),
    };
    let Ok(payload) = serde_json::to_string(&req) else {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    };
    if writeln!(child_stdin, "{payload}").is_err() || child_stdin.flush().is_err() {
        let _ = child.kill();
        let _ = child.wait();
        return false;
    }

    let stdin_guard = Arc::new(Mutex::new(Some(child_stdin)));
    let worker_done = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(stop);
    let done_flag = Arc::clone(&worker_done);
    let stdin_watcher = Arc::clone(&stdin_guard);
    let watcher = std::thread::spawn(move || {
        while !done_flag.load(Ordering::Relaxed) {
            if stop_flag.load(Ordering::Relaxed) {
                if let Ok(mut guard) = stdin_watcher.lock() {
                    if let Some(mut pipe) = guard.take() {
                        let _ = writeln!(pipe, "stop");
                        let _ = pipe.flush();
                    }
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    });

    let mut completed = std::collections::HashSet::with_capacity(items.len());
    let reader = BufReader::new(child_stdout);
    for line in reader.lines().map_while(Result::ok) {
        if let Ok(WorkerEvent::Item {
            orig_idx,
            result,
            diagnostics,
        }) = serde_json::from_str(&line)
        {
            completed.insert(orig_idx);
            if let Some(item) = items
                .iter()
                .find(|(idx, _)| *idx == orig_idx)
                .map(|(_, item)| item)
            {
                record_batch_item_outcome(report, item, &result, &diagnostics);
            }
            let _ = tx.send(Event::Batch(orig_idx, result));
        }
    }

    worker_done.store(true, Ordering::Relaxed);
    if let Ok(mut guard) = stdin_guard.lock() {
        guard.take();
    }
    let _ = watcher.join();
    let exit_status = child.wait();
    let crashed = match exit_status {
        Ok(status) => !status.success(),
        Err(_) => true,
    };
    if crashed && !stop.load(Ordering::Relaxed) {
        let reason = match exit_status {
            Ok(status) => format!("Batch worker exited unexpectedly ({status})"),
            Err(err) => format!("Batch worker failed: {err}"),
        };
        for (orig_idx, item) in items {
            if completed.contains(orig_idx) {
                continue;
            }
            let failure: Result<ConvertDocumentResponse, String> = Err(reason.clone());
            record_batch_item_outcome(report, item, &failure, &[]);
            let _ = tx.send(Event::Batch(*orig_idx, failure));
        }
    }
    true
}
