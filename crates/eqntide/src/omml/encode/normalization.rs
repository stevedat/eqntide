//! Lossless MathML cleanup performed before OMML element encoding.

use crate::error::{Error, Result};
use crate::mathml::MathNode;
use crate::symbols::{is_prime_char, prime_order};

use super::{is_empty_node, validate_matrix_dimensions, KNOWN_FUNCTIONS, MAX_DEPTH};

/// Normalize equivalent MathML forms before structural OMML encoding
/// (backslash setminus, empty script slots, prime exponents, single-letter function runs).
pub(super) fn normalize_mathml(node: &MathNode) -> Result<MathNode> {
    normalize_mathml_depth(node, 0)
}

fn normalize_mathml_depth(node: &MathNode, depth: usize) -> Result<MathNode> {
    if depth >= MAX_DEPTH {
        return Err(Error::TooDeep);
    }
    if node.tag == "mtable" {
        validate_matrix_dimensions(node)?;
    }
    if node.tag == "mo" && node.text.trim() == "\\" {
        let mut op = node.clone();
        op.text = "\u{2216}".to_string();
        return Ok(op);
    }

    let mut children = Vec::with_capacity(node.children.len());
    for child in &node.children {
        children.push(normalize_mathml_depth(child, depth + 1)?);
    }
    if matches!(
        node.tag.as_str(),
        "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover"
    ) && children.len() >= 2
        && is_empty_node(&children[0])
        && !children[1..].iter().all(is_empty_node)
    {
        children[0] = nbsp_mi();
    }
    if node.tag == "msup" && children.len() == 2 {
        if let Some(order) = prime_order(&collect_text(&children[1])) {
            let base = children.remove(0);
            let mut row = if base.tag == "mrow" {
                base.children
            } else if is_empty_node(&base) {
                Vec::new()
            } else {
                vec![base]
            };
            row.push(MathNode::leaf("mo", prime_text(order)));
            return Ok(MathNode::with_children("mrow", row));
        }
    }
    if node.tag == "mroot" && children.len() == 2 && is_empty_node(&children[1]) {
        return Ok(MathNode::with_children("msqrt", vec![children.remove(0)]));
    }
    if node.tag == "mmultiscripts" && !children.is_empty() && is_empty_node(&children[0]) {
        let non_empty: Vec<&MathNode> = children[1..]
            .iter()
            .filter(|child| {
                child.tag != "mprescripts" && child.tag != "none" && !is_empty_node(child)
            })
            .collect();
        if non_empty.len() == 1 {
            return Ok(non_empty[0].clone());
        }
    }

    let mut cleaned = Vec::with_capacity(children.len());
    for child in children {
        if child.tag == "msup" && child.children.len() == 2 {
            if let Some(order) = prime_order(&collect_text(&child.children[1])) {
                let Some(base) = child.children.into_iter().next() else {
                    continue;
                };
                if base.tag == "mrow" {
                    cleaned.extend(base.children);
                } else if !is_empty_node(&base) {
                    cleaned.push(base);
                }
                cleaned.push(MathNode::leaf("mo", prime_text(order)));
                continue;
            }
        }
        if child.tag == "msubsup" && child.children.len() == 3 {
            if let Some(order) = prime_order(&collect_text(&child.children[2])) {
                let mut parts = child.children.into_iter();
                let (Some(base), Some(sub)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let primed = MathNode::with_children(
                    "mrow",
                    vec![base, MathNode::leaf("mo", prime_text(order))],
                );
                cleaned.push(MathNode::with_children("msub", vec![primed, sub]));
                continue;
            }
        }
        if child.tag == "mi" {
            let text = child.text.trim();
            if let Some(index) = text.find(|ch: char| is_prime_char(ch)) {
                if index == 0 {
                    cleaned.push(child);
                    continue;
                }
                let (name, primes) = text.split_at(index);
                if let Some(order) = prime_order(primes) {
                    let mut base = MathNode::leaf("mi", name);
                    base.attrs = child.attrs.clone();
                    cleaned.push(base);
                    cleaned.push(MathNode::leaf("mo", prime_text(order)));
                    continue;
                }
            }
        }
        if matches!(
            child.tag.as_str(),
            "msub" | "msup" | "msubsup" | "munder" | "mover" | "munderover"
        ) && child.children.len() >= 2
            && child.children[1..].iter().all(is_empty_node)
        {
            let Some(base) = child.children.into_iter().next() else {
                continue;
            };
            if !is_empty_node(&base) {
                cleaned.push(base);
            }
            cleaned.push(nbsp_mi());
        } else {
            cleaned.push(child);
        }
    }
    Ok(MathNode {
        tag: node.tag.clone(),
        text: node.text.clone(),
        attrs: node.attrs.clone(),
        children: merge_function_names_in_list(cleaned),
    })
}

/// Concatenate all text leaf content beneath `node` within [`MAX_DEPTH`].
pub(super) fn collect_text(node: &MathNode) -> String {
    let mut text = String::new();
    collect_text_depth(node, 0, &mut text);
    text
}

fn collect_text_depth(node: &MathNode, depth: usize, out: &mut String) {
    if depth >= MAX_DEPTH {
        return;
    }
    out.push_str(&node.text);
    for child in &node.children {
        collect_text_depth(child, depth + 1, out);
    }
}

fn merge_function_names_in_list(children: Vec<MathNode>) -> Vec<MathNode> {
    let mut out = Vec::with_capacity(children.len());
    let mut idx = 0;
    while idx < children.len() {
        if is_single_ascii_letter_mi(&children[idx]).is_some() {
            let mut scan = idx;
            let mut combined = String::new();
            while scan < children.len() {
                if let Some(ch) = is_single_ascii_letter_mi(&children[scan]) {
                    combined.push(ch);
                    scan += 1;
                } else {
                    break;
                }
            }
            if scan < children.len()
                && matches!(
                    children[scan].tag.as_str(),
                    "msup" | "msub" | "msubsup" | "munder" | "mover" | "munderover"
                )
                && !children[scan].children.is_empty()
            {
                if let Some(base_ch) = is_single_ascii_letter_mi(&children[scan].children[0]) {
                    let mut with_base = combined.clone();
                    with_base.push(base_ch);
                    if KNOWN_FUNCTIONS.contains(&with_base.as_str()) {
                        let mut script_node = children[scan].clone();
                        let mut fn_mi = MathNode::leaf("mi", &with_base);
                        fn_mi.set_attr("mathvariant", "normal");
                        script_node.children[0] = fn_mi;
                        out.push(script_node);
                        idx = scan + 1;
                        continue;
                    }
                }
            }
            if combined.len() >= 2 && KNOWN_FUNCTIONS.contains(&combined.as_str()) {
                let mut fn_mi = MathNode::leaf("mi", &combined);
                fn_mi.set_attr("mathvariant", "normal");
                out.push(fn_mi);
                idx = scan;
                continue;
            }
            if combined.len() >= 3 {
                let prefix = &combined[..combined.len() - 1];
                if KNOWN_FUNCTIONS.contains(&prefix) {
                    let mut fn_mi = MathNode::leaf("mi", prefix);
                    fn_mi.set_attr("mathvariant", "normal");
                    out.push(fn_mi);
                    idx = scan - 1;
                    continue;
                }
            }
        }
        out.push(children[idx].clone());
        idx += 1;
    }
    out
}

fn is_single_ascii_letter_mi(node: &MathNode) -> Option<char> {
    if node.tag != "mi" || node.attr("mathvariant") == Some("normal") {
        return None;
    }
    let mut chars = node.text.chars();
    let ch = chars.next()?;
    (chars.next().is_none() && ch.is_ascii_alphabetic()).then_some(ch)
}

fn prime_text(order: u8) -> &'static str {
    match order {
        1 => "'",
        2 => "''",
        _ => "'''",
    }
}

fn nbsp_mi() -> MathNode {
    let mut space = MathNode::leaf("mi", "\u{00A0}");
    space.set_attr("mathvariant", "normal");
    space
}
