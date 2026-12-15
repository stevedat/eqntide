use super::*;
use crate::update::{UpdateRelease, UpdateState};

#[test]
fn about_metadata_wraps_as_groups_in_a_narrow_view() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let mut app = crate::app::tests::helpers::app();
    let mut output = egui::FullOutput::default();
    for _ in 0..2 {
        output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 1000.0))),
                ..Default::default()
            },
            |ui| app.draw_about_tab(ui),
        );
        output.textures_delta.clear();
    }
    let author = env!("CARGO_PKG_AUTHORS");
    let author_pos = find_text_center(&output, |text| text == author);
    let github_pos = find_text_center(&output, |text| text == "GitHub");
    assert!(github_pos.y > author_pos.y);
    for caption in [author, "MIT License", "GitHub"] {
        let position = find_text_center(&output, |text| text == caption);
        assert!(position.x < 320.0, "{caption} overflowed the narrow view");
    }
}

#[test]
fn about_long_paths_and_update_feedback_stay_inside_their_cards() {
    let temp = tempfile::tempdir().unwrap();
    let report_dir = temp.path().join("long-directory-name".repeat(35));
    let report_path = report_dir.display().to_string();
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        for state in [
            UpdateState::Idle,
            UpdateState::Checking,
            UpdateState::UpToDate,
            UpdateState::Error("Network unavailable: ".repeat(90)),
            UpdateState::Available(UpdateRelease {
                version: "99.0.0".into(),
                release_url: "https://github.com/stevedat/eqntide/releases/tag/v99.0.0".into(),
                download_url: "https://github.com/stevedat/eqntide/releases/tag/v99.0.0".into(),
                asset: None,
                checksums_url: None,
                install_mode: crate::update::InstallMode::ManualFallback,
            }),
        ] {
            let ctx = egui::Context::default();
            ThemeTokens::apply_style(&ctx);
            ctx.set_theme(theme);
            let tokens = ThemeTokens::for_mode(theme == egui::Theme::Dark);
            let mut app = crate::app::tests::helpers::app();
            app.tab = 3;
            app.persisted.error_report_dir = Some(report_path.clone());
            assert_eq!(
                app.persisted.resolved_error_report_dir(),
                Some(report_dir.clone())
            );
            app.update_state = state;
            let size = Vec2::new(MIN_WINDOW_SIZE[0], 1600.0);
            run_ui_pass_sized(&ctx, &mut app, size);
            let output = run_ui_pass_sized(&ctx, &mut app, size);
            let cards = card_rects_for_section_titles(
                &output,
                tokens,
                &["Updates", "Support & error reports"],
            );
            assert!(cards[0].bottom() < cards[1].top());
            let mut path_rows = 0;
            for clipped in &output.shapes {
                if let egui::Shape::Text(text) = &clipped.shape {
                    let caption = text.galley.text();
                    if caption == report_path {
                        path_rows = text.galley.rows.len();
                        assert!(cards[1].contains_rect(clipped.shape.visual_bounding_rect()));
                    }
                    if caption.starts_with("Network unavailable:") {
                        assert!(cards[0].contains_rect(clipped.shape.visual_bounding_rect()));
                    }
                }
            }
            assert!(path_rows > 1, "long unbroken path should wrap");
            let issue = find_text_center(&output, |text| text == "Report an Issue on GitHub");
            let folder = find_text_center(&output, |text| text == report_path);
            let open = find_text_center(&output, |text| text == "Open folder");
            let choose = find_text_center(&output, |text| text == "Choose folder…");
            let reset = find_text_center(&output, |text| text == "Reset default");
            assert!(folder.y < open.y && reset.y < issue.y);
            assert!(open.x < choose.x && choose.x < reset.x);
            assert!(cards[1].contains(reset));
            assert_eq!(app.update_check_seq, 0);
        }
    }
}
