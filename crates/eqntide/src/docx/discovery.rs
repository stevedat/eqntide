//! Shared recursive `.docx` file discovery helpers for CLI and desktop batching.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

const MAX_DISCOVERY_DEPTH: usize = 64;

/// Returns `true` when `path` has a `.docx` extension (case-insensitive).
pub fn is_docx_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("docx"))
}

/// Recursively collects sorted `.docx` files under `directory`, skipping `~$*` and `.*` entries
/// and breaking directory symlink cycles.
pub fn collect_docx_files_recursive(
    directory: &Path,
    exclude_dir: Option<&Path>,
    output: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let mut visited = HashSet::new();
    if let Ok(canonical_root) = directory.canonicalize() {
        visited.insert(canonical_root);
    }
    collect_docx_files_bounded(directory, exclude_dir, output, &mut visited, 0)
}

fn collect_docx_files_bounded(
    directory: &Path,
    exclude_dir: Option<&Path>,
    output: &mut Vec<PathBuf>,
    visited: &mut HashSet<PathBuf>,
    depth: usize,
) -> std::io::Result<()> {
    if depth >= MAX_DISCOVERY_DEPTH {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = std::fs::read_dir(directory)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for path in entries {
        if is_ignored_name(&path) || is_excluded(&path, exclude_dir) {
            continue;
        }
        if path.is_dir() {
            let Ok(canonical_dir) = path.canonicalize() else {
                continue;
            };
            if !visited.insert(canonical_dir) {
                continue;
            }
            collect_docx_files_bounded(&path, exclude_dir, output, visited, depth + 1)?;
        } else if path.is_file() && is_docx_file(&path) {
            output.push(path);
        }
    }
    Ok(())
}

fn is_ignored_name(path: &Path) -> bool {
    path.file_name()
        .map(|name| name.to_string_lossy())
        .is_some_and(|name| name.starts_with("~$") || name.starts_with('.'))
}

fn is_excluded(path: &Path, exclude_dir: Option<&Path>) -> bool {
    let Some(exclude_dir) = exclude_dir else {
        return false;
    };
    path == exclude_dir
        || matches!(
            (path.canonicalize(), exclude_dir.canonicalize()),
            (Ok(path), Ok(exclude_dir)) if path == exclude_dir
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn collect_docx_files_breaks_symlink_cycles_without_stack_overflow() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let sample = nested.join("equation.docx");
        std::fs::write(&sample, b"stub").unwrap();
        symlink(dir.path(), nested.join("loop")).unwrap();

        let mut found = Vec::new();
        collect_docx_files_recursive(dir.path(), None, &mut found).unwrap();
        assert_eq!(found, vec![sample]);
    }
}
