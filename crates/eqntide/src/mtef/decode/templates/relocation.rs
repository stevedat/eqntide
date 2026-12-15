//! Relocation conversion stages.

use super::*;

const MAX_RELOCATION_DEPTH: usize = 64;

/// Relocate adjacent base objects into MTEF `tmSUB` / `tmSUP` / `tmSUBSUP` templates
/// recursively across `objects` (and strip MTEF zero-width space `0xEF01` markers).
pub(in crate::mtef::decode) fn apply_mover_to_list(objects: &mut Vec<MtefObj>) {
    apply_mover_to_list_depth(objects, 0);
}

fn apply_mover_to_list_depth(objects: &mut Vec<MtefObj>, depth: usize) {
    if depth >= MAX_RELOCATION_DEPTH {
        return;
    }
    // Strip 0xEF01 (MT Zero Space) and recurse into children first.
    objects.retain(|obj| {
        !matches!(
            obj,
            MtefObj::Char {
                mt_code: 0xEF01,
                ..
            }
        )
    });

    for obj in objects.iter_mut() {
        match obj {
            MtefObj::Tmpl { subobjects, .. } => apply_mover_to_list_depth(subobjects, depth + 1),
            MtefObj::Line { objects: inner, .. } => apply_mover_to_list_depth(inner, depth + 1),
            MtefObj::Pile { lines, .. } => apply_mover_to_list_depth(lines, depth + 1),
            MtefObj::Matrix { cells, .. } => apply_mover_to_list_depth(cells, depth + 1),
            _ => {}
        }
    }

    // Pass 1: tmSUP / tmSUB / tmSUBSUP without tvSU_PRECEDES take their preceding base.
    let mut idx = 0;
    while idx < objects.len() {
        let is_following_subsup = matches!(
            &objects[idx],
            MtefObj::Tmpl {
                selector: "tmSUP" | "tmSUB" | "tmSUBSUP",
                variations,
                ..
            } if !variations.contains(&"tvSU_PRECEDES")
        );
        if !is_following_subsup {
            idx += 1;
            continue;
        }

        let prev_cand = (0..idx).rev().find(|&pos| is_suitable_base(&objects[pos]));
        if let Some(base_idx) = prev_cand {
            let close_code = match &objects[base_idx] {
                MtefObj::Char { mt_code, .. } => close_open_pair(*mt_code),
                _ => None,
            };
            let base_objs: Vec<MtefObj> = if let Some(open_code) = close_code {
                let open_pos = (0..base_idx).rev().find(|&pos| {
                    matches!(&objects[pos], MtefObj::Char { mt_code, .. } if *mt_code == open_code)
                });
                if let Some(start) = open_pos {
                    let max_inner_depth = objects[start..=base_idx]
                        .iter()
                        .map(|item| obj_nesting_depth(item, MAX_RELOCATION_DEPTH))
                        .max()
                        .unwrap_or(0);
                    if depth + max_inner_depth + 2 >= MAX_RELOCATION_DEPTH {
                        idx += 1;
                        continue;
                    }
                    let drained: Vec<MtefObj> = objects.drain(start..=base_idx).collect();
                    idx -= drained.len();
                    drained
                } else {
                    if depth + obj_nesting_depth(&objects[base_idx], MAX_RELOCATION_DEPTH) + 2
                        >= MAX_RELOCATION_DEPTH
                    {
                        idx += 1;
                        continue;
                    }
                    let base = objects.remove(base_idx);
                    idx -= 1;
                    vec![base]
                }
            } else if function_char(&objects[base_idx]).is_some() {
                let mut start = base_idx;
                while start > 0 && function_char(&objects[start - 1]).is_some() {
                    start -= 1;
                }
                let drained: Vec<MtefObj> = objects.drain(start..=base_idx).collect();
                idx -= drained.len();
                drained
            } else {
                if depth + obj_nesting_depth(&objects[base_idx], MAX_RELOCATION_DEPTH) + 2
                    >= MAX_RELOCATION_DEPTH
                {
                    idx += 1;
                    continue;
                }
                let base = objects.remove(base_idx);
                idx -= 1;
                vec![base]
            };

            if let MtefObj::Tmpl { subobjects, .. } = &mut objects[idx] {
                subobjects.insert(
                    0,
                    MtefObj::Line {
                        is_null: false,
                        objects: base_objs,
                    },
                );
            }
            idx += 1;
        } else {
            // No preceding candidate: mark tvSU_PRECEDES and consume the following sibling.
            let next_cand =
                ((idx + 1)..objects.len()).find(|&pos| is_suitable_prescript_base(&objects[pos]));
            if let MtefObj::Tmpl { variations, .. } = &mut objects[idx] {
                if !variations.contains(&"tvSU_PRECEDES") {
                    variations.push("tvSU_PRECEDES");
                }
            }
            if let Some(following_idx) = next_cand {
                let base = objects.remove(following_idx);
                if let MtefObj::Tmpl { subobjects, .. } = &mut objects[idx] {
                    subobjects.insert(
                        0,
                        MtefObj::Line {
                            is_null: false,
                            objects: vec![base],
                        },
                    );
                }
            }
            idx += 1;
        }
    }

    // Pass 2: tmSUP / tmSUB / tmSUBSUP with tvSU_PRECEDES that still lack a base slot.
    let mut idx = 0;
    while idx < objects.len() {
        let needs_precedes_base = match &objects[idx] {
            MtefObj::Tmpl {
                selector: "tmSUP" | "tmSUB" | "tmSUBSUP",
                variations,
                subobjects,
            } if variations.contains(&"tvSU_PRECEDES") => !matches!(
                subobjects.first(),
                Some(MtefObj::Line {
                    is_null: false,
                    objects: base_objs
                }) if !base_objs.is_empty()
            ),
            _ => false,
        };
        if !needs_precedes_base {
            idx += 1;
            continue;
        }

        let next_cand =
            ((idx + 1)..objects.len()).find(|&pos| is_suitable_prescript_base(&objects[pos]));
        if let Some(following_idx) = next_cand {
            let open_code = match &objects[following_idx] {
                MtefObj::Char { mt_code, .. } => open_close_pair(*mt_code),
                _ => None,
            };
            let base_objs: Vec<MtefObj> = if let Some(close_code) = open_code {
                let close_pos = (following_idx + 1..objects.len()).find(|&pos| {
                    matches!(&objects[pos], MtefObj::Char { mt_code, .. } if *mt_code == close_code)
                });
                if let Some(end) = close_pos {
                    let max_inner_depth = objects[following_idx..=end]
                        .iter()
                        .map(|item| obj_nesting_depth(item, MAX_RELOCATION_DEPTH))
                        .max()
                        .unwrap_or(0);
                    if depth + max_inner_depth + 2 >= MAX_RELOCATION_DEPTH {
                        idx += 1;
                        continue;
                    }
                    objects.drain(following_idx..=end).collect()
                } else {
                    if depth + obj_nesting_depth(&objects[following_idx], MAX_RELOCATION_DEPTH) + 2
                        >= MAX_RELOCATION_DEPTH
                    {
                        idx += 1;
                        continue;
                    }
                    vec![objects.remove(following_idx)]
                }
            } else {
                if depth + obj_nesting_depth(&objects[following_idx], MAX_RELOCATION_DEPTH) + 2
                    >= MAX_RELOCATION_DEPTH
                {
                    idx += 1;
                    continue;
                }
                vec![objects.remove(following_idx)]
            };
            if let MtefObj::Tmpl { subobjects, .. } = &mut objects[idx] {
                subobjects.insert(
                    0,
                    MtefObj::Line {
                        is_null: false,
                        objects: base_objs,
                    },
                );
            }
        } else if let MtefObj::Tmpl { subobjects, .. } = &mut objects[idx] {
            subobjects.insert(
                0,
                MtefObj::Line {
                    is_null: true,
                    objects: Vec::new(),
                },
            );
        }
        idx += 1;
    }
}

fn obj_nesting_depth(obj: &MtefObj, limit: usize) -> usize {
    if limit == 0 {
        return 0;
    }
    let children: &[MtefObj] = match obj {
        MtefObj::Tmpl { subobjects, .. } => subobjects,
        MtefObj::Line { objects, .. } => objects,
        MtefObj::Pile { lines, .. } => lines,
        MtefObj::Matrix { cells, .. } => cells,
        MtefObj::Char { .. } | MtefObj::SizeMarker | MtefObj::Meta => return 1,
    };
    let max_child = children
        .iter()
        .map(|child| obj_nesting_depth(child, limit - 1))
        .max()
        .unwrap_or(0);
    1 + max_child
}
