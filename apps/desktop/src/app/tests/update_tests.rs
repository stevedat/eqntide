use super::super::*;
use super::helpers::*;
use crate::update::{UpdateCheckOutcome, UpdateRelease, UpdateState};

fn all_texts(output: &egui::FullOutput) -> Vec<String> {
    output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) => Some(text_shape.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

fn has_open_url(output: &egui::FullOutput, expected_url: &str) -> bool {
    output
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd, egui::OutputCommand::OpenUrl(open) if open.url == expected_url))
}

#[test]
fn about_tab_starts_idle_without_starting_update_check() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let tokens = ThemeTokens::for_mode(true);
    let mut app = crate::app::tests::helpers::app();

    for tab in [0, 1, 2, 3] {
        app.tab = tab;
        let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    }
    let about_out = run_ui_pass_frame(&ctx, &mut app, vec![]);

    assert_eq!(app.update_state, UpdateState::Idle);
    assert_eq!(app.update_check_seq, 0);
    let cards = card_rects_for_section_titles(&about_out, tokens, &["Updates"]);
    let button_pos = find_text_center(&about_out, |text| text == "Check for updates");
    assert!(cards[0].contains(button_pos));
}

#[test]
fn update_check_events_ignore_stale_sequences_and_deduplicate_in_flight() {
    let mut app = crate::app::tests::helpers::app();
    let ctx = egui::Context::default();

    app.update_check_seq = 2;
    app.update_state = UpdateState::Checking;
    app.start_update_check();
    assert_eq!(app.update_check_seq, 2);
    assert_eq!(app.update_state, UpdateState::Checking);

    app.tx
        .send(Event::UpdateCheck(1, Ok(UpdateCheckOutcome::UpToDate)))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::Checking);

    let release = UpdateRelease {
        version: "0.12.0".into(),
        release_url: "https://github.com/stevedat/eqntide/releases/tag/v0.12.0".into(),
        download_url:
            "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-windows-x64-setup.exe"
                .into(),
        asset: None,
        checksums_url: None,
        install_mode: crate::update::InstallMode::ManualFallback,
    };
    app.tx
        .send(Event::UpdateCheck(
            2,
            Ok(UpdateCheckOutcome::Available(release.clone())),
        ))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::Available(release));

    app.update_check_seq = 3;
    app.tx
        .send(Event::UpdateCheck(3, Err("Network error".into())))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::Error("Network error".into()));

    app.update_check_seq = 4;
    app.tx
        .send(Event::UpdateCheck(4, Ok(UpdateCheckOutcome::UpToDate)))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::UpToDate);
}

#[test]
fn about_update_states_render_expected_controls_and_open_validated_url() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Light);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 3;

    app.update_state = UpdateState::Checking;
    let checking_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let checking_texts = all_texts(&checking_out);
    assert!(checking_texts
        .iter()
        .any(|text| text == "Checking for updates…"));

    app.update_state = UpdateState::UpToDate;
    let up_to_date_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let up_to_date_texts = all_texts(&up_to_date_out);
    assert!(up_to_date_texts.iter().any(|text| text == "Check again"));
    let expected_status = format!("EqnTide {} is up to date.", crate::version::app_version());
    assert!(up_to_date_texts.contains(&expected_status));

    app.update_state = UpdateState::Error("Could not reach GitHub".into());
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let err_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let err_texts = all_texts(&err_out);
    assert!(err_texts
        .iter()
        .any(|text| text == "Could not reach GitHub"));
    assert!(err_texts.iter().any(|text| text == "Retry"));
    assert!(err_texts.iter().any(|text| text == "Open Releases"));
    let open_releases_pos = find_text_center(&err_out, |text| text == "Open Releases");
    let open_releases_click = run_ui_pass_frame(&ctx, &mut app, click_events(open_releases_pos));
    assert!(has_open_url(
        &open_releases_click,
        crate::update::GITHUB_RELEASES_PAGE_URL
    ));

    let release = UpdateRelease {
        version: "0.12.0".into(),
        release_url: "https://github.com/stevedat/eqntide/releases/tag/v0.12.0".into(),
        download_url:
            "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-windows-x64-setup.exe"
                .into(),
        asset: None,
        checksums_url: None,
        install_mode: crate::update::InstallMode::ManualFallback,
    };
    app.update_state = UpdateState::Available(release.clone());
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let avail_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let avail_texts = all_texts(&avail_out);
    assert!(avail_texts
        .iter()
        .any(|text| text == "Update available: v0.12.0"));
    assert!(avail_texts.iter().any(|text| text == "Release notes"));

    let action_label = if cfg!(target_os = "windows") {
        "Download v0.12.0"
    } else {
        "Open release v0.12.0"
    };
    let action_pos = find_text_center(&avail_out, |text| text == action_label);
    let clicked_out = run_ui_pass_frame(&ctx, &mut app, click_events(action_pos));
    assert!(has_open_url(&clicked_out, &release.download_url));

    let notes_pos = find_text_center(&avail_out, |text| text == "Release notes");
    let notes_click = run_ui_pass_frame(&ctx, &mut app, click_events(notes_pos));
    assert!(has_open_url(&notes_click, &release.release_url));

    // Defense-in-depth: untrusted URLs in state never trigger OpenUrl.
    app.update_state = UpdateState::Available(UpdateRelease {
        version: "0.12.0".into(),
        release_url: "javascript:alert(1)".into(),
        download_url: "https://evil.example.com/setup.exe".into(),
        asset: None,
        checksums_url: None,
        install_mode: crate::update::InstallMode::ManualFallback,
    });
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let bad_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let bad_pos = find_text_center(&bad_out, |text| text == action_label);
    let bad_click = run_ui_pass_frame(&ctx, &mut app, click_events(bad_pos));
    assert!(!bad_click
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd, egui::OutputCommand::OpenUrl(_))));
}

#[test]
fn about_repository_hyperlink_and_browser_links_feature_are_wired() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 3;

    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let about_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let repo_url = env!("CARGO_PKG_REPOSITORY");
    let repo_pos = find_text_center(&about_out, |text| text == "GitHub");
    let clicked_out = run_ui_pass_frame(&ctx, &mut app, click_events(repo_pos));
    assert!(has_open_url(&clicked_out, repo_url));

    // Guard against disabling egui-winit's `links` feature when `default-features = false`.
    let desktop_manifest = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"));
    let eframe_line = desktop_manifest
        .lines()
        .find(|line| line.trim_start().starts_with("eframe ="))
        .expect("eframe dependency line in desktop/Cargo.toml");
    assert!(
        eframe_line.contains("\"links\""),
        "eframe must enable the \"links\" feature in desktop/Cargo.toml"
    );
    let egui_winit_line = desktop_manifest
        .lines()
        .find(|line| line.trim_start().starts_with("egui-winit ="))
        .expect("egui-winit dependency line in desktop/Cargo.toml");
    assert!(
        egui_winit_line.contains("\"links\""),
        "egui-winit must enable the \"links\" feature in desktop/Cargo.toml"
    );

    let lockfile = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.lock"));
    let egui_winit_block = lockfile
        .split("[[package]]")
        .find(|block| block.contains("name = \"egui-winit\""))
        .expect("egui-winit package entry in Cargo.lock");
    assert!(
        egui_winit_block.contains("\"webbrowser\""),
        "Cargo.lock must resolve webbrowser under egui-winit so OpenUrl opens the browser"
    );
}

#[test]
fn about_error_reports_and_support_controls_persist_reset_and_open_issue_url() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.json");
    let custom_dir = dir.path().join("custom-error-reports");
    std::fs::create_dir_all(&custom_dir).unwrap();

    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let mut app = crate::app::tests::helpers::app();
    app.settings_path = Some(settings_path.clone());
    app.tab = 3;

    // 1. Default render shows (default) hint, Error Reports buttons, Support button, and opens NO URL.
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let default_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let default_texts = all_texts(&default_out);
    assert!(
        default_texts.iter().any(|text| text.contains("(default)")),
        "expected default hint in About tab: {default_texts:?}"
    );
    assert!(default_texts.iter().any(|text| text == "Choose folder…"));
    assert!(default_texts.iter().any(|text| text == "Open folder"));
    assert!(default_texts.iter().any(|text| text == "Reset default"));
    assert!(default_texts
        .iter()
        .any(|text| text == "Report an Issue on GitHub"));
    assert!(!default_out
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd, egui::OutputCommand::OpenUrl(_))));

    // 2. Receiving Event::ErrorReportDir updates display and persists immediately to settings.json.
    app.tx
        .send(Event::ErrorReportDir(custom_dir.clone()))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(
        app.persisted.error_report_dir.as_deref(),
        Some(custom_dir.to_string_lossy().as_ref())
    );
    let persisted = crate::settings::Settings::load_from_path(&settings_path);
    assert_eq!(persisted.error_report_dir, app.persisted.error_report_dir);

    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let custom_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let custom_texts = all_texts(&custom_out);
    assert!(custom_texts
        .iter()
        .any(|text| text == &custom_dir.display().to_string()));
    assert!(!custom_texts.iter().any(|text| text.contains("(default)")));

    // 3. Clicking Reset default clears error_report_dir and persists immediately.
    let reset_pos = find_text_center(&custom_out, |text| text == "Reset default");
    let _ = run_ui_pass_frame(&ctx, &mut app, click_events(reset_pos));
    assert_eq!(app.persisted.error_report_dir, None);
    let reloaded = crate::settings::Settings::load_from_path(&settings_path);
    assert_eq!(reloaded.error_report_dir, None);

    // 4. Clicking Report an Issue on GitHub opens the validated pre-filled GitHub issue URL.
    let after_reset = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let report_pos = find_text_center(&after_reset, |text| text == "Report an Issue on GitHub");
    let clicked_out = run_ui_pass_frame(&ctx, &mut app, click_events(report_pos));
    let expected_url = crate::update::build_github_issue_url(
        crate::version::app_version(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    assert!(has_open_url(&clicked_out, &expected_url));
}

fn eligible_update_release() -> UpdateRelease {
    UpdateRelease {
        version: "1.11.0".into(),
        release_url: "https://github.com/stevedat/eqntide/releases/tag/v1.11.0".into(),
        download_url: "https://github.com/stevedat/eqntide/releases/tag/v1.11.0".into(),
        asset: Some(crate::update::UpdateAsset {
            name: "eqntide-1.11.0-linux-x64.deb".into(),
            url: "https://github.com/stevedat/eqntide/releases/download/v1.11.0/eqntide-1.11.0-linux-x64.deb".into(),
        }),
        checksums_url: Some(
            "https://github.com/stevedat/eqntide/releases/download/v1.11.0/SHA256SUMS.txt"
                .into(),
        ),
        install_mode: crate::update::InstallMode::LinuxDeb {
            exe_path: std::path::PathBuf::from("/usr/bin/eqntide-desktop"),
        },
    }
}

#[test]
fn about_eligible_release_renders_update_and_restart_and_guards_active_session_or_draft() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 3;

    let release = eligible_update_release();
    assert!(release.can_self_update());

    // 1. Active Office session triggers inline ConfirmRestart warning instead of downloading immediately.
    app.session = Some("sess-42".into());
    app.update_state = UpdateState::Available(release.clone());
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let avail_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let avail_texts = all_texts(&avail_out);
    assert!(avail_texts.iter().any(|text| text == "Update & Restart"));
    assert!(avail_texts.iter().any(|text| text == "Release notes"));

    let update_btn = find_text_center(&avail_out, |text| text == "Update & Restart");
    let _ = run_ui_pass_frame(&ctx, &mut app, click_events(update_btn));
    assert_eq!(
        app.update_state,
        UpdateState::ConfirmRestart(release.clone())
    );

    let confirm_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let confirm_texts = all_texts(&confirm_out);
    assert!(confirm_texts
        .iter()
        .any(|text| text.contains("active Office session or unsaved equation")));
    assert!(confirm_texts.iter().any(|text| text == "Proceed anyway"));
    assert!(confirm_texts.iter().any(|text| text == "Cancel"));

    // Clicking Cancel returns cleanly to Available without starting download.
    let cancel_pos = find_text_center(&confirm_out, |text| text == "Cancel");
    let _ = run_ui_pass_frame(&ctx, &mut app, click_events(cancel_pos));
    assert_eq!(app.update_state, UpdateState::Available(release.clone()));

    // 2. Unsaved LaTeX draft also triggers inline ConfirmRestart guard.
    app.session = None;
    app.draft_dirty = true;
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let dirty_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let dirty_update_btn = find_text_center(&dirty_out, |text| text == "Update & Restart");
    let _ = run_ui_pass_frame(&ctx, &mut app, click_events(dirty_update_btn));
    assert_eq!(app.update_state, UpdateState::ConfirmRestart(release));
}

#[test]
fn update_progress_cancel_verifying_installing_and_error_events_transition_cleanly() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Light);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 3;

    let release = eligible_update_release();
    app.update_check_seq = 5;
    app.update_state = UpdateState::Downloading {
        release: release.clone(),
        progress: crate::update::UpdateProgress {
            downloaded: 0,
            total: None,
        },
    };

    // Stale sequence events must be ignored.
    app.tx
        .send(Event::UpdateDownloadProgress(
            4,
            crate::update::UpdateProgress {
                downloaded: 500,
                total: Some(1000),
            },
        ))
        .unwrap();
    app.tx.send(Event::UpdateVerifying(4)).unwrap();
    app.tx.send(Event::UpdateInstalling(4)).unwrap();
    app.tx
        .send(Event::UpdateInstallFinished(4, Err("stale".into())))
        .unwrap();
    app.process_events(&ctx);
    assert!(matches!(
        app.update_state,
        UpdateState::Downloading {
            progress: crate::update::UpdateProgress { downloaded: 0, .. },
            ..
        }
    ));

    // Current-sequence download progress renders inline progress bar + Cancel button.
    app.tx
        .send(Event::UpdateDownloadProgress(
            5,
            crate::update::UpdateProgress {
                downloaded: 512 * 1024,
                total: Some(1024 * 1024),
            },
        ))
        .unwrap();
    app.process_events(&ctx);
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let dl_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let dl_texts = all_texts(&dl_out);
    assert!(dl_texts.iter().any(|text| text.contains("50%")));
    assert!(dl_texts.iter().any(|text| text == "Cancel"));

    // Clicking Cancel sets the shared cancellation flag.
    let cancel_pos = find_text_center(&dl_out, |text| text == "Cancel");
    let _ = run_ui_pass_frame(&ctx, &mut app, click_events(cancel_pos));
    assert!(app.update_cancel.load(std::sync::atomic::Ordering::Acquire));

    // Receiving Cancelled restores Available with notice without closing the app.
    app.tx
        .send(Event::UpdateInstallFinished(
            5,
            Ok(crate::update::UpdateInstallOutcome::Cancelled),
        ))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::Available(release.clone()));
    assert_eq!(app.update_notice.as_deref(), Some("Update cancelled."));
    assert!(!app.allow_close);
    let cancelled_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(all_texts(&cancelled_out)
        .iter()
        .any(|text| text == "Update cancelled."));

    // Verifying -> Installing -> Error transitions render expected labels.
    app.update_state = UpdateState::Downloading {
        release: release.clone(),
        progress: crate::update::UpdateProgress {
            downloaded: 1024,
            total: Some(1024),
        },
    };
    app.tx.send(Event::UpdateVerifying(5)).unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::Verifying(release.clone()));
    let verifying_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(all_texts(&verifying_out)
        .iter()
        .any(|text| text.contains("Verifying v1.11.0 SHA-256 checksum")));

    app.tx.send(Event::UpdateInstalling(5)).unwrap();
    app.process_events(&ctx);
    assert_eq!(app.update_state, UpdateState::Installing(release));
    let installing_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(all_texts(&installing_out)
        .iter()
        .any(|text| text.contains("Installing v1.11.0")));

    app.tx
        .send(Event::UpdateInstallFinished(
            5,
            Err("SHA-256 verification failed".into()),
        ))
        .unwrap();
    app.process_events(&ctx);
    assert_eq!(
        app.update_state,
        UpdateState::Error("SHA-256 verification failed".into())
    );
    assert_eq!(app.update_notice, None);
}

#[test]
fn perform_update_restart_drops_instance_lock_and_requests_viewport_close() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = crate::app::tests::helpers::app();

    let locked = crate::instance::acquire_in(dir.path(), &[], app.tx.clone())
        .unwrap()
        .expect("first instance acquires lock");
    app._instance = Some(locked);

    app.perform_update_restart(&ctx, None);
    assert!(app._instance.is_none());
    assert!(app.allow_close);

    // A newly spawned desktop process can immediately acquire the single-instance lock.
    let reacquired = crate::instance::acquire_in(dir.path(), &[], app.tx.clone())
        .unwrap()
        .expect("lock must be released before restart");
    drop(reacquired);
}
