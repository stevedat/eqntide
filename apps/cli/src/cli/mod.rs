//! Command-line interface for `eqntide-cli`.

use std::ffi::OsString;
use std::io::Write;
use std::net::ToSocketAddrs;
use std::path::PathBuf;

use clap::Parser;

mod conversion;
mod dispatch;
mod mcp;
mod paths;
mod vision;

use conversion::{convert_single_file_with_diagnostics, SingleConversionResult};
use dispatch::{run_conversion, run_extract};
use paths::{collect_docx_files_recursive, default_dir_output, default_file_output, is_docx_file};
use vision::{ocr_equation_from_file, VisionConfig};

static LOGGER: StderrLogger = StderrLogger;

/// Convert equations in a .docx file or directory between OMML and MathType OLE objects.
#[derive(Parser, Debug)]
#[command(
    name = "eqntide-cli",
    version,
    about = "Convert equations in a .docx file or directory (recursively) between OMML and MathType OLE objects."
)]
pub(super) struct Args {
    /// Input .docx file or directory containing .docx files (scanned recursively)
    #[arg(required_unless_present_any = ["server", "mcp", "from_image", "alt_text"])]
    input: Option<PathBuf>,

    /// Start the Model Context Protocol (MCP) JSON-RPC 2.0 server over stdio for AI agents and NidoOffice workflows
    #[arg(long, conflicts_with = "server")]
    mcp: bool,

    /// Transcribe an equation image (PNG/JPEG/WebP) via a local/OpenAI-compatible Vision endpoint and verify with EqnTide
    #[arg(long, value_name = "IMAGE", conflicts_with_all = ["server", "mcp"])]
    from_image: Option<PathBuf>,

    /// OpenAI-compatible Vision chat completions URL (default: $EQNTIDE_VISION_URL or http://127.0.0.1:11434/v1/chat/completions)
    #[arg(long, value_name = "URL")]
    vision_url: Option<String>,

    /// Vision model name for --from-image (default: $EQNTIDE_VISION_MODEL or qwen2.5vl:7b)
    #[arg(long, value_name = "MODEL")]
    vision_model: Option<String>,

    /// Optional API key for --from-image (default: $EQNTIDE_VISION_API_KEY)
    #[arg(long, value_name = "KEY")]
    vision_api_key: Option<String>,

    /// Print natural accessibility spoken alt-text (and verified JSON with --json) for a LaTeX equation
    #[arg(long, value_name = "LATEX", conflicts_with_all = ["server", "mcp", "from_image"])]
    alt_text: Option<String>,

    /// Start the local loopback HTTP bridge server (127.0.0.1:17890) for Office/WPS Add-ins and the native desktop
    #[arg(long, short = 's')]
    server: bool,

    /// Loopback host address to bind the bridge server to (127.0.0.1, ::1, or localhost; default: 127.0.0.1)
    #[arg(long, default_value = "127.0.0.1")]
    host: String,

    /// Port to bind the bridge server to (default: 17890)
    #[arg(long, default_value_t = 17890)]
    port: u16,

    /// Output .docx file or directory path (default: <input>_mathtype[.docx] or <input>_omml[.docx])
    #[arg(short, long, value_name = "PATH")]
    output: Option<PathBuf>,

    /// Convert MathType OLE / WMF equations in the .docx to Word OMML (<m:oMath>)
    #[arg(short = 'r', long = "to-omml")]
    to_omml: bool,

    /// Target format for all supported equations (default: mathtype)
    #[arg(long, value_enum, conflicts_with = "to_omml")]
    to: Option<TargetArg>,

    /// Conversion profile preset (`standard` or `nidooffice` Smart Hybrid)
    #[arg(long, value_enum)]
    profile: Option<ProfileArg>,

    /// Also scan and convert delimited LaTeX ($...$, $$...$$, \(...\), \[...\]) in plain text paragraphs
    #[arg(long)]
    parse_latex: bool,

    /// Disable automatic delimited LaTeX scanning when using `--profile nidooffice` / `--to nidooffice`
    #[arg(long, conflicts_with = "parse_latex")]
    no_parse_latex: bool,

    /// Extract equations (OMML, MathType OLE, metafiles, AlternateContent) to stdout without modifying files
    #[arg(long)]
    extract: bool,

    /// Search equations whose decoded LaTeX contains QUERY (implies `--extract`, case-insensitive)
    #[arg(long, value_name = "QUERY")]
    search: Option<String>,

    /// Emit machine-readable JSON output on stdout
    #[arg(long)]
    json: bool,

    /// Open the converted single `.docx` output directly in NidoOffice when finished
    #[arg(long)]
    open_nidooffice: bool,

    /// Optional font name (e.g. "Cambria Math") to apply to OMML runs when using --to-omml
    #[arg(long, value_name = "FONT")]
    math_font: Option<String>,

    /// Show per-equation progress
    #[arg(short, long, conflicts_with = "quiet")]
    verbose: bool,

    /// Only show errors
    #[arg(short, long)]
    quiet: bool,

    /// Keep the original OMML visible and store the MathType objects unseen
    /// (the pre-0.2 behaviour); by default each equation becomes a visible
    /// MathType object with a rendered preview picture
    #[arg(long)]
    omml_fallback: bool,

    /// Picture format of the equation previews: emf is vector (sharp at any
    /// zoom), png is raster. Ignored with --omml-fallback
    #[arg(long, value_enum, default_value_t = PreviewArg::Emf)]
    preview: PreviewArg,

    /// Contextual Auto sizing or a fixed equation size in points for both targets
    #[arg(long, value_name = "auto|PT", default_value = "auto", value_parser = parse_font_size)]
    font_size: FontSizeArg,

    /// Maximum parallel worker threads for batch and equation conversion (default: all CPU cores)
    #[arg(short = 'j', long, value_name = "N", value_parser = parse_jobs)]
    jobs: Option<usize>,

    /// Directory where error report bundles are saved on conversion failure
    #[arg(long, value_name = "DIR")]
    error_report_dir: Option<PathBuf>,
}

/// Smart document conversion targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Default)]
pub(super) enum TargetArg {
    /// Normalize all supported sources to Modern MathType OLE.
    #[default]
    Mathtype,
    /// Normalize MathType and legacy sources to native Word equations.
    Omml,
    /// NidoOffice Smart Hybrid: editable native OMML for standard math, crisp MathType EMF/PNG for complex constructs.
    #[value(alias = "hybrid")]
    Nidooffice,
}

/// High-level conversion profile presets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum ProfileArg {
    /// Standard target behavior (`--to` / `--to-omml`).
    Standard,
    /// NidoOffice-optimized Smart Hybrid mode (editable OMML + complex MathType, unwraps AlternateContent).
    Nidooffice,
}

impl Args {
    /// Resolve the explicit target, profile preset, or reverse-conversion shorthand.
    fn target(&self) -> TargetArg {
        if self.profile == Some(ProfileArg::Nidooffice) {
            TargetArg::Nidooffice
        } else if self.to_omml {
            TargetArg::Omml
        } else {
            self.to.unwrap_or_default()
        }
    }

    /// Whether delimited LaTeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) parsing is active.
    fn should_parse_latex(&self) -> bool {
        if self.no_parse_latex {
            false
        } else if self.parse_latex {
            true
        } else {
            self.target() == TargetArg::Nidooffice
        }
    }
}

/// `--preview` values.
#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub(super) enum PreviewArg {
    Emf,
    Png,
}

/// Run the CLI with the process's real stdout / stderr. Returns the exit code.
pub(super) fn run<I, T>(args: I) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    run_with_io(args, &mut std::io::stdout(), &mut std::io::stderr())
}

/// Like [`run`], with explicit output streams (used by the tests).
///
/// Exit codes: `0` success, `1` error or any failed equation, `2` bad usage.
fn run_with_io<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args = match Args::try_parse_from(args) {
        Ok(parsed) => parsed,
        Err(parse_err) => {
            let text = parse_err.render().to_string();
            if parse_err.use_stderr() {
                let _ = write!(err, "{text}");
            } else {
                let _ = write!(out, "{text}");
            }
            return parse_err.exit_code();
        }
    };

    configure_logging(args.verbose, args.quiet);

    // ── MCP Mode ──────────────────────────────────────────────────────────────
    if args.mcp {
        let stdin = std::io::stdin();
        let mut locked = stdin.lock();
        return mcp::run_mcp_stdio(&mut locked, out);
    }

    // ── Alt-Text / Verify Mode ───────────────────────────────────────────────
    if let Some(ref latex) = args.alt_text {
        match eqntide::normalize_and_verify_latex(latex) {
            Ok(verified) => {
                if args.json {
                    let _ = writeln!(
                        out,
                        "{}",
                        serde_json::to_string_pretty(&verified).unwrap_or_default()
                    );
                } else {
                    let _ = writeln!(out, "{}", verified.alt_text);
                }
                return 0;
            }
            Err(error) => {
                let _ = writeln!(err, "Error: {error}");
                return 1;
            }
        }
    }

    // ── Vision Image-to-Equation OCR Mode ────────────────────────────────────
    if let Some(ref image_path) = args.from_image {
        let cfg = VisionConfig::resolve(
            args.vision_url.as_deref(),
            args.vision_model.as_deref(),
            args.vision_api_key.as_deref(),
        );
        match ocr_equation_from_file(image_path, &cfg) {
            Ok(result) => {
                if args.json {
                    let _ = writeln!(
                        out,
                        "{}",
                        serde_json::to_string_pretty(&result).unwrap_or_default()
                    );
                } else {
                    let _ = writeln!(out, "{}", result.verified.latex);
                }
                return 0;
            }
            Err(error) => {
                let _ = writeln!(err, "Error: {error}");
                return 1;
            }
        }
    }

    // ── Server Mode ───────────────────────────────────────────────────────────
    if args.server {
        let addr = format_bind_addr(&args.host, args.port);
        if let Err(bind_err) = validate_loopback_host(&addr) {
            let _ = writeln!(err, "Error: {bind_err}");
            return 1;
        }
        let _ = writeln!(out, "Starting local bridge server on http://{addr} ...");
        match eqntide_bridge::start_bridge_server(&addr) {
            Ok(handle) => {
                if let Some(ref dir) = args.error_report_dir {
                    if let Some(resolved) =
                        eqntide::config::resolve_error_report_dir(Some(dir.as_path()))
                    {
                        handle
                            .session_manager()
                            .set_error_report_dir(Some(resolved));
                    }
                }
                let _ = writeln!(
                    out,
                    "Bridge server running on http://{addr}. Press Ctrl+C to stop."
                );
                while handle.addr().port() != 0 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
                return 0;
            }
            Err(server_err) => {
                let _ = writeln!(err, "Error: failed to start bridge server: {server_err}");
                return 1;
            }
        }
    }

    if args.extract || args.search.is_some() {
        return run_extract(&args, out, err);
    }

    if args.target() == TargetArg::Nidooffice && args.omml_fallback {
        let _ = writeln!(
            err,
            "Error: --omml-fallback (<mc:AlternateContent>) is incompatible with --profile nidooffice / --to nidooffice (NidoOffice skips AlternateContent equations)."
        );
        return 2;
    }

    run_conversion(&args, out, err)
}

/// Parsed Auto or fixed preview size.
#[derive(Debug, Clone, Copy)]
struct FontSizeArg(Option<f32>);

struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("{}", record.args());
        }
    }
    fn flush(&self) {}
}

fn format_bind_addr(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    if trimmed.contains(':') && !trimmed.starts_with('[') && !trimmed.ends_with(']') {
        format!("[{trimmed}]:{port}")
    } else {
        format!("{trimmed}:{port}")
    }
}

fn validate_loopback_host(addr: &str) -> Result<(), String> {
    let resolved: Vec<_> = addr
        .to_socket_addrs()
        .map_err(|err| format!("invalid bridge bind address '{addr}': {err}"))?
        .collect();
    if resolved.is_empty() {
        return Err(format!(
            "bridge bind address '{addr}' did not resolve to any loopback address"
        ));
    }
    if let Some(non_loopback) = resolved.iter().find(|sock| !sock.ip().is_loopback()) {
        return Err(format!(
            "refusing to bind plaintext HTTP bridge to non-loopback address {} (from '{addr}'); only loopback addresses (127.0.0.1, ::1, localhost) are allowed",
            non_loopback.ip()
        ));
    }
    Ok(())
}

fn parse_jobs(raw: &str) -> Result<usize, String> {
    let count: usize = raw
        .parse()
        .map_err(|_| format!("'{raw}' is not a positive integer"))?;
    if count >= 1 {
        Ok(count)
    } else {
        Err("jobs must be at least 1".into())
    }
}

fn parse_font_size(raw: &str) -> Result<FontSizeArg, String> {
    if raw.eq_ignore_ascii_case("auto") {
        return Ok(FontSizeArg(None));
    }
    let size: f32 = raw
        .parse()
        .map_err(|_| format!("'{raw}' is not a number"))?;
    if (4.0..=72.0).contains(&size) {
        Ok(FontSizeArg(Some(size)))
    } else {
        Err("font size must be between 4 and 72 points".into())
    }
}

fn log_level(verbose: bool, quiet: bool) -> log::LevelFilter {
    if quiet {
        log::LevelFilter::Error
    } else if verbose {
        log::LevelFilter::Info
    } else {
        log::LevelFilter::Warn
    }
}

fn configure_logging(verbose: bool, quiet: bool) {
    // set_logger fails if already installed (e.g. repeated calls in tests); fine.
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log_level(verbose, quiet));
}

#[cfg(test)]
mod tests;
