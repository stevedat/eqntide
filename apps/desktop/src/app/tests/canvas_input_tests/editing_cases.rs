use super::*;

#[test]
fn canvas_inserts_text_only_when_enter_confirms_a_complete_argument() {
    use egui::Key;
    let mut app = crate::app::tests::helpers::app();
    type_canvas(&mut app, "x + 1");
    let before = app.editor.math();

    type_canvas(&mut app, r"\text ");
    canvas_key(&mut app, Key::Enter);
    assert!(app.status.contains("Invalid LaTeX command"));
    assert_eq!(app.editor.math(), before);

    type_canvas(&mut app, "{5 cm ");
    assert_eq!(app.editor.math(), before);
    type_canvas(&mut app, "} ");
    assert_eq!(app.editor.math(), before);
    assert!(app.command_input.is_some());
    canvas_key(&mut app, Key::Enter);
    assert!(app.command_input.is_none());
    assert!(!app.is_caret_in_text());
    assert_eq!(app.editor.math().find_all("mtext")[0].text, "5 cm ");

    let before = app.editor.math();
    type_canvas(&mut app, r"\text+");
    canvas_key(&mut app, Key::Enter);
    assert!(app.status.contains("Invalid LaTeX command"));
    assert_eq!(app.editor.math(), before);
}

#[test]
fn canvas_arrows_and_space_distinguish_text_and_math_at_both_edges() {
    use egui::Key;
    let mut app = crate::app::tests::helpers::app();
    type_canvas(&mut app, r"\text{cm}");
    canvas_key(&mut app, Key::Enter);
    type_canvas(&mut app, "x");
    canvas_key(&mut app, Key::ArrowLeft);
    assert!(!app.is_caret_in_text());
    type_canvas(&mut app, " ");
    assert_eq!(app.editor.math().to_latex(), r"\text{cm}x");
    canvas_key(&mut app, Key::ArrowLeft);
    assert!(app.is_caret_in_text());
    assert_eq!(app.editor.caret().offset, 2);
    canvas_key(&mut app, Key::ArrowLeft);
    assert_eq!(app.editor.caret().offset, 1);
    canvas_key(&mut app, Key::ArrowRight);
    assert!(app.is_caret_in_text());
    assert_eq!(app.editor.caret().offset, 2);
    canvas_key(&mut app, Key::ArrowRight);
    assert!(!app.is_caret_in_text());
    canvas_key(&mut app, Key::ArrowLeft);
    type_canvas(&mut app, " ");
    assert_eq!(app.editor.math().to_latex(), r"\text{cm }x");

    canvas_key(&mut app, Key::Home);
    assert!(!app.is_caret_in_text());
    canvas_key(&mut app, Key::ArrowRight);
    assert!(app.is_caret_in_text());
    assert_eq!(app.editor.caret().offset, 0);
    canvas_key(&mut app, Key::ArrowLeft);
    assert!(!app.is_caret_in_text());
    type_canvas(&mut app, " ");
    assert_eq!(app.editor.math().find_all("mtext")[0].text, "cm ");
    canvas_key(&mut app, Key::ArrowRight);
    type_canvas(&mut app, r" \/_^");
    assert!(app.command_input.is_none());
    assert_eq!(app.editor.math().find_all("mtext")[0].text, r" \/_^cm ");
}

#[test]
fn enter_leaves_canvas_text_and_resumes_math_input() {
    use egui::Key;
    let mut app = crate::app::tests::helpers::app();
    type_canvas(&mut app, r"\text{ngày mà em đến}");
    canvas_key(&mut app, Key::Enter);
    canvas_key(&mut app, Key::ArrowLeft);
    assert!(app.is_caret_in_text());
    let before = app.editor.math();

    canvas_key(&mut app, Key::Enter);
    assert_eq!(app.editor.math(), before);
    assert!(!app.is_caret_in_text());
    type_canvas(&mut app, "x+1");
    assert_eq!(app.editor.math().to_latex(), r"\text{ngày mà em đến}x+1");
}

#[test]
fn canvas_arrows_keep_decomposed_vietnamese_letters_together() {
    use egui::Key;
    let mut app = crate::app::tests::helpers::app();
    type_canvas(&mut app, "\\text{e\u{0302}\u{0301}x}");
    canvas_key(&mut app, Key::Enter);
    canvas_key(&mut app, Key::ArrowLeft);
    assert_eq!(app.editor.caret().offset, 4);
    canvas_key(&mut app, Key::ArrowLeft);
    assert_eq!(app.editor.caret().offset, 3);
    canvas_key(&mut app, Key::ArrowLeft);
    assert_eq!(app.editor.caret().offset, 0);
    assert!(app.is_caret_in_text());
}

#[test]
fn canvas_exit_from_text_in_fraction_stays_in_the_same_slot() {
    let mut app = crate::app::tests::helpers::app();
    assert!(app.load_math(
        "<math><mfrac><mtext>cm</mtext><mn>2</mn></mfrac></math>",
        None,
        None
    ));
    let id = app.editor.root().children[0].children[0].children[0].id;
    app.editor.set_caret(
        Caret {
            node: id,
            offset: 2,
        },
        false,
    );
    canvas_key(&mut app, egui::Key::ArrowRight);
    assert!(!app.is_caret_in_text());
    type_canvas(&mut app, "x");
    assert_eq!(app.editor.math().to_latex(), r"\frac{\text{cm}x}{2}");
}

#[test]
fn typed_fraction_groups_fill_slots_and_exit_back_to_the_outer_equation() {
    let mut app = crate::app::tests::helpers::app();
    type_canvas(&mut app, r"\frac{1}{\sqrt{2}}");
    assert!(app.command_input.is_some());
    assert!(app.handle_command_key(egui::Key::Enter, egui::Modifiers::NONE));
    type_canvas(&mut app, "+x");
    assert_eq!(app.editor.math().to_latex(), r"\frac{1}{\sqrt{2}}+x");
    assert!(app.command_input.is_none());
    assert!(app.latex_groups.is_empty());
    type_canvas(&mut app, "{y}");
    assert!(
        app.editor.math().to_xml().contains('{'),
        "literal braces still work outside LaTeX groups"
    );
}

#[test]
fn standardized_latex_roundtrip_on_desktop_editor() {
    let mut app = crate::app::tests::helpers::app();
    assert!(app.load_math("<math><mi>A</mi><mo>\\</mo><mi>B</mi></math>", None, None));
    assert_eq!(app.latex, r"A \setminus B");

    let mut second_app = crate::app::tests::helpers::app();
    type_canvas(&mut second_app, r"90\degree");
    assert!(second_app.handle_command_key(egui::Key::Enter, egui::Modifiers::NONE));
    assert_eq!(second_app.latex, r"90^\circ");
}

#[test]
fn backspace_and_delete_on_canvas_remove_empty_system_rows() {
    let ctx = egui::Context::default();
    let key_input = |key: egui::Key| egui::RawInput {
        events: vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };

    let mut app = crate::app::tests::helpers::app();
    app.insert_template(r"\left\{ \begin{array}{l} #? \\ #? \end{array} \right.");
    app.handle_canvas_text("x=1");
    // Insert an extra empty row in the middle, then fill row 3.
    ctx.run_ui(key_input(egui::Key::Enter), |ui| {
        app.handle_canvas_keyboard(ui)
    })
    .textures_delta
    .clear();
    app.editor
        .move_caret(eqntide_editor::Move::NextPlaceholder, false);
    app.handle_canvas_text("y=2");
    app.mark_canvas_changed();
    assert_eq!(
        app.editor
            .math()
            .iter()
            .into_iter()
            .find(|node| node.tag == "mtable")
            .unwrap()
            .children
            .len(),
        3
    );

    // Move caret into the empty middle row (row 1) and press Backspace.
    let row1_cell = app.editor.root().children[0].children[1].children[1].children[0].id;
    app.editor.set_caret(
        eqntide_editor::Caret {
            node: row1_cell,
            offset: 0,
        },
        false,
    );
    ctx.run_ui(key_input(egui::Key::Backspace), |ui| {
        app.handle_canvas_keyboard(ui)
    })
    .textures_delta
    .clear();
    let after_bs = app.editor.math();
    assert_eq!(
        after_bs
            .iter()
            .into_iter()
            .find(|node| node.tag == "mtable")
            .unwrap()
            .children
            .len(),
        2
    );
    assert_eq!(app.latex, after_bs.to_latex());

    // Undo restores the empty middle row, then Delete removes it as well.
    app.editor.undo();
    app.mark_canvas_changed();
    assert_eq!(
        app.editor
            .math()
            .iter()
            .into_iter()
            .find(|node| node.tag == "mtable")
            .unwrap()
            .children
            .len(),
        3
    );
    ctx.run_ui(key_input(egui::Key::Delete), |ui| {
        app.handle_canvas_keyboard(ui)
    })
    .textures_delta
    .clear();
    let after_del = app.editor.math();
    assert_eq!(
        after_del
            .iter()
            .into_iter()
            .find(|node| node.tag == "mtable")
            .unwrap()
            .children
            .len(),
        2
    );
    assert_eq!(app.latex, after_del.to_latex());
}

#[test]
fn palette_accents_wrap_only_active_selection_and_keep_empty_slots() {
    for (source, expected_latex) in [
        (r"\widehat{#?}", r"\widehat{x}"),
        (r"\hat{#?}", r"\widehat{x}"),
        (r"\underline{#?}", r"\underline{x}"),
        (r"\boxed{#?}", r"\boxed{x}"),
    ] {
        // Without a selection, inserting after `x` keeps `x` as a sibling and adds an empty slot.
        let mut app = crate::app::tests::helpers::app();
        app.editor.insert_text("x");
        app.insert_template(source);
        let without_selection = app.editor.math();
        assert_eq!(without_selection.children.len(), 2, "{source}");
        assert!(without_selection.children[0]
            .to_xml()
            .contains("<mi>x</mi>"));
        assert!(!without_selection.children[1]
            .to_xml()
            .contains("<mi>x</mi>"));

        // With an explicit selection, the same template wraps `x` in one undo step.
        let mut selected_app = crate::app::tests::helpers::app();
        selected_app.editor.insert_text("x");
        let before = selected_app.editor.math();
        selected_app.editor.select_all();
        selected_app.insert_template(source);
        let math = selected_app.editor.math();
        assert_eq!(math.children.len(), 1, "{source}");
        assert!(math.to_xml().contains("<mi>x</mi>"));
        assert_eq!(selected_app.latex, expected_latex, "{source}");
        assert_eq!(selected_app.latex, math.to_latex());
        selected_app.editor.undo();
        assert_eq!(selected_app.editor.math(), before, "{source}");
    }
}

#[test]
fn placeholder_decoration_uses_render_geometry_without_changing_equations() {
    for (xml, slots) in [
        ("<math/>", 1),
        ("<math><mfrac><mrow/><mrow/></mfrac></math>", 2),
        ("<math><msqrt><mrow/></msqrt></math>", 1),
        ("<math><mi>□</mi></math>", 0),
    ] {
        let mut app = crate::app::tests::helpers::app();
        app.load_math(xml, None, None);
        let before = app.editor.math();
        let ctx = egui::Context::default();
        app.request_render(&ctx);
        let Event::Render(_, result) = app.rx.recv_timeout(Duration::from_secs(5)).unwrap() else {
            panic!("expected equation render")
        };
        let rendered = result.unwrap();
        assert_eq!(rendered.placeholders.len(), slots, "{xml}");
        assert!(rendered
            .placeholders
            .iter()
            .all(|rect| rect.width > 0.0 && rect.height > 0.0));
        assert_eq!(app.editor.math(), before);
        assert!(!app.editor.math().to_xml().contains(PLACEHOLDER_ATTR));
    }
}

#[test]
fn canvas_does_not_underline_text_runs() {
    let mut app = crate::app::tests::helpers::app();
    let xml = r#"<math><mi>x</mi><mi mathvariant="normal">d</mi><mtext>với </mtext><mtext> </mtext><mtext/></math>"#;
    app.load_math(xml, None, None);
    let original = app.editor.math();
    let ctx = egui::Context::default();
    let mut color = Color32::TRANSPARENT;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        color = app.active_canvas_palette(ui.visuals().dark_mode).text_caret;
        app.draw_canvas(ui);
    });
    output.textures_delta.clear();
    let underlines = output.shapes.iter().filter(|shape| {
        matches!(&shape.shape, egui::Shape::LineSegment { stroke, .. } if stroke.color == color)
    });
    assert_eq!(underlines.count(), 0);
    assert_eq!(app.editor.math(), original);
}

#[test]
fn selected_token_exports_as_a_renderable_math_equation() {
    let mut app = crate::app::tests::helpers::app();
    app.load_math("<math><mi>xyz</mi></math>", None, None);
    let id = app.editor.root().children[0].id;
    app.editor.set_caret(
        Caret {
            node: id,
            offset: 0,
        },
        false,
    );
    app.editor.set_caret(
        Caret {
            node: id,
            offset: 1,
        },
        true,
    );
    let math = app.selected_equation();
    assert_eq!(math.tag, "math");
    assert_eq!(math.children[0].text, "x");
    assert!(eqntide::render::measure(&math, 12.0).unwrap().0 > 0.0);
}

#[test]
fn editor_controls_preserve_active_focus_for_canvas_and_latex() {
    let canvas_id = egui::Id::unique("equation-canvas");
    let latex_id = egui::Id::unique("latex-source");

    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    let mut app = crate::app::tests::helpers::app();
    let out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(ctx.memory(|mem| mem.has_focus(canvas_id)));

    // Click the Fractions category button and keep Equation Canvas focus.
    let fractions_pos = find_text_center(&out, |text| text == "Fractions & Radicals");
    let out = run_ui_pass_frame(&ctx, &mut app, click_events(fractions_pos));
    assert!(ctx.memory(|mem| mem.has_focus(canvas_id)));

    // Click the output target and keep Equation Canvas focus.
    let mt_pos = find_text_center(&out, |text| text == "MathType");
    let _out = run_ui_pass_frame(&ctx, &mut app, click_events(mt_pos));
    assert!(ctx.memory(|mem| mem.has_focus(canvas_id)));

    // Click into LaTeX source box to switch active focus there.
    let latex_rect = ctx.read_response(latex_id).unwrap().rect;
    let out = run_ui_pass_frame(&ctx, &mut app, click_events(latex_rect.center()));
    assert!(ctx.memory(|mem| mem.has_focus(latex_id)));

    // Click palette and output target controls and keep LaTeX source focus.
    let palette_pos = out
        .shapes
        .iter()
        .find_map(|clipped| {
            let rect = clipped.shape.visual_bounding_rect();
            if rect.min.x > SIDEBAR_WIDTH
                && rect.min.y < 140.0
                && (rect.width() - PALETTE_BUTTON_SIZE.x).abs() <= 1.0
                && (rect.height() - PALETTE_BUTTON_SIZE.y).abs() <= 1.0
            {
                Some(rect.center())
            } else {
                None
            }
        })
        .expect("palette button rect");
    let out = run_ui_pass_frame(&ctx, &mut app, click_events(palette_pos));
    assert!(ctx.memory(|mem| mem.has_focus(latex_id)));

    let omml_pos = find_text_center(&out, |text| text == "OMML");
    run_ui_pass_frame(&ctx, &mut app, click_events(omml_pos));
    assert!(ctx.memory(|mem| mem.has_focus(latex_id)));
}

#[test]
fn placeholder_paint_uses_light_radius_dashed_stroke_and_transparent_interior() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    app.load_math("<math><mfrac><mrow/><mrow/></mfrac></math>", None, None);

    for (theme, dark) in [(egui::Theme::Light, false), (egui::Theme::Dark, true)] {
        ctx.set_theme(theme);
        let pal = app.active_canvas_palette(dark);
        assert_eq!(pal.placeholder_bg, Color32::TRANSPARENT);

        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 300.0))),
                ..Default::default()
            },
            |ui| {
                app.draw_canvas(ui);
            },
        );
        output.textures_delta.clear();

        let dashed_strokes = output
            .shapes
            .iter()
            .filter(|clipped| {
                matches!(
                    &clipped.shape,
                    egui::Shape::LineSegment { stroke, .. }
                        if stroke.color == pal.placeholder_stroke
                )
            })
            .count();
        assert!(
            dashed_strokes >= 8,
            "expected dashed placeholder segments, got {dashed_strokes}"
        );

        let rounded_rects_with_fill = output
            .shapes
            .iter()
            .filter(|clipped| {
                matches!(
                    &clipped.shape,
                    egui::Shape::Rect(rect_shape)
                        if rect_shape.corner_radius == theme::CONTROL_CORNER_RADIUS
                            && rect_shape.rect.width() < 100.0
                            && rect_shape.rect.height() < 100.0
                )
            })
            .count();
        assert_eq!(
            rounded_rects_with_fill, 0,
            "placeholders must not paint 6px-rounded filled boxes"
        );
    }
}

#[test]
fn canvas_selection_renders_contiguous_lightly_rounded_highlight() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    app.load_math(
        "<math><mfrac><mn>1</mn><mn>2</mn></mfrac><msup><mi>x</mi><mn>2</mn></msup><mo>+</mo><mn>2</mn><mi>x</mi><mo>-</mo><mn>1</mn><mo>=</mo><mn>0</mn></math>",
        None,
        None,
    );
    app.sync_render(&ctx);
    let pal = app.active_canvas_palette(ctx.theme() == egui::Theme::Dark);

    // 1) Selecting the full multi-term expression renders one contiguous 2px-rounded selection rect.
    app.editor.select_all();
    let mut all_out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 300.0))),
            ..Default::default()
        },
        |ui| {
            app.draw_canvas(ui);
        },
    );
    all_out.textures_delta.clear();

    let sel_rects: Vec<_> = all_out
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect_shape) if rect_shape.fill == pal.selection_bg => {
                Some(rect_shape.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(sel_rects.len(), 1, "expected 1 contiguous selection rect");
    assert_eq!(
        sel_rects[0].corner_radius,
        theme::CANVAS_OVERLAY_CORNER_RADIUS
    );

    // 2) Selecting `-` alone spans x-height above baseline instead of hanging downward.
    let minus_id = app.editor.root().children[5].id;
    let minus_region = app.hit_region(minus_id).unwrap();
    let scale = app.zoom * 96.0 / 72.0;
    app.editor.select_node(minus_id);
    let minus_rect = app.selection_rect(Pos2::ZERO, scale).unwrap();
    let expected_top = (minus_region.baseline - 0.45 * CANVAS_FONT_PT) * scale;
    let expected_bottom = minus_region.baseline * scale;
    assert!((minus_rect.top() - expected_top).abs() < 0.1);
    assert!((minus_rect.bottom() - expected_bottom).abs() < 0.1);
    assert!(minus_rect.top() < minus_region.y * scale);

    // Selecting `2` in `\frac{1}{2}` fits snugly to `2`'s ink bounds without descender overhang.
    let two_id = app.editor.root().children[0].children[1].id;
    let two_region = app.hit_region(two_id).unwrap();
    app.editor.select_node(two_id);
    let two_rect = app.selection_rect(Pos2::ZERO, scale).unwrap();
    assert!((two_rect.top() - two_region.y * scale).abs() < 0.1);
    assert!((two_rect.bottom() - (two_region.y + two_region.height) * scale).abs() < 0.1);

    // 3) Selecting a substring inside a token highlights only the [start..end] caret span.
    app.load_math("<math><mi>abc</mi></math>", None, None);
    app.sync_render(&ctx);
    let token_id = app.editor.root().children[0].id;
    let token_region = app.hit_region(token_id).unwrap();
    app.editor.set_caret(
        Caret {
            node: token_id,
            offset: 0,
        },
        false,
    );
    app.editor.set_caret(
        Caret {
            node: token_id,
            offset: 2,
        },
        true,
    );
    let sub_rect = app.selection_rect(Pos2::ZERO, scale).unwrap();
    let expected_width = (token_region.carets[2] - token_region.carets[0]) * scale;
    assert!((sub_rect.width() - expected_width).abs() < 0.1);
    assert!(sub_rect.width() < token_region.width * scale);
}

#[test]
fn canvas_drag_selection_excludes_character_before_midpoint() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    app.load_math(
        "<math><mfrac><mn>1</mn><mn>2</mn></mfrac><msup><mi>x</mi><mn>2</mn></msup><mo>-</mo><mn>2</mn><mi>x</mi><mo>+</mo><mn>1</mn><mo>=</mo><mn>0</mn></math>",
        None,
        None,
    );
    app.sync_render(&ctx);

    let msup_id = app.editor.root().children[1].id;
    let base_x_id = app.editor.root().children[1].children[0].id;
    let minus_id = app.editor.root().children[2].id;
    let two_id = app.editor.root().children[3].id;

    let x_region = app.hit_region(base_x_id).unwrap();
    let two_region = app.hit_region(two_id).unwrap();
    let scale = app.zoom * 96.0 / 72.0;

    // Initial pass registers the canvas widget and its origin.
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 300.0))),
            ..Default::default()
        },
        |ui| {
            app.draw_canvas(ui);
        },
    )
    .textures_delta
    .clear();
    let canvas_rect = ctx
        .read_response(egui::Id::unique("equation-canvas"))
        .unwrap()
        .rect;
    let origin = canvas_rect.min + Vec2::new(4.0, 8.0);

    let press_pos = origin
        + Vec2::new(
            (x_region.x + x_region.width * 0.2) * scale,
            (x_region.y + x_region.height * 0.5) * scale,
        );
    let drag_before_half = origin
        + Vec2::new(
            (two_region.x + two_region.width * 0.25) * scale,
            (two_region.y + two_region.height * 0.5) * scale,
        );
    let drag_after_half = origin
        + Vec2::new(
            (two_region.x + two_region.width * 0.75) * scale,
            (two_region.y + two_region.height * 0.5) * scale,
        );

    let run_pointer = |app: &mut App, events: Vec<egui::Event>| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 300.0))),
                events,
                ..Default::default()
            },
            |ui| {
                app.draw_canvas(ui);
            },
        )
        .textures_delta
        .clear();
    };

    // Press in left half of `x` and drag into left half of `2` -> caret sits before `2`,
    // and `2` is NOT included in the selection highlight.
    run_pointer(
        &mut app,
        vec![
            egui::Event::PointerMoved(press_pos),
            egui::Event::PointerButton {
                pos: press_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    run_pointer(&mut app, vec![egui::Event::PointerMoved(drag_before_half)]);
    assert_eq!(
        app.editor.caret(),
        Caret {
            node: two_id,
            offset: 0,
        }
    );
    assert_eq!(app.editor.selected_ids(), vec![msup_id, minus_id]);
    let selection_before = app.selection_rect(origin, scale).unwrap();
    assert!(selection_before.right() < origin.x + two_region.x * scale);

    // Continue dragging past the midpoint of `2` -> caret moves after `2` and `2` is included.
    run_pointer(&mut app, vec![egui::Event::PointerMoved(drag_after_half)]);
    assert_eq!(
        app.editor.caret(),
        Caret {
            node: two_id,
            offset: 1,
        }
    );
    assert_eq!(app.editor.selected_ids(), vec![msup_id, minus_id, two_id]);
    let selection_after = app.selection_rect(origin, scale).unwrap();
    assert!(selection_after.right() >= origin.x + (two_region.x + two_region.width) * scale - 0.5);
}

#[test]
fn canvas_preview_and_geometry_ignore_output_font_size() {
    let ctx = egui::Context::default();
    let xml = "<math><mfrac><msup><mi>x</mi><mn>2</mn></msup><mrow/></mfrac></math>";
    for session in [None, Some("office".to_owned())] {
        for zoom in [1.5, 2.0, 4.0] {
            let mut app = crate::app::tests::helpers::app();
            app.session = session.clone();
            app.zoom = zoom;
            assert!(app.load_math(xml, None, Some(12.0)));
            app.sync_render(&ctx);
            let rendered = app.rendered.as_ref().unwrap();
            let before = Rendered {
                image: rendered.image.clone(),
                preview: rendered.preview.clone(),
                placeholders: rendered.placeholders.clone(),
            };
            let origin = Pos2::new(20.0, 30.0);
            let scale = zoom * 96.0 / 72.0;
            let caret_before = app.caret_rect(origin, scale);
            let caret_font_before = app.caret_font_pt(app.editor.caret().node);
            assert!(!before.placeholders.is_empty());
            app.font_pt = 36.0;
            app.mark_canvas_changed();
            app.sync_render(&ctx);
            assert!(app.is_dirty());
            assert_eq!(app.font_pt, 36.0);
            let after = app.rendered.as_ref().unwrap();
            assert_eq!(before.image, after.image);
            assert_eq!(
                before.preview.preview.width_pt,
                after.preview.preview.width_pt
            );
            assert_eq!(
                before.preview.preview.height_pt,
                after.preview.preview.height_pt
            );
            assert_eq!(caret_before, app.caret_rect(origin, scale));
            assert_eq!(
                caret_font_before,
                app.caret_font_pt(app.editor.caret().node)
            );
            for (previous, current) in before.preview.regions.iter().zip(&after.preview.regions) {
                assert_eq!(previous.carets, current.carets);
                assert_eq!(
                    (previous.x, previous.y, previous.width, previous.height),
                    (current.x, current.y, current.width, current.height)
                );
            }
            assert!(app.load_math(xml, None, Some(36.0)));
            app.sync_render(&ctx);
            assert_eq!(before.image, app.rendered.as_ref().unwrap().image);
        }
    }
}

#[test]
fn canvas_arrow_right_in_big_operator_keeps_math_variables_out_of_mathrm() {
    let mut app = crate::app::tests::helpers::app();
    app.insert_template(r"\sum\limits_{#?}^{#?} #?");
    type_canvas(&mut app, "a");
    canvas_key(&mut app, egui::Key::ArrowRight);
    type_canvas(&mut app, "a");
    canvas_key(&mut app, egui::Key::ArrowRight);
    type_canvas(&mut app, "a");
    canvas_key(&mut app, egui::Key::ArrowRight);
    type_canvas(&mut app, "hasdasd+a");
    canvas_key(&mut app, egui::Key::ArrowRight);
    type_canvas(&mut app, "asdasd");

    assert!(!app.latex.contains(r"\mathrm"), "{}", app.latex);
    assert_eq!(app.latex, r"\sum_{a}^{a}ahasdasd+aasdasd");
}

#[test]
fn canvas_backspace_and_delete_in_big_op_trailing_placeholder_select_then_delete() {
    use egui::Key;
    for key in [Key::Backspace, Key::Delete] {
        let mut app = crate::app::tests::helpers::app();
        app.insert_template(r"\sum\limits_{#?}^{#?} #?");
        let wrapper_id = app.editor.root().children[0].id;
        canvas_key(&mut app, Key::ArrowRight);
        canvas_key(&mut app, Key::ArrowRight);

        canvas_key(&mut app, key);
        assert_eq!(app.editor.selected_ids(), vec![wrapper_id], "{key:?}");

        canvas_key(&mut app, key);
        assert!(app.editor.math().children.is_empty(), "{key:?}");
        assert!(app.latex.is_empty(), "{key:?}");
    }
}

#[test]
fn canvas_deleting_content_in_evaluation_bar_keeps_left_placeholder_box() {
    use egui::Key;
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    type_canvas(&mut app, "f(x)=");
    app.insert_template(r"\left. #? \right|_{#?}^{#?}");
    app.sync_render(&ctx);
    assert_eq!(app.rendered.as_ref().unwrap().placeholders.len(), 3);

    type_canvas(&mut app, "a");
    app.sync_render(&ctx);
    assert_eq!(app.rendered.as_ref().unwrap().placeholders.len(), 2);

    canvas_key(&mut app, Key::Backspace);
    app.sync_render(&ctx);
    assert_eq!(app.rendered.as_ref().unwrap().placeholders.len(), 3);

    // Next Backspace selects the entire evaluation bar; second deletes it leaving `f(x)=`.
    let eval_id = app.editor.root().children[5].id;
    canvas_key(&mut app, Key::Backspace);
    assert_eq!(app.editor.selected_ids(), vec![eval_id]);
    canvas_key(&mut app, Key::Backspace);
    assert_eq!(app.latex, "f(x)=");
}

#[test]
fn explicit_template_wrapping_across_palette_commands_and_shorthands() {
    // 1. Palette insertions after a token leave the preceding token untouched.
    for (source, expected_children, expected_latex) in [
        (r"\widehat{#?}", 2, r"x\widehat{}"),
        (r"\boxed{#?}", 2, r"x\boxed{}"),
        ("^{#?}", 2, r"x{}^{}"),
        (r"\sum\limits_{#?}^{#?} #?", 2, r"x\sum_{}^{}"),
        (r"\int", 2, r"x\int"),
    ] {
        let mut app = crate::app::tests::helpers::app();
        type_canvas(&mut app, "x");
        app.insert_template(source);
        let math = app.editor.math();
        assert_eq!(
            math.children.len(),
            expected_children,
            "{source}: {}",
            math.to_xml()
        );
        assert_eq!(app.latex, expected_latex, "{source}: {}", math.to_xml());
    }

    // 2. `\command` popup insertions after a token never wrap the token without a selection.
    for (typed_cmd, expected_latex) in [
        (r"\widehat", r"x\widehat{}"),
        (r"\vec", r"x\overrightarrow{}"),
    ] {
        let mut app = crate::app::tests::helpers::app();
        type_canvas(&mut app, "x");
        type_canvas(&mut app, typed_cmd);
        assert!(app.handle_command_key(egui::Key::Enter, egui::Modifiers::NONE));
        let math = app.editor.math();
        assert_eq!(math.children.len(), 2, "{typed_cmd}");
        assert_eq!(app.latex, expected_latex, "{typed_cmd}");
    }

    // 3. Inline keyboard shorthands (`^`, `_`, `/`) still wrap the preceding expression.
    for (typed, expected_latex) in [
        ("x^a", "{x}^{a}"),
        ("x_a", "{x}_{a}"),
        ("x/a", r"\frac{x}{a}"),
    ] {
        let mut app = crate::app::tests::helpers::app();
        type_canvas(&mut app, typed);
        assert_eq!(app.latex, expected_latex, "{typed}");
        assert_eq!(app.latex, app.editor.math().to_latex(), "{typed}");
    }

    // 4. Active selections wrap templates, push big-op selections right, keep `\lim` in lower limit,
    // and let bare `\int` replace the selection.
    let mut hat_app = crate::app::tests::helpers::app();
    type_canvas(&mut hat_app, "x");
    hat_app.editor.select_all();
    hat_app.insert_template(r"\widehat{#?}");
    assert_eq!(hat_app.latex, r"\widehat{x}");

    let mut sum_app = crate::app::tests::helpers::app();
    type_canvas(&mut sum_app, "x");
    sum_app.editor.select_all();
    sum_app.insert_template(r"\sum\limits_{#?}^{#?} #?");
    let sum_math = sum_app.editor.math();
    assert_eq!(sum_math.children.len(), 1);
    let sum_row = &sum_math.children[0];
    assert_eq!(sum_row.children.len(), 2);
    assert!(sum_row.children[0].children[1].children.is_empty());
    assert!(sum_row.children[1].to_xml().contains("<mi>x</mi>"));
    type_canvas(&mut sum_app, "i=1");
    assert_eq!(sum_app.latex, r"\sum_{i=1}^{}x");

    let mut lim_app = crate::app::tests::helpers::app();
    type_canvas(&mut lim_app, "x");
    lim_app.editor.select_all();
    lim_app.insert_template(r"\lim_{#? \to #?}");
    assert_eq!(lim_app.latex, r"\lim_{x \rightarrow }");

    let mut int_app = crate::app::tests::helpers::app();
    type_canvas(&mut int_app, "x");
    int_app.editor.select_all();
    int_app.insert_template(r"\int");
    assert_eq!(int_app.latex, r"\int");
}

#[test]
fn ime_window_blur_and_tab_switch_clear_preedit_without_locking_out_input() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);

    // 1. Preedit sets `app.ime`; losing window focus must clear it so typing works again.
    let _ = run_ui_pass_frame(
        &ctx,
        &mut app,
        vec![egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "a".into(),
            active_range_chars: None,
        })],
    );
    assert_eq!(app.ime, "a");
    let _ = run_ui_pass_frame(
        &ctx,
        &mut app,
        vec![
            egui::Event::WindowFocused(false),
            egui::Event::Text("x".into()),
        ],
    );
    assert!(app.ime.is_empty());
    assert_eq!(app.latex, "x");

    // 2. Switching away from the Editor tab also clears any stale IME preedit.
    app.ime = "stale".into();
    app.tab = 1;
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(app.ime.is_empty());
}
