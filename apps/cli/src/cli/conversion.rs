//! Per-file conversion policy for the CLI.

use std::path::Path;

use eqntide::docx::{
    convert_bytes_to_omml_with_diagnostics, convert_bytes_with_diagnostics,
    convert_nidooffice_hybrid_with_diagnostics, convert_to_omml_with_diagnostics,
    convert_with_diagnostics, parse_latex_in_docx_bytes, ConversionSummary, EmbedMode,
    EquationDiagnostic, NidoOfficeOptions, NidoOfficeSummary, Options, ParseLatexOptions,
    PreviewFormat, ToOmmlOptions,
};
use eqntide::error::Result as ConvResult;

use super::{Args, PreviewArg, TargetArg};

/// Result of converting a single `.docx` file, including optional NidoOffice Smart Hybrid breakdown.
pub(super) struct SingleConversionResult {
    pub(super) summary: ConversionSummary,
    pub(super) nidooffice: Option<NidoOfficeSummary>,
    pub(super) diagnostics: Vec<EquationDiagnostic>,
}

/// Convert one `.docx` file according to the parsed CLI options and return any equation diagnostics.
pub(super) fn convert_single_file_with_diagnostics(
    source: &Path,
    destination: &Path,
    args: &Args,
) -> ConvResult<SingleConversionResult> {
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let preview = match args.preview {
        PreviewArg::Emf => PreviewFormat::Emf,
        PreviewArg::Png => PreviewFormat::Png,
    };
    let math_font = args
        .math_font
        .clone()
        .or_else(|| ToOmmlOptions::default().math_font);

    match args.target() {
        TargetArg::Nidooffice => {
            let options = NidoOfficeOptions {
                preview,
                font_pt: args.font_size.0,
                math_font,
                parse_latex: args.should_parse_latex(),
            };
            let (nido, diagnostics) =
                convert_nidooffice_hybrid_with_diagnostics(source, destination, &options, None)?;
            Ok(SingleConversionResult {
                summary: ConversionSummary::from(nido),
                nidooffice: Some(nido),
                diagnostics,
            })
        }
        TargetArg::Omml => {
            let options = ToOmmlOptions {
                font_pt: args.font_size.0,
                math_font: math_font.clone(),
            };
            if args.should_parse_latex() {
                let raw = std::fs::read(source)?;
                let (parsed_bytes, parse_summary, mut diagnostics) = parse_latex_in_docx_bytes(
                    &raw,
                    &ParseLatexOptions {
                        math_font,
                        font_pt: args.font_size.0,
                    },
                    None,
                )?;
                let (out_bytes, mut omml_summary, omml_diags) =
                    convert_bytes_to_omml_with_diagnostics(&parsed_bytes, &options, None)?;
                write_bytes_atomic(destination, &out_bytes)?;
                omml_summary.found += parse_summary.found;
                omml_summary.converted += parse_summary.converted;
                omml_summary.errors += parse_summary.errors;
                diagnostics.extend(omml_diags);
                Ok(SingleConversionResult {
                    summary: omml_summary,
                    nidooffice: None,
                    diagnostics,
                })
            } else {
                let (summary, diagnostics) =
                    convert_to_omml_with_diagnostics(source, destination, &options, None)?;
                Ok(SingleConversionResult {
                    summary,
                    nidooffice: None,
                    diagnostics,
                })
            }
        }
        TargetArg::Mathtype => {
            let options = Options {
                mode: if args.omml_fallback {
                    EmbedMode::OmmlFallback
                } else {
                    EmbedMode::Preview
                },
                retypeset_modern: true,
                font_pt: args.font_size.0,
                preview,
            };
            if args.should_parse_latex() {
                let raw = std::fs::read(source)?;
                let (parsed_bytes, parse_summary, mut diagnostics) = parse_latex_in_docx_bytes(
                    &raw,
                    &ParseLatexOptions {
                        math_font,
                        font_pt: args.font_size.0,
                    },
                    None,
                )?;
                let (out_bytes, mut mt_summary, mt_diags) =
                    convert_bytes_with_diagnostics(&parsed_bytes, &options, None)?;
                write_bytes_atomic(destination, &out_bytes)?;
                mt_summary.errors += parse_summary.errors;
                diagnostics.extend(mt_diags);
                Ok(SingleConversionResult {
                    summary: mt_summary,
                    nidooffice: None,
                    diagnostics,
                })
            } else {
                let (summary, diagnostics) =
                    convert_with_diagnostics(source, destination, &options, None)?;
                Ok(SingleConversionResult {
                    summary,
                    nidooffice: None,
                    diagnostics,
                })
            }
        }
    }
}

fn write_bytes_atomic(destination: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp_name = format!(
        ".eqntide-tmp-{}-{}.docx",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_path = parent.join(tmp_name);
    std::fs::write(&tmp_path, bytes)?;
    if let Err(err) = std::fs::rename(&tmp_path, destination) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}
