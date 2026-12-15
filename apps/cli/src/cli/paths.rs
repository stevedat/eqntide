//! Output naming and recursive DOCX input discovery for the CLI.

use std::path::{Path, PathBuf};

pub(super) use eqntide::docx::{collect_docx_files_recursive, is_docx_file};

use super::TargetArg;

/// Derive the default output filename from the canonical target.
pub(super) fn default_file_output(input: &Path, target: TargetArg) -> PathBuf {
    let stem = input
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    input.with_file_name(format!("{stem}_{}.docx", output_suffix(target)))
}

/// Derive the default output directory from the canonical target.
pub(super) fn default_dir_output(input: &Path, target: TargetArg) -> PathBuf {
    let resolved = if input.file_name().is_some() {
        input.to_path_buf()
    } else {
        input.canonicalize().unwrap_or_else(|_| input.to_path_buf())
    };
    let name = resolved
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "output".to_owned());
    resolved.with_file_name(format!("{name}_{}", output_suffix(target)))
}

fn output_suffix(target: TargetArg) -> &'static str {
    match target {
        TargetArg::Omml => "omml",
        TargetArg::Mathtype => "mathtype",
        TargetArg::Nidooffice => "nidooffice",
    }
}
