//! Privacy redaction helpers for exported error report Markdown and text payloads.

use std::path::Path;

const HOME_PLACEHOLDER: &str = "<HOME>";
const REDACTED_PLACEHOLDER: &str = "<REDACTED>";

/// Extract only the file basename from `path`, stripping all directory components.
pub fn safe_document_name(path: &Path) -> String {
    safe_document_name_str(&path.to_string_lossy())
}

/// Extract only the file basename from a raw path string (handling both `/` and `\` separators).
pub fn safe_document_name_str(raw: &str) -> String {
    let candidate = raw
        .split(['/', '\\'])
        .rfind(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
        .unwrap_or("");
    let cleaned: String = candidate
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "document".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Scrub home-directory prefixes, user path segments, and auth header tokens from `text`.
pub fn redact_pii(text: &str) -> String {
    redact_pii_with(text, &[])
}

/// Scrub PII and any explicit `extra_secrets` (such as active bridge tokens) from `text`.
pub fn redact_pii_with(text: &str, extra_secrets: &[&str]) -> String {
    if text.is_empty() {
        return String::new();
    }

    let mut output = text.to_owned();

    // 1. Scrub explicit secret values first.
    for secret in extra_secrets {
        let trimmed = secret.trim();
        if !trimmed.is_empty() {
            output = output.replace(trimmed, REDACTED_PLACEHOLDER);
        }
    }

    // 2. Scrub known environment home-directory prefixes (both `/` and `\` forms).
    for prefix in collect_home_prefixes() {
        if !prefix.is_empty() {
            output = replace_case_aware(&output, &prefix, HOME_PLACEHOLDER);
            let fwd = prefix.replace('\\', "/");
            if fwd != prefix {
                output = replace_case_aware(&output, &fwd, HOME_PLACEHOLDER);
            }
            let back = prefix.replace('/', "\\");
            if back != prefix {
                output = replace_case_aware(&output, &back, HOME_PLACEHOLDER);
            }
        }
    }

    // 3. Scrub generic OS home-directory patterns (`/home/<user>`, `/Users/<user>`, `C:\Users\<user>`).
    output = scrub_unix_user_homes(&output, "/home/");
    output = scrub_unix_user_homes(&output, "/Users/");
    output = scrub_windows_user_homes(&output);

    // 4. Scrub auth header values if any leaked into an error message.
    output = scrub_header_token(&output, "x-eqntide-token");
    output = scrub_header_token(&output, "authorization");

    output
}

fn collect_home_prefixes() -> Vec<String> {
    let mut prefixes = Vec::new();
    for var in ["HOME", "USERPROFILE"] {
        if let Some(val) = std::env::var_os(var) {
            let trimmed = val
                .to_string_lossy()
                .trim_end_matches(['/', '\\'])
                .to_owned();
            if trimmed.len() >= 2 && !prefixes.contains(&trimmed) {
                prefixes.push(trimmed);
            }
        }
    }
    if let Some(base) = directories::BaseDirs::new() {
        let home = base
            .home_dir()
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_owned();
        if home.len() >= 2 && !prefixes.contains(&home) {
            prefixes.push(home);
        }
    }
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
    prefixes
}

fn replace_case_aware(text: &str, needle: &str, replacement: &str) -> String {
    if cfg!(windows) {
        replace_ascii_case_insensitive(text, needle, replacement)
    } else {
        text.replace(needle, replacement)
    }
}

fn replace_ascii_case_insensitive(text: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !text.is_ascii() && !needle.is_ascii() {
        return text.replace(needle, replacement);
    }
    let lower_text = text.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    if lower_text.len() != text.len() {
        return text.replace(needle, replacement);
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower_text[cursor..].find(&lower_needle) {
        let start = cursor + rel;
        out.push_str(&text[cursor..start]);
        out.push_str(replacement);
        cursor = start + needle.len();
    }
    out.push_str(&text[cursor..]);
    out
}

fn scrub_unix_user_homes(text: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(prefix) {
        out.push_str(&rest[..idx]);
        let after_prefix = &rest[idx + prefix.len()..];
        let seg_len = after_prefix
            .find(|ch: char| {
                ch == '/'
                    || ch == '\\'
                    || ch.is_whitespace()
                    || matches!(ch, '"' | '\'' | ')' | ']' | '}' | '>' | ',' | ';')
            })
            .unwrap_or(after_prefix.len());
        if seg_len == 0 {
            out.push_str(prefix);
            rest = after_prefix;
        } else {
            out.push_str(HOME_PLACEHOLDER);
            rest = &after_prefix[seg_len..];
        }
    }
    out.push_str(rest);
    out
}

fn match_windows_users_prefix(bytes: &[u8], start: usize) -> Option<usize> {
    if start + 2 >= bytes.len() || !bytes[start].is_ascii_alphabetic() || bytes[start + 1] != b':' {
        return None;
    }
    let sep1_len = match_path_sep(bytes, start + 2)?;
    let users_pos = start + 2 + sep1_len;
    if users_pos + 5 >= bytes.len()
        || !bytes[users_pos..users_pos + 5].eq_ignore_ascii_case(b"users")
    {
        return None;
    }
    let sep2_len = match_path_sep(bytes, users_pos + 5)?;
    Some(users_pos + 5 + sep2_len - start)
}

fn match_path_sep(bytes: &[u8], pos: usize) -> Option<usize> {
    match bytes.get(pos).copied() {
        Some(b'/') => Some(1),
        Some(b'\\') if bytes.get(pos + 1).copied() == Some(b'\\') => Some(2),
        Some(b'\\') => Some(1),
        _ => None,
    }
}

fn scrub_windows_user_homes(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut idx = 0usize;
    while idx < bytes.len() {
        if text.is_char_boundary(idx) {
            if let Some(prefix_len) = match_windows_users_prefix(bytes, idx) {
                let after_users = &text[idx + prefix_len..];
                let seg_len = after_users
                    .find(|ch: char| {
                        ch == '/'
                            || ch == '\\'
                            || ch.is_whitespace()
                            || matches!(ch, '"' | '\'' | ')' | ']' | '}' | '>' | ',' | ';')
                    })
                    .unwrap_or(after_users.len());
                if seg_len > 0 {
                    out.push_str(HOME_PLACEHOLDER);
                    idx += prefix_len + seg_len;
                    continue;
                }
            }
        }
        let ch = text[idx..].chars().next().unwrap_or('\0');
        out.push(ch);
        idx += ch.len_utf8();
    }
    out
}

fn scrub_header_token(text: &str, header_lower: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.len() != text.len() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(rel) = lower[cursor..].find(header_lower) {
        let start = cursor + rel;
        let after_name = start + header_lower.len();
        out.push_str(&text[cursor..after_name]);
        let remainder = &text[after_name..];
        let after_key_quote = remainder
            .strip_prefix('"')
            .or_else(|| remainder.strip_prefix('\''))
            .unwrap_or(remainder);
        let after_key_ws = after_key_quote.trim_start_matches([' ', '\t']);
        if !after_key_ws.starts_with([':', '=']) {
            cursor = after_name;
            continue;
        }
        let after_sep = &after_key_ws[1..];
        let after_sep_ws = after_sep.trim_start_matches([' ', '\t']);
        let trimmed_start = after_sep_ws
            .strip_prefix('"')
            .or_else(|| after_sep_ws.strip_prefix('\''))
            .unwrap_or(after_sep_ws);
        let sep_len = remainder.len() - trimmed_start.len();
        out.push_str(&remainder[..sep_len]);
        let mut val_len = trimmed_start
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
            .unwrap_or(trimmed_start.len());
        let first_word = &trimmed_start[..val_len];
        if (first_word.eq_ignore_ascii_case("bearer") || first_word.eq_ignore_ascii_case("basic"))
            && trimmed_start.len() > val_len
        {
            let after_scheme = &trimmed_start[val_len..];
            let scheme_ws = after_scheme.len() - after_scheme.trim_start_matches([' ', '\t']).len();
            if scheme_ws > 0 {
                let token_part = &after_scheme[scheme_ws..];
                let token_len = token_part
                    .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
                    .unwrap_or(token_part.len());
                if token_len > 0 {
                    val_len += scheme_ws + token_len;
                }
            }
        }
        if val_len > 0 {
            out.push_str(REDACTED_PLACEHOLDER);
            cursor = after_name + sep_len + val_len;
        } else {
            cursor = after_name + sep_len;
        }
    }
    out.push_str(&text[cursor..]);
    out
}
