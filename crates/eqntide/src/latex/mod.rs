//! Reusable equation parsing and UTF-16 text scanning.
//!
//! source -> extensions -> standard parser -> normalized MathNode
//! text -> scan -> bounded UTF-16 spans

mod contracts;
mod extensions;
mod mend;
mod scan;

use crate::MathNode;

pub use contracts::{AnalyzeLatexRequest, AnalyzeLatexResponse, LatexMatch};
pub use mend::{
    clean_ai_latex, mend_latex_for_preview, normalize_and_verify_latex, parse_latex_for_preview,
    VerifiedLatex,
};
pub use scan::{analyze_latex, is_bare_latex, scan_delimited_latex, DEFAULT_MAX_MATCH_LEN};

/// Parse a LaTeX math string into a [`MathNode`] via `latex_extensions` and `latex2mathml`.
pub fn parse_latex_to_mathml(latex_str: &str) -> crate::error::Result<MathNode> {
    let mut clean = latex_str.trim();
    if clean.starts_with("$$") && clean.ends_with("$$") && clean.len() >= 4 {
        clean = clean[2..clean.len() - 2].trim();
    } else if clean.starts_with('$') && clean.ends_with('$') && clean.len() >= 2 {
        clean = clean[1..clean.len() - 1].trim();
    } else if (clean.starts_with(r"\[") && clean.ends_with(r"\]")
        || clean.starts_with(r"\(") && clean.ends_with(r"\)"))
        && clean.len() >= 4
    {
        clean = clean[2..clean.len() - 2].trim();
    }
    let mut math = extensions::parse(clean)?;
    normalize_latex_integrals(&mut math);
    Ok(math)
}

/// Normalize environments and run `latex2mathml` with XML fixups for `latex_extensions`.
fn parse_standard(clean: &str) -> crate::error::Result<MathNode> {
    // Imported LaTeX environments have equivalent native table representations.
    let normalized = latex_aliases(clean)
        .replace(r"\begin{gathered}", r"\begin{matrix}")
        .replace(r"\end{gathered}", r"\end{matrix}");
    let mml = latex2mathml::latex_to_mathml(&normalized, latex2mathml::DisplayStyle::Inline)
        .map_err(|err| crate::error::Error::Xml(format!("LaTeX parsing error: {err}")))?;
    // latex2mathml 0.2 emits Undefined AST nodes as apparent mtext successes;
    // treat these as parse failures instead of exporting diagnostic text to Office.
    if mml.contains("<mtext>[PARSE ERROR:") {
        return Err(crate::Error::Xml(
            "unsupported or invalid LaTeX command".into(),
        ));
    }
    // latex2mathml 0.2.3 writes raw `<` operators without XML escaping and `</mro>` for sized parens.
    MathNode::parse(
        &mml.replace("&lang;", "⟨")
            .replace("&rang;", "⟩")
            .replace("><</", ">&lt;</")
            .replace("<mo><&#x0338;</mo>", "<mo>&lt;&#x0338;</mo>")
            .replace("</mro>", "</mo>")
            .replace("columnalign=left", "columnalign=\"left\"")
            .replace("columnalign=right", "columnalign=\"right\""),
    )
}

// Normalize complete control words rather than replacing prefixes (`\le` must
// not corrupt `\left` or `\leq`). Preserves escaped punctuation and row separators.
fn latex_aliases(input: &str) -> String {
    let mut chars = input.chars().peekable();
    let mut output = String::with_capacity(input.len());
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            output.push(ch);
            continue;
        }
        output.push(ch);
        if chars.peek().is_some_and(char::is_ascii_alphabetic) {
            let mut command = String::new();
            while let Some(&letter) = chars.peek().filter(|letter| letter.is_ascii_alphabetic()) {
                chars.next();
                command.push(letter);
            }
            output.push_str(match command.as_str() {
                "le" => "leq",
                "ge" => "geq",
                "ne" => "neq",
                "to" => "rightarrow",
                "gets" => "leftarrow",
                "implies" => "Rightarrow",
                "iff" => "Leftrightarrow",
                "land" => "wedge",
                "lor" => "vee",
                "lnot" => "neg",
                _ => &command,
            });
        } else if let Some(escaped) = chars.next() {
            output.push(escaped);
        }
    }
    output
}

// The editor's integral templates use limits above/below the sign. `latex2mathml`
// emits ordinary side scripts for integrals, so normalize only the LaTeX path.
// Imported MathML/OMML preserves its explicit placement and structure.
fn normalize_latex_integrals(node: &mut MathNode) {
    if node.attr("data-limloc") != Some("subSup")
        && node.children.first().is_some_and(|base| {
            base.tag == "mo"
                && base.text.trim().chars().count() == 1
                && base
                    .text
                    .trim()
                    .chars()
                    .next()
                    .is_some_and(crate::symbols::is_integral)
        })
    {
        node.tag = match node.tag.as_str() {
            "msub" => "munder".into(),
            "msup" => "mover".into(),
            "msubsup" => "munderover".into(),
            _ => node.tag.clone(),
        };
    }
    for child in &mut node.children {
        normalize_latex_integrals(child);
    }
}

#[cfg(test)]
mod tests;
