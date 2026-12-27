//! Pure-Rust MathML-to-spoken-text generator for DOCX accessibility alt-text and screen readers.
//!
//! Produces concise, natural English descriptions from [`MathNode`] ASTs (e.g.
//! `x squared`, `A transpose`, `integral from 0 to infinity of ...`, `a over b`)
//! without any external runtime or JavaScript dependency.

use crate::MathNode;

const MAX_ALT_TEXT_CHARS: usize = 280;

/// Convert a [`MathNode`] equation tree into concise spoken accessibility alt-text.
pub fn mathml_to_alt_text(node: &MathNode) -> String {
    let mut parts = Vec::new();
    speak_node(node, &mut parts);
    let collapsed = collapse_spaces(&parts.join(" "));
    if collapsed.chars().count() <= MAX_ALT_TEXT_CHARS {
        return collapsed;
    }
    let mut out = String::new();
    for ch in collapsed.chars().take(MAX_ALT_TEXT_CHARS - 1) {
        out.push(ch);
    }
    out.trim_end().to_owned() + "…"
}

fn speak_node(node: &MathNode, out: &mut Vec<String>) {
    match node.tag.as_str() {
        "math" | "mstyle" | "mpadded" | "mphantom" => {
            for child in &node.children {
                speak_node(child, out);
            }
        }
        "mrow" => speak_mrow(&node.children, out),
        "mi" | "mn" | "mtext" => {
            let t = node.text.trim();
            if !t.is_empty() {
                out.push(speak_symbol_or_text(t));
            }
        }
        "mo" => {
            let t = node.text.trim();
            if !t.is_empty() {
                out.push(speak_operator(t));
            }
        }
        "mfrac" => {
            if node.children.len() >= 2 {
                let num = child_text(&node.children[0]);
                let den = child_text(&node.children[1]);
                if !num.is_empty() || !den.is_empty() {
                    out.push(format!("{num} over {den}"));
                }
            }
        }
        "msqrt" => {
            let body = children_text(&node.children);
            out.push(format!("square root of {body}"));
        }
        "mroot" => {
            if node.children.len() >= 2 {
                let body = child_text(&node.children[0]);
                let deg = child_text(&node.children[1]);
                match deg.as_str() {
                    "2" => out.push(format!("square root of {body}")),
                    "3" => out.push(format!("cube root of {body}")),
                    _ => out.push(format!("{deg}-th root of {body}")),
                }
            }
        }
        "msup" => {
            if node.children.len() >= 2 {
                let base = child_text(&node.children[0]);
                let exp = child_text(&node.children[1]);
                out.push(format_superscript(&base, &exp, &node.children[1]));
            }
        }
        "msub" => {
            if node.children.len() >= 2 {
                let base = child_text(&node.children[0]);
                let sub = child_text(&node.children[1]);
                out.push(format!("{base} sub {sub}"));
            }
        }
        "msubsup" | "munderover" => {
            if node.children.len() >= 3 {
                let base_raw = plain_leaf_text(&node.children[0]);
                let base = child_text(&node.children[0]);
                let lo = child_text(&node.children[1]);
                let hi = child_text(&node.children[2]);
                if is_big_operator(&base_raw) {
                    out.push(format!("{base} from {lo} to {hi}"));
                } else if is_arrow(&base_raw) {
                    out.push(format!("arrow labeled {hi} over {lo}"));
                } else {
                    out.push(format!("{base} sub {lo} to the power of {hi}"));
                }
            }
        }
        "mover" => {
            if node.children.len() >= 2 {
                let base_raw = plain_leaf_text(&node.children[0]);
                let over_raw = plain_leaf_text(&node.children[1]);
                let base = child_text(&node.children[0]);
                let over = child_text(&node.children[1]);
                if is_arrow(&base_raw) {
                    out.push(format!("arrow labeled {over}"));
                } else {
                    match over_raw.as_str() {
                        "→" | "\u{20D7}" => out.push(format!("vector {base}")),
                        "^" | "ˆ" | "\u{0302}" => out.push(format!("{base} hat")),
                        "¯" | "‾" | "\u{0304}" | "−" => out.push(format!("{base} bar")),
                        "~" | "˜" | "\u{0303}" => out.push(format!("{base} tilde")),
                        "˙" | "\u{0307}" => out.push(format!("{base} dot")),
                        "¨" | "\u{0308}" => out.push(format!("{base} double dot")),
                        _ => out.push(format!("{base} with {over} over")),
                    }
                }
            }
        }
        "munder" => {
            if node.children.len() >= 2 {
                let base_raw = plain_leaf_text(&node.children[0]);
                let base = child_text(&node.children[0]);
                let under = child_text(&node.children[1]);
                if base_raw == "lim" {
                    out.push(format!("limit as {under}"));
                } else if is_big_operator(&base_raw) {
                    out.push(format!("{base} over {under}"));
                } else if is_arrow(&base_raw) {
                    out.push(format!("arrow labeled {under}"));
                } else {
                    out.push(format!("{base} with {under} under"));
                }
            }
        }
        "menclose" => {
            let notation = node.attr("notation").unwrap_or("box");
            let body = children_text(&node.children);
            if notation.contains("strike") {
                out.push(format!("cancelled {body}"));
            } else if notation.contains("longdiv") {
                out.push(format!("long division of {body}"));
            } else {
                out.push(format!("boxed {body}"));
            }
        }
        "mtable" => {
            let rows = node
                .children
                .iter()
                .filter(|c| c.tag == "mtr" || c.tag == "mlabeledtr")
                .count();
            let cols = node
                .children
                .iter()
                .find(|c| c.tag == "mtr" || c.tag == "mlabeledtr")
                .map(|r| r.children.iter().filter(|c| c.tag == "mtd").count())
                .unwrap_or(0);
            if rows > 0 && cols > 0 {
                if rows <= 3 && cols <= 3 {
                    let row_strs: Vec<String> = node
                        .children
                        .iter()
                        .filter(|c| c.tag == "mtr" || c.tag == "mlabeledtr")
                        .map(|row| {
                            row.children
                                .iter()
                                .filter(|c| c.tag == "mtd")
                                .map(child_text)
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .collect();
                    out.push(format!("{rows} by {cols} matrix [{}]", row_strs.join("; ")));
                } else {
                    out.push(format!("{rows} by {cols} matrix"));
                }
            }
        }
        "mfenced" => {
            let open = node.attr("open").unwrap_or("(");
            let close = node.attr("close").unwrap_or(")");
            let body = children_text(&node.children);
            if open == "{" && close.is_empty() {
                out.push(format!("piecewise {body}"));
            } else if (open == "‖" && close == "‖") || (open == "∥" && close == "∥") {
                out.push(format!("norm of {body}"));
            } else if open == "|" && close == "|" {
                out.push(format!("absolute value of {body}"));
            } else {
                out.push(format!("({body})"));
            }
        }
        _ => {
            for child in &node.children {
                speak_node(child, out);
            }
        }
    }
}

fn speak_mrow(children: &[MathNode], out: &mut Vec<String>) {
    if children.is_empty() {
        return;
    }
    // Detect norm delimiters `‖ ... ‖` or `| ... |` wrapping an mrow.
    if children.len() >= 3 {
        let first = plain_leaf_text(&children[0]);
        let last = plain_leaf_text(&children[children.len() - 1]);
        if matches!(first.as_str(), "‖" | "∥") && matches!(last.as_str(), "‖" | "∥") {
            let inner = children_text(&children[1..children.len() - 1]);
            out.push(format!("norm of {inner}"));
            return;
        }
        if first == "|" && last == "|" {
            let inner = children_text(&children[1..children.len() - 1]);
            out.push(format!("absolute value of {inner}"));
            return;
        }
        // Single `|` inside `(...)` represents conditional probability "given" (e.g. p(y|x)).
        if first == "(" && last == ")" {
            let inner = &children[1..children.len() - 1];
            let bar_positions: Vec<usize> = inner
                .iter()
                .enumerate()
                .filter_map(|(idx, n)| (n.tag == "mo" && n.text.trim() == "|").then_some(idx))
                .collect();
            if bar_positions.len() == 1 {
                let split = bar_positions[0];
                let lhs = children_text(&inner[..split]);
                let rhs = children_text(&inner[split + 1..]);
                out.push(format!("of {lhs} given {rhs}"));
                return;
            }
        }
    }

    for child in children {
        speak_node(child, out);
    }
}

fn format_superscript(base: &str, exp: &str, exp_node: &MathNode) -> String {
    let raw_exp = plain_leaf_text(exp_node);
    match raw_exp.as_str() {
        "2" => format!("{base} squared"),
        "3" => format!("{base} cubed"),
        "T" | "⊤" => format!("{base} transpose"),
        "∘" | "°" => format!("{base} degrees"),
        "′" | "'" => format!("{base} prime"),
        "″" => format!("{base} double prime"),
        _ => {
            if exp == "minus 1" || raw_exp == "-1" || raw_exp == "−1" {
                format!("{base} inverse")
            } else {
                format!("{base} to the power of {exp}")
            }
        }
    }
}

fn child_text(node: &MathNode) -> String {
    let mut parts = Vec::new();
    speak_node(node, &mut parts);
    collapse_spaces(&parts.join(" "))
}

fn children_text(nodes: &[MathNode]) -> String {
    let mut parts = Vec::new();
    for node in nodes {
        speak_node(node, &mut parts);
    }
    collapse_spaces(&parts.join(" "))
}

fn plain_leaf_text(node: &MathNode) -> String {
    if node.children.is_empty() {
        return node.text.trim().to_owned();
    }
    node.children
        .iter()
        .map(plain_leaf_text)
        .collect::<Vec<_>>()
        .join("")
}

fn is_big_operator(s: &str) -> bool {
    matches!(
        s,
        "∫" | "∬" | "∭" | "∮" | "∑" | "∏" | "∐" | "⋃" | "⋂" | "⋁" | "⋀" | "⨁" | "⨂"
    )
}

fn is_arrow(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '←'..='⇿' | '⟵'..='⟿' | '⤀'..='⥿'))
}

fn speak_symbol_or_text(s: &str) -> String {
    match s {
        "α" => "alpha".into(),
        "β" => "beta".into(),
        "γ" => "gamma".into(),
        "δ" => "delta".into(),
        "ε" | "ϵ" => "epsilon".into(),
        "ζ" => "zeta".into(),
        "η" => "eta".into(),
        "θ" | "ϑ" => "theta".into(),
        "ι" => "iota".into(),
        "κ" => "kappa".into(),
        "λ" => "lambda".into(),
        "μ" => "mu".into(),
        "ν" => "nu".into(),
        "ξ" => "xi".into(),
        "π" => "pi".into(),
        "ρ" | "ϱ" => "rho".into(),
        "σ" | "ς" => "sigma".into(),
        "τ" => "tau".into(),
        "υ" => "upsilon".into(),
        "φ" | "ϕ" => "phi".into(),
        "χ" => "chi".into(),
        "ψ" => "psi".into(),
        "ω" => "omega".into(),
        "Γ" => "capital gamma".into(),
        "Δ" => "capital delta".into(),
        "Θ" => "capital theta".into(),
        "Λ" => "capital lambda".into(),
        "Ξ" => "capital xi".into(),
        "Π" => "capital pi".into(),
        "Σ" => "capital sigma".into(),
        "Φ" => "capital phi".into(),
        "Ψ" => "capital psi".into(),
        "Ω" => "capital omega".into(),
        "∞" => "infinity".into(),
        "∂" => "partial".into(),
        "∇" => "nabla".into(),
        "ℝ" => "real numbers".into(),
        "ℕ" => "natural numbers".into(),
        "ℤ" => "integers".into(),
        "ℚ" => "rational numbers".into(),
        "ℂ" => "complex numbers".into(),
        "𝔼" => "expected value".into(),
        _ => s.to_owned(),
    }
}

fn speak_operator(s: &str) -> String {
    match s {
        "+" => "plus".into(),
        "-" | "−" => "minus".into(),
        "=" => "equals".into(),
        "±" => "plus or minus".into(),
        "∓" => "minus or plus".into(),
        "×" | "⋅" | "·" => "times".into(),
        "÷" => "divided by".into(),
        "<" => "less than".into(),
        ">" => "greater than".into(),
        "≤" | "⩽" => "less than or equal to".into(),
        "≥" | "⩾" => "greater than or equal to".into(),
        "≠" => "not equal to".into(),
        "≈" => "approximately equal to".into(),
        "≡" => "equivalent to".into(),
        "∼" => "distributed as".into(),
        "∝" => "proportional to".into(),
        "∈" => "in".into(),
        "∉" => "not in".into(),
        "⊂" => "subset of".into(),
        "⊆" => "subset or equal to".into(),
        "∪" => "union".into(),
        "∩" => "intersection".into(),
        "∀" => "for all".into(),
        "∃" => "there exists".into(),
        "→" | "⟶" => "to".into(),
        "←" | "⟵" => "from".into(),
        "⇒" | "⟹" => "implies".into(),
        "⇔" | "⟺" => "if and only if".into(),
        "∫" => "integral".into(),
        "∬" => "double integral".into(),
        "∭" => "triple integral".into(),
        "∮" => "contour integral".into(),
        "∑" => "sum".into(),
        "∏" => "product".into(),
        "!" => "factorial".into(),
        "(" | ")" | "[" | "]" | "," | ";" | ":" => s.to_owned(),
        _ => speak_symbol_or_text(s),
    }
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::latex::parse_latex_to_mathml;

    #[test]
    fn generates_natural_alt_text_for_common_and_complex_math() {
        let quad = parse_latex_to_mathml(r"x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}").unwrap();
        let quad_alt = mathml_to_alt_text(&quad);
        assert!(quad_alt.contains("over"), "quad_alt={quad_alt}");
        assert!(quad_alt.contains("square root of"), "quad_alt={quad_alt}");
        assert!(quad_alt.contains("b squared"), "quad_alt={quad_alt}");

        let transpose = parse_latex_to_mathml(r"A^T x").unwrap();
        assert!(mathml_to_alt_text(&transpose).contains("A transpose"));

        let integral = parse_latex_to_mathml(r"\int_0^\infty e^{-x^2} dx").unwrap();
        let int_alt = mathml_to_alt_text(&integral);
        assert!(
            int_alt.contains("integral from 0 to infinity"),
            "int_alt={int_alt}"
        );

        let boxed = parse_latex_to_mathml(r"\cancel{y} + \boxed{z}").unwrap();
        let boxed_alt = mathml_to_alt_text(&boxed);
        assert!(boxed_alt.contains("cancelled y"), "boxed_alt={boxed_alt}");
        assert!(boxed_alt.contains("boxed z"), "boxed_alt={boxed_alt}");
    }
}
