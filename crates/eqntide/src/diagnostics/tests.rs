use crate::config::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use super::*;

fn sample_entry(stage: &str, message: &str) -> ReportEntry {
    ReportEntry {
        stage: stage.to_owned(),
        message: message.to_owned(),
        document_name: None,
        part_name: None,
        equation_index: None,
        status: None,
        source: Some("server".to_owned()),
        text_payload_label: None,
        text_payload: None,
        binary_payload: None,
    }
}

fn bundle_dirs_in(root: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(root)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(BUNDLE_PREFIX))
        .collect();
    names.sort();
    names
}

#[test]
fn sanitize_error_report_dir_validates_absolute_paths_and_rejects_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let abs_path = dir.path().join("custom-reports");
    let raw_padded = format!("  {}  \n", abs_path.display());

    assert_eq!(sanitize_error_report_dir(&raw_padded), Some(abs_path));
    assert_eq!(sanitize_error_report_dir(""), None);
    assert_eq!(sanitize_error_report_dir("   \t\n "), None);
    assert_eq!(sanitize_error_report_dir("relative/error-reports"), None);
    assert_eq!(sanitize_error_report_dir("./error-reports"), None);

    let with_null = format!("{}/bad\0dir", dir.path().display());
    assert_eq!(sanitize_error_report_dir(&with_null), None);
}

#[test]
fn resolve_error_report_dir_with_honors_override_settings_and_default_precedence() {
    let dir = tempfile::tempdir().unwrap();
    let override_dir = dir.path().join("cli-override");
    let settings_dir = dir.path().join("from-settings");
    let default_dir = dir.path().join("default-reports");
    let settings_path = dir.path().join("settings.json");

    std::fs::write(
        &settings_path,
        serde_json::json!({
            "error_report_dir": settings_dir.to_string_lossy()
        })
        .to_string(),
    )
    .unwrap();

    // 1. CLI override takes highest precedence without modifying settings.json.
    let before_settings = std::fs::read_to_string(&settings_path).unwrap();
    assert_eq!(
        resolve_error_report_dir_with(
            Some(&override_dir),
            Some(&settings_path),
            Some(default_dir.clone()),
        ),
        Some(override_dir.clone())
    );
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        before_settings
    );

    // 2. Without override, valid settings.json value wins over default.
    assert_eq!(
        resolve_error_report_dir_with(None, Some(&settings_path), Some(default_dir.clone())),
        Some(settings_dir)
    );

    // 3. Invalid/relative/empty/null-byte or corrupt JSON settings fall back to default.
    for invalid_json in [
        r#"{"error_report_dir": ""}"#,
        r#"{"error_report_dir": "relative/path"}"#,
        r#"{"error_report_dir": "/tmp/bad\u0000path"}"#,
        r#"{not valid json"#,
    ] {
        std::fs::write(&settings_path, invalid_json).unwrap();
        assert_eq!(
            load_error_report_dir_from_settings(&settings_path),
            None,
            "expected None for {invalid_json}"
        );
        assert_eq!(
            resolve_error_report_dir_with(None, Some(&settings_path), Some(default_dir.clone())),
            Some(default_dir.clone()),
            "expected fallback for {invalid_json}"
        );
    }
}

#[test]
fn safe_document_name_strips_unix_and_windows_directories_and_control_chars() {
    assert_eq!(
        safe_document_name(Path::new("/home/alice/private/exam.docx")),
        "exam.docx"
    );
    assert_eq!(
        safe_document_name_str(r"C:\Users\alice\Documents\secret\midterm.docx"),
        "midterm.docx"
    );
    assert_eq!(
        safe_document_name_str("/home/alice/folder/report\r\n.docx/"),
        "report.docx"
    );
    assert_eq!(safe_document_name_str("///...///"), "...");
    assert_eq!(safe_document_name_str("///..///"), "document");
    assert_eq!(safe_document_name_str("   "), "document");
}

#[test]
fn redact_pii_scrubs_unix_windows_homes_utf8_env_and_auth_tokens() {
    let raw = concat!(
        "Failed reading /home/alice/private/exam.docx and /Users/bob/Desktop/test.docx; ",
        r"Windows path C:\Users\carol\Documents\lab.docx and d:/USERS/dave/work/quiz.docx; ",
        "UTF-8 prefix tiếng Việt C:\\Users\\emily\\bài_tập.docx; ",
        "X-EqnTide-Token: secret-header-val-123, ",
        "Authorization: Bearer bearer-jwt-xyz, ",
        "leaked raw token my-live-bridge-token-999"
    );
    let scrubbed = redact_pii_with(raw, &["my-live-bridge-token-999"]);

    assert!(!scrubbed.contains("alice"), "{scrubbed}");
    assert!(!scrubbed.contains("bob"), "{scrubbed}");
    assert!(!scrubbed.contains("carol"), "{scrubbed}");
    assert!(!scrubbed.contains("dave"), "{scrubbed}");
    assert!(!scrubbed.contains("emily"), "{scrubbed}");
    assert!(!scrubbed.contains("secret-header-val-123"), "{scrubbed}");
    assert!(!scrubbed.contains("bearer-jwt-xyz"), "{scrubbed}");
    assert!(!scrubbed.contains("my-live-bridge-token-999"), "{scrubbed}");

    assert!(scrubbed.contains("<HOME>/private/exam.docx"), "{scrubbed}");
    assert!(scrubbed.contains("<HOME>/Desktop/test.docx"), "{scrubbed}");
    assert!(
        scrubbed.contains(r"<HOME>\Documents\lab.docx"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("<HOME>/work/quiz.docx"), "{scrubbed}");
    assert!(scrubbed.contains("tiếng Việt"), "{scrubbed}");
    assert!(scrubbed.contains("<HOME>\\bài_tập.docx"), "{scrubbed}");
    assert!(
        scrubbed.contains("X-EqnTide-Token: <REDACTED>"),
        "{scrubbed}"
    );
    assert!(scrubbed.contains("Authorization: <REDACTED>"), "{scrubbed}");

    // Current environment home directory is also scrubbed even if outside /home or /Users.
    if let Some(base) = directories::BaseDirs::new() {
        let env_msg = format!(
            "Cannot open {}/secret_notes.docx",
            base.home_dir().display()
        );
        let env_scrubbed = redact_pii(&env_msg);
        assert!(
            !env_scrubbed.contains(&base.home_dir().to_string_lossy().to_string()),
            "{env_scrubbed}"
        );
        assert!(env_scrubbed.contains("<HOME>"), "{env_scrubbed}");
    }
}

#[test]
fn report_bundle_text_only_omits_payloads_dir_and_disambiguates_same_second() {
    let dir = tempfile::tempdir().unwrap();
    // 2026-06-15T12:34:56Z
    let fixed_time = UNIX_EPOCH + Duration::from_secs(1_781_526_896);

    assert_eq!(format_utc_timestamp(fixed_time), "20260615_123456");
    assert_eq!(format_utc_iso8601(fixed_time), "2026-06-15T12:34:56Z");
    assert_eq!(sanitize_operation_slug("toggle_tex"), "toggle-tex");
    assert_eq!(sanitize_operation_slug("omml"), "convert-omml");
    assert_eq!(sanitize_operation_slug("mathtype"), "convert-mathtype");

    let ctx = ReportContext {
        operation: "toggle_tex".to_owned(),
        runner: Some("word".to_owned()),
        target_mode: Some("omml".to_owned()),
        font_pt: Some(12.0),
    };

    let mut first =
        ReportBundle::create_at(dir.path(), ctx.clone(), fixed_time, vec!["tok-1".into()]).unwrap();
    let mut second =
        ReportBundle::create_at(dir.path(), ctx.clone(), fixed_time, Vec::new()).unwrap();
    let mut third = ReportBundle::create_at(dir.path(), ctx, fixed_time, Vec::new()).unwrap();

    assert_eq!(
        first.bundle_name(),
        "eqntide-error_20260615_123456_toggle-tex"
    );
    assert_eq!(
        second.bundle_name(),
        "eqntide-error_20260615_123456_toggle-tex_2"
    );
    assert_eq!(
        third.bundle_name(),
        "eqntide-error_20260615_123456_toggle-tex_3"
    );

    let mut entry = sample_entry(
        "convert_snippet",
        "bad latex for /home/alice/exam.docx tok-1",
    );
    entry.document_name = Some("/home/alice/private/exam.docx".to_owned());
    entry.text_payload_label = Some("latex".to_owned());
    entry.text_payload = Some(r"\invalid{x}".to_owned());
    first.append_entry(entry).unwrap();
    second
        .append_entry(sample_entry("convert_snippet", "second failure"))
        .unwrap();
    third
        .append_entry(sample_entry("convert_snippet", "third failure"))
        .unwrap();

    // Text-only bundles must NOT create an empty payloads/ subdirectory.
    assert!(!first.bundle_dir().join("payloads").exists());
    assert!(first.markdown_path().is_file());
    assert!(second.markdown_path().is_file());
    assert!(third.markdown_path().is_file());

    let markdown = std::fs::read_to_string(first.markdown_path()).unwrap();
    assert!(markdown.contains("eqntide-error_20260615_123456_toggle-tex"));
    assert!(markdown.contains("`exam.docx`"));
    assert!(!markdown.contains("/home/alice"));
    assert!(!markdown.contains("alice"));
    assert!(!markdown.contains("tok-1"));
    assert!(markdown.contains("```latex\n\\invalid{x}\n```"));
}

#[test]
fn report_bundle_deduplicates_binary_payloads_sanitizes_names_and_links_markdown() {
    let dir = tempfile::tempdir().unwrap();
    let fixed_time = UNIX_EPOCH + Duration::from_secs(1_781_526_900);
    let mut bundle = ReportBundle::create_at(
        dir.path(),
        ReportContext {
            operation: "convert-omml".to_owned(),
            runner: Some("cli".to_owned()),
            target_mode: Some("omml".to_owned()),
            font_pt: None,
        },
        fixed_time,
        Vec::new(),
    )
    .unwrap();

    assert_eq!(sanitize_payload_filename("../../etc/ole.bin"), "ole.bin");
    assert_eq!(sanitize_payload_filename("..."), "payload.bin");

    for (idx, payload_bytes) in [b"ole-first".as_slice(), b"ole-second", b"ole-third"]
        .into_iter()
        .enumerate()
    {
        let mut entry = sample_entry("mtef_decode", &format!("corrupt OLE #{}", idx + 1));
        entry.equation_index = Some(idx + 1);
        entry.binary_payload = Some(("ole.bin".to_owned(), payload_bytes.to_vec()));
        bundle.append_entry(entry).unwrap();
    }

    // Also verify oleObject1.bin -> oleObject1_2.bin deduplication.
    for (idx, payload_bytes) in [b"obj-1".as_slice(), b"obj-2"].into_iter().enumerate() {
        let mut entry = sample_entry("ole_lookup", &format!("corrupt object #{}", idx + 1));
        entry.binary_payload = Some((
            "word/embeddings/oleObject1.bin".to_owned(),
            payload_bytes.to_vec(),
        ));
        bundle.append_entry(entry).unwrap();
    }

    let payloads_dir = bundle.bundle_dir().join("payloads");
    assert!(payloads_dir.is_dir());
    assert_eq!(
        std::fs::read(payloads_dir.join("ole.bin")).unwrap(),
        b"ole-first"
    );
    assert_eq!(
        std::fs::read(payloads_dir.join("ole_2.bin")).unwrap(),
        b"ole-second"
    );
    assert_eq!(
        std::fs::read(payloads_dir.join("ole_3.bin")).unwrap(),
        b"ole-third"
    );
    assert_eq!(
        std::fs::read(payloads_dir.join("oleObject1.bin")).unwrap(),
        b"obj-1"
    );
    assert_eq!(
        std::fs::read(payloads_dir.join("oleObject1_2.bin")).unwrap(),
        b"obj-2"
    );

    let markdown = std::fs::read_to_string(bundle.markdown_path()).unwrap();
    assert!(markdown.contains("[`payloads/ole.bin`](payloads/ole.bin)"));
    assert!(markdown.contains("[`payloads/ole_2.bin`](payloads/ole_2.bin)"));
    assert!(markdown.contains("[`payloads/ole_3.bin`](payloads/ole_3.bin)"));
    assert!(markdown.contains("[`payloads/oleObject1.bin`](payloads/oleObject1.bin)"));
    assert!(markdown.contains("[`payloads/oleObject1_2.bin`](payloads/oleObject1_2.bin)"));
}

#[test]
fn report_bundle_enforces_per_payload_and_per_bundle_size_caps() {
    let dir = tempfile::tempdir().unwrap();
    let mut bundle = ReportBundle::create(
        dir.path(),
        ReportContext {
            operation: "convert-omml".to_owned(),
            runner: Some("cli".to_owned()),
            target_mode: Some("omml".to_owned()),
            font_pt: None,
        },
    )
    .unwrap();

    // Oversized single payload (MAX_PAYLOAD_BYTES + 1024) is truncated to MAX_PAYLOAD_BYTES.
    let oversized = vec![0xAB; MAX_PAYLOAD_BYTES + 1024];
    let mut first_entry = sample_entry("ole_decode", "oversized OLE");
    first_entry.binary_payload = Some(("big.bin".to_owned(), oversized));
    bundle.append_entry(first_entry).unwrap();

    let saved_first = bundle.bundle_dir().join("payloads").join("big.bin");
    assert_eq!(
        std::fs::metadata(&saved_first).unwrap().len() as usize,
        MAX_PAYLOAD_BYTES
    );

    // Fill up remaining per-bundle cap (16 MiB total = 8 x 2 MiB chunks).
    for _ in 1..(MAX_BUNDLE_PAYLOAD_BYTES / MAX_PAYLOAD_BYTES) {
        let mut chunk_entry = sample_entry("ole_decode", "chunk");
        chunk_entry.binary_payload = Some(("big.bin".to_owned(), vec![0xCD; MAX_PAYLOAD_BYTES]));
        bundle.append_entry(chunk_entry).unwrap();
    }

    // Next payload beyond 16 MiB is omitted with a clear Markdown note.
    let mut overflow_entry = sample_entry("ole_decode", "beyond bundle cap");
    overflow_entry.binary_payload = Some(("overflow.bin".to_owned(), vec![0xEF; 512]));
    bundle.append_entry(overflow_entry).unwrap();

    assert!(!bundle
        .bundle_dir()
        .join("payloads")
        .join("overflow.bin")
        .exists());
    let markdown = std::fs::read_to_string(bundle.markdown_path()).unwrap();
    assert!(markdown.contains("truncated from"));
    assert!(markdown.contains("bundle payload limit"));
}

#[test]
fn retention_prunes_only_oldest_owned_bundles_beyond_50_and_preserves_unrelated() {
    let dir = tempfile::tempdir().unwrap();
    let unrelated_file = dir.path().join("notes.txt");
    let unrelated_dir = dir.path().join("user-documents");
    let unrelated_nested = unrelated_dir.join("keep.docx");
    let decoy_owned_prefix = dir.path().join("eqntide-error_20200101_000000_not-ours");
    let decoy_non_ascii = dir.path().join("eqntide-error_tiếng_việt_hồ_sơ_2020");

    std::fs::write(&unrelated_file, b"important user file").unwrap();
    std::fs::create_dir_all(&unrelated_dir).unwrap();
    std::fs::write(&unrelated_nested, b"important user docx").unwrap();
    // Decoy dir starts with eqntide-error_ but lacks matching <name>.md -> must NOT be pruned.
    std::fs::create_dir_all(&decoy_owned_prefix).unwrap();
    std::fs::write(decoy_owned_prefix.join("readme.txt"), b"do not delete").unwrap();
    // Non-ASCII dir WITH matching <name>.md exercises UTF-8 safe sort key parsing.
    std::fs::create_dir_all(&decoy_non_ascii).unwrap();
    std::fs::write(
        decoy_non_ascii.join("eqntide-error_tiếng_việt_hồ_sơ_2020.md"),
        b"non-ascii",
    )
    .unwrap();

    // Pre-populate 50 chronological owned bundles (timestamps 1..=50).
    let base_secs = 1_780_000_000u64;
    for offset in 0..MAX_RETAINED_BUNDLES {
        let ts = UNIX_EPOCH + Duration::from_secs(base_secs + offset as u64);
        let stamp = format_utc_timestamp(ts);
        let name = format!("{BUNDLE_PREFIX}{stamp}_toggle-tex");
        let bdir = dir.path().join(&name);
        std::fs::create_dir_all(&bdir).unwrap();
        std::fs::write(bdir.join(format!("{name}.md")), b"# old").unwrap();
    }

    // Creating the 51st bundle (plus the non-ascii owned folder = 52 owned total) triggers pruning to 50.
    let newest_ts = UNIX_EPOCH + Duration::from_secs(base_secs + 100);
    let mut newest = ReportBundle::create_at(
        dir.path(),
        ReportContext {
            operation: "toggle-tex".to_owned(),
            runner: Some("word".to_owned()),
            target_mode: Some("omml".to_owned()),
            font_pt: None,
        },
        newest_ts,
        Vec::new(),
    )
    .unwrap();
    newest
        .append_entry(sample_entry("convert_snippet", "51st bundle"))
        .unwrap();

    // Count remaining owned bundles (those with matching <name>.md).
    let owned_remaining: Vec<String> = bundle_dirs_in(dir.path())
        .into_iter()
        .filter(|name| dir.path().join(name).join(format!("{name}.md")).is_file())
        .collect();
    assert_eq!(owned_remaining.len(), MAX_RETAINED_BUNDLES);

    // Oldest bundles (offset 0 and 1) were pruned; newest remains.
    let oldest_0 = format!(
        "{BUNDLE_PREFIX}{}_toggle-tex",
        format_utc_timestamp(UNIX_EPOCH + Duration::from_secs(base_secs))
    );
    let oldest_1 = format!(
        "{BUNDLE_PREFIX}{}_toggle-tex",
        format_utc_timestamp(UNIX_EPOCH + Duration::from_secs(base_secs + 1))
    );
    assert!(!dir.path().join(&oldest_0).exists());
    assert!(!dir.path().join(&oldest_1).exists());
    assert!(newest.bundle_dir().is_dir());

    // All unrelated files, folders, and decoy folders remain completely untouched!
    assert_eq!(
        std::fs::read(&unrelated_file).unwrap(),
        b"important user file"
    );
    assert_eq!(
        std::fs::read(&unrelated_nested).unwrap(),
        b"important user docx"
    );
    assert!(decoy_owned_prefix.join("readme.txt").is_file());
}

#[test]
fn error_report_recorder_groups_by_action_session_legacy_window_and_scrubs_late_secrets() {
    // Default recorder in cfg!(test) is disabled without explicit root (never touches real user dir).
    let disabled = ErrorReportRecorder::new();
    assert_eq!(disabled.resolve_export_root(), None);
    assert_eq!(
        disabled.record_correlated(
            Some("action:ignored"),
            ReportContext {
                operation: "toggle-tex".into(),
                ..Default::default()
            },
            sample_entry("convert_snippet", "should not write"),
        ),
        None
    );

    assert_eq!(
        correlation_key_for(Some("act-1"), Some("sess-9")),
        Some("session:sess-9".to_owned())
    );
    assert_eq!(
        correlation_key_for(Some("act-1"), None),
        Some("action:act-1".to_owned())
    );
    assert_eq!(correlation_key_for(Some("  "), None), None);

    let dir = tempfile::tempdir().unwrap();
    let recorder = ErrorReportRecorder::with_export_root(dir.path());

    // 1. Two failures sharing action:act-1 append to the SAME bundle folder.
    let toggle_ctx = ReportContext {
        operation: "toggle_tex".into(),
        runner: Some("word".into()),
        target_mode: Some("omml".into()),
        font_pt: Some(12.0),
    };
    let dir_a = recorder
        .record_correlated(
            Some("action:act-1"),
            toggle_ctx.clone(),
            sample_entry("convert_snippets", "formula 1 failed"),
        )
        .unwrap();
    // Register a secret AFTER bundle creation; subsequent append must scrub it too.
    recorder.register_secret("late-bridge-secret-xyz");
    let dir_b = recorder
        .record_correlated(
            Some("action:act-1"),
            toggle_ctx.clone(),
            sample_entry("dom_insert", "formula 2 failed late-bridge-secret-xyz"),
        )
        .unwrap();
    assert_eq!(dir_a, dir_b);
    let md_a = std::fs::read_to_string(dir_a.join(format!(
        "{}.md",
        dir_a.file_name().unwrap().to_string_lossy()
    )))
    .unwrap();
    assert!(md_a.contains("**Total Errors:** 2"));
    assert!(md_a.contains("formula 1 failed"));
    assert!(md_a.contains("formula 2 failed <REDACTED>"));
    assert!(!md_a.contains("late-bridge-secret-xyz"));

    // 2. Session failures sharing session:sid-1 append to ONE insert bundle.
    let session_ctx = ReportContext {
        operation: "insert".into(),
        runner: Some("powerpoint".into()),
        target_mode: Some("mathtype".into()),
        font_pt: Some(14.0),
    };
    let sess_dir_1 = recorder
        .record_correlated(
            Some("session:sid-1"),
            session_ctx.clone(),
            sample_entry("session_update", "render failed"),
        )
        .unwrap();
    let sess_dir_2 = recorder
        .record_correlated(
            Some("session:sid-1"),
            session_ctx,
            sample_entry("dom_insert", "client insert failed"),
        )
        .unwrap();
    assert_eq!(sess_dir_1, sess_dir_2);
    assert_ne!(sess_dir_1, dir_a);

    // 3. Legacy fallback (no correlation key) coalesces rapid toggle-tex errors within 5s.
    let legacy_1 = recorder
        .record_correlated(
            None,
            toggle_ctx.clone(),
            sample_entry("convert_snippet", "legacy 1"),
        )
        .unwrap();
    let legacy_2 = recorder
        .record_correlated(
            None,
            toggle_ctx,
            sample_entry("convert_snippet", "legacy 2"),
        )
        .unwrap();
    assert_eq!(legacy_1, legacy_2);
    assert_eq!(bundle_dirs_in(dir.path()).len(), 3);
}

#[test]
fn batch_report_session_is_lazy_and_handles_unwritable_root_without_panic() {
    let dir = tempfile::tempdir().unwrap();
    let ctx = ReportContext {
        operation: "convert-omml".into(),
        runner: Some("cli".into()),
        target_mode: Some("omml".into()),
        font_pt: None,
    };

    // Zero errors -> no directory created on disk.
    let empty_session = BatchReportSession::new(Some(dir.path().to_path_buf()), ctx.clone());
    assert_eq!(empty_session.bundle_dir(), None);
    assert_eq!(empty_session.error_count(), 0);
    assert!(bundle_dirs_in(dir.path()).is_empty());

    // Multiple errors -> one consolidated bundle folder.
    let mut active = BatchReportSession::new(Some(dir.path().to_path_buf()), ctx.clone());
    let bdir1 = active
        .record(sample_entry("ole_decode", "err 1"))
        .unwrap()
        .to_path_buf();
    let bdir2 = active
        .record(sample_entry("ole_decode", "err 2"))
        .unwrap()
        .to_path_buf();
    assert_eq!(bdir1, bdir2);
    assert_eq!(active.error_count(), 2);
    assert_eq!(bundle_dirs_in(dir.path()).len(), 1);

    // Unwritable export root (regular file path instead of directory) fails gracefully with None.
    let blocking_file: PathBuf = dir.path().join("not-a-directory");
    std::fs::write(&blocking_file, b"blocker").unwrap();
    let mut blocked = BatchReportSession::new(Some(blocking_file), ctx);
    assert_eq!(blocked.record(sample_entry("ole_decode", "err")), None);
    assert_eq!(blocked.bundle_dir(), None);
}

#[test]
fn redaction_covers_json_headers_escaped_windows_paths_and_document_name() {
    let raw = r#"{"authorization": "Bearer secret_abc", "x-eqntide-token": "tok_999", "path": "C:\\Users\\alice\\docs\\exam.docx"}"#;
    let scrubbed = redact_pii(raw);
    assert!(!scrubbed.contains("secret_abc"), "{scrubbed}");
    assert!(!scrubbed.contains("tok_999"), "{scrubbed}");
    assert!(!scrubbed.contains("alice"), "{scrubbed}");
    assert!(scrubbed.contains("<REDACTED>"), "{scrubbed}");
    assert!(scrubbed.contains("<HOME>"), "{scrubbed}");

    let spaced_header = "Authorization : \"Bearer quoted_tok\"";
    let scrubbed_spaced = redact_pii(spaced_header);
    assert!(!scrubbed_spaced.contains("quoted_tok"), "{scrubbed_spaced}");

    let dir = tempfile::tempdir().unwrap();
    let mut bundle = ReportBundle::create_at(
        dir.path(),
        ReportContext {
            operation: "convert".into(),
            runner: None,
            target_mode: None,
            font_pt: None,
        },
        UNIX_EPOCH + Duration::from_secs(1_780_000_999),
        vec!["secret_doc_token".into()],
    )
    .unwrap();
    let mut entry = sample_entry("convert", "failed");
    entry.document_name = Some("report_secret_doc_token.docx".into());
    bundle.append_entry(entry).unwrap();

    let markdown = std::fs::read_to_string(bundle.markdown_path()).unwrap();
    assert!(!markdown.contains("secret_doc_token"), "{markdown}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(bundle.bundle_dir())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);
    }
}
