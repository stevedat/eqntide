use super::*;

#[test]
fn canvas_caret_suspends_when_native_window_is_inactive_and_resets_on_restore() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    let mut time = 0.0;
    for (focused, minimized, occluded, expected) in [
        (true, false, false, true),
        (false, false, false, false),
        (true, true, false, false),
        (true, false, true, false),
        (true, false, false, true),
    ] {
        time += 0.2;
        let mut input = egui::RawInput {
            focused,
            time: Some(time),
            ..Default::default()
        };
        let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        viewport.minimized = Some(minimized);
        viewport.occluded = Some(occluded);
        let mut visible = false;
        ctx.run_ui(input, |ui| {
            visible = app.is_canvas_caret_visible(ui);
        })
        .textures_delta
        .clear();
        assert_eq!(visible, expected);
        assert_eq!(app.caret_blink.is_some(), expected);
    }
}

#[test]
fn hidden_eframe_logic_delivers_background_results_and_activation_without_ui_passes() {
    let ctx = egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = crate::app::tests::helpers::app();
    app.latex = "x".into();
    app.latex_generation = 1;
    app.latex_parsing = Some(1);
    app.draft_dirty = true;
    let math = eqntide::latex::parse_latex_to_mathml("x").unwrap();
    app.tx
        .send(Event::Latex(1, Ok(math.clone()), None))
        .unwrap();
    let mut input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .minimized = Some(true);
    let before = ctx.cumulative_pass_nr();
    let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut app, ctx, &mut frame));
    assert!(!app.draft_dirty);
    assert_eq!(app.editor.math(), math);
    assert_eq!(ctx.cumulative_pass_nr(), before);

    let mut app = crate::app::tests::helpers::app();
    app.tx
        .send(Event::Window(request("", Some("<math><mi>y</mi></math>"))))
        .unwrap();
    let output = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut app, ctx, &mut frame));
    assert_eq!(app.editor.math().children[0].text, "y");
    let commands = &output.viewport_commands[&egui::ViewportId::ROOT];
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(commands.contains(&egui::ViewportCommand::Focus));
    assert_eq!(ctx.cumulative_pass_nr(), before);
}

#[test]
fn canvas_composition_is_delivered_before_empty_preedit_feedback_is_suppressed() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    run_ui_pass_frame(&ctx, &mut app, vec![]);
    run_ui_pass_frame(
        &ctx,
        &mut app,
        vec![egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "tiếng".into(),
            active_range_chars: Some(0..5),
        })],
    );
    crate::platform_input::prepare_platform_input(&ctx, true);
    assert_eq!(app.ime, "tiếng");
    assert!(math_text(&app.editor.math()).is_empty());
    assert!(!ctx.input(|input| input.events.is_empty()));

    run_ui_pass_frame(
        &ctx,
        &mut app,
        vec![egui::Event::Ime(egui::ImeEvent::Commit("tiếng".into()))],
    );
    crate::platform_input::prepare_platform_input(&ctx, true);
    assert!(app.ime.is_empty());
    assert_eq!(math_text(&app.editor.math()), "tiếng");
    let committed = app.editor.math();
    for _ in 0..3 {
        run_ui_pass_frame(
            &ctx,
            &mut app,
            vec![egui::Event::Ime(egui::ImeEvent::Preedit {
                text: String::new(),
                active_range_chars: None,
            })],
        );
        crate::platform_input::prepare_platform_input(&ctx, true);
        assert!(ctx.input(|input| input.events.is_empty()));
        assert_eq!(app.editor.math(), committed);
    }
}

fn math_text(math: &MathNode) -> String {
    let mut text = math.text.clone();
    for child in &math.children {
        text.push_str(&math_text(child));
    }
    text
}

#[test]
fn standalone_activation_does_not_wait_for_an_unavailable_bridge() {
    let ctx = egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut app = crate::app::tests::helpers::app();
    assert!(!app.bridge_ready);
    app.tx.send(Event::Launch(Vec::new())).unwrap();
    let mut input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .minimized = Some(true);
    let output = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut app, ctx, &mut frame));
    let commands = &output.viewport_commands[&egui::ViewportId::ROOT];
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(commands.contains(&egui::ViewportCommand::Focus));
    assert!(!app.bridge_ready);
    assert!(app.editor.math().children.is_empty());
}

#[test]
fn hidden_logic_dispatches_due_latex_and_applies_completion_without_ui() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    app.latex = "x+1".into();
    app.mark_source_changed(Instant::now() - Duration::from_millis(300));
    let mut input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .minimized = Some(true);
    let before = ctx.cumulative_pass_nr();
    let deadline = Instant::now() + Duration::from_secs(2);
    while app.draft_dirty && Instant::now() < deadline {
        let _ = ctx.run_logic(&input, |ctx| app.process_background(ctx));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!app.draft_dirty);
    assert_eq!(app.editor.math().to_latex(), "x+1");
    assert_eq!(ctx.cumulative_pass_nr(), before);
}

#[test]
fn hidden_logic_resets_caret_phase_without_a_ui_pass() {
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();
    app.caret_blink = Some((app.editor.caret(), app.editor.revision(), 0, 12.0));
    let mut input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .minimized = Some(true);
    let before = ctx.cumulative_pass_nr();
    let _ = ctx.run_logic(&input, |ctx| app.process_background(ctx));
    assert!(app.caret_blink.is_none());
    assert_eq!(ctx.cumulative_pass_nr(), before);
}
