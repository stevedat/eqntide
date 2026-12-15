use super::*;

#[test]
fn mode_popup_position_stays_fixed_until_the_next_mode_change() {
    for shell in [false, true] {
        let mut app = app_state();
        let ctx = egui::Context::default();
        prepare(&mut app, &ctx);
        frame(&mut app, &ctx, 0.0, vec![], shell);
        frame(&mut app, &ctx, 0.1, vec![key(egui::Key::ArrowRight)], shell);
        frame(&mut app, &ctx, 0.2, vec![key(egui::Key::ArrowRight)], shell);
        let anchor = app.mode_popup.rect.unwrap();
        frame(
            &mut app,
            &ctx,
            0.21,
            vec![key(egui::Key::ArrowRight)],
            shell,
        );
        assert_eq!(app.mode_popup.rect, Some(anchor));
        let output = frame(&mut app, &ctx, 0.3, vec![], shell);
        let text_rect = label_rect(&output, "Text").unwrap();
        let caret_before = output.platform_output.ime.unwrap().cursor_rect;
        let started = app.mode_popup.started;
        let output = frame(&mut app, &ctx, 0.4, vec![key(egui::Key::ArrowRight)], shell);
        assert_ne!(
            output.platform_output.ime.unwrap().cursor_rect,
            caret_before
        );
        assert_eq!(label_rect(&output, "Text"), Some(text_rect));
        let output = frame(
            &mut app,
            &ctx,
            0.5,
            vec![egui::Event::Text("abc".into())],
            shell,
        );
        assert_eq!(label_rect(&output, "Text"), Some(text_rect));
        assert_eq!(app.mode_popup.started, started);
        frame(&mut app, &ctx, 0.6, vec![key(egui::Key::Enter)], shell);
        let output = frame(&mut app, &ctx, 0.7, vec![], shell);
        let math_rect = label_rect(&output, "Math").unwrap();
        assert_ne!(math_rect.center().x, text_rect.center().x);
        let output = frame(&mut app, &ctx, 0.8, vec![key(egui::Key::ArrowRight)], shell);
        assert_eq!(label_rect(&output, "Math"), Some(math_rect));
    }
}

#[test]
fn mode_popup_delayed_geometry_never_anchors_to_a_later_caret() {
    let mut app = app_state();
    let ctx = egui::Context::default();
    prepare(&mut app, &ctx);
    frame(&mut app, &ctx, 0.0, vec![], false);
    let text_id = app.editor.root().children[1].id;
    app.editor.set_caret(
        Caret {
            node: text_id,
            offset: 0,
        },
        false,
    );
    app.render_busy = true;
    frame(&mut app, &ctx, 0.1, vec![], false);
    assert!(app.mode_popup.rect.is_none());
    app.editor.set_caret(
        Caret {
            node: text_id,
            offset: 1,
        },
        false,
    );
    app.render_busy = false;
    let output = frame(&mut app, &ctx, 0.2, vec![], false);
    assert!(label_rect(&output, "Text").is_none());
    assert!(app.mode_popup.rect.is_none());
}

#[test]
fn mode_popup_placement_clamps_flips_and_avoids_preedit() {
    let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 120.0));
    let size = Vec2::new(48.0, 24.0);
    let caret = Rect::from_min_size(Pos2::new(100.0, 20.0), Vec2::new(1.0, 30.0));
    let rect = mode_popup_rect(caret, size, viewport, None).unwrap();
    assert_eq!(rect.center().x, caret.center().x);
    assert_eq!(rect.top(), caret.bottom() + 8.0);
    for x in [0.0, 199.0] {
        let edge = caret.translate(Vec2::new(x - caret.left(), 0.0));
        assert!(viewport.contains_rect(mode_popup_rect(edge, size, viewport, None).unwrap()));
    }
    let bottom = caret.translate(Vec2::new(0.0, 60.0));
    let flipped = mode_popup_rect(bottom, size, viewport, None).unwrap();
    assert_eq!(flipped.bottom(), bottom.top() - 8.0);
    let middle = caret.translate(Vec2::new(0.0, 25.0));
    let preedit = Rect::from_min_size(middle.right_bottom(), Vec2::new(80.0, 24.0));
    let avoided = mode_popup_rect(middle, size, viewport, Some(preedit)).unwrap();
    assert!(!avoided.intersects(preedit));
    assert!(mode_popup_rect(caret, size, viewport, Some(viewport)).is_none());
    assert!(
        mode_popup_rect(caret.translate(Vec2::new(220.0, 0.0)), size, viewport, None).is_none()
    );
    let tiny = Rect::from_min_size(caret.min, Vec2::new(10.0, 12.0));
    assert_eq!(
        mode_popup_rect(caret, size, tiny, None).unwrap().min,
        tiny.min
    );
}

#[test]
fn mode_popup_canvas_keyboard_clicks_and_enter_follow_actual_mode() {
    for shell in [false, true] {
        let mut app = app_state();
        let ctx = egui::Context::default();
        prepare(&mut app, &ctx);
        frame(&mut app, &ctx, 0.0, vec![], shell);
        assert!(app.mode_popup.started.is_none());
        frame(&mut app, &ctx, 0.1, vec![key(egui::Key::ArrowRight)], shell);
        frame(&mut app, &ctx, 0.2, vec![key(egui::Key::ArrowRight)], shell);
        assert!(app.is_caret_in_text());
        let output = frame(&mut app, &ctx, 0.3, vec![], shell);
        assert!(has_rendered_text(&output, "Text"));
        let start = app.mode_popup.started;
        frame(
            &mut app,
            &ctx,
            0.4,
            vec![egui::Event::Text("a".into())],
            shell,
        );
        assert_eq!(app.mode_popup.started, start);
        frame(&mut app, &ctx, 0.5, vec![key(egui::Key::Enter)], shell);
        assert!(!app.is_caret_in_text());
        let output = frame(&mut app, &ctx, 0.6, vec![], shell);
        assert!(has_rendered_text(&output, "Math"));
        let scale = app.zoom * 96.0 / 72.0;
        let cursor = output.platform_output.ime.unwrap().cursor_rect;
        let relative = app.caret_rect(Pos2::ZERO, scale).unwrap();
        let origin = cursor.min - relative.min.to_vec2();
        let text = app.editor.math().find_all("mtext")[0].text.clone();
        assert!(text.contains('a'));
        let text_id = app.editor.root().children[1].id;
        app.editor.set_caret(
            Caret {
                node: text_id,
                offset: 1,
            },
            false,
        );
        let target = app.caret_rect(origin, scale).unwrap().center();
        app.editor.move_caret(eqntide_editor::Move::End, false);
        frame(&mut app, &ctx, 0.7, click_events(target), shell);
        assert!(app.is_caret_in_text());
        let output = frame(&mut app, &ctx, 0.8, vec![], shell);
        assert!(has_rendered_text(&output, "Text"));
        assert!(!has_rendered_text(
            &frame(&mut app, &ctx, 1.7, vec![], shell),
            "Text"
        ));
    }
}

#[test]
fn mode_popup_lifecycle_discards_suppressed_feedback() {
    for suppression in [
        "focus", "window", "busy", "draft", "tab", "modal", "command", "load",
    ] {
        let mut app = app_state();
        let ctx = egui::Context::default();
        prepare(&mut app, &ctx);
        frame(&mut app, &ctx, 0.0, vec![], true);
        let text_id = app.editor.root().children[1].id;
        app.editor.set_caret(
            Caret {
                node: text_id,
                offset: 1,
            },
            false,
        );
        frame(&mut app, &ctx, 0.1, vec![], true);
        assert!(app.mode_popup.started.is_some(), "{suppression}");
        let events = match suppression {
            "focus" => {
                ctx.memory_mut(|memory| {
                    memory.request_focus(App::editor_focus_id(StartupFocus::Latex))
                });
                vec![]
            }
            "window" => vec![egui::Event::WindowFocused(false)],
            "busy" => {
                app.busy = true;
                vec![]
            }
            "draft" => {
                app.draft_dirty = true;
                vec![]
            }
            "tab" => {
                app.tab = 3;
                vec![]
            }
            "modal" => {
                app.matrix_dialog = Some(super::super::super::MatrixDialog::default());
                vec![]
            }
            "command" => {
                app.editor.move_caret(eqntide_editor::Move::End, false);
                vec![egui::Event::Text("\\".into())]
            }
            "load" => {
                assert!(app.load_math("<math><mi>y</mi></math>", None, None));
                vec![]
            }
            _ => unreachable!(),
        };
        frame(&mut app, &ctx, 0.2, events, true);
        assert!(app.mode_popup.started.is_none(), "{suppression}");
        app.busy = false;
        app.draft_dirty = false;
        app.tab = 0;
        app.matrix_dialog = None;
        app.dismiss_command_input();
        ctx.memory_mut(|memory| memory.request_focus(App::editor_focus_id(StartupFocus::Canvas)));
        frame(
            &mut app,
            &ctx,
            0.3,
            vec![egui::Event::WindowFocused(true)],
            true,
        );
        assert!(app.mode_popup.started.is_none(), "{suppression}");
    }
}

#[test]
fn mode_popup_painting_is_passive_fixed_size_and_uses_current_geometry() {
    let mut app = app_state();
    let ctx = egui::Context::default();
    prepare(&mut app, &ctx);
    frame(&mut app, &ctx, 0.0, vec![], false);
    let text_id = app.editor.root().children[1].id;
    app.editor.set_caret(
        Caret {
            node: text_id,
            offset: 1,
        },
        false,
    );
    frame(&mut app, &ctx, 0.1, vec![], false);
    let mut sizes = Vec::new();
    for (time, zoom) in [(0.2, 1.5), (0.3, 4.0)] {
        app.zoom = zoom;
        let output = frame(&mut app, &ctx, time, vec![], false);
        let bounds = label_rect(&output, "Text").unwrap();
        sizes.push(bounds.size());
        assert!(ctx.memory(|memory| memory.has_focus(App::editor_focus_id(StartupFocus::Canvas))));
        let body = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape)
                    if shape.rect.contains_rect(bounds)
                        && shape.rect.width() < 100.0
                        && shape.corner_radius == theme::SURFACE_CORNER_RADIUS
                        && shape.blur_width == 0.0 =>
                {
                    Some(shape)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(body.fill.a(), 255);
        assert_eq!(body.stroke, Stroke::NONE);
        assert!((body.rect.width() - bounds.width() - 16.0).abs() < 0.01);
        assert!((body.rect.height() - bounds.height() - 8.0).abs() < 0.01);
    }
    assert_eq!(sizes[0], sizes[1]);
    app.render_busy = true;
    assert!(label_rect(&frame(&mut app, &ctx, 0.4, vec![], false), "Text").is_none());
    app.render_busy = false;
    app.ime = "composing".into();
    let output = frame(&mut app, &ctx, 0.5, vec![], false);
    if let Some(label) = label_rect(&output, "Text") {
        assert!(!label.intersects(label_rect(&output, "composing").unwrap()));
    }
    app.ime.clear();
    let output = frame(&mut app, &ctx, 0.6, vec![], false);
    let click = label_rect(&output, "Text").unwrap().center();
    frame(&mut app, &ctx, 0.7, click_events(click), false);
    assert!(ctx.memory(|memory| memory.has_focus(App::editor_focus_id(StartupFocus::Canvas))));
    assert!(app.editor.selected_ids().is_empty());
}

#[test]
fn mode_popup_deletion_history_and_palette_edits_report_final_mode() {
    let mut app = app_state();
    let ctx = egui::Context::default();
    prepare(&mut app, &ctx);
    assert!(app.load_math("<math><mi>x</mi><mtext>c</mtext></math>", None, None));
    let text_id = app.editor.root().children[1].id;
    app.editor.set_caret(
        Caret {
            node: text_id,
            offset: 1,
        },
        false,
    );
    frame(&mut app, &ctx, 0.0, vec![], true);
    frame(&mut app, &ctx, 0.1, vec![key(egui::Key::Backspace)], true);
    assert!(!app.is_caret_in_text());
    assert_eq!(app.mode_popup.presentation(0.2).unwrap().0, "Math");
    for (time, shift, expected) in [(0.3, false, "Text"), (0.4, true, "Math")] {
        let event = egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                command: true,
                ctrl: true,
                shift,
                ..Default::default()
            },
        };
        frame(&mut app, &ctx, time, vec![event], true);
        assert_eq!(
            app.mode_popup.presentation(time + 0.01).unwrap().0,
            expected
        );
    }
    app.insert_template(r"\text{cm}");
    frame(&mut app, &ctx, 0.5, vec![], true);
    let text_id = app.editor.root().children.last().unwrap().id;
    app.editor.set_caret(
        Caret {
            node: text_id,
            offset: 1,
        },
        false,
    );
    frame(&mut app, &ctx, 0.6, vec![], true);
    assert!(app.is_caret_in_text());
    app.insert_template(r"\frac{#?}{#?}");
    frame(&mut app, &ctx, 0.7, vec![], true);
    assert_eq!(app.mode_popup.presentation(0.8).unwrap().0, "Math");
}

#[test]
fn mode_popup_does_not_expand_scroll_content_or_reset_when_scrolled() {
    let mut app = app_state();
    let ctx = egui::Context::default();
    prepare(&mut app, &ctx);
    let text_id = app.editor.root().children[1].id;
    let mut sizes = Vec::new();
    for (time, in_text) in [(0.0, false), (0.1, true), (0.2, true)] {
        if in_text {
            app.editor.set_caret(
                Caret {
                    node: text_id,
                    offset: 1,
                },
                false,
            );
        }
        let mut output = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                let scroll = app.draw_canvas(ui);
                sizes.push(scroll.content_size);
            },
        );
        output.textures_delta.clear();
    }
    assert_eq!(sizes[0], sizes[1]);
    assert_eq!(sizes[1], sizes[2]);
    assert_eq!(app.mode_popup.started, Some(0.1));
    app.rendered = None;
    let output = frame(&mut app, &ctx, 0.3, vec![], false);
    assert!(label_rect(&output, "Text").is_none());
    assert_eq!(app.mode_popup.started, Some(0.1));
}

fn prepare(app: &mut App, ctx: &egui::Context) {
    crate::theme::ThemeTokens::apply_style(ctx);
    assert!(app.load_math(
        "<math><mi>x</mi><mtext>cm</mtext><mi>z</mi></math>",
        None,
        None
    ));
    app.editor.move_caret(eqntide_editor::Move::Home, false);
    ctx.memory_mut(|memory| memory.request_focus(App::editor_focus_id(StartupFocus::Canvas)));
}

fn frame(
    app: &mut App,
    ctx: &egui::Context,
    time: f64,
    events: Vec<egui::Event>,
    shell: bool,
) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::from(crate::app::MIN_WINDOW_SIZE),
            )),
            time: Some(time),
            focused: !events
                .iter()
                .any(|event| matches!(event, egui::Event::WindowFocused(false))),
            events,
            ..Default::default()
        },
        |ui| {
            if shell {
                app.draw_shell(ui);
            } else {
                app.draw_canvas(ui);
            }
        },
    );
    output.textures_delta.clear();
    output
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn label_rect(output: &egui::FullOutput, label: &str) -> Option<Rect> {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Text(shape) if shape.galley.text() == label => {
                Some(Rect::from_min_size(shape.pos, shape.galley.size()))
            }
            _ => None,
        })
}

#[test]
fn mode_popup_transitions_replace_without_retriggering_same_mode() {
    let mut state = ModePopupState::default();
    state.observe(false, 0.0);
    assert!(state.presentation(0.1).is_none());
    state.observe(true, 1.0);
    assert_eq!(state.presentation(1.1).unwrap().0, "Text");
    state.observe(true, 1.5);
    assert_eq!(state.started, Some(1.0));
    state.observe(false, 1.6);
    assert_eq!(state.started, Some(1.6));
    assert_eq!(state.presentation(1.7).unwrap().0, "Math");
    state.reset();
    state.observe(true, 2.0);
    assert!(state.presentation(2.1).is_none());
}

#[test]
fn mode_popup_timing_and_repaint_deadlines_are_bounded() {
    let mut state = ModePopupState::default();
    state.observe(false, 0.0);
    state.observe(true, 0.0);
    for (now, expected) in [
        (0.0, 0.0),
        (0.04, 0.5),
        (0.08, 1.0),
        (0.78, 1.0),
        (0.84, 0.5),
    ] {
        let (_, opacity, delay) = state.presentation(now).unwrap();
        assert!((opacity - expected).abs() < 0.0001);
        if !(FADE_IN..HOLD_END).contains(&now) {
            assert!(delay.is_zero());
        } else {
            assert!((delay.as_secs_f64() - (HOLD_END - now)).abs() < 0.0001);
        }
    }
    assert!(state.presentation(0.9).is_none());
    assert!(state.started.is_none());
    state.observe(true, 1.0);
    assert!(state.presentation(1.1).is_none());
}

fn app_state() -> App {
    let (sender, receiver) = std::sync::mpsc::channel();
    App::from_parts(None, crate::EventSender::new(sender), receiver, vec![])
}

fn has_rendered_text(output: &egui::FullOutput, label: &str) -> bool {
    label_rect(output, label).is_some()
}

fn click_events(pos: Pos2) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(pos),
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}
