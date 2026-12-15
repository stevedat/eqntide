//! Editor state, snapshot transactions, selection queries, and text/math insertion.

use eqntide::MathNode;

use crate::navigation::Caret;
use crate::node::{
    clear_as_tag, import_math_node, is_effectively_empty, is_empty_fence_gap, is_fence_mrow,
    is_style_wrapper_tag, is_variable_arity_container, Node, NodeId,
};
use crate::structures::{adjacent_table_row_caret, cell_edge_caret};

/// Structural MathML editor managing tree state, caret/selection, and undo history.
#[derive(Clone, Debug)]
pub struct Editor {
    pub(crate) state: Snapshot,
    pub(crate) next_id: NodeId,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// Monotonic counter incremented whenever the root tree or undo/redo state changes.
    pub(crate) revision: u64,
}

/// Immutable point-in-time editor state captured before and restored by undo/redo transactions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub(crate) root: Node,
    pub(crate) caret: Caret,
    pub(crate) anchor: Option<Caret>,
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(&MathNode::new("math"))
    }
}

impl Editor {
    /// Checks untrusted [`MathNode`] imports against depth and node-count limits before creating an editor.
    pub fn try_new(math: &MathNode) -> Result<Self, &'static str> {
        let mut stack = vec![(math, 0usize)];
        let mut node_count = 0;
        while let Some((node, depth)) = stack.pop() {
            node_count += 1;
            if depth >= 256 || node_count > 100_000 {
                return Err("Equation exceeds editor depth or node limit");
            }
            stack.extend(node.children.iter().map(|child| (child, depth + 1)));
        }
        Ok(Self::new(math))
    }

    /// Creates a new editor initialized with `math` and places the caret at the first canonical stop.
    pub fn new(math: &MathNode) -> Self {
        let mut next_id = 1;
        let root = import_math_node(math, &mut next_id);
        let fallback = Caret {
            node: root.id,
            offset: 0,
        };
        let (stops, _) = root.canonical_stops();
        let caret = stops.first().copied().unwrap_or(fallback);
        Self {
            state: Snapshot {
                root,
                caret,
                anchor: None,
            },
            next_id,
            undo: vec![],
            redo: vec![],
            revision: 0,
        }
    }

    /// Monotonic revision advanced by edits, undo, and redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the root `<math>` [`Node`].
    pub fn root(&self) -> &Node {
        &self.state.root
    }

    /// Exports the current editor tree as a [`MathNode`].
    pub fn math(&self) -> MathNode {
        self.state.root.to_math_node()
    }

    /// Returns the current [`Caret`].
    pub fn caret(&self) -> Caret {
        self.state.caret
    }

    /// Returns the current selection anchor, or `None` when no selection is active.
    pub fn anchor(&self) -> Option<Caret> {
        self.state.anchor
    }

    /// Looks up a node by [`NodeId`].
    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.state.root.find(id)
    }

    /// Resolves a child-index path to its [`NodeId`], if valid.
    pub fn id_at_path(&self, path: &[usize]) -> Option<NodeId> {
        let mut current = &self.state.root;
        for index in path {
            current = current.children.get(*index)?;
        }
        Some(current.id)
    }

    /// Returns the child-index path from the root to `id`, if `id` exists in the tree.
    pub fn path(&self, id: NodeId) -> Option<Vec<usize>> {
        let mut path = vec![];
        self.state.root.path(id, &mut path).then_some(path)
    }

    /// Returns the trailing caret inside `row_id`, descending trailing non-fence `<mrow>` children.
    pub fn trailing_caret_in(&self, row_id: NodeId) -> Option<Caret> {
        let mut current = self.node(row_id)?;
        if !current.is_row() {
            return None;
        }
        while let Some(last) = current.children.last() {
            if last.tag == "mrow" && !is_fence_mrow(last) {
                current = last;
            } else {
                break;
            }
        }
        Some(Caret {
            node: current.id,
            offset: current.children.len(),
        })
    }

    /// Returns the normalized `(container_id, start, end)` selection range, expanding
    /// cross-container selections to whole children of their lowest common ancestor
    /// while respecting leading/trailing token boundaries.
    pub fn selection_span(&self) -> Option<(NodeId, usize, usize)> {
        let mut anchor = self.state.anchor?;
        let mut head = self.caret();
        let text_endpoint = |outside: Caret, inside: Caret| -> Option<Caret> {
            let text_node = self.node(inside.node).filter(|node| node.tag == "mtext")?;
            let row = self.node(outside.node).filter(|node| node.is_row())?;
            let index = row
                .children
                .iter()
                .position(|child| child.id == text_node.id)?;
            let offset = if outside.offset == index {
                0
            } else if outside.offset == index + 1 {
                text_node.text.chars().count()
            } else {
                return None;
            };
            Some(Caret {
                node: text_node.id,
                offset,
            })
        };
        if let Some(endpoint) = text_endpoint(anchor, head) {
            anchor = endpoint;
        } else if let Some(endpoint) = text_endpoint(head, anchor) {
            head = endpoint;
        }
        if anchor == head {
            return None;
        }
        if anchor.node == head.node {
            let node = self.node(head.node)?;
            let max_offset = if node.is_token() {
                node.text.chars().count()
            } else {
                node.children.len()
            };
            let start = anchor.offset.min(head.offset).min(max_offset);
            let end = anchor.offset.max(head.offset).min(max_offset);
            if start >= end {
                return None;
            }
            return Some((head.node, start, end));
        }
        let anchor_path = self.path(anchor.node)?;
        let head_path = self.path(head.node)?;
        let common_depth = anchor_path
            .iter()
            .zip(&head_path)
            .take_while(|(left, right)| left == right)
            .count();
        let parent = self.root().at(&anchor_path[..common_depth]);
        if let Some(visual_order) = visual_slot_order(parent) {
            let endpoint_span = |caret: Caret, path: &[usize]| -> (usize, usize) {
                let Some(&child_idx) = path.get(common_depth) else {
                    let clamped = caret.offset.min(visual_order.len());
                    return (clamped, clamped);
                };
                let Some(vis_idx) = visual_order.iter().position(|&raw| raw == child_idx) else {
                    return (visual_order.len(), visual_order.len());
                };
                let Some(child) = parent.children.get(child_idx) else {
                    return (visual_order.len(), visual_order.len());
                };
                let tail = &path[common_depth + 1..];
                if is_at_leading_edge(child, tail, caret.offset) {
                    (vis_idx, vis_idx)
                } else if is_at_trailing_edge(child, tail, caret.offset) {
                    (vis_idx + 1, vis_idx + 1)
                } else {
                    (vis_idx, vis_idx + 1)
                }
            };
            let (anchor_lo, anchor_hi) = endpoint_span(anchor, &anchor_path);
            let (head_lo, head_hi) = endpoint_span(head, &head_path);
            let vis_start = anchor_lo.min(head_lo).min(visual_order.len());
            let vis_end = anchor_hi.max(head_hi).min(visual_order.len());
            if vis_start >= vis_end {
                return None;
            }
            let selected_raw = &visual_order[vis_start..vis_end];
            let min_raw = *selected_raw.iter().min()?;
            let max_raw = *selected_raw.iter().max()?;
            return Some((parent.id, min_raw, max_raw + 1));
        }
        let endpoint_span = |caret: Caret, path: &[usize]| -> (usize, usize) {
            let Some(&child_idx) = path.get(common_depth) else {
                return (caret.offset, caret.offset);
            };
            let Some(child) = parent.children.get(child_idx) else {
                return (parent.children.len(), parent.children.len());
            };
            let tail = &path[common_depth + 1..];
            if is_at_leading_edge(child, tail, caret.offset) {
                (child_idx, child_idx)
            } else if is_at_trailing_edge(child, tail, caret.offset) {
                (child_idx + 1, child_idx + 1)
            } else {
                (child_idx, child_idx + 1)
            }
        };
        let (anchor_lo, anchor_hi) = endpoint_span(anchor, &anchor_path);
        let (head_lo, head_hi) = endpoint_span(head, &head_path);
        let start = anchor_lo.min(head_lo).min(parent.children.len());
        let end = anchor_hi.max(head_hi).min(parent.children.len());
        if start >= end {
            return None;
        }
        Some((parent.id, start, end))
    }

    /// Exports the currently selected slice as a [`MathNode`], or `None` if nothing is selected.
    pub fn selected_math(&self) -> Option<MathNode> {
        let (id, start, end) = self.selection_span()?;
        let node = self.node(id)?;
        if node.is_token() {
            let char_count = node.text.chars().count();
            let start = start.min(char_count);
            let end = end.min(char_count);
            if start >= end {
                return None;
            }
            let mut result = node.to_math_node();
            result.text = node.text.chars().skip(start).take(end - start).collect();
            Some(result)
        } else {
            let start = start.min(node.children.len());
            let end = end.min(node.children.len());
            if start >= end {
                return None;
            }
            Some(MathNode::with_children(
                "mrow",
                node.children[start..end]
                    .iter()
                    .filter(|child| {
                        !(node.tag == "mmultiscripts"
                            && matches!(child.tag.as_str(), "mprescripts" | "none"))
                    })
                    .map(Node::to_math_node)
                    .collect(),
            ))
        }
    }

    /// Returns the [`NodeId`]s covered by the active selection for highlight rendering.
    pub fn selected_ids(&self) -> Vec<NodeId> {
        let Some((id, start, end)) = self.selection_span() else {
            return vec![];
        };
        let Some(node) = self.node(id) else {
            return vec![];
        };
        if node.is_token() {
            vec![id]
        } else {
            let start = start.min(node.children.len());
            let end = end.min(node.children.len());
            if start >= end {
                return vec![];
            }
            node.children[start..end]
                .iter()
                .filter(|child| {
                    !(node.tag == "mmultiscripts"
                        && matches!(child.tag.as_str(), "mprescripts" | "none"))
                })
                .map(|child| child.id)
                .collect()
        }
    }

    /// Restores the previous snapshot from the undo stack, if any.
    pub fn undo(&mut self) {
        if let Some(state) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.state, state));
            self.revision += 1;
        }
    }

    /// Reapplies a snapshot previously reverted by [`Editor::undo`].
    pub fn redo(&mut self) {
        if let Some(state) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.state, state));
            self.revision += 1;
        }
    }

    /// Replaces the entire equation tree with `math` as a single undoable transaction.
    pub fn replace(&mut self, math: &MathNode) {
        self.transact(|editor| {
            editor.state.root = import_math_node(math, &mut editor.next_id);
            let raw_end = Caret {
                node: editor.root().id,
                offset: editor.root().children.len(),
            };
            editor.state.caret = editor.canonicalize_caret(raw_end).unwrap_or(raw_end);
            editor.state.anchor = None;
        });
    }

    /// Inserts `text` at the caret, extending compatible tokens or splicing new token nodes.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.transact(|editor| {
            editor.erase_selection();
            let caret = editor.caret();
            if let Some(node) = editor.state.root.find_mut(caret.node) {
                if node.is_token()
                    && !node.is_fence_delimiter()
                    && (matches!(node.tag.as_str(), "mtext" | "ms")
                        || (node.tag == "mn"
                            && text.chars().all(|ch| ch.is_numeric() || ch == '.')))
                {
                    let byte_idx = char_byte_offset(&node.text, caret.offset);
                    node.text.insert_str(byte_idx, text);
                    editor.state.caret.offset += text.chars().count();
                    return;
                }
            }
            let nodes = text
                .chars()
                .filter(|ch| !ch.is_control())
                .map(|ch| {
                    MathNode::leaf(
                        if ch.is_numeric() {
                            "mn"
                        } else if ch.is_alphabetic() {
                            "mi"
                        } else if ch.is_whitespace() {
                            "mtext"
                        } else {
                            "mo"
                        },
                        &ch.to_string(),
                    )
                })
                .collect();
            editor.splice(nodes);
        });
    }

    /// Inserts `math` at the caret (unwrapping top-level `<math>` children) as one undoable step.
    pub fn insert_math(&mut self, math: &MathNode) {
        self.transact(|editor| {
            editor.erase_selection();
            let children = if math.tag == "math" {
                math.children.clone()
            } else {
                vec![math.clone()]
            };
            editor.splice(children);
        });
    }

    /// Executes `action` against a cloned [`Snapshot`], recording an undo entry only if the tree changed.
    pub(crate) fn transact(&mut self, action: impl FnOnce(&mut Self)) {
        let before = self.state.clone();
        action(self);
        if self.state.root != before.root {
            self.undo.push(before);
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
            self.redo.clear();
            self.revision += 1;
        }
    }

    /// Deletes the active selection while preserving matrix/row/fixed-arity structural invariants.
    pub(crate) fn erase_selection(&mut self) -> Option<MathNode> {
        let selected = self.selected_math()?;
        let (id, start, end) = self.selection_span()?;
        let tag = self.node(id)?.tag.clone();
        if tag == "mtable" {
            let len = self.node(id)?.children.len();
            let start = start.min(len);
            let end = end.min(len);
            if start < end && end - start < len {
                let table = self.state.root.find_mut(id)?;
                table.children.drain(start..end);
                let target_row = start.min(table.children.len() - 1);
                let target_caret = table
                    .children
                    .get(target_row)
                    .and_then(|row| row.children.first())
                    .map(|cell| cell_edge_caret(cell, false))
                    .unwrap_or(Caret {
                        node: id,
                        offset: target_row,
                    });
                self.state.caret = target_caret;
                self.state.anchor = None;
                return Some(selected);
            } else if start == 0 && end == len && len > 0 {
                let target = self.enclosing_structure_for_table(id);
                self.remove_node_and_place_caret(target);
                return Some(selected);
            }
        } else if tag == "mtr" {
            let len = self.node(id)?.children.len();
            let start = start.min(len);
            let end = end.min(len);
            if start == 0 && end == len && len > 0 {
                let mut path = self.path(id)?;
                if let Some(row_idx) = path.pop() {
                    let table_id = self.id_at_path(&path)?;
                    if self.node(table_id)?.tag == "mtable" {
                        let old_len = self.node(table_id)?.children.len();
                        if old_len >= 2 {
                            let table = self.state.root.find_mut(table_id)?;
                            table.children.remove(row_idx);
                            if let Some(caret) =
                                adjacent_table_row_caret(table, row_idx, old_len, true)
                            {
                                self.state.caret = caret;
                            }
                            self.state.anchor = None;
                            return Some(selected);
                        } else if self.node(id)?.children.iter().all(is_effectively_empty) {
                            let target = self.enclosing_structure_for_table(table_id);
                            self.remove_node_and_place_caret(target);
                            return Some(selected);
                        } else {
                            let row = self.state.root.find_mut(id)?;
                            for child in &mut row.children {
                                clear_as_tag(child, "mtd");
                            }
                            self.state.caret = Caret {
                                node: row.children[0].id,
                                offset: 0,
                            };
                            self.state.anchor = None;
                            return Some(selected);
                        }
                    }
                }
            } else if start < end {
                let row = self.state.root.find_mut(id)?;
                for child in &mut row.children[start..end] {
                    clear_as_tag(child, "mtd");
                }
                self.state.caret = Caret {
                    node: row.children[start].id,
                    offset: 0,
                };
                self.state.anchor = None;
                return Some(selected);
            }
        }
        let node = self.state.root.find_mut(id)?;
        if node.is_token() {
            let char_count = node.text.chars().count();
            let start = start.min(char_count);
            let end = end.min(char_count);
            node.text = node
                .text
                .chars()
                .take(start)
                .chain(node.text.chars().skip(end))
                .collect();
            let now_empty = node.text.is_empty() && !node.is_fence_delimiter();
            self.state.caret = Caret {
                node: id,
                offset: start,
            };
            self.state.anchor = None;
            if now_empty {
                self.prune_empty_token(id, true);
            }
            return Some(selected);
        } else if is_variable_arity_container(node) {
            let start = start.min(node.children.len());
            let end = end.min(node.children.len());
            if start < end {
                node.children.drain(start..end);
            }
            self.cleanup_after_row_removal(id, start);
        } else {
            let start = start.min(node.children.len());
            let end = end.min(node.children.len());
            // Fixed arity structures retain their slots when a child is cleared.
            if start < end {
                let mut first_cleared = None;
                for child in &mut node.children[start..end] {
                    if node.tag == "mmultiscripts"
                        && matches!(child.tag.as_str(), "mprescripts" | "none")
                    {
                        continue;
                    }
                    clear_as_tag(child, "mrow");
                    if first_cleared.is_none() {
                        first_cleared = Some(child.id);
                    }
                }
                if let Some(target_id) = first_cleared {
                    self.state.caret = Caret {
                        node: target_id,
                        offset: 0,
                    };
                } else {
                    self.state.caret = Caret {
                        node: id,
                        offset: start,
                    };
                }
            } else {
                self.state.caret = Caret {
                    node: id,
                    offset: start,
                };
            }
        }
        self.state.anchor = None;
        Some(selected)
    }

    /// Prunes empty non-fence `<mrow>` and style wrappers left inside a variable-arity parent
    /// after removing a child, and enters any remaining empty `<mrow/>` placeholder at `offset`.
    pub(crate) fn cleanup_after_row_removal(&mut self, mut row_id: NodeId, mut offset: usize) {
        loop {
            let Some(row) = self.node(row_id) else {
                return;
            };
            if (row.tag == "mrow" || is_style_wrapper_tag(&row.tag))
                && !is_fence_mrow(row)
                && is_effectively_empty(row)
                && !self.is_preserved_row_placeholder(row_id)
            {
                let Some(mut path) = self.path(row_id) else {
                    break;
                };
                if let Some(child_idx) = path.pop() {
                    if let Some(parent_id) = self.id_at_path(&path) {
                        if self
                            .node(parent_id)
                            .is_some_and(is_variable_arity_container)
                        {
                            if let Some(parent) = self.state.root.find_mut(parent_id) {
                                parent.children.remove(child_idx);
                                row_id = parent_id;
                                offset = child_idx.min(parent.children.len());
                                continue;
                            }
                        }
                    }
                }
            }
            break;
        }
        if self
            .node(row_id)
            .is_some_and(|row| is_style_wrapper_tag(&row.tag) && is_effectively_empty(row))
        {
            if let Some(row) = self.state.root.find_mut(row_id) {
                clear_as_tag(row, "mrow");
            }
            self.state.caret = Caret {
                node: row_id,
                offset: 0,
            };
            return;
        }
        let Some(row) = self.node(row_id) else {
            return;
        };
        let is_style_container = is_style_wrapper_tag(&row.tag);
        let clamped = offset.min(row.children.len());
        let needs_fence_placeholder =
            is_fence_mrow(row) && is_empty_fence_gap(&row.children, clamped);
        if needs_fence_placeholder {
            let placeholder = import_math_node(&MathNode::new("mrow"), &mut self.next_id);
            let placeholder_id = placeholder.id;
            if let Some(row) = self.state.root.find_mut(row_id) {
                row.children.insert(clamped, placeholder);
                self.state.caret = Caret {
                    node: placeholder_id,
                    offset: 0,
                };
                return;
            }
        }
        let Some(row) = self.node(row_id) else {
            return;
        };
        if let Some(next) = row.children.get(clamped) {
            if (next.tag == "mrow" || is_style_wrapper_tag(&next.tag))
                && !is_fence_mrow(next)
                && is_effectively_empty(next)
            {
                let mut target = next;
                while let Some(first) = target.children.first() {
                    target = first;
                }
                if !is_style_wrapper_tag(&target.tag) {
                    self.state.caret = Caret {
                        node: target.id,
                        offset: 0,
                    };
                    return;
                }
            }
        }
        let fallback = Caret {
            node: row_id,
            offset: clamped,
        };
        self.state.caret = if is_style_container {
            self.canonicalize_caret(fallback).unwrap_or(fallback)
        } else {
            fallback
        };
    }

    /// Splices `math_nodes` at the current caret, splitting tokens or inserting into rows,
    /// then focuses the first empty placeholder inside the last inserted node if present.
    pub(crate) fn splice(&mut self, math_nodes: Vec<MathNode>) {
        let caret = self.caret();
        let nodes: Vec<_> = math_nodes
            .iter()
            .map(|math_node| import_math_node(math_node, &mut self.next_id))
            .collect();
        let last_inserted_id = nodes.last().map(|node| node.id);
        let token_in_row = self.node(caret.node).and_then(|node| {
            if !node.is_token() {
                return None;
            }
            let char_len = node.text.chars().count();
            let mut path = self.path(caret.node)?;
            let child_idx = path.pop()?;
            let parent = self.state.root.at(&path);
            parent
                .is_row()
                .then_some((parent.id, child_idx, char_len, node.to_math_node()))
        });
        if let Some((parent_id, child_idx, char_len, token_math)) = token_in_row {
            let count = nodes.len();
            if caret.offset > 0 && caret.offset < char_len {
                let mut prefix = token_math.clone();
                let mut suffix = token_math;
                prefix.text = prefix.text.chars().take(caret.offset).collect();
                suffix.text = suffix.text.chars().skip(caret.offset).collect();
                let mut replacement = Vec::with_capacity(count + 2);
                let has_prefix = !prefix.text.is_empty();
                if has_prefix {
                    replacement.push(import_math_node(&prefix, &mut self.next_id));
                }
                replacement.extend(nodes);
                if !suffix.text.is_empty() {
                    replacement.push(import_math_node(&suffix, &mut self.next_id));
                }
                let Some(parent) = self.state.root.find_mut(parent_id) else {
                    return;
                };
                parent.children.splice(child_idx..=child_idx, replacement);
                self.state.caret = Caret {
                    node: parent_id,
                    offset: child_idx + usize::from(has_prefix) + count,
                };
            } else if token_math.text.is_empty() {
                let Some(parent) = self.state.root.find_mut(parent_id) else {
                    return;
                };
                parent.children.splice(child_idx..=child_idx, nodes);
                self.state.caret = Caret {
                    node: parent_id,
                    offset: child_idx + count,
                };
            } else {
                let insert_at = if caret.offset == 0 {
                    child_idx
                } else {
                    child_idx + 1
                };
                let Some(parent) = self.state.root.find_mut(parent_id) else {
                    return;
                };
                parent.children.splice(insert_at..insert_at, nodes);
                self.state.caret = Caret {
                    node: parent_id,
                    offset: insert_at + count,
                };
            }
        } else {
            let Some(node) = self.state.root.find_mut(caret.node) else {
                return;
            };
            if node.is_token() {
                let mut prefix = node.to_math_node();
                let mut suffix = prefix.clone();
                prefix.text = node.text.chars().take(caret.offset).collect();
                suffix.text = node.text.chars().skip(caret.offset).collect();
                node.tag = "mrow".into();
                node.text.clear();
                node.attrs.clear();
                node.children.clear();
                if !prefix.text.is_empty() {
                    node.children
                        .push(import_math_node(&prefix, &mut self.next_id));
                }
                node.children.extend(nodes);
                let offset = node.children.len();
                if !suffix.text.is_empty() {
                    node.children
                        .push(import_math_node(&suffix, &mut self.next_id));
                }
                self.state.caret = Caret {
                    node: node.id,
                    offset,
                };
            } else if node.is_row() {
                let offset = caret.offset.min(node.children.len());
                let count = nodes.len();
                node.children.splice(offset..offset, nodes);
                self.state.caret = Caret {
                    node: node.id,
                    offset: offset + count,
                };
            } else {
                // Enter the chosen fixed-arity slot instead of adding invalid children.
                let index = caret.offset.min(node.children.len().saturating_sub(1));
                if let Some(child) = node.children.get(index) {
                    self.state.caret = Caret {
                        node: child.id,
                        offset: 0,
                    };
                    self.splice(math_nodes);
                }
            }
        }
        if let Some(id) = last_inserted_id {
            if let Some(node) = self.node(id) {
                let mut stops = vec![];
                node.stops(&mut stops);
                if let Some(placeholder_caret) = stops.into_iter().find(|stop_caret| {
                    self.node(stop_caret.node)
                        .is_some_and(|slot| slot.text.is_empty() && slot.children.is_empty())
                }) {
                    self.state.caret = placeholder_caret;
                }
            }
        }
    }
}

/// Converts a character index into a UTF-8 byte offset within `text`.
pub(crate) fn char_byte_offset(text: &str, char_index: usize) -> usize {
    text.char_indices()
        .nth(char_index)
        .map_or(text.len(), |(byte_idx, _)| byte_idx)
}

/// Returns `true` if a caret located inside `node` along `path_tail` lies on the visual
/// leading boundary immediately before `node`, so `node` itself has not been crossed.
fn is_at_leading_edge(node: &Node, path_tail: &[usize], offset: usize) -> bool {
    if is_effectively_empty(node) {
        return false;
    }
    if let Some((&child_idx, rest)) = path_tail.split_first() {
        child_idx == 0
            && has_transparent_edge(node)
            && node
                .children
                .get(child_idx)
                .is_some_and(|child| is_at_leading_edge(child, rest, offset))
    } else if node.is_token() {
        !node.text.is_empty() && offset == 0
    } else if node.is_row() && node.tag != "msqrt" {
        offset == 0
    } else {
        false
    }
}

/// Returns `true` if a caret located inside `node` along `path_tail` lies on the visual
/// trailing boundary immediately after `node`.
fn is_at_trailing_edge(node: &Node, path_tail: &[usize], offset: usize) -> bool {
    if is_effectively_empty(node) {
        return false;
    }
    if let Some((&child_idx, rest)) = path_tail.split_first() {
        child_idx + 1 == node.children.len()
            && has_transparent_edge(node)
            && node
                .children
                .get(child_idx)
                .is_some_and(|child| is_at_trailing_edge(child, rest, offset))
    } else if node.is_token() {
        let char_len = node.text.chars().count();
        char_len > 0 && offset == char_len
    } else if node.is_row() && node.tag != "msqrt" {
        offset == node.children.len()
    } else {
        false
    }
}

/// Returns the visual left-to-right order of editable child indices for structures
/// whose MathML child storage order differs from visual traversal order.
fn visual_slot_order(parent: &Node) -> Option<Vec<usize>> {
    match parent.tag.as_str() {
        "mroot" => {
            let mut order = Vec::with_capacity(parent.children.len());
            if parent.children.len() > 1 {
                order.push(1);
            }
            if !parent.children.is_empty() {
                order.push(0);
            }
            order.extend(2..parent.children.len());
            Some(order)
        }
        "mmultiscripts" => {
            if parent.children.is_empty() {
                return Some(Vec::new());
            }
            let scripts = &parent.children[1..];
            let split = scripts.iter().position(|child| child.tag == "mprescripts");
            let (post_end, pre_start) = match split {
                Some(mp_offset) => (1 + mp_offset, 1 + mp_offset + 1),
                None => (parent.children.len(), parent.children.len()),
            };
            let mut order = Vec::with_capacity(parent.children.len());
            for (idx, child) in parent.children.iter().enumerate().skip(pre_start) {
                if !matches!(child.tag.as_str(), "none" | "mprescripts") {
                    order.push(idx);
                }
            }
            if !matches!(parent.children[0].tag.as_str(), "none" | "mprescripts") {
                order.push(0);
            }
            for (idx, child) in parent.children.iter().enumerate().take(post_end).skip(1) {
                if !matches!(child.tag.as_str(), "none" | "mprescripts") {
                    order.push(idx);
                }
            }
            Some(order)
        }
        _ => None,
    }
}

/// Returns `true` if `node`'s outer leading/trailing edge aligns directly with its outer child.
fn has_transparent_edge(node: &Node) -> bool {
    (node.is_row() && node.tag != "msqrt")
        || matches!(
            node.tag.as_str(),
            "mstyle" | "mpadded" | "mphantom" | "msup" | "msub" | "msubsup"
        )
}
