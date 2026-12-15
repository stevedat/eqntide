use super::*;

#[test]
fn batch_cards_and_empty_state_span_full_central_panel_width() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let tokens = ThemeTokens::for_mode(true);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 1;

    for width in [MIN_WINDOW_SIZE[0], 1400.0] {
        let size = Vec2::new(width, MIN_WINDOW_SIZE[1]);
        let expected_width = width - 2.0 * theme::SPACE_LG;

        // Empty state: only controls card renders (no empty drop-zone frame).
        app.batch_entries.clear();

        let _ = run_ui_pass_sized(&ctx, &mut app, size);
        let out = run_ui_pass_sized(&ctx, &mut app, size);
        assert!(!out.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) => text_shape.galley.text() == "No .docx files queued",
            _ => false,
        }));
        for label in [
            "Folders",
            "Files",
            "Add DOCX files or a folder, or drop them here.",
        ] {
            assert!(!has_rendered_text(&out, label));
        }
        let cards = card_rects_for_section_titles(&out, tokens, &["Add files…"]);
        for rect in cards {
            assert!(
                rect.width() >= expected_width - 24.0 && rect.width() <= expected_width + 0.5,
                "Batch empty-state card width {} did not match panel width {} (rect={rect:?})",
                rect.width(),
                expected_width
            );
            assert!(
                (rect.left() - theme::SPACE_LG).abs() <= 1.0,
                "Batch empty-state card left {} misaligned at width {width}",
                rect.left()
            );
        }

        // Populated state: controls card + queued file row card span the full panel width.
        app.batch_entries = vec![batch::BatchItem::file(PathBuf::from(
            "/tmp/sample_document.docx",
        ))]
        .into_iter()
        .map(batch::BatchEntry::new)
        .collect();

        let _ = run_ui_pass_sized(&ctx, &mut app, size);
        let out = run_ui_pass_sized(&ctx, &mut app, size);
        assert!(!has_rendered_text(&out, "Folders"));
        assert!(!has_rendered_text(&out, "Files"));
        let cards = card_rects_for_section_titles(
            &out,
            tokens,
            &["Add files…", "/tmp/sample_document.docx"],
        );
        for rect in cards {
            assert!(
                rect.width() >= expected_width - 24.0 && rect.width() <= expected_width + 0.5,
                "Batch populated card width {} did not match panel width {} (rect={rect:?})",
                rect.width(),
                expected_width
            );
            assert!(
                (rect.left() - theme::SPACE_LG).abs() <= 1.0,
                "Batch populated card left {} misaligned at width {width}",
                rect.left()
            );
        }
    }
}

#[test]
fn batch_folder_collapse_releases_the_scrollbar_gutter() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    let mut app = crate::app::tests::helpers::app();
    let directory = tempfile::tempdir().unwrap();
    let folder = directory.path().join("documents");
    std::fs::create_dir(&folder).unwrap();
    for index in 0..24 {
        std::fs::write(folder.join(format!("document-{index}.docx")), []).unwrap();
    }
    app.tab = 1;
    app.add_files(vec![folder.clone()]);
    let track_color = ThemeTokens::for_mode(ctx.theme() == egui::Theme::Dark).extreme_bg;
    for _ in 0..10 {
        run_ui_pass_frame(&ctx, &mut app, vec![]);
    }
    let expanded = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert_eq!(
        scroll_tracks(&expanded, track_color, theme::EDITOR_SCROLLBAR_WIDTH).len(),
        1
    );

    app.batch_collapsed_dirs
        .insert(format!("root:{}", folder.display()));
    for _ in 0..10 {
        run_ui_pass_frame(&ctx, &mut app, vec![]);
    }
    let collapsed = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(scroll_tracks(&collapsed, track_color, theme::EDITOR_SCROLLBAR_WIDTH).is_empty());

    app.batch_collapsed_dirs.clear();
    for _ in 0..10 {
        run_ui_pass_frame(&ctx, &mut app, vec![]);
    }
    let expanded_again = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert_eq!(
        scroll_tracks(&expanded_again, track_color, theme::EDITOR_SCROLLBAR_WIDTH).len(),
        1
    );
}

#[test]
fn batch_tab_discovers_nested_folder_docx_files_and_targets_output_dir() {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("[Content_Types].xml", opts).unwrap();
    zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#).unwrap();
    zip.start_file("word/document.xml", opts).unwrap();
    zip.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body><w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p></w:body></w:document>"#).unwrap();
    let docx_bytes = zip.finish().unwrap().into_inner();

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("course_docs");
    let sub = folder.join("chapter1");
    let hidden = folder.join(".hidden");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(&hidden).unwrap();

    let root_doc = folder.join("intro.docx");
    let nested_doc = sub.join("lesson1.docx");
    let lock_doc = sub.join("~$lesson1.docx");
    let hidden_doc = hidden.join("secret.docx");
    let extra_doc = dir.path().join("standalone.docx");
    for (path, bytes) in [
        (&root_doc, &docx_bytes[..]),
        (&nested_doc, &docx_bytes[..]),
        (&lock_doc, b"lock"),
        (&hidden_doc, &docx_bytes[..]),
        (&extra_doc, &docx_bytes[..]),
    ] {
        std::fs::write(path, bytes).unwrap();
    }

    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 1;
    app.batch_target = 1; // "mathtype"
    app.add_files(vec![folder.clone(), nested_doc.clone(), extra_doc.clone()]);

    assert_eq!(app.batch_entries.len(), 3);
    assert_eq!(app.batch_entries[0].item.input, nested_doc);
    assert_eq!(
        app.batch_entries[0].item.source_root.as_deref(),
        Some(folder.as_path())
    );
    assert_eq!(app.batch_entries[1].item.input, root_doc);
    assert_eq!(
        app.batch_entries[1].item.source_root.as_deref(),
        Some(folder.as_path())
    );
    assert_eq!(app.batch_entries[2].item.input, extra_doc);
    assert_eq!(app.batch_entries[2].item.source_root, None);

    let out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let add_folder_pos = find_text_center(&out, |text| text == "Add folder…");
    assert!(add_folder_pos.x > 0.0);

    let convert_pos = find_text_center(&out, |text| text.starts_with("Convert "));
    run_ui_pass_frame(&ctx, &mut app, click_events(convert_pos));

    let deadline = Instant::now() + Duration::from_secs(10);
    while app.batch_run.running && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        run_ui_pass_frame(&ctx, &mut app, vec![]);
    }
    assert!(!app.batch_run.running);

    let nested_out = app.batch_entries[0]
        .state
        .last_output
        .as_ref()
        .expect("nested folder item should record output metadata");
    let expected_out_dir = nested_out
        .root_output_dir
        .clone()
        .expect("folder batch should set timestamped root output folder");
    let out_name = expected_out_dir
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        out_name.starts_with("course_docs_mathtype_"),
        "unexpected output folder name: {out_name}"
    );
    assert_eq!(expected_out_dir.parent(), Some(dir.path()));
    assert_eq!(nested_out.file_dir, expected_out_dir.join("chapter1"));
    assert!(expected_out_dir.join("intro.docx").is_file());
    assert!(expected_out_dir
        .join("chapter1")
        .join("lesson1.docx")
        .is_file());
    assert!(dir.path().join("standalone_mathtype.docx").is_file());
    assert_eq!(
        app.batch_entries[2]
            .state
            .last_output
            .as_ref()
            .unwrap()
            .root_output_dir,
        None
    );
    assert_eq!(
        app.batch_entries[2]
            .state
            .last_output
            .as_ref()
            .unwrap()
            .file_dir,
        dir.path()
    );

    // The folder tree groups outputs: root folder, subfolder, and standalone file show "Open folder";
    // folder-derived file rows (both under root and under subfolders) and Individual files header do not.
    let tree_out = run_ui_pass_sized(&ctx, &mut app, Vec2::new(1056.0, 900.0));
    let has_label_near_y = |frame: &egui::FullOutput, label: &str, y: f32| {
        frame.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) if text_shape.galley.text() == label => {
                (clipped.shape.visual_bounding_rect().center().y - y).abs() <= 14.0
            }
            _ => false,
        })
    };
    assert!(!tree_out.shapes.iter().any(|clipped| match &clipped.shape {
        egui::Shape::Text(text_shape) => {
            text_shape.galley.text() == "Open output folder"
                || text_shape.galley.text() == "Open root output folder"
        }
        _ => false,
    }));
    let root_group_y = find_text_center(&tree_out, |text| text == "course_docs").y;
    let sub_group_y = find_text_center(&tree_out, |text| text == "chapter1").y;
    let tree_nested_y = find_text_center(&tree_out, |text| text == "lesson1.docx").y;
    let tree_intro_y = find_text_center(&tree_out, |text| text == "intro.docx").y;
    let individual_group_y = find_text_center(&tree_out, |text| text == "Individual files").y;
    let tree_solo_y = find_text_center(&tree_out, |text| text.ends_with("standalone.docx")).y;
    assert!(has_label_near_y(&tree_out, "Open folder", root_group_y));
    assert!(has_label_near_y(&tree_out, "Open folder", sub_group_y));
    assert!(!has_label_near_y(&tree_out, "Open folder", tree_nested_y));
    assert!(!has_label_near_y(&tree_out, "Open folder", tree_intro_y));
    assert!(!has_label_near_y(
        &tree_out,
        "Open folder",
        individual_group_y
    ));
    assert!(has_label_near_y(&tree_out, "Open folder", tree_solo_y));
}

#[test]
fn batch_subset_execution_upgrades_source_root_and_tracks_multi_folder_outputs() {
    use std::io::{Cursor, Write};
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip.start_file("[Content_Types].xml", opts).unwrap();
    zip.write_all(br#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/></Types>"#).unwrap();
    zip.start_file("word/document.xml", opts).unwrap();
    zip.write_all(br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><w:body><w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p></w:body></w:document>"#).unwrap();
    let docx_bytes = zip.finish().unwrap().into_inner();

    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let folder_a = dir_a.path().join("folder_a");
    let sub_a = folder_a.join("ch1");
    let folder_b = dir_b.path().join("folder_b");
    std::fs::create_dir_all(&sub_a).unwrap();
    std::fs::create_dir_all(&folder_b).unwrap();

    let doc_a1 = folder_a.join("a1.docx");
    let doc_a2 = sub_a.join("a2.docx");
    let doc_b1 = folder_b.join("b1.docx");
    for path in [&doc_a1, &doc_a2, &doc_b1] {
        std::fs::write(path, &docx_bytes).unwrap();
    }

    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    let mut app = crate::app::tests::helpers::app();
    app.tab = 1;
    app.batch_target = 1; // "mathtype"
                          // Add doc_a1 individually first, then add folder_a (should upgrade source_root), then folder_b.
    app.add_files(vec![doc_a1.clone()]);
    assert_eq!(app.batch_entries[0].item.source_root, None);
    app.add_files(vec![folder_a.clone()]);
    assert_eq!(app.batch_entries.len(), 2);
    assert_eq!(
        app.batch_entries[0].item.source_root.as_deref(),
        Some(folder_a.as_path())
    );
    app.add_files(vec![folder_b.clone()]);
    assert_eq!(app.batch_entries.len(), 3);

    // Uncheck doc_a1 (index 0) in the folder tree; run only doc_a2 (1) and doc_b1 (2).
    app.batch_entries[0].state.selected = false;
    assert_eq!(app.selected_batch_count(), 2);

    let out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let convert_pos = find_text_center(&out, |text| text.starts_with("Convert "));
    run_ui_pass_frame(&ctx, &mut app, click_events(convert_pos));

    let deadline = Instant::now() + Duration::from_secs(10);
    while app.batch_run.running && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
        run_ui_pass_frame(&ctx, &mut app, vec![]);
    }
    assert!(!app.batch_run.running);
    assert_eq!(app.batch_run.total, 2);
    assert_eq!(app.batch_run.completed, 2);
    assert_eq!(app.batch_entries[0].state.last_output, None);
    assert_eq!(app.batch_entries[0].outcome, batch::BatchOutcome::Ready);

    let out_a2 = app.batch_entries[1]
        .state
        .last_output
        .as_ref()
        .expect("a2 output");
    assert_eq!(
        out_a2.file_dir,
        out_a2.root_output_dir.as_ref().unwrap().join("ch1")
    );
    assert_eq!(
        out_a2.root_output_dir.as_ref().unwrap().parent(),
        Some(dir_a.path())
    );

    let out_b1 = app.batch_entries[2]
        .state
        .last_output
        .as_ref()
        .expect("b1 output");
    assert_eq!(
        out_b1.file_dir,
        out_b1.root_output_dir.as_ref().unwrap().to_path_buf()
    );
    assert_eq!(
        out_b1.root_output_dir.as_ref().unwrap().parent(),
        Some(dir_b.path())
    );
}

#[test]
fn batch_toolbar_groups_and_disabled_states_are_consistent() {
    let ctx = egui::Context::default();
    ThemeTokens::apply_style(&ctx);
    ctx.set_theme(egui::Theme::Dark);
    let tokens = ThemeTokens::for_mode(true);
    let disabled_alpha = ctx.style_of(egui::Theme::Dark).visuals.disabled_alpha();
    let expected_disabled_text = tokens.text_primary.gamma_multiply(disabled_alpha);

    let mut app = crate::app::tests::helpers::app();
    app.tab = 1;
    let _ = run_ui_pass_frame(&ctx, &mut app, vec![]);
    let empty_out = run_ui_pass_frame(&ctx, &mut app, vec![]);

    // Toolbar sections exist; global "Open output folder" button is removed.
    let select = find_text_center(&empty_out, |text| text == "Select all");
    let deselect = find_text_center(&empty_out, |text| text == "Deselect all");
    let clear = find_text_center(&empty_out, |text| text == "Clear all");
    assert!(select.x < deselect.x && deselect.x < clear.x);
    assert_eq!(select.y, deselect.y);
    assert_eq!(deselect.y, clear.y);
    assert!(
        !empty_out.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Text(text_shape) => text_shape.galley.text() == "Open output folder",
            _ => false,
        })
    );

    // Disabled Convert, Stop, and Clear all share identical text color.
    let text_color_for = |out: &egui::FullOutput, label: &str| {
        out.shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) if text_shape.galley.text() == label => Some(
                    text_shape
                        .override_text_color
                        .unwrap_or(text_shape.fallback_color),
                ),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing rendered text {label:?}"))
    };
    assert_eq!(
        text_color_for(&empty_out, "Convert 0 files"),
        expected_disabled_text
    );
    assert_eq!(
        text_color_for(&empty_out, "Clear all"),
        expected_disabled_text
    );

    // Populated queue with all items unchecked: Clear all enabled, Convert disabled.
    app.batch_entries = vec![batch::BatchItem::file(PathBuf::from("/tmp/doc1.docx"))]
        .into_iter()
        .map(batch::BatchEntry::new)
        .collect();

    app.batch_entries[0].state.selected = false;
    let unchecked_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert_eq!(
        text_color_for(&unchecked_out, "Clear all"),
        tokens.text_primary
    );
    assert_eq!(
        text_color_for(&unchecked_out, "Convert 0 files"),
        expected_disabled_text
    );

    // Clicking Clear all clears everything; re-selecting enables Convert.
    app.batch_entries[0].state.selected = true;
    let ready_out = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert_eq!(
        text_color_for(&ready_out, "Convert 1 files"),
        tokens.primary_fg
    );
    let clear_pos = find_text_center(&ready_out, |text| text == "Clear all");
    let _ = run_ui_pass_frame(&ctx, &mut app, click_events(clear_pos));
    assert!(app.batch_entries.is_empty());
    let cleared = run_ui_pass_frame(&ctx, &mut app, vec![]);
    assert!(!has_rendered_text(&cleared, "Folders"));
    assert!(!has_rendered_text(&cleared, "Files"));
}

#[test]
fn batch_smart_targets_and_persisted_index_bounds() {
    assert_eq!(
        batch::TARGETS,
        &[
            ("omml", "To OMML"),
            ("mathtype", "To Modern MathType"),
            ("nidooffice", "NidoOffice Smart"),
        ]
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    for (saved_index, expected_index) in [(0, 0), (1, 1), (2, 2), (3, 0), (99, 0)] {
        std::fs::write(&path, format!(r#"{{"batch_target":{saved_index}}}"#)).unwrap();
        let mut app = crate::app::tests::helpers::app();
        app = app.with_settings_path(path.clone(), None);
        assert_eq!(app.batch_target, expected_index);
        assert_eq!(app.persisted.batch_target, expected_index);
    }
}

#[test]
fn batch_font_size_is_independent_and_persists() {
    let mut app = crate::app::tests::helpers::app();
    app.font_pt = 72.0;
    assert_eq!(app.batch_font_pt, None);
    app.batch_fixed_font_pt = 14.0;
    for target in 0..batch::TARGETS.len() {
        app.batch_target = target;
        assert_eq!(app.batch_font_pt, None);
        app.batch_font_pt = Some(14.0);
        assert_eq!(app.font_pt, 72.0);
        let ctx = egui::Context::default();
        app.tab = 1;
        let output = run_ui_pass_frame(&ctx, &mut app, vec![]);
        assert!(has_rendered_text(&output, "Fixed"));
        assert_eq!(app.batch_font_pt, Some(14.0));
        assert_eq!(app.font_pt, 72.0);
        app.batch_font_pt = None;
    }
    app.batch_fixed_font_pt = 14.0;
    app.batch_font_pt = Some(app.batch_fixed_font_pt);
    app.persisted.batch_font_pt = app.batch_font_pt;
    assert_eq!(app.font_pt, 72.0);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.json");
    app.persisted.save_to_path(&path).unwrap();
    let restored = crate::app::tests::helpers::app().with_settings_path(path, None);
    assert_eq!(restored.batch_font_pt, Some(14.0));
    assert_eq!(restored.batch_fixed_font_pt, 14.0);
}
