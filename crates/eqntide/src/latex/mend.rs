//! Preview-only LaTeX auto-mending and compiler-verified normalization for AI/OCR inputs.
//!
//! - [`mend_latex_for_preview`] balances incomplete delimiters, groups, environments, and
//!   trailing commands on a temporary copy so live previews remain responsive while typing.
//! - [`normalize_and_verify_latex`] cleans Markdown fences, outer math delimiters, and
//!   multi-line display environments from AI/OCR outputs, then verifies them through EqnTide's
//!   strict LaTeX parser and OMML/MathType/NidoOffice checkers.

use std::borrow::Cow;

use crate::docx::{mathml_to_alt_text, nidooffice_mathtype_reason};
use crate::omml::encode::mathml_to_omml_xml;
use crate::MathNode;

use super::parse_latex_to_mathml;

/// Open delimiter or structure tracked while mending an incomplete LaTeX snippet.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingClose {
    Brace,
    LeftDelimiter,
    Environment(String),
}

impl PendingClose {
    fn closing_tokens(&self) -> String {
        match self {
            Self::Brace => "}".to_owned(),
            Self::LeftDelimiter => r"\right.".to_owned(),
            Self::Environment(name) => format!(r"\end{{{name}}}"),
        }
    }
}

/// Produce a preview-safe LaTeX copy with unclosed groups, `\left` fences, environments,
/// and dangling trailing commands repaired. Never modifies the caller's source buffer.
pub fn mend_latex_for_preview(input: &str) -> Cow<'_, str> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed(input);
    }

    // Strip incomplete outer math delimiters only on the preview copy.
    let body = strip_preview_delimiters(trimmed);
    let mut out = String::with_capacity(body.len() + 24);
    let mut stack: Vec<PendingClose> = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let ch = body[i..].chars().next().unwrap();
        match ch {
            '{' => {
                stack.push(PendingClose::Brace);
                out.push('{');
                i += 1;
            }
            '}' => {
                if matches!(stack.last(), Some(PendingClose::Brace)) {
                    stack.pop();
                    out.push('}');
                }
                i += 1;
            }
            '\\' => {
                let start = i;
                i += 1;
                if i >= bytes.len() {
                    // Bare trailing backslash — omit on preview copy.
                    break;
                }
                let next = body[i..].chars().next().unwrap();
                if !next.is_ascii_alphabetic() {
                    // Escaped symbol such as `\{`, `\}`, `\\`, `\,`.
                    i += next.len_utf8();
                    out.push_str(&body[start..i]);
                    continue;
                }
                let word_start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let cmd = &body[word_start..i];
                match cmd {
                    "left" => {
                        out.push_str(r"\left");
                        let ws_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        if i >= bytes.len() {
                            out.push('.');
                        } else {
                            out.push_str(&body[ws_start..i]);
                        }
                        stack.push(PendingClose::LeftDelimiter);
                    }
                    "right" => {
                        if let Some(pos) = stack
                            .iter()
                            .rposition(|item| matches!(item, PendingClose::LeftDelimiter))
                        {
                            // Close any inner unclosed braces before `\right`.
                            while stack.len() > pos + 1 {
                                if let Some(top) = stack.pop() {
                                    out.push_str(&top.closing_tokens());
                                }
                            }
                            stack.pop();
                            out.push_str(r"\right");
                            let ws_start = i;
                            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                                i += 1;
                            }
                            if i >= bytes.len() {
                                out.push('.');
                            } else {
                                out.push_str(&body[ws_start..i]);
                            }
                        } else {
                            // Stray `\right` delimiter without `\left`: drop token & its delimiter.
                            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                                i += 1;
                            }
                            if i < bytes.len() {
                                if bytes[i] == b'\\' {
                                    i += 1;
                                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                                        i += 1;
                                    }
                                } else {
                                    let d = body[i..].chars().next().unwrap();
                                    i += d.len_utf8();
                                }
                            }
                        }
                    }
                    "begin" => {
                        out.push_str(r"\begin");
                        let ws_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        out.push_str(&body[ws_start..i]);
                        if let Some((env_name, end_idx)) = read_complete_brace_arg(body, i) {
                            out.push_str(&body[i..end_idx]);
                            i = end_idx;
                            if !env_name.is_empty() {
                                stack.push(PendingClose::Environment(env_name.to_owned()));
                            }
                        } else {
                            // Incomplete `\begin{...` at tail: trim back to before `\begin`.
                            let cut = out.len().saturating_sub(r"\begin".len() + (i - ws_start));
                            out.truncate(cut);
                            break;
                        }
                    }
                    "end" => {
                        let ws_start = i;
                        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                            i += 1;
                        }
                        if let Some((env_name, end_idx)) = read_complete_brace_arg(body, i) {
                            if let Some(pos) = stack.iter().rposition(|item| {
                                matches!(item, PendingClose::Environment(n) if n == env_name)
                            }) {
                                while stack.len() > pos + 1 {
                                    if let Some(top) = stack.pop() {
                                        out.push_str(&top.closing_tokens());
                                    }
                                }
                                stack.pop();
                                out.push_str(r"\end");
                                out.push_str(&body[ws_start..end_idx]);
                            }
                            i = end_idx;
                        } else {
                            // Incomplete `\end{...` at tail — let the stack close it cleanly.
                            break;
                        }
                    }
                    _ => {
                        out.push_str(&body[start..i]);
                    }
                }
            }
            _ => {
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    // Repair dangling trailing `^` or `_` before closing open groups.
    let trimmed_end = out.trim_end();
    if trimmed_end.ends_with('^') || trimmed_end.ends_with('_') {
        out.push_str("{}");
    }

    // Close unclosed groups, `\left`, and environments in LIFO order.
    while let Some(item) = stack.pop() {
        out.push_str(&item.closing_tokens());
    }

    // Repair incomplete binary/unary commands at the tail (e.g. `\frac{a}`, `\frac`, `\sqrt`).
    repair_incomplete_tail_commands(&mut out);

    if out == input {
        Cow::Borrowed(input)
    } else {
        Cow::Owned(out)
    }
}

/// Parse a LaTeX snippet for live preview: tries strict parsing first, then falls back to
/// preview auto-mending (and stripping an unfinished trailing `\prefix` token if needed).
pub fn parse_latex_for_preview(input: &str) -> crate::error::Result<MathNode> {
    if let Ok(strict) = parse_latex_to_mathml(input) {
        return Ok(strict);
    }
    let mended = mend_latex_for_preview(input);
    if let Ok(node) = parse_latex_to_mathml(&mended) {
        return Ok(node);
    }
    if let Some(stripped) = strip_trailing_partial_command(input) {
        let mended_stripped = mend_latex_for_preview(stripped);
        if let Ok(node) = parse_latex_to_mathml(&mended_stripped) {
            return Ok(node);
        }
    }
    parse_latex_to_mathml(&mended)
}

/// Compiler-verified result produced by [`normalize_and_verify_latex`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct VerifiedLatex {
    /// Cleaned input LaTeX after stripping fences/delimiters and normalizing environments.
    pub cleaned_input: String,
    /// Canonical LaTeX re-serialized from the verified `MathNode` AST.
    pub latex: String,
    /// Verified MathML XML representation.
    pub mathml: String,
    /// Native Word OMML (`<m:oMath>`) when supported by OMML.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub omml: Option<String>,
    /// Natural spoken alt-text description for accessibility and screen readers.
    pub alt_text: String,
    /// Whether this formula is supported by native Word/NidoOffice OMML.
    pub omml_supported: bool,
    /// Whether this formula is supported by Modern MathType OLE.
    pub mathtype_supported: bool,
    /// Recommended NidoOffice representation (`"omml"` or `"mathtype"`).
    pub nidooffice_recommended: String,
    /// Reason when `"mathtype"` is recommended over native OMML for NidoOffice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nidooffice_reason: Option<String>,
}

/// Clean AI/OCR-produced LaTeX (fences, delimiters, `\tag`, display environments) and verify it
/// through EqnTide's strict parser and OMML/MathType/NidoOffice compatibility checks.
pub fn normalize_and_verify_latex(raw: &str) -> std::result::Result<VerifiedLatex, String> {
    let cleaned = clean_ai_latex(raw);
    if cleaned.is_empty() {
        return Err("empty LaTeX expression after normalization".into());
    }
    let math = parse_latex_to_mathml(&cleaned).map_err(|err| err.to_string())?;
    let omml_unsupported = crate::omml::check_omml_unsupported(&math);
    let mathtype_unsupported = crate::mtef::check_mathtype_unsupported(&math);
    let omml = if omml_unsupported.is_none() {
        mathml_to_omml_xml(&math).ok()
    } else {
        None
    };
    let nido_reason = nidooffice_mathtype_reason(&math);
    Ok(VerifiedLatex {
        cleaned_input: cleaned,
        latex: math.to_latex(),
        mathml: math.to_xml(),
        omml,
        alt_text: mathml_to_alt_text(&math),
        omml_supported: omml_unsupported.is_none(),
        mathtype_supported: mathtype_unsupported.is_none(),
        nidooffice_recommended: if nido_reason.is_some() {
            "mathtype".to_owned()
        } else {
            "omml".to_owned()
        },
        nidooffice_reason: nido_reason.map(str::to_owned),
    })
}

/// Strip Markdown code fences, outer math delimiters, equation tags, and normalize display environments.
pub fn clean_ai_latex(raw: &str) -> String {
    let mut text = raw.trim().to_owned();

    // Unwrap ```latex ... ``` or ```tex ... ``` fences if present.
    if text.starts_with("```") {
        if let Some(first_nl) = text.find('\n') {
            text = text[first_nl + 1..].to_owned();
        }
        if let Some(stripped) = text.trim_end().strip_suffix("```") {
            text = stripped.trim().to_owned();
        }
    }

    // Strip matching outer delimiters repeatedly (e.g. `$$ ... $$`, `$ ... $`, `\[ ... \]`, `\( ... \)`).
    loop {
        let trimmed = text.trim();
        let next = if trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() >= 4 {
            Some(&trimmed[2..trimmed.len() - 2])
        } else if trimmed.starts_with('$') && trimmed.ends_with('$') && trimmed.len() >= 2 {
            Some(&trimmed[1..trimmed.len() - 1])
        } else if (trimmed.starts_with(r"\[") && trimmed.ends_with(r"\]")
            || trimmed.starts_with(r"\(") && trimmed.ends_with(r"\)"))
            && trimmed.len() >= 4
        {
            Some(&trimmed[2..trimmed.len() - 2])
        } else {
            None
        };
        if let Some(inner) = next {
            text = inner.trim().to_owned();
        } else {
            break;
        }
    }

    // Unwrap outer `\begin{equation*}...\end{equation*}` / `displaymath` / `math`.
    for env in ["equation*", "equation", "displaymath", "math"] {
        let open = format!(r"\begin{{{env}}}");
        let close = format!(r"\end{{{env}}}");
        if let Some(rest) = text.strip_prefix(&open) {
            if let Some(inner) = rest.strip_suffix(&close) {
                text = inner.trim().to_owned();
            }
        }
    }

    // Map multi-line alignment environments into `aligned`/`gathered` understood by the inline parser.
    for (from, to) in [
        (r"\begin{align*}", r"\begin{aligned}"),
        (r"\end{align*}", r"\end{aligned}"),
        (r"\begin{align}", r"\begin{aligned}"),
        (r"\end{align}", r"\end{aligned}"),
        (r"\begin{eqnarray*}", r"\begin{aligned}"),
        (r"\end{eqnarray*}", r"\end{aligned}"),
        (r"\begin{eqnarray}", r"\begin{aligned}"),
        (r"\end{eqnarray}", r"\end{aligned}"),
        (r"\begin{split}", r"\begin{aligned}"),
        (r"\end{split}", r"\end{aligned}"),
        (r"\begin{gather*}", r"\begin{gathered}"),
        (r"\end{gather*}", r"\end{gathered}"),
        (r"\begin{gather}", r"\begin{gathered}"),
        (r"\end{gather}", r"\end{gathered}"),
        (r"\begin{multline*}", r"\begin{gathered}"),
        (r"\end{multline*}", r"\end{gathered}"),
        (r"\begin{multline}", r"\begin{gathered}"),
        (r"\end{multline}", r"\end{gathered}"),
    ] {
        if text.contains(from) {
            text = text.replace(from, to);
        }
    }

    // Strip `\tag{...}`, `\tag*{...}`, `\label{...}`, and `\nonumber` / `\notag`.
    text = strip_command_with_braced_arg(&text, r"\tag*");
    text = strip_command_with_braced_arg(&text, r"\tag");
    text = strip_command_with_braced_arg(&text, r"\label");
    text = text.replace(r"\nonumber", "").replace(r"\notag", "");

    text.trim().to_owned()
}

fn strip_command_with_braced_arg(input: &str, cmd: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find(cmd) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + cmd.len()..];
        let trimmed_after = after.trim_start();
        if let Some((_, end_offset)) = read_complete_brace_arg(trimmed_after, 0) {
            rest = &trimmed_after[end_offset..];
        } else {
            // Command without braced arg — keep untouched and advance past cmd.
            out.push_str(cmd);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn strip_preview_delimiters(trimmed: &str) -> &str {
    if let Some(inner) = trimmed.strip_prefix("$$") {
        return inner.strip_suffix("$$").unwrap_or(inner).trim();
    }
    if let Some(inner) = trimmed.strip_prefix('$') {
        return inner.strip_suffix('$').unwrap_or(inner).trim();
    }
    if let Some(inner) = trimmed.strip_prefix(r"\[") {
        return inner.strip_suffix(r"\]").unwrap_or(inner).trim();
    }
    if let Some(inner) = trimmed.strip_prefix(r"\(") {
        return inner.strip_suffix(r"\)").unwrap_or(inner).trim();
    }
    trimmed
}

fn read_complete_brace_arg(s: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
                if depth == 0 {
                    return Some((&s[start + 1..i - 1], i));
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn strip_trailing_partial_command(input: &str) -> Option<&str> {
    let trimmed = input.trim_end();
    let bytes = trimmed.as_bytes();
    let mut i = bytes.len();
    while i > 0 && bytes[i - 1].is_ascii_alphabetic() {
        i -= 1;
    }
    if i > 0 && bytes[i - 1] == b'\\' {
        // Make sure the backslash itself is not escaped (`\\`).
        let mut bs = 0usize;
        let mut j = i - 1;
        while j > 0 && bytes[j - 1] == b'\\' {
            bs += 1;
            j -= 1;
        }
        if bs.is_multiple_of(2) {
            return Some(&trimmed[..i - 1]);
        }
    }
    None
}

fn repair_incomplete_tail_commands(out: &mut String) {
    // Handle binary commands missing their 1st or 2nd braced argument at the end.
    const BINARY_CMDS: &[&str] = &[
        "frac", "dfrac", "tfrac", "binom", "dbinom", "tbinom", "overset", "underset",
    ];
    const UNARY_CMDS: &[&str] = &[
        "sqrt",
        "overline",
        "underline",
        "hat",
        "widehat",
        "tilde",
        "widetilde",
        "vec",
        "bar",
        "dot",
        "ddot",
        "boxed",
        "cancel",
        "xrightarrow",
        "xleftarrow",
        "text",
        "mathrm",
        "mathbf",
        "mathit",
        "mathbb",
        "mathcal",
        "mathfrak",
        "mathscr",
    ];

    // Inspect the last command occurrence if it is missing required argument(s) at the end.
    let bytes = out.as_bytes();
    let mut last_cmd: Option<(usize, usize)> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 1;
            if i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                last_cmd = Some((start, i));
                continue;
            }
        }
        i += 1;
    }

    let Some((cmd_start, cmd_end)) = last_cmd else {
        return;
    };
    let cmd = out[cmd_start..cmd_end].to_owned();
    let tail = out[cmd_end..].trim_start();

    if BINARY_CMDS.contains(&cmd.as_str()) {
        if tail.is_empty() {
            out.push_str("{}{}");
        } else if let Some((_, first_end)) = read_complete_brace_arg(tail, 0) {
            if tail[first_end..].trim().is_empty() {
                out.push_str("{}");
            }
        }
    } else if UNARY_CMDS.contains(&cmd.as_str()) {
        if tail.is_empty() {
            out.push_str("{}");
        } else if cmd == "sqrt" && tail.starts_with('[') {
            if let Some(close_bracket) = tail.find(']') {
                if tail[close_bracket + 1..].trim().is_empty() {
                    out.push_str("{}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mends_half_typed_fractions_roots_fences_and_environments() {
        for raw in [
            r"\frac{a+b",
            r"\frac{a+b}",
            r"\frac",
            r"\sqrt{x^2 + ",
            r"\sqrt[3]",
            r"\left( x + 1",
            r"\begin{pmatrix} 1 & 2 \\ 3 & 4",
            r"x^",
            r"a_i + \fra",
        ] {
            let parsed = parse_latex_for_preview(raw);
            assert!(
                parsed.is_ok(),
                "expected preview parse to succeed for {raw:?}, mended={:?}, err={:?}",
                mend_latex_for_preview(raw),
                parsed.err()
            );
        }
    }

    #[test]
    fn normalizes_and_verifies_ai_ocr_latex_outputs() {
        let raw = "```latex\n\\begin{align*}\nE &= mc^2 \\tag{1} \\\\\nF &= ma \\nonumber\n\\end{align*}\n```";
        let verified = normalize_and_verify_latex(raw).unwrap();
        assert!(!verified.cleaned_input.contains("```"));
        assert!(!verified.cleaned_input.contains(r"\tag"));
        assert!(verified.omml_supported);
        assert!(verified.omml.as_deref().unwrap().contains("<m:oMath"));
        assert!(!verified.alt_text.is_empty());

        let complex = normalize_and_verify_latex(r"$$A \xrightarrow{f} B$$").unwrap();
        assert_eq!(complex.nidooffice_recommended, "mathtype");
        assert!(complex.nidooffice_reason.is_some());
    }
}
