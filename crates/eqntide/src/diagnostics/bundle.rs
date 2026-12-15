//! Self-contained error report bundle directory writer, payload deduplication, and retention pruning.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::redact::{redact_pii_with, safe_document_name_str};
use super::{BUNDLE_PREFIX, MAX_RETAINED_BUNDLES};

/// Maximum size in bytes written for a single binary payload file (2 MiB).
pub const MAX_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;

/// Maximum cumulative size in bytes across all binary payloads in one bundle (16 MiB).
pub const MAX_BUNDLE_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

const MAX_TEXT_PAYLOAD_CHARS: usize = 32_768;
const MAX_SAME_SECOND_ATTEMPTS: usize = 10_000;
const PAYLOADS_DIR_NAME: &str = "payloads";

/// Contextual metadata recorded at the top of an error report bundle's Markdown file.
#[derive(Debug, Clone, Default)]
pub struct ReportContext {
    /// Operation slug or raw operation name (normalized to kebab-case).
    pub operation: String,
    /// Runner or add-in host identifier (`"word"`, `"wps_writer"`, `"cli"`, `"desktop"`, etc.).
    pub runner: Option<String>,
    /// Target equation mode (`"omml"` or `"mathtype"`), when applicable.
    pub target_mode: Option<String>,
    /// Font size in points, when applicable.
    pub font_pt: Option<f32>,
}

/// Single error entry appended into a [`ReportBundle`].
#[derive(Debug, Clone)]
pub struct ReportEntry {
    /// Pipeline or host stage where the error occurred.
    pub stage: String,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Optional source document path or filename (automatically reduced to basename).
    pub document_name: Option<String>,
    /// Optional XML part inside a `.docx` package (e.g. `"word/document.xml"`).
    pub part_name: Option<String>,
    /// Optional 1-based equation index within the document or batch.
    pub equation_index: Option<usize>,
    /// Optional HTTP-style status code.
    pub status: Option<u16>,
    /// Optional event origin (`"server"`, `"client"`, `"cli"`, `"desktop"`).
    pub source: Option<String>,
    /// Optional label for `text_payload` (e.g. `"omml"`, `"mathml"`, `"latex"`).
    pub text_payload_label: Option<String>,
    /// Optional inline text payload (written directly inside Markdown).
    pub text_payload: Option<String>,
    /// Optional binary payload `(suggested_filename, raw_bytes)` stored under `payloads/`.
    pub binary_payload: Option<(String, Vec<u8>)>,
}

/// Self-contained error report bundle directory on disk.
pub struct ReportBundle {
    export_root: PathBuf,
    bundle_dir: PathBuf,
    bundle_name: String,
    created_iso: String,
    context: ReportContext,
    entries: Vec<StoredEntry>,
    total_payload_bytes: usize,
    used_payload_names: HashSet<String>,
    extra_secrets: Vec<String>,
    retention_checked: bool,
}

impl ReportBundle {
    /// Create a new unique bundle directory under `export_root` without creating `payloads/`.
    pub fn create(export_root: &Path, context: ReportContext) -> std::io::Result<Self> {
        Self::create_at(export_root, context, SystemTime::now(), Vec::new())
    }

    /// Create a bundle directory using an explicit timestamp and extra redaction secrets.
    pub fn create_at(
        export_root: &Path,
        mut context: ReportContext,
        timestamp: SystemTime,
        extra_secrets: Vec<String>,
    ) -> std::io::Result<Self> {
        crate::config::ensure_private_dir(export_root)?;
        context.operation = sanitize_operation_slug(&context.operation);
        let stamp = format_utc_timestamp(timestamp);
        let base_name = format!("{BUNDLE_PREFIX}{stamp}_{}", context.operation);
        let (bundle_name, bundle_dir) = create_unique_bundle_dir(export_root, &base_name)?;

        Ok(Self {
            export_root: export_root.to_path_buf(),
            bundle_dir,
            bundle_name,
            created_iso: format_utc_iso8601(timestamp),
            context,
            entries: Vec::new(),
            total_payload_bytes: 0,
            used_payload_names: HashSet::new(),
            extra_secrets,
            retention_checked: false,
        })
    }

    /// Return the path to this bundle's directory.
    pub fn bundle_dir(&self) -> &Path {
        &self.bundle_dir
    }

    /// Return the bundle directory / Markdown stem name.
    pub fn bundle_name(&self) -> &str {
        &self.bundle_name
    }

    /// Return the path to `<bundle_name>.md` inside the bundle directory.
    pub fn markdown_path(&self) -> PathBuf {
        self.bundle_dir.join(format!("{}.md", self.bundle_name))
    }

    /// Return the number of error entries written to this bundle so far.
    pub fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Register an additional secret value (such as a bridge token) to scrub from text output.
    pub fn register_secret(&mut self, secret: &str) {
        let trimmed = secret.trim();
        if !trimmed.is_empty() && !self.extra_secrets.iter().any(|item| item == trimmed) {
            self.extra_secrets.push(trimmed.to_owned());
        }
    }

    /// Append a new error entry, write any binary payload atomically, and rewrite `<bundle>.md`.
    pub fn append_entry(&mut self, entry: ReportEntry) -> std::io::Result<()> {
        let mut payload_rel: Option<String> = None;
        let mut payload_bytes_written: Option<usize> = None;
        let mut payload_note: Option<String> = None;

        if let Some((suggested_name, raw_bytes)) = entry.binary_payload {
            let remaining = MAX_BUNDLE_PAYLOAD_BYTES.saturating_sub(self.total_payload_bytes);
            if remaining == 0 {
                payload_note = Some(format!(
                    "payload `{}` omitted: bundle payload limit ({} bytes) reached (original size: {} bytes)",
                    sanitize_payload_filename(&suggested_name),
                    MAX_BUNDLE_PAYLOAD_BYTES,
                    raw_bytes.len()
                ));
            } else {
                let allowed = raw_bytes.len().min(MAX_PAYLOAD_BYTES).min(remaining);
                let payloads_dir = self.bundle_dir.join(PAYLOADS_DIR_NAME);
                crate::config::ensure_private_dir(&payloads_dir)?;
                let saved_name = self.write_unique_payload(
                    &payloads_dir,
                    &suggested_name,
                    &raw_bytes[..allowed],
                )?;
                self.total_payload_bytes += allowed;
                payload_rel = Some(format!("{PAYLOADS_DIR_NAME}/{saved_name}"));
                payload_bytes_written = Some(allowed);
                if allowed < raw_bytes.len() {
                    payload_note = Some(format!(
                        "truncated from {} to {} bytes (per-payload {} MiB / per-bundle {} MiB cap)",
                        raw_bytes.len(),
                        allowed,
                        MAX_PAYLOAD_BYTES / (1024 * 1024),
                        MAX_BUNDLE_PAYLOAD_BYTES / (1024 * 1024),
                    ));
                }
            }
        }

        let secret_refs: Vec<&str> = self.extra_secrets.iter().map(String::as_str).collect();
        let text_payload = entry.text_payload.map(|raw| {
            let redacted = redact_pii_with(&raw, &secret_refs);
            truncate_chars_with_note(&redacted, MAX_TEXT_PAYLOAD_CHARS)
        });

        self.entries.push(StoredEntry {
            stage: redact_pii_with(&entry.stage, &secret_refs),
            message: redact_pii_with(&entry.message, &secret_refs),
            document_name: entry
                .document_name
                .map(|doc| redact_pii_with(&safe_document_name_str(&doc), &secret_refs)),
            part_name: entry
                .part_name
                .map(|part| redact_pii_with(&part, &secret_refs)),
            equation_index: entry.equation_index,
            status: entry.status,
            source: entry.source.map(|src| redact_pii_with(&src, &secret_refs)),
            text_payload_label: entry
                .text_payload_label
                .map(|label| redact_pii_with(&label, &secret_refs)),
            text_payload,
            payload_rel,
            payload_bytes_written,
            payload_note,
        });

        let markdown = self.render_markdown(&secret_refs);
        atomic_write_file(&self.bundle_dir, &self.markdown_path(), markdown.as_bytes())?;

        if !self.retention_checked {
            self.retention_checked = true;
            if let Err(err) = prune_old_bundles(&self.export_root, MAX_RETAINED_BUNDLES) {
                log::warn!(
                    "Failed to prune old error report bundles in {}: {err}",
                    self.export_root.display()
                );
            }
        }

        Ok(())
    }

    fn write_unique_payload(
        &mut self,
        payloads_dir: &Path,
        suggested_name: &str,
        bytes: &[u8],
    ) -> std::io::Result<String> {
        let sanitized = sanitize_payload_filename(suggested_name);
        let (stem, ext) = split_stem_ext(&sanitized);
        let mut suffix = 1usize;

        loop {
            let candidate = format_dedup_filename(stem, ext, suffix);
            let target = payloads_dir.join(&candidate);
            if self.used_payload_names.contains(&candidate) || target.exists() {
                suffix += 1;
                continue;
            }
            match atomic_write_noclobber(payloads_dir, &target, bytes) {
                Ok(()) => {
                    self.used_payload_names.insert(candidate.clone());
                    return Ok(candidate);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    suffix += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn render_markdown(&self, secret_refs: &[&str]) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str("# EqnTide Error Report\n\n");
        out.push_str(&format!("- **Bundle:** `{}`\n", self.bundle_name));
        out.push_str(&format!("- **Timestamp (UTC):** {}\n", self.created_iso));
        out.push_str(&format!("- **EqnTide Version:** {}\n", crate::VERSION));
        out.push_str(&format!(
            "- **Platform:** {} / {}\n",
            std::env::consts::OS,
            std::env::consts::ARCH
        ));
        out.push_str(&format!("- **Operation:** `{}`\n", self.context.operation));
        if let Some(runner) = self.context.runner.as_deref().filter(|val| !val.is_empty()) {
            out.push_str(&format!(
                "- **Runner / Host:** `{}`\n",
                redact_pii_with(runner, secret_refs)
            ));
        }
        if let Some(target) = self
            .context
            .target_mode
            .as_deref()
            .filter(|val| !val.is_empty())
        {
            out.push_str(&format!(
                "- **Target Mode:** `{}`\n",
                redact_pii_with(target, secret_refs)
            ));
        }
        if let Some(font_pt) = self.context.font_pt {
            out.push_str(&format!("- **Font Size:** `{font_pt} pt`\n"));
        }
        out.push_str(&format!("- **Total Errors:** {}\n\n", self.entries.len()));
        out.push_str("## Errors\n");

        for (idx, entry) in self.entries.iter().enumerate() {
            let num = idx + 1;
            let headline = entry
                .message
                .lines()
                .next()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .unwrap_or("Error");
            out.push_str(&format!("\n### {num}. [{}] {headline}\n\n", entry.stage));

            if let Some(doc) = &entry.document_name {
                out.push_str(&format!("- **Document:** `{doc}`\n"));
            }
            if let Some(part) = &entry.part_name {
                out.push_str(&format!("- **Part:** `{part}`\n"));
            }
            if let Some(eq_idx) = entry.equation_index {
                out.push_str(&format!("- **Equation Index:** {eq_idx}\n"));
            }
            if let Some(status) = entry.status {
                out.push_str(&format!("- **Status:** {status}\n"));
            }
            if let Some(src) = &entry.source {
                out.push_str(&format!("- **Source:** `{src}`\n"));
            }
            out.push_str(&format!("- **Message:** {}\n", entry.message));
            if let Some(rel) = &entry.payload_rel {
                let size_label = entry
                    .payload_bytes_written
                    .map(|bytes| format!(" ({bytes} bytes)"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- **Payload File:** [`{rel}`]({rel}){size_label}\n"
                ));
            }
            if let Some(note) = &entry.payload_note {
                out.push_str(&format!("- **Payload Note:** {note}\n"));
            }
            if let Some(text) = &entry.text_payload {
                let label = entry.text_payload_label.as_deref().unwrap_or("text");
                let lang = fence_language_for_label(label);
                let fence = safe_code_fence(text);
                out.push_str(&format!(
                    "\n**Payload (`{label}`):**\n\n{fence}{lang}\n{text}\n{fence}\n"
                ));
            }
        }

        out
    }
}

/// Normalize an operation label into a canonical kebab-case bundle slug.
pub fn sanitize_operation_slug(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    match trimmed.as_str() {
        "toggle_tex" | "toggle-tex" | "toggletex" => return "toggle-tex".to_owned(),
        "insert" => return "insert".to_owned(),
        "edit" => return "edit".to_owned(),
        "convert-omml" | "omml" => return "convert-omml".to_owned(),
        "convert-mathtype" | "mathtype" => return "convert-mathtype".to_owned(),
        _ => {}
    }

    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch);
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace()) && !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "error".to_owned()
    } else {
        slug
    }
}

/// Sanitize a suggested binary payload filename, stripping path separators and unsafe characters.
pub fn sanitize_payload_filename(raw: &str) -> String {
    let base = raw
        .split(['/', '\\'])
        .rfind(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
        .unwrap_or("");
    let mut cleaned = String::with_capacity(base.len());
    for ch in base.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
            cleaned.push(ch);
        } else {
            cleaned.push('_');
        }
    }
    let trimmed = cleaned.trim_start_matches('.');
    if trimmed.is_empty() {
        "payload.bin".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Prune oldest EqnTide-owned `eqntide-error_*` directories beyond `max_bundles`.
///
/// Only immediate child directories whose names start with `eqntide-error_` and
/// contain `<dir_name>.md` are eligible for pruning; unrelated files and folders
/// are never modified or deleted.
pub fn prune_old_bundles(export_root: &Path, max_bundles: usize) -> std::io::Result<usize> {
    let entries = match std::fs::read_dir(export_root) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err),
    };

    let mut owned_bundles: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(BUNDLE_PREFIX) {
            continue;
        }
        let path = entry.path();
        if !path.join(format!("{name}.md")).is_file() {
            continue;
        }
        owned_bundles.push((name, path));
    }

    if owned_bundles.len() <= max_bundles {
        return Ok(0);
    }

    owned_bundles.sort_by(|left, right| compare_bundle_names(&left.0, &right.0));
    let prune_count = owned_bundles.len() - max_bundles;
    let mut removed = 0usize;
    for (_, old_path) in owned_bundles.into_iter().take(prune_count) {
        if std::fs::remove_dir_all(&old_path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// Format a [`SystemTime`] in UTC as `YYYYMMDD_HHMMSS`.
pub fn format_utc_timestamp(time: SystemTime) -> String {
    let (year, month, day, hour, minute, second) = utc_components(time);
    format!("{year:04}{month:02}{day:02}_{hour:02}{minute:02}{second:02}")
}

/// Format a [`SystemTime`] in UTC as ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_utc_iso8601(time: SystemTime) -> String {
    let (year, month, day, hour, minute, second) = utc_components(time);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

struct StoredEntry {
    stage: String,
    message: String,
    document_name: Option<String>,
    part_name: Option<String>,
    equation_index: Option<usize>,
    status: Option<u16>,
    source: Option<String>,
    text_payload_label: Option<String>,
    text_payload: Option<String>,
    payload_rel: Option<String>,
    payload_bytes_written: Option<usize>,
    payload_note: Option<String>,
}

fn create_unique_bundle_dir(
    export_root: &Path,
    base_name: &str,
) -> std::io::Result<(String, PathBuf)> {
    for suffix in 1..=MAX_SAME_SECOND_ATTEMPTS {
        let name = if suffix == 1 {
            base_name.to_owned()
        } else {
            format!("{base_name}_{suffix}")
        };
        let path = export_root.join(&name);
        match std::fs::create_dir(&path) {
            Ok(()) => {
                crate::config::ensure_private_dir(&path)?;
                return Ok((name, path));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted same-second bundle directory disambiguation attempts",
    ))
}

fn atomic_write_file(parent_dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(parent_dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|err| err.error)?;
    Ok(())
}

fn atomic_write_noclobber(parent_dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(parent_dir)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(target).map_err(|err| err.error)?;
    Ok(())
}

fn split_stem_ext(filename: &str) -> (&str, &str) {
    match filename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => (stem, ext),
        _ => (filename, ""),
    }
}

fn format_dedup_filename(stem: &str, ext: &str, suffix: usize) -> String {
    if suffix <= 1 {
        if ext.is_empty() {
            stem.to_owned()
        } else {
            format!("{stem}.{ext}")
        }
    } else if ext.is_empty() {
        format!("{stem}_{suffix}")
    } else {
        format!("{stem}_{suffix}.{ext}")
    }
}

fn compare_bundle_names(left: &str, right: &str) -> std::cmp::Ordering {
    let (left_ts, left_rest, left_num) = parse_bundle_sort_key(left);
    let (right_ts, right_rest, right_num) = parse_bundle_sort_key(right);
    left_ts
        .cmp(right_ts)
        .then_with(|| left_rest.cmp(right_rest))
        .then_with(|| left_num.cmp(&right_num))
        .then_with(|| left.cmp(right))
}

fn parse_bundle_sort_key(name: &str) -> (&str, &str, usize) {
    let rest = name.strip_prefix(BUNDLE_PREFIX).unwrap_or(name);
    let (timestamp, after_ts) = if rest.len() >= 15 && rest.is_char_boundary(15) {
        (&rest[..15], &rest[15..])
    } else {
        (rest, "")
    };
    if let Some((op_part, suffix_str)) = after_ts.rsplit_once('_') {
        if let Ok(num) = suffix_str.parse::<usize>() {
            return (timestamp, op_part, num);
        }
    }
    (timestamp, after_ts, 1)
}

fn truncate_chars_with_note(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}\n... [truncated]")
    } else {
        prefix
    }
}

fn fence_language_for_label(label: &str) -> &'static str {
    let lower = label.to_ascii_lowercase();
    if lower.contains("xml")
        || lower.contains("omml")
        || lower.contains("mathml")
        || lower.contains("opc")
    {
        "xml"
    } else if lower.contains("latex") || lower.contains("tex") {
        "latex"
    } else if lower.contains("json") {
        "json"
    } else {
        "text"
    }
}

fn safe_code_fence(content: &str) -> String {
    let mut max_run = 2usize;
    let mut current_run = 0usize;
    for ch in content.chars() {
        if ch == '`' {
            current_run += 1;
            if current_run > max_run {
                max_run = current_run;
            }
        } else {
            current_run = 0;
        }
    }
    "`".repeat(max_run + 1)
}

fn utc_components(time: SystemTime) -> (i64, u64, u64, u64, u64, u64) {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let day_secs = secs % 86_400;
    let hour = day_secs / 3_600;
    let minute = (day_secs % 3_600) / 60;
    let second = day_secs % 60;

    // Civil-from-days algorithm (Howard Hinnant) in UTC.
    let shifted_days = days + 719_468;
    let era = shifted_days.div_euclid(146_097);
    let doe = shifted_days.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let base_year = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month_prime = (5 * doy + 2) / 153;
    let day = doy - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = base_year + i64::from(month <= 2);
    (year, month, day, hour, minute, second)
}
