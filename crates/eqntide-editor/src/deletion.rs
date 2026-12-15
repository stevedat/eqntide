//! Structural backspace, forward delete, empty-token pruning, and slot deletion.
//!
//! Deletion follows two-step ("A2") safety for empty structural slots: pressing
//! Backspace/Delete inside an empty slot first selects the enclosing structure
//! (or removes an empty multi-row table row), and a second press deletes it.

use eqntide::MathNode;
use unicode_segmentation::UnicodeSegmentation;

use crate::editing::{char_byte_offset, Editor};
use crate::navigation::{Caret, Move};
use crate::node::{
    clear_as_tag, import_math_node, is_big_op_glyph, is_big_op_script_tag,
    is_binary_slot_template_row, is_effectively_empty, is_empty_fence_gap, is_fence_mrow,
    is_fenced_eval_bar_base, is_sole_in_fence_segment, is_structure_tag, is_style_wrapper_tag,
    is_variable_arity_container, Node, NodeId,
};
use crate::structures::row_end_caret;

impl Editor {
    /// Deletes the active selection or the character/element adjacent to the caret.
    ///
    /// When `backward` is `true` (Backspace), deletes to the left; when `false` (Delete),
    /// deletes to the right.
    pub fn delete(&mut self, backward: bool) {
        self.transact(|editor| {
            if editor.erase_selection().is_some() {
                return;
            }
            let caret = editor.caret();
            let Some(node) = editor.node(caret.node) else {
                return;
            };
            if node.is_token() {
                let char_count = node.text.chars().count();
                if (backward && caret.offset > 0) || (!backward && caret.offset < char_count) {
                    let (del_start, del_end) = if node.tag == "mtext" {
                        grapheme_delete_range(&node.text, caret.offset, backward).unwrap_or_else(
                            || {
                                if backward {
                                    (caret.offset - 1, caret.offset)
                                } else {
                                    (caret.offset, caret.offset + 1)
                                }
                            },
                        )
                    } else if backward {
                        (caret.offset - 1, caret.offset)
                    } else {
                        (caret.offset, caret.offset + 1)
                    };
                    let is_fence = node.is_fence_delimiter();
                    let Some(node) = editor.state.root.find_mut(caret.node) else {
                        return;
                    };
                    node.text.replace_range(
                        char_byte_offset(&node.text, del_start)
                            ..char_byte_offset(&node.text, del_end),
                        "",
                    );
                    let now_empty = node.text.is_empty() && !is_fence;
                    editor.state.caret.offset = del_start;
                    if now_empty {
                        editor.prune_empty_token(caret.node, backward);
                    }
                    return;
                }
                if char_count == 0 && !node.is_fence_delimiter() {
                    if let Some(mut path) = editor.path(caret.node) {
                        if let Some(child_idx) = path.pop() {
                            if let Some(parent_id) = editor.id_at_path(&path) {
                                if editor.node(parent_id).is_some_and(is_effectively_empty) {
                                    editor.handle_empty_slot_delete(parent_id, backward);
                                    return;
                                }
                                if editor
                                    .node(parent_id)
                                    .is_some_and(is_variable_arity_container)
                                {
                                    if let Some(parent) = editor.state.root.find_mut(parent_id) {
                                        if child_idx < parent.children.len() {
                                            parent.children.remove(child_idx);
                                            editor.state.caret = Caret {
                                                node: parent_id,
                                                offset: child_idx,
                                            };
                                            editor.delete_from_row_caret(
                                                parent_id, child_idx, backward,
                                            );
                                            return;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some((parent_id, adj_idx)) =
                    editor.adjacent_row_sibling(caret.node, backward)
                {
                    if editor
                        .node(parent_id)
                        .and_then(|parent| parent.children.get(adj_idx))
                        .is_some_and(|child| !child.is_fence_delimiter())
                    {
                        editor.delete_adjacent_node_or_char(parent_id, adj_idx, backward);
                        return;
                    }
                }
                editor.move_caret(if backward { Move::Left } else { Move::Right }, false);
            } else if is_variable_arity_container(node) {
                editor.delete_from_row_caret(caret.node, caret.offset, backward);
            }
        });
    }

    /// Removes an emptied non-fence token from its parent row and places the caret on an adjacent token or row slot.
    pub(crate) fn prune_empty_token(&mut self, token_id: NodeId, backward: bool) {
        let Some(mut path) = self.path(token_id) else {
            return;
        };
        let Some(child_idx) = path.pop() else {
            return;
        };
        let Some(parent_id) = self.id_at_path(&path) else {
            return;
        };
        let Some(parent_is_var_arity) = self.node(parent_id).map(is_variable_arity_container)
        else {
            return;
        };
        if !parent_is_var_arity {
            let Some(parent) = self.state.root.find_mut(parent_id) else {
                return;
            };
            if child_idx < parent.children.len() {
                clear_as_tag(&mut parent.children[child_idx], "mrow");
                self.state.caret = Caret {
                    node: parent.children[child_idx].id,
                    offset: 0,
                };
            }
            return;
        }
        let Some(parent) = self.state.root.find_mut(parent_id) else {
            return;
        };
        if child_idx >= parent.children.len() {
            return;
        }
        parent.children.remove(child_idx);
        if is_style_wrapper_tag(&parent.tag) && parent.children.is_empty() {
            self.cleanup_after_row_removal(parent_id, 0);
            return;
        }
        if is_fence_mrow(parent) && is_empty_fence_gap(&parent.children, child_idx) {
            let placeholder = import_math_node(&MathNode::new("mrow"), &mut self.next_id);
            let placeholder_id = placeholder.id;
            parent.children.insert(child_idx, placeholder);
            self.state.caret = Caret {
                node: placeholder_id,
                offset: 0,
            };
            return;
        }
        let is_style_parent = is_style_wrapper_tag(&parent.tag);
        let new_caret = if backward
            && child_idx > 0
            && parent
                .children
                .get(child_idx - 1)
                .is_some_and(|node| node.is_token() && !node.is_fence_delimiter())
        {
            let prev = &parent.children[child_idx - 1];
            Caret {
                node: prev.id,
                offset: prev.text.chars().count(),
            }
        } else if !backward
            && parent
                .children
                .get(child_idx)
                .is_some_and(|node| node.is_token() && !node.is_fence_delimiter())
        {
            Caret {
                node: parent.children[child_idx].id,
                offset: 0,
            }
        } else {
            let fallback = Caret {
                node: parent_id,
                offset: child_idx.min(parent.children.len()),
            };
            if is_style_parent {
                self.canonicalize_caret(fallback).unwrap_or(fallback)
            } else {
                fallback
            }
        };
        self.state.caret = new_caret;
    }

    /// Returns the enclosing single-child fence `<mrow>` if `table_id` is wrapped in one, otherwise `table_id`.
    pub(crate) fn enclosing_structure_for_table(&self, table_id: NodeId) -> NodeId {
        let Some(mut path) = self.path(table_id) else {
            return table_id;
        };
        if path.pop().is_some() {
            let parent = self.root().at(&path);
            if is_fence_mrow(parent)
                && parent
                    .children
                    .iter()
                    .filter(|child| !child.is_fence_delimiter())
                    .count()
                    == 1
            {
                return parent.id;
            }
        }
        table_id
    }

    /// Removes `target_id` from a row parent or clears it to an empty `<mrow>` slot in a fixed-arity parent.
    pub(crate) fn remove_node_and_place_caret(&mut self, target_id: NodeId) {
        let Some(mut path) = self.path(target_id) else {
            return;
        };
        let Some(child_idx) = path.pop() else {
            return;
        };
        let Some(parent_id) = self.id_at_path(&path) else {
            return;
        };
        let Some(parent) = self.state.root.find_mut(parent_id) else {
            return;
        };
        if is_variable_arity_container(parent) {
            parent.children.remove(child_idx);
            self.cleanup_after_row_removal(parent_id, child_idx);
        } else {
            clear_as_tag(&mut parent.children[child_idx], "mrow");
            self.state.caret = Caret {
                node: parent.children[child_idx].id,
                offset: 0,
            };
        }
        self.state.anchor = None;
    }

    /// Handles deletion when the caret sits directly on a row container (`math`, `mrow`, `mtd`, `msqrt`).
    fn delete_from_row_caret(&mut self, row_id: NodeId, offset: usize, backward: bool) {
        let Some(row) = self.node(row_id) else {
            return;
        };
        let index = if backward {
            offset.checked_sub(1)
        } else {
            Some(offset)
        };
        if let Some(index) = index.filter(|idx| *idx < row.children.len()) {
            let child_is_fence = row.children[index].is_fence_delimiter();
            if child_is_fence {
                let empty_fence_content = row
                    .children
                    .iter()
                    .filter(|child| !child.is_fence_delimiter())
                    .all(is_effectively_empty);
                if empty_fence_content && is_fence_mrow(row) {
                    let target_id = self.eval_bar_parent_for_fence(row_id).unwrap_or(row_id);
                    self.select_node(target_id);
                } else {
                    self.move_caret(if backward { Move::Left } else { Move::Right }, false);
                }
            } else {
                self.delete_adjacent_node_or_char(row_id, index, backward);
            }
            return;
        }
        if is_effectively_empty(row) {
            self.handle_empty_slot_delete(row_id, backward);
        } else if let Some((outer_row_id, outer_adj_idx)) =
            self.climb_plain_row_boundary(row_id, backward)
        {
            if self
                .node(outer_row_id)
                .and_then(|parent| parent.children.get(outer_adj_idx))
                .is_some_and(|child| !child.is_fence_delimiter())
            {
                self.delete_adjacent_node_or_char(outer_row_id, outer_adj_idx, backward);
            } else {
                self.move_caret(if backward { Move::Left } else { Move::Right }, false);
            }
        } else {
            self.move_caret(if backward { Move::Left } else { Move::Right }, false);
        }
    }

    /// Deletes one character from an adjacent multi-char token, or removes the whole child node.
    fn delete_adjacent_node_or_char(&mut self, row_id: NodeId, index: usize, backward: bool) {
        let Some(row) = self.state.root.find_mut(row_id) else {
            return;
        };
        let Some(child) = row.children.get_mut(index) else {
            return;
        };
        if child.is_token() && !child.is_fence_delimiter() {
            if child.tag == "mtext" {
                let grapheme_count = child.text.graphemes(true).count();
                if grapheme_count > 1 {
                    let char_count = child.text.chars().count();
                    let offset = if backward { char_count } else { 0 };
                    if let Some((del_start, del_end)) =
                        grapheme_delete_range(&child.text, offset, backward)
                    {
                        child.text.replace_range(
                            char_byte_offset(&child.text, del_start)
                                ..char_byte_offset(&child.text, del_end),
                            "",
                        );
                        self.state.caret = Caret {
                            node: child.id,
                            offset: del_start,
                        };
                        return;
                    }
                }
            } else {
                let char_count = child.text.chars().count();
                if char_count > 1 {
                    let delete_idx = if backward { char_count - 1 } else { 0 };
                    child.text.replace_range(
                        char_byte_offset(&child.text, delete_idx)
                            ..char_byte_offset(&child.text, delete_idx + 1),
                        "",
                    );
                    self.state.caret = Caret {
                        node: child.id,
                        offset: if backward { char_count - 1 } else { 0 },
                    };
                    return;
                }
            }
        }
        row.children.remove(index);
        if self.node(row_id).is_some_and(|updated| {
            (updated.tag == "mrow" || is_style_wrapper_tag(&updated.tag))
                && !is_fence_mrow(updated)
                && is_effectively_empty(updated)
        }) {
            self.cleanup_after_row_removal(row_id, index);
            return;
        }
        let Some(row) = self.node(row_id) else {
            return;
        };
        if backward
            && index > 0
            && row
                .children
                .get(index - 1)
                .is_some_and(|node| node.is_token() && !node.is_fence_delimiter())
        {
            let prev = &row.children[index - 1];
            self.state.caret = Caret {
                node: prev.id,
                offset: prev.text.chars().count(),
            };
        } else if !backward
            && row
                .children
                .get(index)
                .is_some_and(|node| node.is_token() && !node.is_fence_delimiter())
        {
            self.state.caret = Caret {
                node: row.children[index].id,
                offset: 0,
            };
        } else {
            self.cleanup_after_row_removal(row_id, index);
        }
    }

    /// Finds the immediate row sibling adjacent to `node_id` in the delete direction, climbing plain `<mrow>` and style wrappers.
    fn adjacent_row_sibling(&self, node_id: NodeId, backward: bool) -> Option<(NodeId, usize)> {
        let mut path = self.path(node_id)?;
        let child_idx = path.pop()?;
        let parent_id = self.id_at_path(&path)?;
        let parent = self.node(parent_id)?;
        if !is_variable_arity_container(parent) {
            return None;
        }
        let adj = if backward {
            child_idx.checked_sub(1)
        } else {
            (child_idx + 1 < parent.children.len()).then_some(child_idx + 1)
        };
        if let Some(idx) = adj {
            return Some((parent_id, idx));
        }
        self.climb_plain_row_boundary(parent_id, backward)
    }

    /// Walks up through non-fence `<mrow>` and style wrappers until finding a sibling in an enclosing container.
    fn climb_plain_row_boundary(
        &self,
        mut row_id: NodeId,
        backward: bool,
    ) -> Option<(NodeId, usize)> {
        loop {
            let current = self.node(row_id)?;
            if !is_plain_row_or_style_wrapper(current) {
                return None;
            }
            let mut path = self.path(row_id)?;
            let child_idx = path.pop()?;
            let parent_id = self.id_at_path(&path)?;
            let parent = self.node(parent_id)?;
            if !is_variable_arity_container(parent) {
                return None;
            }
            let adj = if backward {
                child_idx.checked_sub(1)
            } else {
                (child_idx + 1 < parent.children.len()).then_some(child_idx + 1)
            };
            if let Some(idx) = adj {
                return Some((parent_id, idx));
            }
            row_id = parent_id;
        }
    }

    /// Applies empty-slot deletion rules: big-operator trailing/limit slots, enclosing structures, or matrix rows.
    fn handle_empty_slot_delete(&mut self, slot_id: NodeId, backward: bool) {
        if let Some(target) = self.bigop_target_for_empty_slot(slot_id) {
            self.select_delete_target(target);
            return;
        }
        if let Some(target) = self.bigop_target_from_limit_slot(slot_id) {
            self.select_delete_target(target);
            return;
        }
        if let Some(struct_id) = self.enclosing_structure_impl(slot_id, true) {
            self.select_node(struct_id);
            return;
        }
        if let Some((table_id, row_idx, cols)) = self.enclosing_table_row() {
            let Some(table) = self.node(table_id) else {
                return;
            };
            let rows_len = table.children.len();
            let Some(row) = table.children.get(row_idx) else {
                return;
            };
            let row_empty = row.children.iter().all(is_effectively_empty);
            if rows_len >= 2 {
                if row_empty {
                    self.try_remove_empty_table_row(backward);
                } else if cols >= 2 {
                    let first_cell_id = row.children[0].id;
                    let end_caret = row_end_caret(row);
                    self.state.anchor = Some(Caret {
                        node: first_cell_id,
                        offset: 0,
                    });
                    self.state.caret = end_caret;
                }
            } else if row_empty {
                let target = self.enclosing_structure_for_table(table_id);
                self.select_node(target);
            } else if cols >= 2 {
                let first_cell_id = row.children[0].id;
                let end_caret = row_end_caret(row);
                self.state.anchor = Some(Caret {
                    node: first_cell_id,
                    offset: 0,
                });
                self.state.caret = end_caret;
            }
            return;
        }
        if let Some(struct_id) = self.enclosing_structure_impl(slot_id, false) {
            self.select_node(struct_id);
        }
    }

    /// Returns `true` when `slot_id` is an empty structural `<mrow/>` placeholder inside a row container
    /// (big-operator trailing slot, sole fence segment slot, or `{#?}/{#?}` / `\lim_{#? \to #?}` slot).
    pub(crate) fn is_preserved_row_placeholder(&self, slot_id: NodeId) -> bool {
        if self.bigop_target_for_empty_slot(slot_id).is_some() {
            return true;
        }
        let Some(slot) = self.node(slot_id) else {
            return false;
        };
        if slot.tag != "mrow" || is_fence_mrow(slot) || !is_effectively_empty(slot) {
            return false;
        }
        let Some(mut path) = self.path(slot_id) else {
            return false;
        };
        let Some(child_idx) = path.pop() else {
            return false;
        };
        let Some(parent_id) = self.id_at_path(&path) else {
            return false;
        };
        let Some(parent) = self.node(parent_id) else {
            return false;
        };
        if is_fence_mrow(parent) {
            return is_sole_in_fence_segment(&parent.children, child_idx);
        }
        is_binary_slot_template_row(parent) && (child_idx == 0 || child_idx == 2)
    }

    /// Selects either a single node or a contiguous child span within its parent container.
    fn select_delete_target(&mut self, target: DeleteSelectionTarget) {
        match target {
            DeleteSelectionTarget::Node(id) => self.select_node(id),
            DeleteSelectionTarget::Span {
                container,
                start,
                end,
            } => {
                self.state.anchor = Some(Caret {
                    node: container,
                    offset: start,
                });
                self.state.caret = Caret {
                    node: container,
                    offset: end,
                };
            }
        }
    }

    /// Detects an empty trailing operand `<mrow/>` immediately following a big-operator sibling.
    fn bigop_target_for_empty_slot(&self, slot_id: NodeId) -> Option<DeleteSelectionTarget> {
        let mut current_id = slot_id;
        loop {
            let current = self.node(current_id)?;
            if !is_plain_row_or_style_wrapper(current) || !is_effectively_empty(current) {
                return None;
            }
            let mut path = self.path(current_id)?;
            let child_idx = path.pop()?;
            let parent_id = self.id_at_path(&path)?;
            let parent = self.node(parent_id)?;
            if !is_variable_arity_container(parent) {
                return None;
            }
            if child_idx > 0 && is_big_op_node(&parent.children[child_idx - 1]) {
                if parent.children.len() == 2 && is_plain_row_or_style_wrapper(parent) {
                    return Some(DeleteSelectionTarget::Node(
                        self.outermost_single_style_wrapper(parent_id),
                    ));
                }
                return Some(DeleteSelectionTarget::Span {
                    container: parent_id,
                    start: child_idx - 1,
                    end: child_idx + 1,
                });
            }
            current_id = parent_id;
        }
    }

    /// Selects a big-operator node together with its trailing empty `<mrow/>` when both
    /// sit directly inside a multi-child row and deletion begins from an empty limit slot.
    fn bigop_target_from_limit_slot(&self, slot_id: NodeId) -> Option<DeleteSelectionTarget> {
        let struct_id = self.enclosing_structure_impl(slot_id, true)?;
        let struct_node = self.node(struct_id)?;
        if !is_big_op_script_tag(&struct_node.tag) || !is_big_op_node(struct_node) {
            return None;
        }
        let mut path = self.path(struct_id)?;
        let big_idx = path.pop()?;
        let parent_id = self.id_at_path(&path)?;
        let parent = self.node(parent_id)?;
        if !is_variable_arity_container(parent) {
            return None;
        }
        // Two-child `<mrow>`/`<mstyle>` wrappers select `struct_id` alone so
        // `cleanup_after_row_removal` prunes the wrapper and trailing empty slot.
        if parent.children.len() == 2 && is_plain_row_or_style_wrapper(parent) {
            return None;
        }
        let next = parent.children.get(big_idx + 1)?;
        is_plain_empty_mrow(next).then_some(DeleteSelectionTarget::Span {
            container: parent_id,
            start: big_idx,
            end: big_idx + 2,
        })
    }

    /// Walks up through single-child style wrappers (`mstyle`, `mpadded`, `mphantom`) above `node_id`.
    fn outermost_single_style_wrapper(&self, mut node_id: NodeId) -> NodeId {
        while let Some(mut path) = self.path(node_id) {
            let Some(_) = path.pop() else {
                break;
            };
            let Some(parent_id) = self.id_at_path(&path) else {
                break;
            };
            let Some(parent) = self.node(parent_id) else {
                break;
            };
            if is_style_wrapper_tag(&parent.tag) && parent.children.len() == 1 {
                node_id = parent_id;
            } else {
                break;
            }
        }
        node_id
    }

    /// Returns the enclosing script/evaluation-bar node when `fence_id` is its eval-bar base `<mrow>`.
    fn eval_bar_parent_for_fence(&self, fence_id: NodeId) -> Option<NodeId> {
        let fence = self.node(fence_id)?;
        if !is_fenced_eval_bar_base(fence) {
            return None;
        }
        let path = self.path(fence_id)?;
        self.script_parent_if_base_at(&path)
    }

    /// Returns the parent `<msub>`/`<msup>`/`<msubsup>` ID if `path` points to its base (`children[0]`).
    fn script_parent_if_base_at(&self, path: &[usize]) -> Option<NodeId> {
        if path.last().copied() != Some(0) || path.is_empty() {
            return None;
        }
        let parent = self.root().at(&path[..path.len() - 1]);
        matches!(parent.tag.as_str(), "msub" | "msup" | "msubsup").then_some(parent.id)
    }

    /// Finds the nearest enclosing structural container, table/fence, or `<msqrt>` above `slot_id`.
    fn enclosing_structure_impl(&self, slot_id: NodeId, stop_at_table: bool) -> Option<NodeId> {
        let node = self.node(slot_id)?;
        if node.tag == "msqrt" {
            return Some(node.id);
        }
        let mut path = self.path(slot_id)?;
        while path.pop().is_some() {
            let ancestor = self.root().at(&path);
            if ancestor.tag == "math" {
                return None;
            }
            if stop_at_table && matches!(ancestor.tag.as_str(), "mtable" | "mtr" | "mtd") {
                return None;
            }
            if ancestor.tag == "mtable" {
                return Some(self.enclosing_structure_for_table(ancestor.id));
            }
            if is_fenced_eval_bar_base(ancestor) && self.script_parent_if_base_at(&path).is_some() {
                continue;
            }
            if is_structure_tag(&ancestor.tag) || is_fence_mrow(ancestor) {
                return Some(ancestor.id);
            }
        }
        None
    }
}

/// Target produced by empty-slot selection-first deletion.
enum DeleteSelectionTarget {
    Node(NodeId),
    Span {
        container: NodeId,
        start: usize,
        end: usize,
    },
}

/// Returns `true` if `node` is a plain non-fence `<mrow>` or transparent style wrapper.
fn is_plain_row_or_style_wrapper(node: &Node) -> bool {
    (node.tag == "mrow" || is_style_wrapper_tag(&node.tag)) && !is_fence_mrow(node)
}

/// Returns `true` if `node` is an empty non-fence `<mrow>` placeholder slot.
fn is_plain_empty_mrow(node: &Node) -> bool {
    node.tag == "mrow" && !is_fence_mrow(node) && is_effectively_empty(node)
}

/// Returns `true` if `node` is a bare big-operator `<mo>` or script/limit node over one.
fn is_big_op_node(node: &Node) -> bool {
    let inner = unwrap_single_transparent(node);
    if is_big_op_token(inner) {
        return true;
    }
    is_big_op_script_tag(&inner.tag)
        && inner
            .children
            .first()
            .is_some_and(|base| is_big_op_token(unwrap_single_transparent(base)))
}

/// Unwraps single-child non-fence `<mrow>` and style wrappers around a node or operator base.
fn unwrap_single_transparent(mut node: &Node) -> &Node {
    while is_plain_row_or_style_wrapper(node) && node.children.len() == 1 {
        node = &node.children[0];
    }
    node
}

/// Returns `true` if `node` is an `<mo>` whose trimmed single glyph is a big operator or integral.
fn is_big_op_token(node: &Node) -> bool {
    node.tag == "mo" && is_big_op_glyph(&node.text)
}

/// Returns the `(start_char, end_char)` range of the extended grapheme cluster adjacent to
/// `offset` in `<mtext>` `text` (to the left when `backward`, to the right otherwise).
fn grapheme_delete_range(text: &str, offset: usize, backward: bool) -> Option<(usize, usize)> {
    let mut start = 0usize;
    for grapheme in text.graphemes(true) {
        let end = start + grapheme.chars().count();
        if backward {
            if offset > start && offset <= end {
                return Some((start, end));
            }
        } else if offset >= start && offset < end {
            return Some((start, end));
        }
        start = end;
    }
    None
}
