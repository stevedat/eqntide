//! File/directory conversion, equation extraction/search, JSON reporting, and NidoOffice handoff.

use std::io::Write;
use std::path::{Path, PathBuf};

use eqntide::diagnostics::{safe_document_name, BatchReportSession, ReportContext, ReportEntry};
use eqntide::docx::{extract_docx_equations, ExtractOptions};
use serde_json::json;

use super::{
    collect_docx_files_recursive, convert_single_file_with_diagnostics, default_dir_output,
    default_file_output, is_docx_file, Args, SingleConversionResult, TargetArg,
};

/// Match a search query against extracted LaTeX, normalizing whitespace and single-character script braces.
pub(super) fn latex_matches_query(latex: &str, query: &str) -> bool {
    let raw_hay = latex.to_lowercase();
    let raw_needle = query.to_lowercase();
    if raw_hay.contains(&raw_needle) {
        return true;
    }
    normalize_latex_search(&raw_hay).contains(&normalize_latex_search(&raw_needle))
}

fn normalize_latex_search(s: &str) -> String {
    let chars: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
    let mut out = String::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if (chars[i] == '^' || chars[i] == '_')
            && i + 3 < chars.len()
            && chars[i + 1] == '{'
            && chars[i + 2] != '{'
            && chars[i + 2] != '}'
            && chars[i + 3] == '}'
        {
            out.push(chars[i]);
            out.push(chars[i + 2]);
            i += 4;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Extract equations from a `.docx` file or directory tree, optionally filtering by `--search`.
pub(super) fn run_extract(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(input) = args.input.as_deref() else {
        let _ = writeln!(err, "Error: missing input file or directory");
        return 2;
    };
    if !input.exists() {
        let _ = writeln!(err, "Error: path not found: {}", input.display());
        return 1;
    }
    let files = if input.is_file() {
        if !is_docx_file(input) {
            let _ = writeln!(
                err,
                "Error: expected a .docx file, got: {}",
                input.display()
            );
            return 1;
        }
        vec![input.to_path_buf()]
    } else if input.is_dir() {
        let mut found = Vec::new();
        if let Err(error) = collect_docx_files_recursive(input, None, &mut found) {
            let _ = writeln!(
                err,
                "Error: failed to scan directory {}: {error}",
                input.display()
            );
            return 1;
        }
        found
    } else {
        let _ = writeln!(err, "Error: unsupported input path: {}", input.display());
        return 1;
    };

    let needle = args.search.as_deref();
    let extract_opts = ExtractOptions {
        include_delimited_latex: args.parse_latex,
    };

    let mut json_files = Vec::new();
    let mut total_matches = 0usize;
    let mut had_error = false;

    for file in &files {
        match extract_docx_equations(file, &extract_opts) {
            Ok(mut equations) => {
                if let Some(q) = needle {
                    equations.retain(|eq| {
                        eq.latex
                            .as_deref()
                            .is_some_and(|tex| latex_matches_query(tex, q))
                    });
                }
                total_matches += equations.len();
                if args.json {
                    json_files.push(json!({
                        "file": file.display().to_string(),
                        "count": equations.len(),
                        "equations": equations,
                    }));
                } else {
                    for eq in &equations {
                        let block_label = eq
                            .paragraph_index
                            .map(|b| format!("block#{b}"))
                            .unwrap_or_else(|| eq.part.clone());
                        let tex = eq
                            .latex
                            .as_deref()
                            .or(eq.error.as_deref())
                            .unwrap_or("<empty>");
                        let hidden_flag = if eq.hidden_in_nidooffice {
                            " [HIDDEN-IN-NIDOOFFICE]"
                        } else {
                            ""
                        };
                        let _ = writeln!(
                            out,
                            "{} [{} #{} {} -> {}]{}: {}",
                            file.display(),
                            block_label,
                            eq.index,
                            eq.source_kind,
                            eq.nidooffice_recommended,
                            hidden_flag,
                            tex
                        );
                    }
                }
            }
            Err(error) => {
                had_error = true;
                if args.json {
                    json_files.push(json!({
                        "file": file.display().to_string(),
                        "error": error.to_string(),
                    }));
                } else {
                    let _ = writeln!(err, "Error ({}): {error}", file.display());
                }
            }
        }
    }

    if args.json {
        let payload = json!({
            "status": if had_error { "partial" } else { "ok" },
            "files_scanned": files.len(),
            "total_equations": total_matches,
            "query": args.search,
            "files": json_files,
        });
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    }

    if had_error {
        1
    } else {
        0
    }
}

/// Dispatch a CLI conversion run for either a single `.docx` file or a directory tree.
pub(super) fn run_conversion(args: &Args, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let Some(input) = args.input.as_deref() else {
        let _ = writeln!(err, "Error: missing input file or directory");
        return 2;
    };
    if !input.exists() {
        let _ = writeln!(err, "Error: path not found: {}", input.display());
        return 1;
    }
    if input.is_file() {
        return run_single_file(args, input, out, err);
    }
    if input.is_dir() {
        return run_directory(args, input, out, err);
    }
    let _ = writeln!(err, "Error: unsupported input path: {}", input.display());
    1
}

fn build_job_pool(jobs: Option<usize>) -> Option<rayon::ThreadPool> {
    jobs.and_then(|count| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(count)
            .build()
            .ok()
    })
}

fn run_in_pool<R: Send>(pool: Option<&rayon::ThreadPool>, work: impl FnOnce() -> R + Send) -> R {
    match pool {
        Some(thread_pool) => thread_pool.install(work),
        None => work(),
    }
}

fn create_cli_report_session(args: &Args) -> Option<BatchReportSession> {
    let (operation, target_mode, font_pt) = match args.target() {
        TargetArg::Omml => ("convert-omml", "omml", args.font_size.0),
        TargetArg::Mathtype => ("convert-mathtype", "mathtype", args.font_size.0),
        TargetArg::Nidooffice => ("convert-nidooffice", "nidooffice", args.font_size.0),
    };
    Some(BatchReportSession::from_override(
        args.error_report_dir.as_deref(),
        ReportContext {
            operation: operation.to_owned(),
            runner: Some("cli".to_owned()),
            target_mode: Some(target_mode.to_owned()),
            font_pt,
        },
    ))
}

fn record_file_outcome(
    report: &mut Option<BatchReportSession>,
    source: &Path,
    outcome: &eqntide::error::Result<SingleConversionResult>,
) {
    let Some(session) = report.as_mut() else {
        return;
    };
    match outcome {
        Ok(res) => {
            for diag in &res.diagnostics {
                session.record_equation_diagnostic(source, diag);
            }
            if res.summary.errors > 0 && res.diagnostics.is_empty() {
                session.record(ReportEntry {
                    stage: "convert_document".to_owned(),
                    message: format!("{} equation(s) failed to convert", res.summary.errors),
                    document_name: Some(safe_document_name(source)),
                    part_name: None,
                    equation_index: None,
                    status: None,
                    source: Some("cli".to_owned()),
                    text_payload_label: None,
                    text_payload: None,
                    binary_payload: None,
                });
            }
        }
        Err(error) => {
            session.record(ReportEntry {
                stage: "convert_document".to_owned(),
                message: error.to_string(),
                document_name: Some(safe_document_name(source)),
                part_name: None,
                equation_index: None,
                status: None,
                source: Some("cli".to_owned()),
                text_payload_label: None,
                text_payload: None,
                binary_payload: None,
            });
        }
    }
}

fn emit_saved_report_notice(report: Option<BatchReportSession>, err: &mut dyn Write) {
    if let Some(bundle_dir) = report.as_ref().and_then(|session| session.bundle_dir()) {
        let _ = writeln!(err, "Error report saved: {}", bundle_dir.display());
    }
}

fn open_in_nidooffice_cli(path: &Path) -> Result<(), String> {
    let candidates = nidooffice_cli_candidates();
    for cli in candidates {
        if cli.is_file() {
            return std::process::Command::new(cli)
                .arg("open")
                .arg(path)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("failed launching nidooffice: {e}"));
        }
    }
    if let Ok(child) = std::process::Command::new("nidooffice")
        .arg("open")
        .arg(path)
        .spawn()
    {
        drop(child);
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        if Path::new("/Applications/NidoOffice.app").exists() {
            return std::process::Command::new("open")
                .args(["-a", "NidoOffice"])
                .arg(path)
                .spawn()
                .map(|_| ())
                .map_err(|e| format!("failed opening NidoOffice.app: {e}"));
        }
    }
    Err("nidooffice CLI or NidoOffice.app was not found".into())
}

fn nidooffice_cli_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        out.push(home.join(".local/bin/nidooffice"));
    }
    out.push(PathBuf::from("/usr/local/bin/nidooffice"));
    out.push(PathBuf::from("/opt/homebrew/bin/nidooffice"));
    out
}

fn run_single_file(
    args: &Args,
    input: &std::path::Path,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    if !is_docx_file(input) {
        let _ = writeln!(
            err,
            "Error: expected a .docx file, got: {}",
            input.display()
        );
        return 1;
    }
    let output = match &args.output {
        Some(output) => {
            let value = output.as_os_str().to_string_lossy();
            if output.is_dir() || value.ends_with('/') || value.ends_with('\\') {
                output.join(input.file_name().unwrap_or_default())
            } else {
                output.clone()
            }
        }
        None => default_file_output(input, args.target()),
    };
    let mut report = create_cli_report_session(args);
    let pool = build_job_pool(args.jobs);
    let outcome = run_in_pool(pool.as_ref(), || {
        convert_single_file_with_diagnostics(input, &output, args)
    });
    record_file_outcome(&mut report, input, &outcome);
    let result = match outcome {
        Ok(res) => res,
        Err(error) => {
            if args.json {
                let payload = json!({
                    "status": "error",
                    "input": input.display().to_string(),
                    "error": error.to_string(),
                });
                let _ = writeln!(
                    out,
                    "{}",
                    serde_json::to_string_pretty(&payload).unwrap_or_default()
                );
            } else {
                let _ = writeln!(err, "Error: {error}");
            }
            emit_saved_report_notice(report, err);
            return 1;
        }
    };
    let summary = result.summary;

    if args.open_nidooffice {
        if let Err(open_err) = open_in_nidooffice_cli(&output) {
            let _ = writeln!(err, "Warning: could not open in NidoOffice: {open_err}");
        }
    }

    if args.json {
        let payload = json!({
            "status": if summary.errors == 0 { "ok" } else { "partial" },
            "target": match args.target() {
                TargetArg::Omml => "omml",
                TargetArg::Mathtype => "mathtype",
                TargetArg::Nidooffice => "nidooffice",
            },
            "input": input.display().to_string(),
            "output": output.display().to_string(),
            "found": summary.found,
            "converted": summary.converted,
            "skipped": summary.skipped,
            "errors": summary.errors,
            "nidooffice": result.nidooffice,
            "diagnostics": result.diagnostics,
        });
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else if let Some(nido) = result.nidooffice {
        let _ = writeln!(
            out,
            "Converted {}/{} equation(s) (OMML kept: {}, OMML converted: {}, MathType promoted: {}, LaTeX parsed: {}) → {}",
            nido.converted,
            nido.found,
            nido.kept_omml,
            nido.converted_omml,
            nido.converted_mathtype,
            nido.parsed_latex,
            output.display()
        );
    } else {
        let _ = writeln!(
            out,
            "Converted {}/{} equation(s) → {}",
            summary.converted,
            summary.found,
            output.display()
        );
    }
    if summary.skipped > 0 && !args.json {
        let _ = writeln!(
            err,
            "  {} skipped (empty or unsupported content)",
            summary.skipped
        );
    }
    if summary.errors > 0 {
        if !args.json {
            let _ = writeln!(err, "  {} failed — see messages above", summary.errors);
        }
        emit_saved_report_notice(report, err);
        return 1;
    }
    emit_saved_report_notice(report, err);
    0
}

fn run_directory(
    args: &Args,
    input: &std::path::Path,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let output_dir = args
        .output
        .clone()
        .unwrap_or_else(|| default_dir_output(input, args.target()));
    let same_dir = input == output_dir
        || (input.canonicalize().ok().is_some()
            && input.canonicalize().ok() == output_dir.canonicalize().ok());
    let exclude_dir = (!same_dir).then_some(output_dir.as_path());
    let mut files = Vec::new();
    if let Err(error) = collect_docx_files_recursive(input, exclude_dir, &mut files) {
        let _ = writeln!(
            err,
            "Error: failed to scan directory {}: {error}",
            input.display()
        );
        return 1;
    }
    if files.is_empty() {
        let _ = writeln!(
            err,
            "Error: no .docx files found in directory: {}",
            input.display()
        );
        return 1;
    }
    let total_files = files.len();
    let pool = build_job_pool(args.jobs);
    let mut report = create_cli_report_session(args);
    let mut files_succeeded = 0usize;
    let mut files_failed = 0usize;
    let mut total_found = 0usize;
    let mut total_converted = 0usize;
    let mut total_skipped = 0usize;
    let mut total_errors = 0usize;
    let mut json_results = Vec::new();

    for (index, source) in files.iter().enumerate() {
        let relative = source.strip_prefix(input).unwrap_or(source.as_path());
        let destination = output_dir.join(relative);
        if !args.quiet && !args.json {
            let _ = writeln!(
                out,
                "[{}/{}] Processing: {}",
                index + 1,
                total_files,
                relative.display()
            );
        }
        let outcome = run_in_pool(pool.as_ref(), || {
            convert_single_file_with_diagnostics(source, &destination, args)
        });
        record_file_outcome(&mut report, source, &outcome);
        match outcome {
            Ok(res) => {
                let summary = res.summary;
                total_found += summary.found;
                total_converted += summary.converted;
                total_skipped += summary.skipped;
                total_errors += summary.errors;
                if summary.errors == 0 {
                    files_succeeded += 1;
                } else {
                    files_failed += 1;
                }
                if args.json {
                    json_results.push(json!({
                        "input": source.display().to_string(),
                        "output": destination.display().to_string(),
                        "found": summary.found,
                        "converted": summary.converted,
                        "skipped": summary.skipped,
                        "errors": summary.errors,
                        "nidooffice": res.nidooffice,
                    }));
                } else {
                    if !args.quiet {
                        let _ = writeln!(
                            out,
                            "  Converted {}/{} equation(s) → {}",
                            summary.converted,
                            summary.found,
                            destination.display()
                        );
                    }
                    if summary.skipped > 0 {
                        let _ = writeln!(
                            err,
                            "  {} skipped (empty or unsupported content)",
                            summary.skipped
                        );
                    }
                    if summary.errors > 0 {
                        let _ = writeln!(
                            err,
                            "  {} failed in {} — see messages above",
                            summary.errors,
                            relative.display()
                        );
                    }
                }
            }
            Err(error) => {
                files_failed += 1;
                if args.json {
                    json_results.push(json!({
                        "input": source.display().to_string(),
                        "error": error.to_string(),
                    }));
                } else {
                    let _ = writeln!(err, "  Error ({}): {error}", relative.display());
                }
            }
        }
    }
    if args.json {
        let payload = json!({
            "status": if files_failed == 0 && total_errors == 0 { "ok" } else { "partial" },
            "output_dir": output_dir.display().to_string(),
            "files_total": total_files,
            "files_succeeded": files_succeeded,
            "files_failed": files_failed,
            "found": total_found,
            "converted": total_converted,
            "skipped": total_skipped,
            "errors": total_errors,
            "results": json_results,
        });
        let _ = writeln!(
            out,
            "{}",
            serde_json::to_string_pretty(&payload).unwrap_or_default()
        );
    } else {
        let _ = writeln!(
            out,
            "Batch complete: {}/{} file(s) succeeded, {}/{} equation(s) converted → {}",
            files_succeeded,
            total_files,
            total_converted,
            total_found,
            output_dir.display()
        );
        if total_skipped > 0 {
            let _ = writeln!(err, "  {total_skipped} total equation(s) skipped");
        }
    }
    emit_saved_report_notice(report, err);
    if files_failed > 0 || total_errors > 0 {
        1
    } else {
        0
    }
}
