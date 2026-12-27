use super::*;
use crate::shortcuts;
use directories::ProjectDirs;
use image::{ImageFormat, Rgba, RgbaImage};

#[test]
fn default_path_points_to_versioned_settings_in_eqntide_config_dir() {
    let path = Settings::default_path().expect("platform config directory");
    let expected_name =
        eqntide::config::settings_filename_for_version(eqntide::version::release_version());
    assert_eq!(
        path.file_name().and_then(|name| name.to_str()),
        Some(expected_name.as_str())
    );
    let expected = ProjectDirs::from("com", "eqntide", "EqnTide")
        .unwrap()
        .config_dir()
        .join(expected_name);
    assert_eq!(path, expected);
}

#[test]
fn missing_or_corrupt_json_falls_back_to_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.json");
    assert_eq!(Settings::load_from_path(&missing), Settings::default());

    let corrupt = dir.path().join("corrupt.json");
    std::fs::write(&corrupt, "{ not valid json").unwrap();
    assert_eq!(Settings::load_from_path(&corrupt), Settings::default());
}

#[test]
fn sanitize_clamps_values_and_falls_back_safely() {
    let mut palette_shortcuts = BTreeMap::new();
    palette_shortcuts.insert(r"\frac{#?}{#?}".into(), Some("Ctrl+Shift+F".into()));
    palette_shortcuts.insert(r"\overrightarrow{#?}".into(), Some("Ctrl+Alt+V".into()));
    palette_shortcuts.insert(r"\not_in_palette".into(), Some("Ctrl+K".into()));
    palette_shortcuts.insert(r"\binom{#?}{#?}".into(), Some("S".into()));
    palette_shortcuts.insert(r"\alpha".into(), Some("Ctrl+S".into()));
    palette_shortcuts.insert(r"\beta".into(), Some("Ctrl+Alt+V".into()));
    palette_shortcuts.insert(r"\gamma".into(), None);

    let raw = Settings {
        zoom: 10.0,
        theme: ThemeMode::Dark,
        icon_style: IconStyle::Outline,
        background_mode: BackgroundMode::Image,
        background_image: Some("../escape.png".into()),
        background_opacity: 1.5,
        canvas_opacity: 1.8,
        background_accent_enabled: false,
        background_accent: Some([40, 140, 220]),
        startup_focus: StartupFocus::Latex,
        caret_underline: true,
        font_pt: 81.3,
        batch_font_pt: Some(999.0),
        latex_font_pt: 60.0,
        target: "latex".into(),
        category: "DoesNotExist".into(),
        sidebar_collapsed: false,
        palette_shortcuts,
        batch_target: 99,
        batch_overwrite: true,
        error_report_dir: Some("  relative/error-reports  ".into()),
        vision_url: Some("ftp://invalid-scheme".into()),
        vision_model: Some("   ".into()),
    }
    .sanitized();

    assert_eq!(raw.vision_url, None);
    assert_eq!(raw.vision_model, None);

    assert_eq!(raw.zoom, *ZOOM_RANGE.end());
    assert_eq!(raw.theme, ThemeMode::Dark);
    assert_eq!(raw.icon_style, IconStyle::Outline);
    assert_eq!(raw.background_mode, BackgroundMode::Solid);
    assert_eq!(raw.background_image, None);
    assert_eq!(raw.background_accent, None);
    assert!(!raw.background_accent_enabled);
    assert_eq!(raw.background_opacity, 1.0);
    assert_eq!(raw.canvas_opacity, 1.0);
    assert_eq!(raw.font_pt, *FONT_PT_RANGE.end());
    assert_eq!(raw.latex_font_pt, *LATEX_FONT_PT_RANGE.end());
    assert_eq!(raw.target, "omml");
    assert_eq!(raw.category, palette::DEFAULT_GROUP);
    assert_eq!(
        raw.palette_shortcuts,
        BTreeMap::from([
            (r"\frac{#?}{#?}".to_owned(), Some("Ctrl+Shift+F".to_owned())),
            (r"\beta".to_owned(), Some("Ctrl+Alt+V".to_owned())),
        ])
    );
    assert_eq!(raw.batch_target, 0);
    assert!(raw.batch_overwrite);
    assert_eq!(raw.error_report_dir, None);

    let non_finite = Settings {
        zoom: f32::NAN,
        font_pt: f32::INFINITY,
        latex_font_pt: f32::NEG_INFINITY,
        background_opacity: f32::NAN,
        canvas_opacity: f32::NEG_INFINITY,
        ..Settings::default()
    }
    .sanitized();
    assert_eq!(non_finite.zoom, DEFAULT_ZOOM);
    assert_eq!(non_finite.font_pt, DEFAULT_FONT_PT);
    assert_eq!(non_finite.latex_font_pt, DEFAULT_LATEX_FONT_PT);
    assert_eq!(non_finite.background_opacity, DEFAULT_BACKGROUND_OPACITY);
    assert_eq!(non_finite.canvas_opacity, DEFAULT_CANVAS_OPACITY);

    let snapped_font = Settings {
        font_pt: 13.3,
        latex_font_pt: 14.3,
        zoom: 0.5,
        background_opacity: -0.2,
        canvas_opacity: 0.25,
        background_image: Some("nested/bg.png".into()),
        ..Settings::default()
    }
    .sanitized();
    assert_eq!(snapped_font.font_pt, 13.5);
    assert_eq!(snapped_font.latex_font_pt, 14.5);
    assert_eq!(snapped_font.zoom, *ZOOM_RANGE.start());
    assert_eq!(
        snapped_font.background_opacity,
        *BACKGROUND_OPACITY_RANGE.start()
    );
    assert_eq!(snapped_font.canvas_opacity, *CANVAS_OPACITY_RANGE.start());
    assert_eq!(snapped_font.background_image, None);
    assert_eq!(snapped_font.background_mode, BackgroundMode::Solid);

    let clamped_low_latex = Settings {
        latex_font_pt: 2.0,
        ..Settings::default()
    }
    .sanitized();
    assert_eq!(
        clamped_low_latex.latex_font_pt,
        *LATEX_FONT_PT_RANGE.start()
    );

    let snapped_zoom = Settings {
        zoom: 2.346,
        background_opacity: 0.654,
        canvas_opacity: 0.726,
        ..Settings::default()
    }
    .sanitized();
    assert_eq!(snapped_zoom.zoom, 2.35);
    assert_eq!(snapped_zoom.background_opacity, 0.65);
    assert_eq!(snapped_zoom.canvas_opacity, 0.73);
}

#[test]
fn legacy_recent_settings_fall_back_and_drop_history_on_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
            "category": "Recent",
            "recent_palette": ["\\alpha", "\\frac{#?}{#?}"],
            "zoom": 3.0
        }"#,
    )
    .unwrap();

    let loaded = Settings::load_from_path(&path);
    assert_eq!(loaded.zoom, 3.0);
    loaded.save_to_path(&path).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(saved.get("recent_palette").is_none());
    assert_eq!(loaded.category, palette::DEFAULT_GROUP);
}

#[test]
fn legacy_settings_migrate_background_mode_and_accent_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let with_bg = dir.path().join("legacy_bg.json");
    std::fs::write(
        &with_bg,
        r#"{
            "background_image": "app-background-legacy.png",
            "background_opacity": 0.65
        }"#,
    )
    .unwrap();
    let loaded_bg = Settings::load_from_path(&with_bg);
    assert_eq!(loaded_bg.background_mode, BackgroundMode::Image);
    assert_eq!(
        loaded_bg.background_image.as_deref(),
        Some("app-background-legacy.png")
    );
    assert!(loaded_bg.background_accent_enabled);
    assert_eq!(loaded_bg.canvas_opacity, DEFAULT_CANVAS_OPACITY);

    let solid_with_saved = dir.path().join("solid_with_saved.json");
    std::fs::write(
        &solid_with_saved,
        r#"{
            "background_mode": "solid",
            "background_image": "app-background-saved.png",
            "background_accent_enabled": false,
            "background_accent": [52, 168, 235]
        }"#,
    )
    .unwrap();
    let loaded_solid = Settings::load_from_path(&solid_with_saved);
    assert_eq!(loaded_solid.background_mode, BackgroundMode::Solid);
    assert_eq!(
        loaded_solid.background_image.as_deref(),
        Some("app-background-saved.png")
    );
    assert!(!loaded_solid.background_accent_enabled);
    assert_eq!(loaded_solid.background_accent, Some([52, 168, 235]));
    assert_eq!(loaded_solid.canvas_opacity, DEFAULT_CANVAS_OPACITY);
}

#[test]
fn sanitize_batch_target_preserves_valid_indices_and_clamps_invalid_indices() {
    for (batch_target, expected) in [(0, 0), (1, 1), (2, 2), (3, 0), (99, 0)] {
        let settings = Settings {
            batch_target,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.batch_target, expected);
    }
}

#[test]
fn atomic_round_trip_saves_and_reloads_all_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested").join("settings.json");

    let original = Settings {
        zoom: 3.25,
        theme: ThemeMode::Light,
        icon_style: IconStyle::Outline,
        background_mode: BackgroundMode::Image,
        background_image: Some("app-background-123.png".into()),
        background_opacity: 0.55,
        canvas_opacity: 0.62,
        background_accent_enabled: false,
        background_accent: Some([44, 152, 224]),
        startup_focus: StartupFocus::Latex,
        caret_underline: true,
        font_pt: 16.5,
        batch_font_pt: Some(14.0),
        latex_font_pt: 19.5,
        target: "mathtype".into(),
        category: "Scripts".into(),
        sidebar_collapsed: true,
        palette_shortcuts: BTreeMap::from([
            (r"\frac{#?}{#?}".into(), None),
            (r"\overrightarrow{#?}".into(), Some("Ctrl+Alt+V".into())),
        ]),
        batch_target: 1,
        batch_overwrite: true,
        error_report_dir: Some(
            dir.path()
                .join("custom-reports")
                .to_string_lossy()
                .into_owned(),
        ),
        vision_url: Some("http://127.0.0.1:11434/v1/chat/completions".into()),
        vision_model: Some("qwen2.5vl:7b".into()),
    };
    original.save_to_path(&path).unwrap();

    let loaded = Settings::load_from_path(&path);
    assert_eq!(loaded, original);

    // No leftover temporary files remain beside settings.json.
    let entries: Vec<_> = std::fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["settings.json"]);
}

#[test]
fn palette_shortcuts_persist_explicit_null_and_sanitize_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
            "palette_shortcuts": {
                "\\frac{#?}{#?}": null,
                "\\sqrt{#?}": "Ctrl+F",
                "\\unknown": "Ctrl+Q",
                "\\overrightarrow{#?}": "F4",
                "\\binom{#?}{#?}": "f4",
                "\\alpha": "Ctrl+Z",
                "\\beta": "K"
            }
        }"#,
    )
    .unwrap();

    let loaded = Settings::load_from_path(&path);
    let map = shortcuts::ShortcutMap::from_overrides(&loaded.palette_shortcuts);
    // Explicit null keeps \frac{#?}{#?} unassigned across restarts.
    assert_eq!(map.binding_for(r"\frac{#?}{#?}"), None);
    // \sqrt{#?} took Ctrl+F cleanly after \frac{#?}{#?} was cleared.
    assert_eq!(
        map.binding_for(r"\sqrt{#?}"),
        shortcuts::ShortcutChord::parse("Ctrl+F")
    );
    // One of \binom or \overrightarrow wins F4 (BTreeMap visits \binom first); the duplicate drops.
    assert_eq!(
        map.source_for(shortcuts::ShortcutChord::parse("F4").unwrap()),
        Some(r"\binom{#?}{#?}")
    );
    assert_eq!(map.binding_for(r"\overrightarrow{#?}"), None);
    // System-reserved and bare keys are rejected.
    assert_eq!(map.binding_for(r"\alpha"), None);
    assert_eq!(map.binding_for(r"\beta"), None);
}

#[test]
fn unknown_canvas_presets_in_json_fall_back_without_discarding_other_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
            "zoom": 2.5,
            "canvas_light": "neon-green",
            "canvas_dark": "pure-white",
            "background_fit": "tile",
            "background_opacity": 0.42
        }"#,
    )
    .unwrap();

    let loaded = Settings::load_from_path(&path);
    assert_eq!(loaded.zoom, 2.5);
    assert_eq!(loaded.latex_font_pt, DEFAULT_LATEX_FONT_PT);
    assert!((loaded.background_opacity - 0.42).abs() < 1e-6);
    assert_eq!(loaded.canvas_opacity, 1.0);
    assert_eq!(loaded.startup_focus, StartupFocus::Canvas);
    assert!(!loaded.caret_underline);
    assert!(loaded.palette_shortcuts.is_empty());
}

#[test]
fn unknown_startup_focus_in_json_falls_back_to_canvas() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
            "zoom": 3.0,
            "startup_focus": "sidebar"
        }"#,
    )
    .unwrap();

    let loaded = Settings::load_from_path(&path);
    assert_eq!(loaded.zoom, 3.0);
    assert_eq!(loaded.startup_focus, StartupFocus::Canvas);
    assert!(!loaded.caret_underline);
}

#[test]
fn background_accent_extraction_handles_chromatic_and_grayscale_images() {
    let teal = RgbaImage::from_pixel(32, 32, Rgba([32, 180, 170, 255]));
    let extracted = extract_background_accent(teal.as_raw(), 32, 32)
        .expect("chromatic teal image should yield accent seed");
    assert!(extracted[1] > extracted[0] && extracted[2] > extracted[0]);

    let gray = RgbaImage::from_pixel(32, 32, Rgba([128, 128, 128, 255]));
    assert_eq!(extract_background_accent(gray.as_raw(), 32, 32), None);
}

#[test]
fn managed_background_import_supports_formats_resizes_survives_source_delete_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("cfg").join("settings.json");

    // Import oversized JPEG (long edge > 2560) and verify proportional downscale + JPEG decode.
    let src_jpg = dir.path().join("source.jpg");
    let large = RgbaImage::from_pixel(3200, 1600, Rgba([40, 120, 200, 255]));
    image::DynamicImage::ImageRgba8(large)
        .to_rgb8()
        .save_with_format(&src_jpg, ImageFormat::Jpeg)
        .unwrap();

    let first = import_background_image(&src_jpg, &settings_path, None).unwrap();
    let first_path = resolve_managed_background_path(&settings_path, &first.filename).unwrap();
    assert_eq!(first.width, MAX_BACKGROUND_EDGE);
    assert_eq!(first.height, MAX_BACKGROUND_EDGE / 2);
    assert!(first.accent.is_some());
    assert!(first_path.exists());

    // Deleting external source does not break loading the managed copy.
    std::fs::remove_file(&src_jpg).unwrap();
    let loaded = load_managed_background(&settings_path, &first.filename).unwrap();
    assert_eq!(loaded.width, first.width);
    assert_eq!(loaded.height, first.height);
    assert!(loaded.accent.is_some());

    // Import a WebP image and verify the previous managed PNG is cleaned up.
    let src_webp = dir.path().join("second.webp");
    let small = RgbaImage::from_pixel(64, 48, Rgba([220, 80, 60, 255]));
    image::DynamicImage::ImageRgba8(small)
        .save_with_format(&src_webp, ImageFormat::WebP)
        .unwrap();
    let second = import_background_image(&src_webp, &settings_path, Some(&first.filename)).unwrap();
    let second_path = resolve_managed_background_path(&settings_path, &second.filename).unwrap();
    assert_eq!(second.width, 64);
    assert_eq!(second.height, 48);
    assert!(second.accent.is_some());
    assert!(!first_path.exists());
    assert!(second_path.exists());

    // Corrupt image is rejected without removing the active managed file.
    let corrupt = dir.path().join("broken.png");
    std::fs::write(&corrupt, b"not a valid image").unwrap();
    assert!(import_background_image(&corrupt, &settings_path, Some(&second.filename)).is_err());
    assert!(second_path.exists());

    // Clearing removes the managed file.
    remove_managed_background_file(&settings_path, &second.filename);
    assert!(!second_path.exists());
}

#[test]
fn error_report_dir_round_trip_and_invalid_path_sanitization() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("settings.json");
    let custom_dir = dir.path().join("my-error-reports");

    // 1. Default omits error_report_dir when serialized and resolves to platform default.
    let default_settings = Settings::default();
    assert_eq!(default_settings.error_report_dir, None);
    assert_eq!(
        default_settings.resolved_error_report_dir(),
        Settings::default_error_report_dir()
    );
    let default_json = serde_json::to_string(&default_settings).unwrap();
    assert!(!default_json.contains("error_report_dir"));

    // 2. Valid absolute path persists atomically and restores across restarts.
    let saved = Settings {
        error_report_dir: Some(format!("  {}  ", custom_dir.display())),
        ..Settings::default()
    }
    .sanitized();
    assert_eq!(
        saved.error_report_dir.as_deref(),
        Some(custom_dir.to_string_lossy().as_ref())
    );
    assert_eq!(saved.resolved_error_report_dir(), Some(custom_dir.clone()));
    saved.save_to_path(&settings_path).unwrap();

    let reloaded = Settings::load_from_path(&settings_path);
    assert_eq!(reloaded.error_report_dir, saved.error_report_dir);
    assert_eq!(reloaded.resolved_error_report_dir(), Some(custom_dir));

    // 3. Blank, relative, or null-byte stored paths normalize safely to None.
    let with_null = format!("{}/bad\\u0000dir", dir.path().display());
    for raw_json in [
        r#"{"error_report_dir": ""}"#.to_owned(),
        r#"{"error_report_dir": "   \t  "}"#.to_owned(),
        r#"{"error_report_dir": "relative/error-reports"}"#.to_owned(),
        format!(r#"{{"error_report_dir": "{with_null}"}}"#),
    ] {
        std::fs::write(&settings_path, &raw_json).unwrap();
        let loaded = Settings::load_from_path(&settings_path);
        assert_eq!(
            loaded.error_report_dir, None,
            "expected None for {raw_json}"
        );
        assert_eq!(
            loaded.resolved_error_report_dir(),
            Settings::default_error_report_dir()
        );
    }
}
#[test]
fn batch_size_sanitizes_and_roundtrips_independently() {
    for (size, expected) in [
        (None, None),
        (Some(14.0), Some(14.0)),
        (Some(13.3), Some(13.5)),
        (Some(999.0), Some(72.0)),
        (Some(0.0), Some(*FONT_PT_RANGE.start())),
        (Some(f32::NAN), None),
        (Some(f32::INFINITY), None),
    ] {
        let settings = Settings {
            batch_font_pt: size,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(settings.batch_font_pt, expected);
        assert_eq!(settings.font_pt, DEFAULT_FONT_PT);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        settings.save_to_path(&path).unwrap();
        assert_eq!(Settings::load_from_path(&path).batch_font_pt, expected);
    }
}

#[test]
fn per_field_fault_isolation_preserves_valid_fields_across_wrong_types_and_bad_choices() {
    let dir = tempfile::tempdir().unwrap();
    let custom_reports = dir.path().join("reports");
    let raw_json = serde_json::json!({
        "theme": "removed-theme",
        "icon_style": "invalid-style",
        "batch_target": "invalid",
        "startup_focus": 42,
        "background_mode": "tile",
        "background_image": 999,
        "background_accent": [300, 0, 0],
        "background_opacity": "opaque",
        "canvas_opacity": 1e308_f64,
        "background_accent_enabled": "yes",
        "sidebar_collapsed": 1,
        "batch_overwrite": "true",
        "target": 123,
        "category": ["Scripts"],
        "latex_font_pt": "huge",
        "batch_font_pt": "auto",
        "zoom": 2.75,
        "font_pt": 16.0,
        "caret_underline": true,
        "error_report_dir": custom_reports.to_string_lossy(),
        "palette_shortcuts": {
            "\\frac{#?}{#?}": null,
            "\\sqrt{#?}": "Ctrl+F",
            "\\alpha": 123,
            "\\beta": ["Ctrl+B"],
            "\\gamma": {"nested": true}
        },
        "removed_future_key": {"nested": [1, 2, 3]}
    });

    let loaded: Settings = serde_json::from_value(raw_json).unwrap();
    // Invalid/wrong-type fields fall back independently to their defaults.
    assert_eq!(loaded.theme, ThemeMode::System);
    assert_eq!(loaded.icon_style, IconStyle::Math);
    assert_eq!(loaded.batch_target, 0);
    assert_eq!(loaded.startup_focus, StartupFocus::Canvas);
    assert_eq!(loaded.background_mode, BackgroundMode::Solid);
    assert_eq!(loaded.background_image, None);
    assert_eq!(loaded.background_accent, None);
    assert_eq!(loaded.background_opacity, DEFAULT_BACKGROUND_OPACITY);
    assert_eq!(loaded.canvas_opacity, DEFAULT_CANVAS_OPACITY);
    assert!(loaded.background_accent_enabled);
    assert!(!loaded.sidebar_collapsed);
    assert!(!loaded.batch_overwrite);
    assert_eq!(loaded.target, DEFAULT_TARGET);
    assert_eq!(loaded.category, palette::DEFAULT_GROUP);
    assert_eq!(loaded.latex_font_pt, DEFAULT_LATEX_FONT_PT);
    assert_eq!(loaded.batch_font_pt, None);

    // Valid fields in the same object survive untouched.
    assert_eq!(loaded.zoom, 2.75);
    assert_eq!(loaded.font_pt, 16.0);
    assert!(loaded.caret_underline);
    assert_eq!(
        loaded.error_report_dir.as_deref(),
        Some(custom_reports.to_string_lossy().as_ref())
    );
    // Valid entries inside palette_shortcuts survive while wrong-type entries are dropped.
    let map = shortcuts::ShortcutMap::from_overrides(&loaded.palette_shortcuts);
    assert_eq!(map.binding_for(r"\frac{#?}{#?}"), None);
    assert_eq!(
        map.binding_for(r"\sqrt{#?}"),
        shortcuts::ShortcutChord::parse("Ctrl+F")
    );
    assert_eq!(map.binding_for(r"\alpha"), None);

    // Non-object palette_shortcuts and wrong-type error_report_dir reset only those fields.
    let bad_containers = serde_json::json!({
        "zoom": 3.5,
        "palette_shortcuts": ["Ctrl+F"],
        "error_report_dir": 12345,
        "caret_underline": "not-a-bool"
    });
    let loaded_containers: Settings = serde_json::from_value(bad_containers).unwrap();
    assert_eq!(loaded_containers.zoom, 3.5);
    assert!(loaded_containers.palette_shortcuts.is_empty());
    assert_eq!(loaded_containers.error_report_dir, None);
    assert!(!loaded_containers.caret_underline);
}

#[test]
fn first_launch_upgrades_legacy_settings_and_preserves_existing_1_9_0() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("settings.json");
    let custom_reports = dir.path().join("reports");
    let legacy_body = serde_json::json!({
        "zoom": 3.0,
        "theme": "dark",
        "category": "Recent",
        "recent_palette": ["\\alpha"],
        "canvas_light": "legacy-light",
        "canvas_dark": "legacy-dark",
        "background_image": "app-background-legacy.png",
        "error_report_dir": custom_reports.to_string_lossy()
    })
    .to_string();
    std::fs::write(&legacy_path, &legacy_body).unwrap();

    let (migrated, target_path) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(target_path, dir.path().join("settings.1.10.0.json"));
    assert!(
        !legacy_path.exists(),
        "legacy settings.json must be renamed"
    );
    let renamed_legacy = dir.path().join("settings.1.9.0.json");
    assert!(renamed_legacy.is_file());
    assert_eq!(
        std::fs::read_to_string(&renamed_legacy).unwrap(),
        legacy_body
    );
    assert_eq!(migrated.zoom, 3.0);
    assert_eq!(migrated.theme, ThemeMode::Dark);
    assert_eq!(migrated.category, palette::DEFAULT_GROUP);
    assert_eq!(migrated.background_mode, BackgroundMode::Image);
    assert_eq!(
        migrated.background_image.as_deref(),
        Some("app-background-legacy.png")
    );
    assert_eq!(
        migrated.error_report_dir.as_deref(),
        Some(custom_reports.to_string_lossy().as_ref())
    );

    let saved_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target_path).unwrap()).unwrap();
    assert!(saved_json.get("recent_palette").is_none());
    assert!(saved_json.get("canvas_light").is_none());
    assert!(saved_json.get("canvas_dark").is_none());

    // When settings.1.9.0.json already exists, legacy settings.json must NOT overwrite it.
    let dir2 = tempfile::tempdir().unwrap();
    let existing_190 = dir2.path().join("settings.1.9.0.json");
    let existing_190_body = r#"{"zoom": 3.5, "theme": "light"}"#;
    std::fs::write(&existing_190, existing_190_body).unwrap();
    std::fs::write(
        dir2.path().join("settings.json"),
        r#"{"zoom": 1.75, "theme": "dark"}"#,
    )
    .unwrap();

    let (migrated2, _path2) = Settings::load_or_migrate_in_dir(dir2.path(), "1.10.0");
    assert_eq!(
        std::fs::read_to_string(&existing_190).unwrap(),
        existing_190_body
    );
    assert_eq!(migrated2.zoom, 3.5);
    assert_eq!(migrated2.theme, ThemeMode::Light);
}

#[test]
fn first_launch_uses_semver_ordering_across_prerelease_stable_and_multidigit_minors() {
    // 1. Pre-release -> stable picks 1.10.0-beta.10 over 1.10.0-beta.2 and 1.9.0.
    let dir = tempfile::tempdir().unwrap();
    let v190 = dir.path().join("settings.1.9.0.json");
    let vbeta2 = dir.path().join("settings.1.10.0-beta.2.json");
    let vbeta10 = dir.path().join("settings.1.10.0-beta.10.json");
    let body_190 = r#"{"zoom": 1.6, "theme": "light"}"#;
    let body_beta2 = r#"{"zoom": 2.2, "theme": "dark"}"#;
    let body_beta10 = r#"{"zoom": 3.25, "theme": "dark", "beta_only_removed": true}"#;
    std::fs::write(&v190, body_190).unwrap();
    std::fs::write(&vbeta2, body_beta2).unwrap();
    std::fs::write(&vbeta10, body_beta10).unwrap();

    let (migrated, target) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(target, dir.path().join("settings.1.10.0.json"));
    assert_eq!(migrated.zoom, 3.25);
    assert_eq!(migrated.theme, ThemeMode::Dark);
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert!(written.get("beta_only_removed").is_none());
    // Prior files stay untouched.
    assert_eq!(std::fs::read_to_string(&v190).unwrap(), body_190);
    assert_eq!(std::fs::read_to_string(&vbeta2).unwrap(), body_beta2);
    assert_eq!(std::fs::read_to_string(&vbeta10).unwrap(), body_beta10);

    // 2. Multi-digit minor: 1.10.0 beats 1.9.0 when migrating to 1.11.0.
    let dir_minor = tempfile::tempdir().unwrap();
    std::fs::write(
        dir_minor.path().join("settings.1.9.0.json"),
        r#"{"zoom": 1.75, "font_pt": 10.0}"#,
    )
    .unwrap();
    std::fs::write(
        dir_minor.path().join("settings.1.10.0.json"),
        r#"{"zoom": 3.75, "font_pt": 18.0}"#,
    )
    .unwrap();

    let (migrated_minor, target_minor) =
        Settings::load_or_migrate_in_dir(dir_minor.path(), "1.11.0");
    assert_eq!(target_minor, dir_minor.path().join("settings.1.11.0.json"));
    assert_eq!(migrated_minor.zoom, 3.75);
    assert_eq!(migrated_minor.font_pt, 18.0);
}

#[test]
fn first_launch_skips_corrupt_newest_sources_handles_fresh_install_and_supports_rollback() {
    // 1. Corrupt newest files fall back to the next newest valid file.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("settings.1.9.0.json"),
        r#"{"zoom": 2.8, "caret_underline": true}"#,
    )
    .unwrap();
    std::fs::write(dir.path().join("settings.1.10.0-beta.1.json"), "[1, 2, 3]").unwrap();
    std::fs::write(
        dir.path().join("settings.1.10.0-beta.2.json"),
        "{ broken json",
    )
    .unwrap();

    let (migrated, target) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(target, dir.path().join("settings.1.10.0.json"));
    assert_eq!(migrated.zoom, 2.8);
    assert!(migrated.caret_underline);

    // 2. Fresh install (missing config dir) creates settings.<V>.json with defaults.
    let fresh_root = tempfile::tempdir().unwrap();
    let fresh_cfg = fresh_root.path().join("nested").join("config");
    let (fresh, fresh_path) = Settings::load_or_migrate_in_dir(&fresh_cfg, "1.10.0");
    assert_eq!(fresh, Settings::default());
    assert_eq!(fresh_path, fresh_cfg.join("settings.1.10.0.json"));
    assert!(fresh_path.is_file());
    assert_eq!(Settings::load_from_path(&fresh_path), Settings::default());

    // 3. Rollback to 1.10.0 reuses settings.1.10.0.json and leaves settings.1.11.0.json untouched.
    let rollback_dir = tempfile::tempdir().unwrap();
    let settings_110 = Settings {
        zoom: 2.5,
        theme: ThemeMode::Light,
        ..Settings::default()
    };
    let settings_111 = Settings {
        zoom: 3.5,
        theme: ThemeMode::Dark,
        ..Settings::default()
    };
    let path_110 = rollback_dir.path().join("settings.1.10.0.json");
    let path_111 = rollback_dir.path().join("settings.1.11.0.json");
    settings_110.save_to_path(&path_110).unwrap();
    settings_111.save_to_path(&path_111).unwrap();
    let bytes_111_before = std::fs::read(&path_111).unwrap();

    let (rolled_back, rolled_path) =
        Settings::load_or_migrate_in_dir(rollback_dir.path(), "1.10.0");
    assert_eq!(rolled_path, path_110);
    assert_eq!(rolled_back, settings_110);
    assert_eq!(std::fs::read(&path_111).unwrap(), bytes_111_before);
}

#[test]
fn same_version_drift_reconciles_once_and_matching_file_performs_zero_disk_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.1.10.0.json");

    // 1. Existing file with missing keys, removed key, and invalid value reconciles once on load.
    std::fs::write(
        &path,
        r#"{
            "zoom": 99.0,
            "theme": "removed-theme",
            "font_pt": 15.0,
            "caret_underline": true,
            "removed_key": "drop-me"
        }"#,
    )
    .unwrap();
    let (reconciled, loaded_path) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(loaded_path, path);
    assert_eq!(reconciled.zoom, *ZOOM_RANGE.end());
    assert_eq!(reconciled.theme, ThemeMode::System);
    assert_eq!(reconciled.font_pt, 15.0);
    assert!(reconciled.caret_underline);
    let reconciled_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(reconciled_json.get("removed_key").is_none());
    assert_eq!(reconciled_json["zoom"], 4.0);
    assert_eq!(reconciled_json["latex_font_pt"], 13.0);

    // 2. Subsequent load on the matching canonical file performs ZERO disk writes (inode & mtime preserved).
    let file_before = std::fs::File::open(&path).unwrap();
    let bytes_before = std::fs::read(&path).unwrap();
    let (reloaded, _) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(reloaded, reconciled);
    assert_eq!(std::fs::read(&path).unwrap(), bytes_before);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().ino(),
            file_before.metadata().unwrap().ino()
        );
    }
    assert_eq!(
        std::fs::metadata(&path).unwrap().modified().unwrap(),
        file_before.metadata().unwrap().modified().unwrap()
    );

    // 3. Corrupt same-version file resets cleanly to defaults and rewrites atomically.
    std::fs::write(&path, "{ corrupt json").unwrap();
    let (recovered, _) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(recovered, Settings::default());
    assert_eq!(Settings::load_from_path(&path), Settings::default());
}

#[test]
fn schema_covers_every_serialized_settings_field() {
    let dir = tempfile::tempdir().unwrap();
    let populated = Settings {
        background_mode: BackgroundMode::Image,
        background_image: Some("app-background-schema.png".into()),
        background_accent: Some([32, 128, 224]),
        batch_font_pt: Some(14.5),
        palette_shortcuts: BTreeMap::from([(r"\frac{#?}{#?}".into(), Some("Ctrl+Shift+F".into()))]),
        error_report_dir: Some(dir.path().join("reports").to_string_lossy().into_owned()),
        vision_url: Some("http://127.0.0.1:11434/v1/chat/completions".into()),
        vision_model: Some("qwen2.5vl:7b".into()),
        ..Settings::default()
    };

    let serialized = serde_json::to_value(&populated).unwrap();
    let serialized_keys: std::collections::BTreeSet<&str> = serialized
        .as_object()
        .expect("Settings must serialize as a JSON object")
        .keys()
        .map(String::as_str)
        .collect();

    let schema_keys = schema::schema_keys();
    let schema_key_set: std::collections::BTreeSet<&str> = schema_keys.iter().copied().collect();
    assert_eq!(
        schema_key_set.len(),
        schema_keys.len(),
        "SETTINGS_SCHEMA must not contain duplicate keys"
    );
    assert_eq!(serialized_keys, schema_key_set);
}

#[test]
fn first_launch_ranks_unrenamed_legacy_settings_at_1_9_0_ahead_of_1_8_0() {
    // 1. Corrupt settings.1.9.0.json + valid legacy settings.json + valid settings.1.8.0.json
    // keeps legacy settings.json unrenamed and picks it (virtual 1.9.0) ahead of 1.8.0.
    let dir = tempfile::tempdir().unwrap();
    let corrupt_190 = dir.path().join("settings.1.9.0.json");
    let legacy_path = dir.path().join("settings.json");
    let valid_180 = dir.path().join("settings.1.8.0.json");
    let corrupt_190_body = "{ broken 1.9.0";
    let legacy_body = r#"{"zoom": 3.25, "theme": "dark"}"#;
    let valid_180_body = r#"{"zoom": 1.75, "theme": "light"}"#;
    std::fs::write(&corrupt_190, corrupt_190_body).unwrap();
    std::fs::write(&legacy_path, legacy_body).unwrap();
    std::fs::write(&valid_180, valid_180_body).unwrap();

    let (migrated, target_path) = Settings::load_or_migrate_in_dir(dir.path(), "1.10.0");
    assert_eq!(target_path, dir.path().join("settings.1.10.0.json"));
    assert_eq!(migrated.zoom, 3.25);
    assert_eq!(migrated.theme, ThemeMode::Dark);
    assert_eq!(
        std::fs::read_to_string(&corrupt_190).unwrap(),
        corrupt_190_body
    );
    assert_eq!(std::fs::read_to_string(&legacy_path).unwrap(), legacy_body);
    assert_eq!(std::fs::read_to_string(&valid_180).unwrap(), valid_180_body);

    // 2. When both settings.1.9.0.json and legacy settings.json are corrupt, fall through to 1.8.0.
    let dir_fallback = tempfile::tempdir().unwrap();
    std::fs::write(dir_fallback.path().join("settings.1.9.0.json"), "{ broken").unwrap();
    std::fs::write(dir_fallback.path().join("settings.json"), "[not-an-object]").unwrap();
    std::fs::write(
        dir_fallback.path().join("settings.1.8.0.json"),
        valid_180_body,
    )
    .unwrap();

    let (migrated_fallback, _) = Settings::load_or_migrate_in_dir(dir_fallback.path(), "1.10.0");
    assert_eq!(migrated_fallback.zoom, 1.75);
    assert_eq!(migrated_fallback.theme, ThemeMode::Light);
}

#[test]
fn unreadable_existing_settings_file_returns_defaults_without_overwriting() {
    // 1. Cross-platform I/O read failure (directory occupying settings.<V>.json) leaves it intact.
    let dir_case = tempfile::tempdir().unwrap();
    let dir_target = dir_case.path().join("settings.1.10.0.json");
    std::fs::create_dir(&dir_target).unwrap();
    let sentinel = dir_target.join("keep.txt");
    std::fs::write(&sentinel, "do-not-clobber").unwrap();

    let (loaded_dir, returned_dir_path) =
        Settings::load_or_migrate_in_dir(dir_case.path(), "1.10.0");
    assert_eq!(returned_dir_path, dir_target);
    assert_eq!(loaded_dir, Settings::default());
    assert!(dir_target.is_dir());
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap(),
        "do-not-clobber"
    );

    // 2. On Unix (non-root), chmod 000 existing settings.<V>.json is not overwritten on read error.
    #[cfg(unix)]
    if eqntide::config::effective_uid() != 0 {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};

        struct RestoreModeOnDrop {
            path: PathBuf,
            mode: u32,
        }

        impl Drop for RestoreModeOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(
                    &self.path,
                    std::fs::Permissions::from_mode(self.mode),
                );
            }
        }

        let dir_file = tempfile::tempdir().unwrap();
        let target = dir_file.path().join("settings.1.10.0.json");
        let original_body = r#"{"zoom": 3.5, "theme": "dark"}"#;
        std::fs::write(&target, original_body).unwrap();
        let inode_before = std::fs::metadata(&target).unwrap().ino();

        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o000)).unwrap();
        let restore_guard = RestoreModeOnDrop {
            path: target.clone(),
            mode: 0o600,
        };

        let (loaded, returned_path) = Settings::load_or_migrate_in_dir(dir_file.path(), "1.10.0");
        assert_eq!(returned_path, target);
        assert_eq!(loaded, Settings::default());

        drop(restore_guard);
        assert_eq!(std::fs::metadata(&target).unwrap().ino(), inode_before);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), original_body);
    }
}

#[test]
fn theme_mode_maps_to_egui_and_system_theme() {
    assert_eq!(ThemeMode::System.to_egui(), egui::ThemePreference::System);
    assert_eq!(ThemeMode::Light.to_egui(), egui::ThemePreference::Light);
    assert_eq!(ThemeMode::Dark.to_egui(), egui::ThemePreference::Dark);

    assert_eq!(
        ThemeMode::System.to_system_theme(),
        egui::SystemTheme::SystemDefault
    );
    assert_eq!(ThemeMode::Light.to_system_theme(), egui::SystemTheme::Light);
    assert_eq!(ThemeMode::Dark.to_system_theme(), egui::SystemTheme::Dark);

    assert_eq!(
        ThemeMode::from_egui_theme(egui::Theme::Light),
        ThemeMode::Light
    );
    assert_eq!(
        ThemeMode::from_egui_theme(egui::Theme::Dark),
        ThemeMode::Dark
    );
}

#[test]
fn icon_style_defaults_round_trips_and_falls_back_safely() {
    assert_eq!(IconStyle::default(), IconStyle::Math);
    assert_eq!(Settings::default().icon_style, IconStyle::Math);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");

    for style in [IconStyle::Math, IconStyle::Outline] {
        let saved = Settings {
            icon_style: style,
            ..Settings::default()
        };
        saved.save_to_path(&path).unwrap();
        let reloaded = Settings::load_from_path(&path);
        assert_eq!(reloaded.icon_style, style);
    }

    std::fs::write(&path, r#"{"zoom": 2.75, "theme": "dark"}"#).unwrap();
    let omitted = Settings::load_from_path(&path);
    assert_eq!(omitted.icon_style, IconStyle::Math);
    assert_eq!(omitted.zoom, 2.75);
    assert_eq!(omitted.theme, ThemeMode::Dark);

    for bad_value in [r#""classic""#, "123", "true", "null", "[1, 2]"] {
        std::fs::write(
            &path,
            format!(r#"{{"zoom": 3.25, "theme": "light", "icon_style": {bad_value}}}"#),
        )
        .unwrap();
        let loaded = Settings::load_from_path(&path);
        assert_eq!(loaded.icon_style, IconStyle::Math);
        assert_eq!(loaded.zoom, 3.25);
        assert_eq!(loaded.theme, ThemeMode::Light);
    }
}

#[test]
fn sanitize_background_filename_requires_managed_prefix_and_png_extension() {
    assert_eq!(
        sanitize_background_filename("app-background-1234.png").as_deref(),
        Some("app-background-1234.png")
    );
    for rejected in [
        "",
        "settings.1.12.1.json",
        "app-background-.png",
        "app-background-1234.jpg",
        "../app-background-1234.png",
        "sub/app-background-1234.png",
    ] {
        assert_eq!(
            sanitize_background_filename(rejected),
            None,
            "must reject unmanaged background filename: {rejected}"
        );
    }
}
