use super::*;

#[test]
fn import_is_lossless_including_unknown_nodes() {
    let math = MathNode::parse("<math display=\"inline\"><mfrac bevelled=\"true\"><mi mathvariant=\"bold\">αβ</mi><unknown foo=\"bar\"><mi>x</mi></unknown></mfrac></math>").unwrap();
    assert_eq!(Editor::new(&math).math(), math);
}

#[test]
fn unicode_edits_use_char_boundaries() {
    let mut editor = Editor::new(&MathNode::with_children(
        "math",
        vec![MathNode::leaf("mtext", "αβγδε ζηθι")],
    ));
    let id = editor.root().children[0].id;
    editor.set_caret(
        Caret {
            node: id,
            offset: 5,
        },
        false,
    );
    editor.insert_text("α");
    editor.delete(true);
    assert_eq!(editor.math().children[0].text, "αβγδε ζηθι");
}

#[test]
fn deleting_a_fixed_slot_keeps_valid_arity() {
    let mut editor =
        Editor::new(&MathNode::parse("<math><mfrac><mi>a</mi><mi>b</mi></mfrac></math>").unwrap());
    let numerator = editor.root().children[0].children[0].id;
    editor.select_node(numerator);
    editor.delete(true);
    assert_eq!(editor.math().children[0].children.len(), 2);
    assert_eq!(editor.math().children[0].children[1].text, "b");
}

mod regression_tests {
    use eqntide::MathNode;

    use crate::*;

    #[test]
    fn scripts_take_the_previous_base_and_undo_is_one_transaction() {
        let mut editor = Editor::default();
        editor.insert_text("x");
        let before = editor.math();
        let msup =
            MathNode::with_children("msup", vec![MathNode::new("mrow"), MathNode::new("mrow")]);
        // Explicit `insert_template` without selection inserts empty placeholders.
        editor.insert_template(&msup);
        assert_eq!(editor.math().children.len(), 2);
        assert!(editor.math().children[1].children[0].children.is_empty());
        editor.undo();
        assert_eq!(editor.math(), before);

        // Inline shorthand `insert_template_wrapping_previous` attaches `x` as base.
        editor.insert_template_wrapping_previous(&msup);
        editor.insert_text("2");
        assert_eq!(editor.math().children.len(), 1);
        assert_eq!(editor.math().children[0].tag, "msup");
        assert_eq!(editor.math().children[0].children[0].children[0].text, "x");
        editor.undo();
        editor.undo();
        assert_eq!(editor.math(), before);
    }

    #[test]
    fn operators_pasted_inside_an_identifier_become_operator_nodes() {
        let mut editor = Editor::new(&MathNode::with_children(
            "math",
            vec![MathNode::leaf("mi", "xy")],
        ));
        let id = editor.root().children[0].id;
        editor.set_caret(
            Caret {
                node: id,
                offset: 1,
            },
            false,
        );
        editor.insert_text("+2");
        let math = editor.math();
        let parts = &math.children;
        assert_eq!(
            parts
                .iter()
                .map(|test_node| test_node.tag.as_str())
                .collect::<Vec<_>>(),
            ["mi", "mo", "mn", "mi"]
        );
        editor.undo();
        assert_eq!(editor.math().children[0].text, "xy");
    }

    #[test]
    fn shrinking_matrix_restores_caret_to_a_surviving_cell() {
        let mut editor = Editor::new(
            &MathNode::parse(
                "<math><mtable><mtr><mtd/><mtd/></mtr><mtr><mtd/><mtd/></mtr></mtable></math>",
            )
            .unwrap(),
        );
        let id = editor.root().children[0].children[1].children[1].id;
        editor.set_caret(
            Caret {
                node: id,
                offset: 0,
            },
            false,
        );
        assert!(editor.shrink_matrix(false));
        assert!(editor.node(editor.caret().node).is_some());
        assert!(editor.shrink_matrix(true));
        assert!(!editor.shrink_matrix(true));
        assert!(!editor.shrink_matrix(false));
        editor.undo();
        editor.undo();
        assert_eq!(editor.math().children[0].children.len(), 2);
    }

    #[test]
    fn untrusted_imports_have_a_depth_limit() {
        let mut math = MathNode::leaf("mi", "x");
        for _ in 0..260 {
            math = MathNode::with_children("mrow", vec![math]);
        }
        assert!(Editor::try_new(&math).is_err());
    }

    #[test]
    fn slash_fraction_takes_previous_expression_into_numerator() {
        let mut editor = Editor::default();
        editor.insert_text("x");
        editor.insert_template_wrapping_previous(&MathNode::with_children(
            "mfrac",
            vec![MathNode::new("mrow"), MathNode::new("mrow")],
        ));
        let math = editor.math();
        assert_eq!(math.children.len(), 1);
        assert_eq!(math.children[0].children[0].children[0].text, "x");
        assert!(editor
            .node(editor.caret().node)
            .unwrap()
            .children
            .is_empty());
    }

    #[test]
    fn empty_or_out_of_bounds_selection_never_panics() {
        let mut editor = Editor::default();
        let root = editor.root().id;
        // Simulating selection on empty root with out-of-bounds offset
        editor.state.anchor = Some(Caret {
            node: root,
            offset: 0,
        });
        editor.state.caret = Caret {
            node: root,
            offset: 1,
        };
        assert!(editor.selected_ids().is_empty());
        assert!(editor.selected_math().is_none());
        assert!(editor.erase_selection().is_none());
    }

    #[test]
    fn editing_at_fence_boundaries_keeps_delimiters_as_direct_row_siblings() {
        let fence = |left: &str, right: &str| {
            let mut l = MathNode::leaf("mo", left);
            l.set_attr("stretchy", "true");
            l.set_attr("form", "prefix");
            let mut r = MathNode::leaf("mo", right);
            r.set_attr("stretchy", "true");
            r.set_attr("form", "postfix");
            MathNode::with_children(
                "math",
                vec![MathNode::with_children(
                    "mrow",
                    vec![l, MathNode::new("mrow"), r],
                )],
            )
        };

        for (left, right) in [("∥", "∥"), ("(", ")")] {
            let mut editor = Editor::new(&fence(left, right));
            let inner_id = editor.root().children[0].children[1].id;
            editor.set_caret(
                Caret {
                    node: inner_id,
                    offset: 0,
                },
                false,
            );
            editor.insert_template(&MathNode::with_children(
                "mfrac",
                vec![MathNode::new("mrow"), MathNode::new("mrow")],
            ));
            editor.insert_text("1");
            editor.move_caret(Move::NextPlaceholder, false);
            editor.insert_text("2");

            // Typing `x` at the left boundary of the closing fence must insert into the fence mrow.
            let right_id = editor.root().children[0].children[2].id;
            editor.set_caret(
                Caret {
                    node: right_id,
                    offset: 0,
                },
                false,
            );
            editor.insert_text("x");
            // Typing `+` at the right boundary of the closing fence must not corrupt the delimiter text.
            editor.set_caret(
                Caret {
                    node: right_id,
                    offset: 1,
                },
                false,
            );
            editor.insert_text("+");
            // Typing `a` at the left boundary of the opening fence must stay in the same row.
            let left_id = editor.root().children[0].children[0].id;
            editor.set_caret(
                Caret {
                    node: left_id,
                    offset: 0,
                },
                false,
            );
            editor.insert_text("a");

            let math = editor.math();
            let row = &math.children[0].children;
            assert_eq!(row[0].tag, "mi");
            assert_eq!(row[0].text, "a");
            assert_eq!(row[1].tag, "mo");
            assert_eq!(row[1].text, left);
            assert_eq!(row[1].attr("form"), Some("prefix"));
            assert_eq!(row[2].tag, "mrow");
            assert_eq!(row[3].tag, "mi");
            assert_eq!(row[3].text, "x");
            assert_eq!(row[4].tag, "mo");
            assert_eq!(row[4].text, right);
            assert_eq!(row[4].attr("form"), Some("postfix"));
            assert_eq!(row[5].tag, "mo");
            assert_eq!(row[5].text, "+");
        }
    }

    #[test]
    fn wrapping_scripts_or_fractions_at_fence_boundaries_does_not_steal_delimiter() {
        let mut l = MathNode::leaf("mo", "∥");
        l.set_attr("stretchy", "true");
        l.set_attr("form", "prefix");
        let mut r = MathNode::leaf("mo", "∥");
        r.set_attr("stretchy", "true");
        r.set_attr("form", "postfix");
        let mut editor = Editor::new(&MathNode::with_children(
            "math",
            vec![MathNode::with_children(
                "mrow",
                vec![l, MathNode::leaf("mi", "x"), r],
            )],
        ));
        let row_id = editor.root().children[0].id;
        let right_id = editor.root().children[0].children[2].id;
        let msup =
            MathNode::with_children("msup", vec![MathNode::new("mrow"), MathNode::new("mrow")]);
        let mfrac =
            MathNode::with_children("mfrac", vec![MathNode::new("mrow"), MathNode::new("mrow")]);

        // Caret on closing delimiter offset 1: pressing `^` must not steal `∥` into the base.
        editor.set_caret(
            Caret {
                node: right_id,
                offset: 1,
            },
            false,
        );
        editor.insert_template_wrapping_previous(&msup);
        // Caret right after opening delimiter in parent row: `/` must not steal `∥` into numerator.
        editor.set_caret(
            Caret {
                node: row_id,
                offset: 1,
            },
            false,
        );
        editor.insert_template_wrapping_previous(&mfrac);

        let math = editor.math();
        let row = &math.children[0].children;
        assert_eq!(row[0].tag, "mo");
        assert_eq!(row[0].text, "∥");
        assert_eq!(row[0].attr("form"), Some("prefix"));
        assert_eq!(row[1].tag, "mfrac");
        assert!(row[1].children[0].children.is_empty());
        assert_eq!(row[2].tag, "mi");
        assert_eq!(row[2].text, "x");
        assert_eq!(row[3].tag, "mo");
        assert_eq!(row[3].text, "∥");
        assert_eq!(row[3].attr("form"), Some("postfix"));
        assert_eq!(row[4].tag, "msup");
        assert!(row[4].children[0].children.is_empty());
    }

    #[test]
    fn insert_row_or_promote_fence_adds_row_below_caret_and_undoes_in_one_step() {
        let mut editor = Editor::new(
            &MathNode::parse(
                "<math><mtable columnalign=\"left\"><mtr><mtd><mi>a</mi></mtd></mtr><mtr><mtd><mi>b</mi></mtd></mtr></mtable></math>",
            )
            .unwrap(),
        );
        // Place caret inside row 0 cell (`a`).
        let row0_mi = editor.root().children[0].children[0].children[0].children[0].id;
        editor.set_caret(
            Caret {
                node: row0_mi,
                offset: 1,
            },
            false,
        );
        assert!(editor.insert_row_or_promote_fence());

        let math = editor.math();
        assert_eq!(math.children[0].children.len(), 3);
        assert_eq!(
            math.children[0].children[0].children[0].children[0].text,
            "a"
        );
        assert!(math.children[0].children[1].children[0].children.is_empty());
        assert_eq!(
            math.children[0].children[2].children[0].children[0].text,
            "b"
        );
        assert_eq!(
            editor.caret().node,
            editor.root().children[0].children[1].children[0].id
        );

        editor.undo();
        assert_eq!(editor.math().children[0].children.len(), 2);
        editor.redo();
        assert_eq!(editor.math().children[0].children.len(), 3);

        // Multi-column table and nested fraction inside a cell preserve column count.
        let mut multi = Editor::new(
            &MathNode::parse(
                "<math><mtable><mtr><mtd><mfrac><mi>x</mi><mi>y</mi></mfrac></mtd><mtd><mi>z</mi></mtd></mtr></mtable></math>",
            )
            .unwrap(),
        );
        let frac_num = multi.root().children[0].children[0].children[0].children[0].children[0].id;
        multi.set_caret(
            Caret {
                node: frac_num,
                offset: 0,
            },
            false,
        );
        assert!(multi.insert_row_or_promote_fence());
        assert_eq!(multi.math().children[0].children.len(), 2);
        assert_eq!(multi.math().children[0].children[1].children.len(), 2);

        // Outside a table or left fence: no-op.
        let mut plain = Editor::default();
        plain.insert_text("x");
        assert!(!plain.insert_row_or_promote_fence());
    }

    #[test]
    fn insert_row_or_promote_fence_promotes_single_sided_brace_and_bracket_only() {
        for open in ["{", "["] {
            let mut l = MathNode::leaf("mo", open);
            l.set_attr("stretchy", "true");
            l.set_attr("form", "prefix");
            let mut r = MathNode::leaf("mo", "");
            r.set_attr("stretchy", "true");
            r.set_attr("form", "postfix");
            let tpl = MathNode::with_children("mrow", vec![l, MathNode::new("mrow"), r]);

            // Non-empty single-slot left fence promotes to 2x1 left-aligned table.
            let mut editor = Editor::default();
            editor.insert_template(&tpl);
            editor.insert_text("x+2=1");
            assert!(editor.insert_row_or_promote_fence());
            let math = editor.math();
            let fence_row = &math.children[0].children;
            assert_eq!(fence_row[0].text, open);
            assert_eq!(fence_row[1].tag, "mtable");
            assert_eq!(fence_row[1].attr("columnalign"), Some("left"));
            assert_eq!(fence_row[1].children.len(), 2);
            assert_eq!(fence_row[1].children[0].children[0].children.len(), 5);
            assert!(fence_row[1].children[1].children[0].children.is_empty());
            assert_eq!(fence_row[2].text, "");
            assert_eq!(
                editor.caret().node,
                editor.root().children[0].children[1].children[1].children[0].id
            );

            // Undo restores the single-slot fenced expression in one step.
            editor.undo();
            assert_eq!(editor.math().children[0].children[1].tag, "mrow");

            // Empty slot also promotes cleanly.
            let mut empty = Editor::default();
            empty.insert_template(&tpl);
            assert!(empty.insert_row_or_promote_fence());
            assert_eq!(empty.math().children[0].children[1].tag, "mtable");
            assert_eq!(empty.math().children[0].children[1].children.len(), 2);
        }

        // Paired fences `( x )` or `{ x }` and one-sided `(` must not promote.
        for (open, close) in [("{", "}"), ("[", "]"), ("(", "")] {
            let mut l = MathNode::leaf("mo", open);
            l.set_attr("stretchy", "true");
            l.set_attr("form", "prefix");
            let mut r = MathNode::leaf("mo", close);
            r.set_attr("stretchy", "true");
            r.set_attr("form", "postfix");
            let mut editor = Editor::default();
            editor.insert_template(&MathNode::with_children(
                "mrow",
                vec![l, MathNode::new("mrow"), r],
            ));
            editor.insert_text("x");
            assert!(!editor.insert_row_or_promote_fence());
        }
    }

    #[test]
    fn backspace_and_delete_remove_empty_table_rows_and_guard_nonempty_or_single_row() {
        // 3-row system: row 0 = `a`, row 1 = empty, row 2 = `b`.
        let mut editor = Editor::new(
            &MathNode::parse(
                "<math><mtable columnalign=\"left\"><mtr><mtd><mi>a</mi></mtd></mtr><mtr><mtd/></mtr><mtr><mtd><mi>b</mi></mtd></mtr></mtable></math>",
            )
            .unwrap(),
        );
        // Backspace in middle empty row removes row 1 and moves caret to end of row 0 (`a|`).
        let row1_cell = editor.root().children[0].children[1].children[0].id;
        editor.set_caret(
            Caret {
                node: row1_cell,
                offset: 0,
            },
            false,
        );
        editor.delete(true);
        assert_eq!(editor.math().children[0].children.len(), 2);
        assert_eq!(
            editor.math().children[0].children[0].children[0].children[0].text,
            "a"
        );
        assert_eq!(
            editor.math().children[0].children[1].children[0].children[0].text,
            "b"
        );
        let row0_mi = editor.root().children[0].children[0].children[0].children[0].id;
        assert_eq!(
            editor.caret(),
            Caret {
                node: row0_mi,
                offset: 1
            }
        );

        // Undo restores row 1 in one step; Delete removes row 1 and moves caret to start of row 2 (`|b`).
        editor.undo();
        assert_eq!(editor.math().children[0].children.len(), 3);
        editor.delete(false);
        assert_eq!(editor.math().children[0].children.len(), 2);
        let row1_mi_b = editor.root().children[0].children[1].children[0].children[0].id;
        assert_eq!(
            editor.caret(),
            Caret {
                node: row1_mi_b,
                offset: 0
            }
        );
        editor.redo();
        assert_eq!(editor.math().children[0].children.len(), 2);

        // Removing the first row when empty moves caret to start of new first row;
        // removing the last row when empty moves caret to end of previous row.
        let mut edges = Editor::new(
            &MathNode::parse(
                "<math><mtable><mtr><mtd/></mtr><mtr><mtd><mi>m</mi></mtd></mtr><mtr><mtd/></mtr></mtable></math>",
            )
            .unwrap(),
        );
        let first_cell = edges.root().children[0].children[0].children[0].id;
        edges.set_caret(
            Caret {
                node: first_cell,
                offset: 0,
            },
            false,
        );
        edges.delete(true);
        assert_eq!(edges.math().children[0].children.len(), 2);
        let new_first_mi = edges.root().children[0].children[0].children[0].children[0].id;
        assert_eq!(
            edges.caret(),
            Caret {
                node: new_first_mi,
                offset: 0
            }
        );
        let last_cell = edges.root().children[0].children[1].children[0].id;
        edges.set_caret(
            Caret {
                node: last_cell,
                offset: 0,
            },
            false,
        );
        edges.delete(false);
        assert_eq!(edges.math().children[0].children.len(), 1);
        assert_eq!(
            edges.caret(),
            Caret {
                node: new_first_mi,
                offset: 1
            }
        );

        // Single-row non-empty table: Backspace at start of cell moves out without removing row;
        // single-row empty table uses A2 (selects table first, then deletes on second press).
        let only_cell = edges.root().children[0].children[0].children[0].id;
        edges.set_caret(
            Caret {
                node: only_cell,
                offset: 0,
            },
            false,
        );
        edges.delete(true);
        assert_eq!(edges.math().children[0].children.len(), 1);

        let mut single_empty = Editor::new(
            &MathNode::parse("<math><mtable><mtr><mtd/></mtr></mtable></math>").unwrap(),
        );
        let table_id = single_empty.root().children[0].id;
        let single_cell = single_empty.root().children[0].children[0].children[0].id;
        single_empty.set_caret(
            Caret {
                node: single_cell,
                offset: 0,
            },
            false,
        );
        single_empty.delete(true);
        assert_eq!(single_empty.selected_ids(), vec![table_id]);
        assert_eq!(single_empty.math().children[0].children.len(), 1);
        single_empty.delete(true);
        assert!(single_empty.math().children.is_empty());

        // Multi-column row where another cell has content: first Backspace/Delete selects the row
        // with caret at row end; second press removes the row.
        let mut multi = Editor::new(
            &MathNode::parse(
                "<math><mtable><mtr><mtd><mi>x</mi></mtd><mtd><mi>y</mi></mtd></mtr><mtr><mtd/><mtd><mi>z</mi></mtd></mtr></mtable></math>",
            )
            .unwrap(),
        );
        let empty_left = multi.root().children[0].children[1].children[0].id;
        let right_cell = multi.root().children[0].children[1].children[1].id;
        let right_mi = multi.root().children[0].children[1].children[1].children[0].id;
        multi.set_caret(
            Caret {
                node: empty_left,
                offset: 0,
            },
            false,
        );
        multi.delete(true);
        assert_eq!(multi.math().children[0].children.len(), 2);
        assert_eq!(multi.selected_ids(), vec![empty_left, right_cell]);
        assert_eq!(
            multi.caret(),
            Caret {
                node: right_mi,
                offset: 1
            }
        );
        multi.delete(false);
        assert_eq!(multi.math().children[0].children.len(), 1);
    }

    #[test]
    fn horizontal_arrow_stops_skip_redundant_wrappers_and_boundaries() {
        // Flat expression `x+1` has 4 stops (1 step per character/operator).
        let mut flat = Editor::new(&MathNode::with_children(
            "math",
            vec![
                MathNode::leaf("mi", "x"),
                MathNode::leaf("mo", "+"),
                MathNode::leaf("mn", "1"),
            ],
        ));
        let mut stops = Vec::new();
        flat.root().stops(&mut stops);
        assert_eq!(stops.len(), 4);
        // Even starting from non-canonical (math, 0), Right moves in 1 step past 'x'.
        flat.move_caret(Move::Right, false);
        assert_eq!(
            flat.caret(),
            Caret {
                node: flat.root().children[0].id,
                offset: 1
            }
        );
        flat.move_caret(Move::Right, false);
        assert_eq!(
            flat.caret(),
            Caret {
                node: flat.root().children[1].id,
                offset: 1
            }
        );
        flat.move_caret(Move::Right, false);
        assert_eq!(
            flat.caret(),
            Caret {
                node: flat.root().children[2].id,
                offset: 1
            }
        );

        // Nested mrow wrappers around `x` still produce only 2 stops.
        let nested = Editor::new(
            &MathNode::parse("<math><mrow><mrow><mi>x</mi></mrow></mrow></math>").unwrap(),
        );
        nested.root().stops(&mut stops);
        assert_eq!(stops.len(), 2);

        // Fraction `\frac{1}{2}` has 6 stops: before frac, |1, 1|, |2, 2|, after frac.
        let mut frac = Editor::new(
            &MathNode::parse(
                "<math><mfrac><mrow><mn>1</mn></mrow><mrow><mn>2</mn></mrow></mfrac></math>",
            )
            .unwrap(),
        );
        frac.root().stops(&mut stops);
        assert_eq!(stops.len(), 6);
        // From end of numerator `1|`, one Right enters start of denominator `|2`.
        let num_mn = frac.root().children[0].children[0].children[0].id;
        let den_mn = frac.root().children[0].children[1].children[0].id;
        frac.set_caret(
            Caret {
                node: num_mn,
                offset: 1,
            },
            false,
        );
        frac.move_caret(Move::Right, false);
        assert_eq!(
            frac.caret(),
            Caret {
                node: den_mn,
                offset: 0
            }
        );
        // From end of denominator `2|`, one Right exits fraction.
        frac.move_caret(Move::Right, false);
        frac.move_caret(Move::Right, false);
        assert_eq!(
            frac.caret(),
            Caret {
                node: frac.root().id,
                offset: 1
            }
        );

        // Fenced `(x)` has 4 stops: |(x), (|x), (x|), (x)|.
        let mut l = MathNode::leaf("mo", "(");
        l.set_attr("stretchy", "true");
        l.set_attr("form", "prefix");
        let mut r = MathNode::leaf("mo", ")");
        r.set_attr("stretchy", "true");
        r.set_attr("form", "postfix");
        let mut fence = Editor::new(&MathNode::with_children(
            "math",
            vec![MathNode::with_children(
                "mrow",
                vec![
                    l,
                    MathNode::with_children("mrow", vec![MathNode::leaf("mi", "x")]),
                    r,
                ],
            )],
        ));
        fence.root().stops(&mut stops);
        assert_eq!(stops.len(), 4);
        let x_id = fence.root().children[0].children[1].children[0].id;
        fence.set_caret(
            Caret {
                node: x_id,
                offset: 1,
            },
            false,
        );
        fence.move_caret(Move::Right, false);
        assert_eq!(
            fence.caret(),
            Caret {
                node: fence.root().id,
                offset: 1
            }
        );
    }

    #[test]
    fn deleting_last_token_char_prunes_empty_token_and_forward_delete_crosses_tokens() {
        let mut editor = Editor::new(
            &MathNode::parse(
                "<math><mfrac><mrow><mn>1</mn></mrow><mrow><mn>2</mn></mrow></mfrac></math>",
            )
            .unwrap(),
        );
        let den_mrow = editor.root().children[0].children[1].id;
        let den_mn = editor.root().children[0].children[1].children[0].id;
        editor.set_caret(
            Caret {
                node: den_mn,
                offset: 1,
            },
            false,
        );
        editor.delete(true);
        assert!(editor.node(den_mrow).unwrap().children.is_empty());
        assert_eq!(
            editor.caret(),
            Caret {
                node: den_mrow,
                offset: 0
            }
        );

        // Multi-char token followed by another token: Backspace then Backspace deletes char-by-char.
        let mut seq = Editor::new(&MathNode::with_children(
            "math",
            vec![
                MathNode::leaf("mi", "ab"),
                MathNode::leaf("mo", "+"),
                MathNode::leaf("mn", "1"),
            ],
        ));
        let one_id = seq.root().children[2].id;
        seq.set_caret(
            Caret {
                node: one_id,
                offset: 1,
            },
            false,
        );
        seq.delete(true);
        assert_eq!(seq.math().children.len(), 2);
        seq.delete(true);
        assert_eq!(seq.math().children.len(), 1);
        seq.delete(true);
        assert_eq!(seq.math().children[0].text, "a");

        // Forward Delete at `a|+` deletes `+` in one step.
        let mut fwd = Editor::new(&MathNode::with_children(
            "math",
            vec![
                MathNode::leaf("mi", "a"),
                MathNode::leaf("mo", "+"),
                MathNode::leaf("mn", "1"),
            ],
        ));
        let a_id = fwd.root().children[0].id;
        fwd.set_caret(
            Caret {
                node: a_id,
                offset: 1,
            },
            false,
        );
        fwd.delete(false);
        assert_eq!(fwd.math().children.len(), 2);
        assert_eq!(fwd.math().children[1].text, "1");
    }

    #[test]
    fn empty_slot_backspace_and_delete_use_a2_selection_and_nonempty_boundaries_step() {
        // Empty denominator in `\frac{1}{□}`: 1st Backspace selects fraction, 2nd deletes it.
        let mut frac = Editor::new(
            &MathNode::parse("<math><mfrac><mrow><mn>1</mn></mrow><mrow/></mfrac></math>").unwrap(),
        );
        let frac_id = frac.root().children[0].id;
        let den_id = frac.root().children[0].children[1].id;
        frac.set_caret(
            Caret {
                node: den_id,
                offset: 0,
            },
            false,
        );
        frac.delete(true);
        assert_eq!(frac.selected_ids(), vec![frac_id]);
        assert_eq!(frac.math().children.len(), 1);
        frac.delete(true);
        assert!(frac.math().children.is_empty());
        frac.undo();
        assert_eq!(frac.math().children.len(), 1);

        // Nested `1 + \frac{2}{□}` selects only inner fraction, not outer expression.
        let mut nested = Editor::new(
            &MathNode::parse(
                "<math><mn>1</mn><mo>+</mo><mfrac><mrow><mn>2</mn></mrow><mrow/></mfrac></math>",
            )
            .unwrap(),
        );
        let inner_frac_id = nested.root().children[2].id;
        let inner_den_id = nested.root().children[2].children[1].id;
        nested.set_caret(
            Caret {
                node: inner_den_id,
                offset: 0,
            },
            false,
        );
        nested.delete(false);
        assert_eq!(nested.selected_ids(), vec![inner_frac_id]);
        nested.delete(false);
        assert_eq!(nested.math().children.len(), 2);

        // Non-empty `\frac{1}{|2}` + Backspace moves to `1|` without selecting/deleting.
        let mut nonempty = Editor::new(
            &MathNode::parse(
                "<math><mfrac><mrow><mn>1</mn></mrow><mrow><mn>2</mn></mrow></mfrac></math>",
            )
            .unwrap(),
        );
        let num_mn = nonempty.root().children[0].children[0].children[0].id;
        let den_mn = nonempty.root().children[0].children[1].children[0].id;
        nonempty.set_caret(
            Caret {
                node: den_mn,
                offset: 0,
            },
            false,
        );
        nonempty.delete(true);
        assert!(nonempty.selected_ids().is_empty());
        assert_eq!(
            nonempty.caret(),
            Caret {
                node: num_mn,
                offset: 1
            }
        );
        // Forward Delete from `1|` moves to `|2`.
        nonempty.delete(false);
        assert!(nonempty.selected_ids().is_empty());
        assert_eq!(
            nonempty.caret(),
            Caret {
                node: den_mn,
                offset: 0
            }
        );

        // Empty fenced `(□)` and fenced 1-row empty `{□` select the enclosing fence first.
        let mut l = MathNode::leaf("mo", "(");
        l.set_attr("stretchy", "true");
        l.set_attr("form", "prefix");
        let mut r = MathNode::leaf("mo", ")");
        r.set_attr("stretchy", "true");
        r.set_attr("form", "postfix");
        let mut fence = Editor::new(&MathNode::with_children(
            "math",
            vec![MathNode::with_children(
                "mrow",
                vec![l, MathNode::new("mrow"), r],
            )],
        ));
        let fence_id = fence.root().children[0].id;
        let inner_id = fence.root().children[0].children[1].id;
        fence.set_caret(
            Caret {
                node: inner_id,
                offset: 0,
            },
            false,
        );
        fence.delete(true);
        assert_eq!(fence.selected_ids(), vec![fence_id]);
        fence.delete(true);
        assert!(fence.math().children.is_empty());
    }

    #[test]
    fn erasing_selected_table_row_removes_row_and_partial_selection_preserves_mtd() {
        // Drag-selecting an empty row across 2 cells in a 2x2 matrix and pressing Backspace removes the row.
        let mut mat = Editor::new(
            &MathNode::parse(
                "<math><mtable><mtr><mtd><mi>a</mi></mtd><mtd><mi>b</mi></mtd></mtr><mtr><mtd/><mtd/></mtr></mtable></math>",
            )
            .unwrap(),
        );
        let r1_c0 = mat.root().children[0].children[1].children[0].id;
        let r1_c1 = mat.root().children[0].children[1].children[1].id;
        mat.set_caret(
            Caret {
                node: r1_c0,
                offset: 0,
            },
            false,
        );
        mat.set_caret(
            Caret {
                node: r1_c1,
                offset: 0,
            },
            true,
        );
        mat.delete(true);
        let math = mat.math();
        assert_eq!(math.children[0].children.len(), 1);
        assert_eq!(math.children[0].children[0].tag, "mtr");
        assert_eq!(math.to_latex(), r"\begin{matrix} a & b \end{matrix}");

        // Partial selection inside a row preserves `mtd` tags (never converts to `mrow`).
        let mut partial = Editor::new(
            &MathNode::parse("<math><mtable><mtr><mtd><mi>a</mi></mtd><mtd><mi>b</mi></mtd></mtr></mtable></math>")
                .unwrap(),
        );
        let c0 = partial.root().children[0].children[0].children[0].id;
        partial.select_node(c0);
        partial.delete(true);
        let cell0 = &partial.math().children[0].children[0].children[0];
        assert_eq!(cell0.tag, "mtd");
        assert!(cell0.children.is_empty());
    }

    #[test]
    fn selection_span_respects_leading_and_trailing_token_boundaries() {
        // Dragging from `|x^2` across `-` into the left edge `|2` must exclude `2` in both directions.
        let mut eq = Editor::new(
            &MathNode::parse(
                "<math><mfrac><mn>1</mn><mn>2</mn></mfrac><msup><mi>x</mi><mn>2</mn></msup><mo>-</mo><mn>2</mn><mi>x</mi><mo>+</mo><mn>1</mn><mo>=</mo><mn>0</mn></math>",
            )
            .unwrap(),
        );
        let root_id = eq.root().id;
        let frac_id = eq.root().children[0].id;
        let msup_id = eq.root().children[1].id;
        let base_x_id = eq.root().children[1].children[0].id;
        let minus_id = eq.root().children[2].id;
        let two_id = eq.root().children[3].id;

        // Forward: `|x^2` -> `|2` selects `x^2 -` only.
        eq.set_caret(
            Caret {
                node: base_x_id,
                offset: 0,
            },
            false,
        );
        eq.set_caret(
            Caret {
                node: two_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(eq.selection_span(), Some((root_id, 1, 3)));
        assert_eq!(eq.selected_ids(), vec![msup_id, minus_id]);

        // Backward: `|2` -> `|x^2` selects `x^2 -` only.
        eq.set_caret(
            Caret {
                node: two_id,
                offset: 0,
            },
            false,
        );
        eq.set_caret(
            Caret {
                node: base_x_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(eq.selection_span(), Some((root_id, 1, 3)));
        assert_eq!(eq.selected_ids(), vec![msup_id, minus_id]);

        // Dragging left from `|x^2` into `\frac{1}{2}` excludes `x^2`.
        let num_one_id = eq.root().children[0].children[0].id;
        eq.set_caret(
            Caret {
                node: base_x_id,
                offset: 0,
            },
            false,
        );
        eq.set_caret(
            Caret {
                node: num_one_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(eq.selection_span(), Some((root_id, 0, 1)));
        assert_eq!(eq.selected_ids(), vec![frac_id]);

        // Dragging from trailing edge of `x` (`x|-2`) to leading edge of `2` (`x-|2`) selects `-` only,
        // and shared boundaries return `None`.
        let mut flat = Editor::new(
            &MathNode::parse("<math><mi>x</mi><mo>-</mo><mrow><mn>2</mn></mrow></math>").unwrap(),
        );
        let x_id = flat.root().children[0].id;
        let flat_minus_id = flat.root().children[1].id;
        let wrapped_two_id = flat.root().children[2].children[0].id;
        flat.set_caret(
            Caret {
                node: x_id,
                offset: 1,
            },
            false,
        );
        flat.set_caret(
            Caret {
                node: wrapped_two_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(flat.selected_ids(), vec![flat_minus_id]);
        flat.set_caret(
            Caret {
                node: flat_minus_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(flat.selection_span(), None);

        // `Shift+Arrow` between adjacent tokens selects only the crossed operator.
        flat.set_caret(
            Caret {
                node: x_id,
                offset: 1,
            },
            false,
        );
        flat.move_caret(Move::Right, true);
        assert_eq!(flat.selected_ids(), vec![flat_minus_id]);

        // Empty placeholders are still covered even at offset 0.
        let mut with_empty =
            Editor::new(&MathNode::parse("<math><mrow/><mi>y</mi></math>").unwrap());
        let empty_id = with_empty.root().children[0].id;
        let y_id = with_empty.root().children[1].id;
        with_empty.set_caret(
            Caret {
                node: empty_id,
                offset: 0,
            },
            false,
        );
        with_empty.set_caret(
            Caret {
                node: y_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(with_empty.selected_ids(), vec![empty_id]);
    }

    #[test]
    fn invalid_or_stale_caret_and_boundary_ops_never_panic() {
        let mut editor = Editor::new(&MathNode::new("math"));
        // Stale / nonexistent node IDs in caret must not panic on edits, deletes, or matrix ops.
        editor.set_caret(
            Caret {
                node: 999_999,
                offset: 42,
            },
            false,
        );
        editor.delete(true);
        editor.delete(false);
        editor.insert_text("x");
        assert!(!editor.grow_matrix(false));
        assert!(!editor.shrink_matrix(true));
        assert!(!editor.insert_row_or_promote_fence());
        editor.move_caret(Move::Left, false);
        editor.move_caret(Move::Right, true);
    }

    #[test]
    fn arrow_right_from_subscript_inside_sum_body_stays_in_body_row() {
        let tpl = eqntide::catalog::template(r"\sum\limits_{#?}^{#?} #?").unwrap();
        let mut editor = Editor::default();
        editor.insert_template(&tpl);
        editor.insert_text("i=1");
        editor.move_caret(Move::NextPlaceholder, false);
        editor.insert_text("n");
        editor.move_caret(Move::NextPlaceholder, false);
        editor.insert_text("f(x");
        editor.insert_template_wrapping_previous(&MathNode::with_children(
            "msub",
            vec![MathNode::new("mrow"), MathNode::new("mrow")],
        ));
        editor.insert_text("n");
        editor.move_caret(Move::Right, false);
        editor.insert_text(")");

        let math = editor.math();
        let outer = &math.children[0];
        assert_eq!(outer.tag, "mrow");
        assert_eq!(outer.children.len(), 2);
        let body = &outer.children[1];
        assert_eq!(body.tag, "mrow");
        assert_eq!(
            body.children
                .iter()
                .map(|child| child.tag.as_str())
                .collect::<Vec<_>>(),
            vec!["mi", "mo", "msub", "mo"]
        );
        assert_eq!(body.children[1].text, "(");
        assert_eq!(body.children[3].text, ")");
    }

    #[test]
    fn deleting_sum_template_from_limit_slot_prunes_trailing_empty_placeholder() {
        let tpl = eqntide::catalog::template(r"\sum\nolimits_{#?}^{#?} #?").unwrap();

        // 1. On empty canvas: Backspace twice from lower limit clears the whole template cleanly.
        let mut editor = Editor::default();
        editor.insert_template(&tpl);
        let msubsup_id = editor.root().children[0].children[0].id;
        editor.delete(true);
        assert_eq!(editor.selected_ids(), vec![msubsup_id]);
        editor.delete(true);
        assert!(editor.math().children.is_empty());
        assert_eq!(
            editor.caret(),
            Caret {
                node: editor.root().id,
                offset: 0,
            }
        );

        // 2. After `a+`: deleting the sum leaves `a+` with no stray trailing placeholder.
        let mut with_prefix = Editor::default();
        with_prefix.insert_text("a+");
        with_prefix.insert_template(&tpl);
        with_prefix.delete(true);
        with_prefix.delete(true);
        assert_eq!(with_prefix.math().to_latex(), "a+");
        assert_eq!(
            with_prefix.caret(),
            Caret {
                node: with_prefix.root().id,
                offset: 2,
            }
        );

        // 3. When the trailing body slot has content, deleting the sum preserves the body content.
        let mut with_body = Editor::default();
        with_body.insert_template(&tpl);
        let lower_id = with_body.caret().node;
        with_body.move_caret(Move::NextPlaceholder, false);
        with_body.move_caret(Move::NextPlaceholder, false);
        with_body.insert_text("f(x)");
        with_body.set_caret(
            Caret {
                node: lower_id,
                offset: 0,
            },
            false,
        );
        with_body.delete(true);
        with_body.delete(true);
        assert_eq!(with_body.math().to_latex(), "f(x)");

        // 4. Deleting a sibling immediately before an explicit empty placeholder places caret inside it.
        let mut before_empty =
            Editor::new(&MathNode::parse("<math><mi>a</mi><mrow/><mi>b</mi></math>").unwrap());
        let a_id = before_empty.root().children[0].id;
        let empty_id = before_empty.root().children[1].id;
        before_empty.select_node(a_id);
        before_empty.delete(true);
        assert_eq!(
            before_empty.caret(),
            Caret {
                node: empty_id,
                offset: 0,
            }
        );
    }

    #[test]
    fn decorative_and_invisible_operators_are_skipped_while_ordinary_operators_remain_navigable() {
        let make_mo = |text: &str, attrs: &[(&str, &str)]| {
            let mut math_node = MathNode::leaf("mo", text);
            for &(key, value) in attrs {
                math_node.set_attr(key, value);
            }
            let editor = Editor::new(&MathNode::with_children("math", vec![math_node]));
            editor.root().children[0].clone()
        };

        // Fence delimiter refinement: stretchy/form fence delimiters vs non-fence operators.
        assert!(make_mo("(", &[("stretchy", "true"), ("form", "prefix")]).is_fence_delimiter());
        assert!(make_mo(")", &[("stretchy", "true"), ("form", "postfix")]).is_fence_delimiter());
        assert!(make_mo("", &[("stretchy", "true"), ("form", "postfix")]).is_fence_delimiter());
        assert!(make_mo("|", &[("stretchy", "true")]).is_fence_delimiter());
        assert!(make_mo("|", &[("form", "infix")]).is_fence_delimiter());
        assert!(make_mo("\u{2329}", &[("stretchy", "true")]).is_fence_delimiter());
        assert!(!make_mo("(", &[("stretchy", "false"), ("form", "prefix")]).is_fence_delimiter());
        assert!(!make_mo("-", &[("form", "prefix")]).is_fence_delimiter());
        assert!(!make_mo("+", &[("form", "infix")]).is_fence_delimiter());
        assert!(!make_mo("\u{2192}", &[("stretchy", "true")]).is_fence_delimiter());
        assert!(!make_mo("∫", &[("stretchy", "true")]).is_fence_delimiter());
        assert!(!make_mo("\u{2061}", &[]).is_fence_delimiter());
        assert!(!make_mo("", &[]).is_fence_delimiter());

        // Decorative and invisible `<mo>` nodes must never appear in canonical stops.
        let decorative_cases = [
            (
                "hat accent",
                "<math><mover accent=\"true\"><mi>x</mi><mo>^</mo></mover></math>",
                vec![0, 1],
            ),
            (
                "vec accent",
                "<math><mover accent=\"true\"><mi>x</mi><mo>\u{20D7}</mo></mover></math>",
                vec![0, 1],
            ),
            (
                "overline",
                "<math><mover accent=\"true\"><mrow><mi>A</mi><mi>B</mi></mrow><mo>\u{00AF}</mo></mover></math>",
                vec![0, 1],
            ),
            (
                "underbrace",
                "<math><munder><mrow><mi>A</mi><mi>B</mi></mrow><mo>\u{23DF}</mo></munder></math>",
                vec![0, 1],
            ),
            (
                "underline",
                "<math><munder><mrow><mi>A</mi><mi>B</mi></mrow><mo>_</mo></munder></math>",
                vec![0, 1],
            ),
            (
                "labeled right arrow",
                "<math><mover><mo>\u{2192}</mo><mi>a</mi></mover></math>",
                vec![0, 0],
            ),
            (
                "labeled bidirectional arrow",
                "<math><munderover><mo>\u{2190}</mo><mi>b</mi><mi>a</mi></munderover></math>",
                vec![0, 0],
            ),
            (
                "trailing evaluation bar",
                "<math><mi>x</mi><msubsup><mo>|</mo><mn>0</mn><mn>1</mn></msubsup></math>",
                vec![1, 0],
            ),
            (
                "fenced evaluation bar",
                "<math><msubsup><mrow><mo form=\"prefix\" stretchy=\"true\"></mo><mi>x</mi><mo form=\"postfix\" stretchy=\"true\">|</mo></mrow><mn>0</mn><mn>1</mn></msubsup></math>",
                vec![0, 0, 2],
            ),
            (
                "OMML invisible function application",
                "<math><mrow><mi>sin</mi><mo>\u{2061}</mo><mi>x</mi></mrow></math>",
                vec![0, 1],
            ),
            (
                "empty zero-width mo",
                "<math><mi>a</mi><mo></mo><mi>b</mi></math>",
                vec![1],
            ),
        ];

        for (label, xml, skipped_path) in decorative_cases {
            let editor = Editor::new(&MathNode::parse(xml).unwrap());
            let skipped_id = editor.root().at(&skipped_path).id;
            let stops = editor.canonical_stops();
            assert!(
                !stops.iter().any(|stop| stop.node == skipped_id),
                "{label}: decorative/invisible <mo> must not appear in canonical stops: {stops:?}"
            );
            assert!(
                !stops.is_empty(),
                "{label}: expression must still expose editable stops"
            );
        }

        // Ordinary operators (`+`, `=`, `\sum`, `\int`, plain `mover`) must remain navigable.
        let ordinary_cases = [
            (
                "infix plus and equals",
                "<math><mi>x</mi><mo>+</mo><mi>y</mi><mo>=</mo><mi>z</mi></math>",
                vec![vec![1], vec![3]],
            ),
            (
                "summation operator",
                "<math><munderover><mo>∑</mo><mrow><mi>i</mi><mo>=</mo><mn>1</mn></mrow><mi>n</mi></munderover></math>",
                vec![vec![0, 0], vec![0, 1, 1]],
            ),
            (
                "integral operator",
                "<math><msubsup><mo>∫</mo><mn>0</mn><mn>1</mn></msubsup></math>",
                vec![vec![0, 0]],
            ),
            (
                "plain mover with identifier over-script",
                "<math><mover><mi>x</mi><mi>a</mi></mover></math>",
                vec![vec![0, 0], vec![0, 1]],
            ),
            (
                "plain mover with non-accent operator over-script",
                "<math><mover><mi>x</mi><mo>+</mo></mover></math>",
                vec![vec![0, 0], vec![0, 1]],
            ),
        ];

        for (label, xml, required_paths) in ordinary_cases {
            let editor = Editor::new(&MathNode::parse(xml).unwrap());
            let stops = editor.canonical_stops();
            for required_path in required_paths {
                let required_id = editor.root().at(&required_path).id;
                assert!(
                    stops.iter().any(|stop| stop.node == required_id),
                    "{label}: ordinary node at {required_path:?} must remain navigable in {stops:?}"
                );
            }
        }
    }

    #[test]
    fn mroot_and_mmultiscripts_traverse_in_visual_left_to_right_order() {
        // 1. `<mroot>`: degree (`3`) is traversed before radicand (`x`).
        let mut root_editor = Editor::new(
            &MathNode::parse("<math><mroot><mi>x</mi><mn>3</mn></mroot></math>").unwrap(),
        );
        let math_id = root_editor.root().id;
        let radicand_id = root_editor.root().children[0].children[0].id;
        let degree_id = root_editor.root().children[0].children[1].id;
        let expected_mroot = vec![
            Caret {
                node: math_id,
                offset: 0,
            },
            Caret {
                node: degree_id,
                offset: 0,
            },
            Caret {
                node: degree_id,
                offset: 1,
            },
            Caret {
                node: radicand_id,
                offset: 0,
            },
            Caret {
                node: radicand_id,
                offset: 1,
            },
            Caret {
                node: math_id,
                offset: 1,
            },
        ];
        assert_eq!(root_editor.canonical_stops(), expected_mroot);

        root_editor.move_caret(Move::Home, false);
        let mut forward = vec![root_editor.caret()];
        for _ in 1..expected_mroot.len() {
            root_editor.move_caret(Move::Right, false);
            forward.push(root_editor.caret());
        }
        assert_eq!(forward, expected_mroot);

        let mut backward = vec![root_editor.caret()];
        for _ in 1..expected_mroot.len() {
            root_editor.move_caret(Move::Left, false);
            backward.push(root_editor.caret());
        }
        backward.reverse();
        assert_eq!(backward, expected_mroot);

        // Backspace from start of radicand moves to end of degree; Delete reverses it.
        root_editor.set_caret(
            Caret {
                node: radicand_id,
                offset: 0,
            },
            false,
        );
        root_editor.delete(true);
        assert_eq!(
            root_editor.caret(),
            Caret {
                node: degree_id,
                offset: 1,
            }
        );
        root_editor.delete(false);
        assert_eq!(
            root_editor.caret(),
            Caret {
                node: radicand_id,
                offset: 0,
            }
        );

        // 2. `<mmultiscripts>`: prescripts before base before postscripts, skipping `<mprescripts/>` and `<none/>`.
        let mut multi_editor = Editor::new(
            &MathNode::parse(
                "<math><mmultiscripts><mi>X</mi><mi>b</mi><mi>a</mi><mprescripts/><mi>d</mi><mi>c</mi></mmultiscripts></math>",
            )
            .unwrap(),
        );
        let multi_root_id = multi_editor.root().id;
        let multi = &multi_editor.root().children[0];
        let base_id = multi.children[0].id;
        let post_sub_id = multi.children[1].id;
        let post_sup_id = multi.children[2].id;
        let mprescripts_id = multi.children[3].id;
        let pre_sub_id = multi.children[4].id;
        let pre_sup_id = multi.children[5].id;

        let expected_multi = vec![
            Caret {
                node: multi_root_id,
                offset: 0,
            },
            Caret {
                node: pre_sub_id,
                offset: 0,
            },
            Caret {
                node: pre_sub_id,
                offset: 1,
            },
            Caret {
                node: pre_sup_id,
                offset: 0,
            },
            Caret {
                node: pre_sup_id,
                offset: 1,
            },
            Caret {
                node: base_id,
                offset: 0,
            },
            Caret {
                node: base_id,
                offset: 1,
            },
            Caret {
                node: post_sub_id,
                offset: 0,
            },
            Caret {
                node: post_sub_id,
                offset: 1,
            },
            Caret {
                node: post_sup_id,
                offset: 0,
            },
            Caret {
                node: post_sup_id,
                offset: 1,
            },
            Caret {
                node: multi_root_id,
                offset: 1,
            },
        ];
        assert_eq!(multi_editor.canonical_stops(), expected_multi);
        assert!(!expected_multi
            .iter()
            .any(|stop| stop.node == mprescripts_id));

        // Backspace from start of base moves to end of prescript; Delete reverses it.
        multi_editor.set_caret(
            Caret {
                node: base_id,
                offset: 0,
            },
            false,
        );
        multi_editor.delete(true);
        assert_eq!(
            multi_editor.caret(),
            Caret {
                node: pre_sup_id,
                offset: 1,
            }
        );
        multi_editor.delete(false);
        assert_eq!(
            multi_editor.caret(),
            Caret {
                node: base_id,
                offset: 0,
            }
        );

        // `<none/>` placeholders inside `<mmultiscripts>` are skipped cleanly.
        let sparse_multi = Editor::new(
            &MathNode::parse(
                "<math><mmultiscripts><mi>X</mi><none/><mi>a</mi><mprescripts/><mi>d</mi><none/></mmultiscripts></math>",
            )
            .unwrap(),
        );
        let sparse_node = &sparse_multi.root().children[0];
        let none_post_id = sparse_node.children[1].id;
        let none_pre_id = sparse_node.children[5].id;
        let sparse_stops = sparse_multi.canonical_stops();
        assert!(!sparse_stops
            .iter()
            .any(|stop| stop.node == none_post_id || stop.node == none_pre_id));
        let sparse_nodes: Vec<NodeId> = sparse_stops.iter().map(|stop| stop.node).collect();
        let pre_pos = sparse_nodes
            .iter()
            .position(|&node_id| node_id == sparse_node.children[4].id)
            .unwrap();
        let base_pos = sparse_nodes
            .iter()
            .position(|&node_id| node_id == sparse_node.children[0].id)
            .unwrap();
        let post_pos = sparse_nodes
            .iter()
            .position(|&node_id| node_id == sparse_node.children[2].id)
            .unwrap();
        assert!(pre_pos < base_pos && base_pos < post_pos);
    }

    #[test]
    fn initial_caret_and_canonicalize_helpers_enforce_canonical_stops() {
        // 1. Empty `<math><mrow/></math>` initializes on the inner `<mrow>` placeholder stop.
        let empty_wrapped = MathNode::parse("<math><mrow/></math>").unwrap();
        let mut editor = Editor::new(&empty_wrapped);
        let math_id = editor.root().id;
        let mrow_id = editor.root().children[0].id;
        let expected_placeholder = Caret {
            node: mrow_id,
            offset: 0,
        };
        assert_eq!(editor.caret(), expected_placeholder);
        assert!(editor.is_canonical_caret(expected_placeholder));
        assert!(!editor.is_canonical_caret(Caret {
            node: math_id,
            offset: 0,
        }));
        assert_eq!(
            editor.canonicalize_caret(Caret {
                node: math_id,
                offset: 0,
            }),
            Some(expected_placeholder)
        );
        assert_eq!(
            editor.canonicalize_caret(Caret {
                node: math_id,
                offset: 1,
            }),
            Some(expected_placeholder)
        );

        // `set_caret` normalizes empty wrapper row boundaries to the canonical placeholder stop.
        editor.set_caret(
            Caret {
                node: math_id,
                offset: 0,
            },
            false,
        );
        assert_eq!(editor.caret(), expected_placeholder);

        // `replace` normalizes the trailing caret on empty wrapped trees too.
        editor.replace(&empty_wrapped);
        let replaced_mrow_id = editor.root().children[0].id;
        assert_eq!(
            editor.caret(),
            Caret {
                node: replaced_mrow_id,
                offset: 0,
            }
        );
        editor.insert_text("a");
        assert_eq!(editor.math().children[0].children[0].text, "a");

        // 2. Structural container, decorative operator, and fence delimiter canonicalization.
        let frac_editor = Editor::new(
            &MathNode::parse("<math><mfrac><mn>1</mn><mn>2</mn></mfrac></math>").unwrap(),
        );
        let frac_id = frac_editor.root().children[0].id;
        let num_id = frac_editor.root().children[0].children[0].id;
        let den_id = frac_editor.root().children[0].children[1].id;
        assert!(!frac_editor.is_canonical_caret(Caret {
            node: frac_id,
            offset: 0,
        }));
        assert_eq!(
            frac_editor.canonicalize_caret(Caret {
                node: frac_id,
                offset: 0,
            }),
            Some(Caret {
                node: num_id,
                offset: 0,
            })
        );
        assert_eq!(
            frac_editor.canonicalize_caret(Caret {
                node: frac_id,
                offset: 1,
            }),
            Some(Caret {
                node: den_id,
                offset: 0,
            })
        );
        assert_eq!(
            frac_editor.canonicalize_caret(Caret {
                node: frac_id,
                offset: 2,
            }),
            Some(Caret {
                node: den_id,
                offset: 1,
            })
        );
        assert_eq!(
            frac_editor.canonicalize_caret(Caret {
                node: frac_id,
                offset: 3,
            }),
            None
        );
        assert_eq!(
            frac_editor.canonicalize_caret(Caret {
                node: 999_999,
                offset: 0,
            }),
            None
        );

        let accent_editor = Editor::new(
            &MathNode::parse("<math><mover accent=\"true\"><mi>x</mi><mo>^</mo></mover></math>")
                .unwrap(),
        );
        let hat_id = accent_editor.root().children[0].children[1].id;
        let canonical_from_hat = accent_editor
            .canonicalize_caret(Caret {
                node: hat_id,
                offset: 0,
            })
            .expect("accent operator should canonicalize to a valid stop");
        assert!(accent_editor.is_canonical_caret(canonical_from_hat));
        assert_ne!(canonical_from_hat.node, hat_id);

        let fence_editor = Editor::new(
            &MathNode::parse(
                r#"<math><mrow><mo form="prefix" stretchy="true">(</mo><mi>x</mi><mo form="postfix" stretchy="true">)</mo></mrow></math>"#,
            )
            .unwrap(),
        );
        let fence_root_id = fence_editor.root().id;
        let open_id = fence_editor.root().children[0].children[0].id;
        let inner_x_id = fence_editor.root().children[0].children[1].id;
        let close_id = fence_editor.root().children[0].children[2].id;
        assert_eq!(
            fence_editor.canonicalize_caret(Caret {
                node: open_id,
                offset: 0,
            }),
            Some(Caret {
                node: fence_root_id,
                offset: 0,
            })
        );
        assert_eq!(
            fence_editor.canonicalize_caret(Caret {
                node: open_id,
                offset: 1,
            }),
            Some(Caret {
                node: inner_x_id,
                offset: 0,
            })
        );
        assert_eq!(
            fence_editor.canonicalize_caret(Caret {
                node: close_id,
                offset: 0,
            }),
            Some(Caret {
                node: inner_x_id,
                offset: 1,
            })
        );
        assert_eq!(
            fence_editor.canonicalize_caret(Caret {
                node: close_id,
                offset: 1,
            }),
            Some(Caret {
                node: fence_root_id,
                offset: 1,
            })
        );
    }

    #[test]
    fn typing_after_arrow_right_in_big_operator_or_token_edge_keeps_individual_variables() {
        let tpl = eqntide::catalog::template(r"\sum\limits_{#?}^{#?} #?").unwrap();
        let mut editor = Editor::default();
        editor.insert_template(&tpl);
        editor.insert_text("a");
        editor.move_caret(Move::Right, false);
        editor.insert_text("a");
        editor.move_caret(Move::Right, false);
        editor.insert_text("a");
        // Pressing Right at the end of the body canonicalizes onto `<mi>a</mi>`'s trailing edge.
        editor.move_caret(Move::Right, false);
        for letter in ["h", "a", "s", "d"] {
            editor.insert_text(letter);
        }
        assert_eq!(editor.math().to_latex(), r"\sum_{a}^{a}ahasd");

        // Navigating across `<mi>` and `<mo>` boundaries in a normal row must not merge tokens either.
        let mut row_editor = Editor::default();
        for ch in ["1", "+", "a"] {
            row_editor.insert_text(ch);
        }
        row_editor.move_caret(Move::Right, false);
        row_editor.insert_text("bc");
        row_editor.move_caret(Move::Left, false);
        row_editor.move_caret(Move::Left, false);
        row_editor.move_caret(Move::Left, false);
        row_editor.insert_text("(");
        assert_eq!(row_editor.math().to_latex(), "1+(abc");
        let math = row_editor.math();
        assert_eq!(
            math.children
                .iter()
                .map(|child| (child.tag.as_str(), child.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("mn", "1"),
                ("mo", "+"),
                ("mo", "("),
                ("mi", "a"),
                ("mi", "b"),
                ("mi", "c"),
            ]
        );
    }

    #[test]
    fn deleting_from_big_op_trailing_placeholder_selects_then_deletes_construct() {
        for source in [
            r"\sum\limits_{#?}^{#?} #?",
            r"\prod\nolimits_{#?}^{#?} #?",
            r"\bigsqcup\limits_{#?}^{#?} #?",
            r"\int\limits_{#?}^{#?} #?",
        ] {
            let tpl = eqntide::catalog::template(source).unwrap();
            for backward in [true, false] {
                // 1. At root: first press selects wrapper, second deletes completely, undo restores.
                let mut editor = Editor::default();
                editor.insert_template(&tpl);
                let wrapper_id = editor.root().children[0].id;
                editor.move_caret(Move::PreviousPlaceholder, false);
                let before_delete = editor.math();
                editor.delete(backward);
                assert_eq!(editor.selected_ids(), vec![wrapper_id], "{source}");
                editor.delete(backward);
                assert!(editor.math().children.is_empty(), "{source}");
                editor.undo();
                assert_eq!(editor.math(), before_delete, "{source}");

                // 2. After a prefix expression `a+`: leaves `a+` with no stray placeholder.
                let mut with_prefix = Editor::default();
                with_prefix.insert_text("a+");
                with_prefix.insert_template(&tpl);
                let prefix_wrapper_id = with_prefix.root().children[2].id;
                with_prefix.move_caret(Move::PreviousPlaceholder, false);
                with_prefix.delete(backward);
                assert_eq!(
                    with_prefix.selected_ids(),
                    vec![prefix_wrapper_id],
                    "{source}"
                );
                with_prefix.delete(backward);
                assert_eq!(with_prefix.math().to_latex(), "a+", "{source}");
                assert_eq!(
                    with_prefix.caret(),
                    Caret {
                        node: with_prefix.root().id,
                        offset: 2,
                    }
                );
            }
        }

        // 3. Nested inside `\frac{...}{2}`: selects inner big-op wrapper rather than `\frac`.
        let sum_tpl = eqntide::catalog::template(r"\sum\limits_{#?}^{#?} #?").unwrap();
        let frac_tpl = eqntide::catalog::template(r"\frac{#?}{#?}").unwrap();
        for backward in [true, false] {
            let mut nested = Editor::default();
            nested.insert_template(&frac_tpl);
            nested.move_caret(Move::NextPlaceholder, false);
            nested.insert_text("2");
            nested.move_caret(Move::NextPlaceholder, false);
            nested.insert_template(&sum_tpl);
            let frac_id = nested.root().children[0].id;
            let inner_wrapper_id = nested.root().children[0].children[0].children[0].id;
            nested.move_caret(Move::PreviousPlaceholder, false);
            nested.delete(backward);
            assert_eq!(nested.selected_ids(), vec![inner_wrapper_id]);
            assert_ne!(nested.selected_ids(), vec![frac_id]);
            nested.delete(backward);
            assert_eq!(nested.math().children[0].tag, "mfrac");
            assert!(nested.math().children[0].children[0].children.is_empty());
        }

        // 4. Typing an operand and deleting it back to empty restores two-step deletion.
        let mut typed = Editor::default();
        typed.insert_template(&sum_tpl);
        let wrapper_id = typed.root().children[0].id;
        typed.move_caret(Move::PreviousPlaceholder, false);
        typed.insert_text("fx");
        typed.delete(true);
        typed.delete(true);
        typed.delete(true);
        assert_eq!(typed.selected_ids(), vec![wrapper_id]);
        typed.delete(true);
        assert!(typed.math().children.is_empty());

        // 5. Bare big-operator `<mo>` followed by empty `<mrow/>`.
        let mut bare =
            Editor::new(&MathNode::parse("<math><mrow><mo>∑</mo><mrow/></mrow></math>").unwrap());
        let bare_wrapper_id = bare.root().children[0].id;
        let bare_slot_id = bare.root().children[0].children[1].id;
        bare.set_caret(
            Caret {
                node: bare_slot_id,
                offset: 0,
            },
            false,
        );
        bare.delete(false);
        assert_eq!(bare.selected_ids(), vec![bare_wrapper_id]);
        bare.delete(false);
        assert!(bare.math().children.is_empty());
    }

    #[test]
    fn deleting_big_op_sibling_pairs_and_style_wrappers_cleans_up_shells() {
        // 1. Ungrouped siblings `[big_op, empty_mrow]` in a multi-child row: from trailing slot and limit slot.
        for from_limit in [false, true] {
            for backward in [true, false] {
                let mut sibling_row = Editor::new(
                    &MathNode::parse(
                        "<math><mi>a</mi><mo>+</mo><munderover><mo>∑</mo><mrow/><mrow/></munderover><mrow/></math>",
                    )
                    .unwrap(),
                );
                let big_op_id = sibling_row.root().children[2].id;
                let trailing_id = sibling_row.root().children[3].id;
                let limit_id = sibling_row.root().children[2].children[1].id;
                sibling_row.set_caret(
                    Caret {
                        node: if from_limit { limit_id } else { trailing_id },
                        offset: 0,
                    },
                    false,
                );
                sibling_row.delete(backward);
                assert_eq!(sibling_row.selected_ids(), vec![big_op_id, trailing_id]);
                sibling_row.delete(backward);
                assert_eq!(sibling_row.math().to_latex(), "a+");
            }
        }

        // 2. `<mstyle>`-wrapped big operators (MTEF `tmSUM` and `\textstyle` shapes).
        for xml in [
            "<math><mstyle displaystyle=\"true\"><munderover><mo>∑</mo><mrow/><mrow/></munderover><mrow/></mstyle></math>",
            "<math><mstyle displaystyle=\"false\"><mrow><munderover><mo>∑</mo><mrow/><mrow/></munderover><mrow/></mrow></mstyle></math>",
        ] {
            for from_limit in [false, true] {
                let mut styled = Editor::new(&MathNode::parse(xml).unwrap());
                let style_id = styled.root().children[0].id;
                let (big_op, trailing) = if styled.root().children[0].children.len() == 2 {
                    (
                        &styled.root().children[0].children[0],
                        &styled.root().children[0].children[1],
                    )
                } else {
                    (
                        &styled.root().children[0].children[0].children[0],
                        &styled.root().children[0].children[0].children[1],
                    )
                };
                let target_slot = if from_limit {
                    big_op.children[1].id
                } else {
                    trailing.id
                };
                styled.set_caret(
                    Caret {
                        node: target_slot,
                        offset: 0,
                    },
                    false,
                );
                styled.delete(true);
                if !from_limit {
                    assert_eq!(styled.selected_ids(), vec![style_id], "{xml}");
                }
                styled.delete(true);
                assert!(styled.math().children.is_empty(), "{xml}");
            }
        }

        // 3. Pruning the only token inside `<mstyle>` under a fixed-arity parent leaves `<mrow/>`.
        let mut styled_num = Editor::new(
            &MathNode::parse("<math><mfrac><mstyle displaystyle=\"true\"><mi>x</mi></mstyle><mn>2</mn></mfrac></math>")
                .unwrap(),
        );
        let token_id = styled_num.root().children[0].children[0].children[0].id;
        styled_num.set_caret(
            Caret {
                node: token_id,
                offset: 1,
            },
            false,
        );
        styled_num.delete(true);
        let frac = &styled_num.math().children[0];
        assert_eq!(frac.children[0].tag, "mrow");
        assert!(frac.children[0].children.is_empty());
        assert!(styled_num.is_canonical_caret(styled_num.caret()));
    }

    #[test]
    fn empty_prescript_and_evaluation_bar_slots_use_two_step_deletion() {
        // 1. `\prescript` (`mmultiscripts`) at root and nested inside `\frac`.
        let pre_tpl = eqntide::catalog::template(r"\prescript{#?}{#?}{#?}").unwrap();
        for backward in [true, false] {
            let mut editor = Editor::default();
            editor.insert_template(&pre_tpl);
            let multi_id = editor.root().children[0].id;
            editor.delete(backward);
            assert_eq!(editor.selected_ids(), vec![multi_id]);
            editor.delete(backward);
            assert!(editor.math().children.is_empty());

            // Empty base slot inside `mmultiscripts` nested in `\frac`.
            let frac_tpl = eqntide::catalog::template(r"\frac{#?}{#?}").unwrap();
            let mut nested = Editor::default();
            nested.insert_template(&frac_tpl);
            nested.move_caret(Move::NextPlaceholder, false);
            nested.insert_text("2");
            nested.move_caret(Move::NextPlaceholder, false);
            nested.insert_template(&pre_tpl);
            let inner_multi_id = nested.root().children[0].children[0].children[0].id;
            let base_id = nested.root().children[0].children[0].children[0].children[0].id;
            nested.set_caret(
                Caret {
                    node: base_id,
                    offset: 0,
                },
                false,
            );
            nested.delete(backward);
            assert_eq!(nested.selected_ids(), vec![inner_multi_id]);
            nested.delete(backward);
            assert!(nested.math().children[0].children[0].children.is_empty());
        }

        // 2. Evaluation bar `\left. #? \right|_{#?}^{#?}` in its empty base slot (and after clearing content).
        let eval_tpl = eqntide::catalog::template(r"\left. #? \right|_{#?}^{#?}").unwrap();
        for backward in [true, false] {
            let mut eval_editor = Editor::default();
            eval_editor.insert_template(&eval_tpl);
            let msubsup_id = eval_editor.root().children[0].id;
            let before = eval_editor.math();
            eval_editor.delete(backward);
            assert_eq!(eval_editor.selected_ids(), vec![msubsup_id]);
            eval_editor.delete(backward);
            assert!(eval_editor.math().children.is_empty());
            eval_editor.undo();
            assert_eq!(eval_editor.math(), before);
        }

        let mut cleared_eval = Editor::default();
        cleared_eval.insert_template(&eval_tpl);
        let msubsup_id = cleared_eval.root().children[0].id;
        cleared_eval.insert_text("x");
        cleared_eval.delete(true);
        cleared_eval.delete(true);
        assert_eq!(cleared_eval.selected_ids(), vec![msubsup_id]);
        cleared_eval.delete(true);
        assert!(cleared_eval.math().children.is_empty());

        // 3. Big-operator template inside a 2x2 matrix cell selects the inner sum rather than the row.
        let sum_tpl = eqntide::catalog::template(r"\sum\limits_{#?}^{#?} #?").unwrap();
        let mat_tpl =
            eqntide::catalog::template(r"\begin{pmatrix} #? & #? \\ #? & #? \end{pmatrix}")
                .unwrap();
        let mut mat = Editor::default();
        mat.insert_template(&mat_tpl);
        mat.insert_template(&sum_tpl);
        let cell_wrapper_id =
            mat.root().children[0].children[1].children[0].children[0].children[0].children[0].id;
        mat.move_caret(Move::NextPlaceholder, false);
        mat.move_caret(Move::NextPlaceholder, false);
        mat.delete(true);
        assert_eq!(mat.selected_ids(), vec![cell_wrapper_id]);
        mat.delete(true);
        assert!(mat.math().children[0].children[1].children[0].children[0]
            .children
            .is_empty());
    }

    #[test]
    fn deleting_content_inside_fence_and_binary_template_slots_preserves_placeholders() {
        // 1. Evaluation bar `\left. #? \right|_{#?}^{#?}`, fences, and bra-ket keep their `<mrow/>`
        // placeholders when typed content is deleted via Backspace, Delete, or selection erasure.
        for (source, typed) in [
            (r"\left. #? \right|_{#?}^{#?}", "a"),
            (r"\left. #? \right|_{#?}^{#?}", "1"),
            (r"\left( #? \right)", "x"),
            (r"\left\langle #? \middle| #? \right\rangle", "a"),
        ] {
            let tpl = eqntide::catalog::template(source).unwrap();
            let mut editor = Editor::default();
            editor.insert_template(&tpl);
            let slot_id = editor.caret().node;
            editor.insert_text(typed);
            editor.delete(true);
            assert_eq!(
                editor.caret(),
                Caret {
                    node: slot_id,
                    offset: 0,
                },
                "{source} ({typed})"
            );
            assert!(editor.node(slot_id).unwrap().children.is_empty());

            // Selection erasure inside the slot also preserves `<mrow/>`.
            editor.insert_text("ab");
            editor.set_caret(
                Caret {
                    node: slot_id,
                    offset: 0,
                },
                true,
            );
            editor.delete(true);
            assert_eq!(
                editor.caret(),
                Caret {
                    node: slot_id,
                    offset: 0,
                },
                "{source} select-erase"
            );
            assert!(editor.node(slot_id).unwrap().children.is_empty());
        }

        // 2. Loaded LaTeX evaluation bar (`\left. x \right|_{0}^{1}`) and `\frac{x}{2}` restore `<mrow/>`
        // placeholders when their direct token child is deleted.
        let mut loaded_eval = Editor::new(
            &eqntide::latex::parse_latex_to_mathml(r"f(x)=\left. x \right|_{0}^{1}").unwrap(),
        );
        let eval_x_id = loaded_eval.root().children[5].children[0].children[1].id;
        loaded_eval.set_caret(
            Caret {
                node: eval_x_id,
                offset: 1,
            },
            false,
        );
        loaded_eval.delete(true);
        let base_children = &loaded_eval.math().children[5].children[0].children;
        assert_eq!(base_children.len(), 3);
        assert_eq!(base_children[1].tag, "mrow");
        assert!(base_children[1].children.is_empty());
        assert_eq!(
            loaded_eval.caret(),
            Caret {
                node: loaded_eval.root().children[5].children[0].children[1].id,
                offset: 0,
            }
        );

        let mut loaded_frac =
            Editor::new(&eqntide::latex::parse_latex_to_mathml(r"\frac{x}{2}").unwrap());
        let frac_id = loaded_frac.root().children[0].id;
        let num_x_id = loaded_frac.root().children[0].children[0].id;
        loaded_frac.set_caret(
            Caret {
                node: num_x_id,
                offset: 1,
            },
            false,
        );
        loaded_frac.delete(true);
        assert_eq!(loaded_frac.math().children[0].children[0].tag, "mrow");
        assert!(loaded_frac.math().children[0].children[0]
            .children
            .is_empty());
        loaded_frac.delete(true);
        assert_eq!(loaded_frac.selected_ids(), vec![frac_id]);
        loaded_frac.delete(true);
        assert!(loaded_frac.math().children.is_empty());

        // 3. Inline fraction `{#?}/{#?}` and `\lim_{#? \to #?}` preserve both left and right `<mrow/>` slots.
        for source in [r"{#?}/{#?}", r"\lim_{#? \to #?}"] {
            let tpl = eqntide::catalog::template(source).unwrap();
            let mut editor = Editor::default();
            editor.insert_template(&tpl);
            let left_id = editor.caret().node;
            editor.insert_text("x");
            editor.delete(true);
            assert_eq!(
                editor.caret(),
                Caret {
                    node: left_id,
                    offset: 0,
                },
                "{source} left"
            );
            editor.move_caret(Move::NextPlaceholder, false);
            let right_id = editor.caret().node;
            assert_ne!(right_id, left_id);
            editor.insert_text("0");
            editor.delete(true);
            assert_eq!(
                editor.caret(),
                Caret {
                    node: right_id,
                    offset: 0,
                },
                "{source} right"
            );
        }
    }

    #[test]
    fn template_insertion_only_wraps_explicit_selection_and_places_big_op_selection_on_right() {
        // 1. Without selection, accent/bar/box/script templates leave existing tokens untouched
        //    and keep empty placeholder boxes.
        for source in [
            r"\widehat{#?}",
            r"\overline{#?}",
            r"\boxed{#?}",
            r"\prescript{#?}{}{#?}",
            "^{#?}",
        ] {
            let tpl = eqntide::catalog::template(source).unwrap();
            let mut editor = Editor::default();
            editor.insert_text("y=");
            editor.insert_template(&tpl);
            assert_eq!(editor.math().children.len(), 3, "{source}");
            assert_eq!(editor.math().children[0].text, "y", "{source}");
            assert_eq!(editor.math().children[1].text, "=", "{source}");
            assert!(
                editor
                    .node(editor.caret().node)
                    .is_some_and(|slot| slot.text.is_empty() && slot.children.is_empty()),
                "{source} should place caret in empty placeholder"
            );
        }

        // 2. With active selection, `Sums`/`BigOperators`/`Integrals` place selection into the
        //    trailing right-hand operand placeholder and move caret to the lower limit.
        for source in [
            r"\sum\limits_{#?}^{#?} #?",
            r"\prod\nolimits_{#?}^{#?} #?",
            r"\int\limits_{#?}^{#?} #?",
            r"\int\nolimits_{#?} #?",
        ] {
            let tpl = eqntide::catalog::template(source).unwrap();
            let mut editor = Editor::default();
            editor.insert_text("fx");
            editor.select_all();
            editor.insert_template(&tpl);
            let wrapper = &editor.math().children[0];
            assert_eq!(wrapper.tag, "mrow", "{source}");
            let big_op = &wrapper.children[0];
            let trailing = &wrapper.children[1];
            assert!(
                big_op.children[1].children.is_empty(),
                "{source}: lower limit must stay empty"
            );
            assert_eq!(
                trailing
                    .children
                    .iter()
                    .map(|node| node.text.as_str())
                    .collect::<Vec<_>>(),
                vec!["f", "x"],
                "{source}: selection must go into trailing operand slot"
            );
            let lower_limit_id = editor.root().children[0].children[0].children[1].id;
            assert_eq!(
                editor.caret(),
                Caret {
                    node: lower_limit_id,
                    offset: 0,
                },
                "{source}"
            );
        }

        // 3. `\lim`, `\min`, `\max` keep wrapping active selection into their lower limit.
        for (source, expected_latex) in [
            (r"\lim_{#? \to #?}", r"\lim_{x \rightarrow }"),
            (r"\min_{#?}", r"\min_{x}"),
            (r"\max_{#?}", r"\max_{x}"),
        ] {
            let tpl = eqntide::catalog::template(source).unwrap();
            let mut editor = Editor::default();
            editor.insert_text("x");
            editor.select_all();
            editor.insert_template(&tpl);
            assert_eq!(editor.math().to_latex(), expected_latex, "{source}");
        }

        // 4. Slot-free symbols (`\int`, `\sum`, `\prod`) replace any active selection.
        for source in [r"\int", r"\sum", r"\prod"] {
            let tpl = eqntide::catalog::template(source).unwrap();
            let mut editor = Editor::default();
            editor.insert_text("x");
            editor.select_all();
            editor.insert_template(&tpl);
            assert_eq!(editor.math().children.len(), 1, "{source}");
            assert_eq!(editor.math().children[0].tag, "mo", "{source}");
        }
    }

    #[test]
    fn mroot_and_mmultiscripts_visual_selection_preserves_structure() {
        // 1. `<mroot>`: visual order is `[degree (1), radicand (0)]`.
        let mut root_editor = Editor::new(
            &MathNode::parse("<math><mroot><mi>x</mi><mn>3</mn></mroot></math>").unwrap(),
        );
        let mroot_id = root_editor.root().children[0].id;
        let radicand_id = root_editor.root().children[0].children[0].id;
        let degree_id = root_editor.root().children[0].children[1].id;

        // Adjacent boundary `3|` -> `|x` crosses zero characters and must return None.
        root_editor.set_caret(
            Caret {
                node: degree_id,
                offset: 1,
            },
            false,
        );
        root_editor.set_caret(
            Caret {
                node: radicand_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(root_editor.selection_span(), None);

        // `|3` -> `|x` crosses only the degree (`children[1]`).
        root_editor.set_caret(
            Caret {
                node: degree_id,
                offset: 0,
            },
            false,
        );
        root_editor.set_caret(
            Caret {
                node: radicand_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(root_editor.selection_span(), Some((mroot_id, 1, 2)));
        assert_eq!(root_editor.selected_ids(), vec![degree_id]);

        // `3|` -> `x|` crosses only the radicand (`children[0]`).
        root_editor.set_caret(
            Caret {
                node: degree_id,
                offset: 1,
            },
            false,
        );
        root_editor.set_caret(
            Caret {
                node: radicand_id,
                offset: 1,
            },
            true,
        );
        assert_eq!(root_editor.selection_span(), Some((mroot_id, 0, 1)));
        assert_eq!(root_editor.selected_ids(), vec![radicand_id]);

        // 2. `<mmultiscripts>`: crossing prescript -> base must never corrupt `<mprescripts/>` or `<none/>`.
        let mut tensor = Editor::new(
            &MathNode::parse(
                "<math><mmultiscripts><mi>X</mi><none/><mi>a</mi><mprescripts/><mi>d</mi><mi>c</mi></mmultiscripts></math>",
            )
            .unwrap(),
        );
        let base_id = tensor.root().children[0].children[0].id;
        let pre_sup_id = tensor.root().children[0].children[5].id;

        // `c|` -> `|X` is a zero-width visual boundary transition.
        tensor.set_caret(
            Caret {
                node: pre_sup_id,
                offset: 1,
            },
            false,
        );
        tensor.set_caret(
            Caret {
                node: base_id,
                offset: 0,
            },
            true,
        );
        assert_eq!(tensor.selection_span(), None);

        // `|c` -> `X|` selects across slots, and deleting it must keep `<mprescripts/>` and `<none/>`.
        tensor.set_caret(
            Caret {
                node: pre_sup_id,
                offset: 0,
            },
            false,
        );
        tensor.set_caret(
            Caret {
                node: base_id,
                offset: 1,
            },
            true,
        );
        let selected_tags: Vec<String> = tensor
            .selected_ids()
            .into_iter()
            .filter_map(|node_id| tensor.node(node_id).map(|node| node.tag.clone()))
            .collect();
        assert!(!selected_tags
            .iter()
            .any(|tag| tag == "mprescripts" || tag == "none"));
        tensor.delete(true);
        let mm = &tensor.math().children[0];
        assert_eq!(mm.tag, "mmultiscripts");
        assert_eq!(mm.children[1].tag, "none");
        assert_eq!(mm.children[3].tag, "mprescripts");
    }

    #[test]
    fn mtext_deletion_removes_whole_grapheme_clusters() {
        // Decomposed Vietnamese `e + combining circumflex + combining acute` followed by `x`.
        let mut editor = Editor::new(
            &MathNode::parse("<math><mtext>e\u{0302}\u{0301}x</mtext></math>").unwrap(),
        );
        let text_id = editor.root().children[0].id;
        editor.set_caret(
            Caret {
                node: text_id,
                offset: 0,
            },
            false,
        );
        editor.delete(false);
        assert_eq!(editor.math().children[0].text, "x");

        // Multi-codepoint flag emoji + ASCII letter deleted from the end with Backspace.
        let mut emoji_editor =
            Editor::new(&MathNode::parse("<math><mtext>a🇻🇳</mtext></math>").unwrap());
        let emoji_id = emoji_editor.root().children[0].id;
        let char_len = emoji_editor.node(emoji_id).unwrap().text.chars().count();
        emoji_editor.set_caret(
            Caret {
                node: emoji_id,
                offset: char_len,
            },
            false,
        );
        emoji_editor.delete(true);
        assert_eq!(emoji_editor.math().children[0].text, "a");

        // Adjacent deletion from outside a single-grapheme multi-scalar `<mtext>` removes the whole node.
        let mut adj = Editor::new(
            &MathNode::parse("<math><mi>y</mi><mtext>e\u{0302}\u{0301}</mtext></math>").unwrap(),
        );
        let y_id = adj.root().children[0].id;
        adj.set_caret(
            Caret {
                node: y_id,
                offset: 1,
            },
            false,
        );
        adj.delete(false);
        assert_eq!(adj.math().children.len(), 1);
        assert_eq!(adj.math().children[0].text, "y");
    }
}
