mod performance;

use super::*;
use std::io::Write as IoWrite;

#[test]
fn help_and_version_succeed_on_stdout_without_an_input() {
    for flag in ["--help", "--version"] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_with_io(["eqntide-cli", flag], &mut stdout, &mut stderr);
        assert_eq!(code, 0);
        assert!(stderr.is_empty());
        let output = String::from_utf8(stdout).unwrap();
        if flag == "--help" {
            assert!(output.contains("Usage:"));
            assert!(output.contains("--server"));
        } else {
            assert_eq!(output, format!("eqntide-cli {}\n", eqntide::VERSION));
        }
    }
}

#[test]
fn missing_input_is_a_usage_error_on_stderr() {
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    assert_eq!(run_with_io(["eqntide-cli"], &mut stdout, &mut stderr), 2);
    assert!(stdout.is_empty());
    assert!(String::from_utf8(stderr).unwrap().contains("Usage:"));
}

#[test]
fn nonexistent_input_is_an_execution_error_on_stderr() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("missing.docx");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let arguments = [std::ffi::OsStr::new("eqntide-cli"), input.as_os_str()];
    assert_eq!(run_with_io(arguments, &mut stdout, &mut stderr), 1);
    assert!(stdout.is_empty());
    assert!(String::from_utf8(stderr)
        .unwrap()
        .contains("path not found"));
}

fn make_minimal_docx(omml_body: &str) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut buf);
        let opts = zip::write::SimpleFileOptions::default();

        zip.start_file("[Content_Types].xml", opts).unwrap();
        zip.write_all(
                br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>"#,
            )
            .unwrap();

        zip.start_file("word/document.xml", opts).unwrap();
        let doc_xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>{omml_body}</w:p>
  </w:body>
</w:document>"#
        );
        zip.write_all(doc_xml.as_bytes()).unwrap();
        zip.finish().unwrap();
    }
    buf.into_inner()
}

#[test]
fn test_cli_directory_batch_preserves_hierarchy_both_directions() {
    let temp = tempfile::tempdir().unwrap();
    let temp_root = temp.path();

    let input_dir = temp_root.join("input_docs");
    let sub_a = input_dir.join("chapter1");
    let sub_b = input_dir.join("chapter2").join("section_a");
    std::fs::create_dir_all(&sub_a).unwrap();
    std::fs::create_dir_all(&sub_b).unwrap();

    let docx_bytes = make_minimal_docx(
        r#"<m:oMath><m:r><m:t>x</m:t></m:r><m:r><m:t>+</m:t></m:r><m:r><m:t>y</m:t></m:r></m:oMath>"#,
    );

    let file_root = input_dir.join("intro.docx");
    let file_sub_a = sub_a.join("lesson1.docx");
    let file_sub_b = sub_b.join("exercises.docx");
    let lock_file = sub_a.join("~$lesson1.docx");

    std::fs::write(&file_root, &docx_bytes).unwrap();
    std::fs::write(&file_sub_a, &docx_bytes).unwrap();
    std::fs::write(&file_sub_b, &docx_bytes).unwrap();
    std::fs::write(&lock_file, b"corrupted lock file").unwrap();

    // 1. Forward batch conversion: input_dir -> mathtype_dir
    let mathtype_dir = temp_root.join("output_mathtype");
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            input_dir.to_str().unwrap(),
            "-o",
            mathtype_dir.to_str().unwrap(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

    // Verify relative hierarchy is preserved and lock file is ignored
    assert!(mathtype_dir.join("intro.docx").is_file());
    assert!(mathtype_dir.join("chapter1").join("lesson1.docx").is_file());
    assert!(mathtype_dir
        .join("chapter2")
        .join("section_a")
        .join("exercises.docx")
        .is_file());
    assert!(!mathtype_dir
        .join("chapter1")
        .join("~$lesson1.docx")
        .exists());

    // 2. Reverse batch conversion (--to-omml) with default output directory (<dir>_omml)
    out.clear();
    err.clear();
    let code_rev = run_with_io(
        ["eqntide-cli", mathtype_dir.to_str().unwrap(), "--to-omml"],
        &mut out,
        &mut err,
    );
    assert_eq!(code_rev, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let default_omml_dir = temp_root.join("output_mathtype_omml");
    assert!(default_omml_dir.join("intro.docx").is_file());
    assert!(default_omml_dir
        .join("chapter1")
        .join("lesson1.docx")
        .is_file());
    assert!(default_omml_dir
        .join("chapter2")
        .join("section_a")
        .join("exercises.docx")
        .is_file());
}

#[test]
fn test_cli_mathtype_converts_standalone_metafile() {
    let temp = tempfile::tempdir().unwrap();
    let temp_dir = temp.path();
    let src_file = temp_dir.join("input.docx");
    let dst_file = temp_dir.join("converted.docx");

    let node = eqntide::mathml::MathNode::with_children(
        "math",
        vec![eqntide::mathml::MathNode::leaf("mi", "a")],
    );
    let preview = eqntide::render::emf::render_emf(&node, 12.0).unwrap();

    let doc_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:v="urn:schemas-microsoft-com:vml">
  <w:body>
    <w:p>
      <w:r>
        <w:pict>
          <v:shape id="_x0000_i1025" style="width:10pt;height:10pt">
            <v:imagedata r:id="rId1"/>
          </v:shape>
        </w:pict>
      </w:r>
    </w:p>
  </w:body>
</w:document>"#;

    let rels_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/image1.emf"/>
</Relationships>"#;

    let ct_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Default Extension="emf" ContentType="image/x-emf"/>
</Types>"#;

    let mut zip_writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    zip_writer.start_file("[Content_Types].xml", opts).unwrap();
    std::io::Write::write_all(&mut zip_writer, ct_xml.as_bytes()).unwrap();
    zip_writer.start_file("word/document.xml", opts).unwrap();
    std::io::Write::write_all(&mut zip_writer, doc_xml.as_bytes()).unwrap();
    zip_writer
        .start_file("word/_rels/document.xml.rels", opts)
        .unwrap();
    std::io::Write::write_all(&mut zip_writer, rels_xml.as_bytes()).unwrap();
    zip_writer
        .start_file("word/media/image1.emf", opts)
        .unwrap();
    std::io::Write::write_all(&mut zip_writer, &preview.emf).unwrap();
    let bytes = zip_writer.finish().unwrap().into_inner();
    std::fs::write(&src_file, bytes).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            src_file.to_str().unwrap(),
            "-o",
            dst_file.to_str().unwrap(),
            "--to",
            "mathtype",
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(dst_file.exists());
}

#[test]
fn test_cli_skips_unsupported_equations_without_failing() {
    let temp = tempfile::tempdir().unwrap();
    let temp_dir = temp.path();

    // 1. OMML -> MathType skipping strikeV
    let src_omml = temp_dir.join("omml_in.docx");
    let dst_mt = temp_dir.join("mt_out.docx");
    let docx_bytes = make_minimal_docx(
        r#"<m:oMath><m:r><m:t>x</m:t></m:r><m:r><m:t>+</m:t></m:r><m:r><m:t>1</m:t></m:r></m:oMath><m:oMath><m:borderBox><m:borderBoxPr><m:hideTop m:val="1"/><m:hideBot m:val="1"/><m:hideLeft m:val="1"/><m:hideRight m:val="1"/><m:strikeV m:val="1"/></m:borderBoxPr><m:e><m:r><m:t>y</m:t></m:r></m:e></m:borderBox></m:oMath>"#,
    );
    std::fs::write(&src_omml, docx_bytes).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            src_omml.to_str().unwrap(),
            "-o",
            dst_mt.to_str().unwrap(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8_lossy(&out).contains("Converted 1/2 equation(s)"));
    assert!(String::from_utf8_lossy(&err).contains("1 skipped"));

    // 2. MathType -> OMML skipping longdiv
    let longdiv = eqntide::latex::parse_latex_to_mathml(r"\enclose{longdiv}{144}").unwrap();
    let eq_bytes = eqntide::mtef::encode::mathml_to_mtef_bytes(&longdiv).unwrap();
    let mtef = eqntide::mtef::build_mtef(&eq_bytes);
    let preview = eqntide::render::emf::render_emf_with_mtef(&longdiv, 12.0, Some(&mtef)).unwrap();
    let src_mt = temp_dir.join("mt_in.docx");
    let dst_omml = temp_dir.join("omml_out.docx");
    {
        let mut zip_writer = zip::ZipWriter::new(std::fs::File::create(&src_mt).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        zip_writer.start_file("[Content_Types].xml", opts).unwrap();
        IoWrite::write_all(&mut zip_writer, br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
  <Default Extension="emf" ContentType="image/x-emf"/>
</Types>"#).unwrap();
        zip_writer.start_file("word/document.xml", opts).unwrap();
        IoWrite::write_all(&mut zip_writer, br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
            xmlns:v="urn:schemas-microsoft-com:vml">
  <w:body><w:p><w:r><w:pict><v:shape id="_x0000_i1025" style="width:10pt;height:10pt"><v:imagedata r:id="rId1"/></v:shape></w:pict></w:r></w:p></w:body>
</w:document>"#).unwrap();
        zip_writer
            .start_file("word/_rels/document.xml.rels", opts)
            .unwrap();
        IoWrite::write_all(&mut zip_writer, br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/equation1.emf"/>
</Relationships>"#).unwrap();
        zip_writer
            .start_file("word/media/equation1.emf", opts)
            .unwrap();
        IoWrite::write_all(&mut zip_writer, &preview.emf).unwrap();
        zip_writer.finish().unwrap();
    }
    out.clear();
    err.clear();
    let code_rev = run_with_io(
        [
            "eqntide-cli",
            src_mt.to_str().unwrap(),
            "-o",
            dst_omml.to_str().unwrap(),
            "--to-omml",
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code_rev, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(String::from_utf8_lossy(&out).contains("Converted 0/1 equation(s)"));
    assert!(String::from_utf8_lossy(&err).contains("1 skipped"));
}

#[test]
fn test_cli_directory_batch_honors_jobs_flag() {
    let temp = tempfile::tempdir().unwrap();
    let temp_root = temp.path();
    let input_dir = temp_root.join("in");
    std::fs::create_dir_all(&input_dir).unwrap();

    let docx_bytes = make_minimal_docx(
        r#"<m:oMath><m:r><m:t>a</m:t></m:r><m:r><m:t>+</m:t></m:r><m:r><m:t>b</m:t></m:r></m:oMath>"#,
    );
    for i in 0..4 {
        std::fs::write(input_dir.join(format!("doc_{i}.docx")), &docx_bytes).unwrap();
    }

    for (jobs, label) in [("1", "out_j1"), ("2", "out_j2")] {
        let out_dir = temp_root.join(label);
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run_with_io(
            [
                "eqntide-cli",
                input_dir.to_str().unwrap(),
                "-o",
                out_dir.to_str().unwrap(),
                "--jobs",
                jobs,
            ],
            &mut out,
            &mut err,
        );
        assert_eq!(
            code,
            0,
            "jobs={jobs} stderr: {}",
            String::from_utf8_lossy(&err)
        );
        let stdout = String::from_utf8_lossy(&out);
        assert!(
            stdout.contains("Batch complete: 4/4 file(s) succeeded, 4/4 equation(s) converted"),
            "stdout: {stdout}"
        );
        for i in 0..4 {
            assert!(out_dir.join(format!("doc_{i}.docx")).is_file());
        }
    }
}

fn make_corrupt_ole_docx(bad_ole_bytes: &[u8]) -> Vec<u8> {
    use std::io::{Cursor, Read as _, Write as _};
    let src = make_minimal_docx("<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>");
    let (mt_docx, _) =
        eqntide::docx::convert_bytes_with(&src, &eqntide::docx::Options::default()).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(mt_docx)).unwrap();
    let mut out_buf = Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut out_buf);
        let opts = zip::write::SimpleFileOptions::default();
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).unwrap();
            let name = file.name().unwrap().into_owned();
            writer.start_file(&name, opts).unwrap();
            if name == "word/embeddings/oleObject1.bin" {
                writer.write_all(bad_ole_bytes).unwrap();
            } else if name == "word/media/equation1.emf" {
                writer.write_all(b"NO-MTEF-EMF").unwrap();
            } else {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes).unwrap();
                writer.write_all(&bytes).unwrap();
            }
        }
        writer.finish().unwrap();
    }
    out_buf.into_inner()
}

fn list_bundle_dirs(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<std::path::PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(eqntide::diagnostics::BUNDLE_PREFIX))
        })
        .collect();
    dirs.sort();
    dirs
}

#[test]
fn test_cli_error_report_single_file_and_clean_run_no_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let reports_dir = temp.path().join("reports");

    // 1. Successful conversion writes zero error report bundles.
    let ok_in = temp.path().join("clean.docx");
    let ok_out = temp.path().join("clean_out.docx");
    std::fs::write(
        &ok_in,
        make_minimal_docx("<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>"),
    )
    .unwrap();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let ok_code = run_with_io(
        [
            "eqntide-cli",
            ok_in.to_str().unwrap(),
            "-o",
            ok_out.to_str().unwrap(),
            "--error-report-dir",
            reports_dir.to_str().unwrap(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(ok_code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(!String::from_utf8_lossy(&err).contains("Error report saved:"));
    assert!(list_bundle_dirs(&reports_dir).is_empty());

    // 2. Failing conversion exports one convert-mathtype bundle and prints its path to stderr.
    let bad_in = temp.path().join("failing_exam.docx");
    let bad_out = temp.path().join("failing_exam_out.docx");
    let wide_omml = format!(
        "<m:oMath><m:r><m:t>{}</m:t></m:r></m:oMath>",
        "W".repeat(300)
    );
    std::fs::write(&bad_in, make_minimal_docx(&wide_omml)).unwrap();
    out.clear();
    err.clear();
    let fail_code = run_with_io(
        [
            "eqntide-cli",
            bad_in.to_str().unwrap(),
            "-o",
            bad_out.to_str().unwrap(),
            "--preview",
            "png",
            "--error-report-dir",
            reports_dir.to_str().unwrap(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(fail_code, 1);
    let stderr = String::from_utf8_lossy(&err);
    assert!(
        stderr.contains("Error report saved:"),
        "expected report notice in stderr: {stderr}"
    );

    let bundles = list_bundle_dirs(&reports_dir);
    assert_eq!(bundles.len(), 1);
    let bundle_name = bundles[0].file_name().unwrap().to_string_lossy();
    assert!(bundle_name.ends_with("_convert-mathtype"), "{bundle_name}");
    assert!(!bundles[0].join("payloads").exists());

    let markdown = std::fs::read_to_string(bundles[0].join(format!("{bundle_name}.md"))).unwrap();
    assert!(markdown.contains("`failing_exam.docx`"));
    assert!(!markdown.contains(&temp.path().to_string_lossy().to_string()));
}

#[test]
fn test_cli_error_report_directory_batch_groups_one_bundle_and_deduplicates_ole_payloads() {
    let temp = tempfile::tempdir().unwrap();
    let input_dir = temp.path().join("batch_in");
    let output_dir = temp.path().join("batch_out");
    let reports_dir = temp.path().join("reports");
    std::fs::create_dir_all(&input_dir).unwrap();

    std::fs::write(
        input_dir.join("doc_a.docx"),
        make_corrupt_ole_docx(b"CORRUPT-OLE-A"),
    )
    .unwrap();
    std::fs::write(
        input_dir.join("doc_b.docx"),
        make_corrupt_ole_docx(b"CORRUPT-OLE-B"),
    )
    .unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            input_dir.to_str().unwrap(),
            "-o",
            output_dir.to_str().unwrap(),
            "--to-omml",
            "--error-report-dir",
            reports_dir.to_str().unwrap(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 1);
    let stderr = String::from_utf8_lossy(&err);
    assert!(stderr.contains("Error report saved:"), "stderr: {stderr}");

    let bundles = list_bundle_dirs(&reports_dir);
    assert_eq!(
        bundles.len(),
        1,
        "batch run must produce exactly one bundle"
    );
    let bundle_name = bundles[0].file_name().unwrap().to_string_lossy();
    assert!(bundle_name.ends_with("_convert-omml"), "{bundle_name}");

    let payloads = bundles[0].join("payloads");
    assert!(payloads.join("oleObject1.bin").is_file());
    assert!(payloads.join("oleObject1_2.bin").is_file());
    let saved_contents = [
        std::fs::read(payloads.join("oleObject1.bin")).unwrap(),
        std::fs::read(payloads.join("oleObject1_2.bin")).unwrap(),
    ];
    assert!(saved_contents.contains(&b"CORRUPT-OLE-A".to_vec()));
    assert!(saved_contents.contains(&b"CORRUPT-OLE-B".to_vec()));

    let markdown = std::fs::read_to_string(bundles[0].join(format!("{bundle_name}.md"))).unwrap();
    assert!(markdown.contains("`doc_a.docx`"));
    assert!(markdown.contains("`doc_b.docx`"));
    assert!(markdown.contains("payloads/oleObject1.bin"));
    assert!(markdown.contains("payloads/oleObject1_2.bin"));
    assert!(!markdown.contains(&input_dir.to_string_lossy().to_string()));
}

#[test]
fn test_cli_omml_document_error_exports_report_bundle() {
    let temp = tempfile::tempdir().unwrap();
    let reports_dir = temp.path().join("reports");
    let bad_in = temp.path().join("corrupt.docx");
    let bad_out = temp.path().join("converted.docx");
    std::fs::write(&bad_in, b"not a valid zip archive").unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            bad_in.to_str().unwrap(),
            "-o",
            bad_out.to_str().unwrap(),
            "--to",
            "omml",
            "--error-report-dir",
            reports_dir.to_str().unwrap(),
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 1);
    assert!(String::from_utf8_lossy(&err).contains("Error report saved:"));
    assert_eq!(list_bundle_dirs(&reports_dir).len(), 1);
}

#[test]
fn smart_target_flags_defaults_shorthands_and_removed_flags() {
    for (flags, expected) in [
        (vec![], TargetArg::Mathtype),
        (vec!["--to", "mathtype"], TargetArg::Mathtype),
        (vec!["--to", "omml"], TargetArg::Omml),
        (vec!["-r"], TargetArg::Omml),
        (vec!["--to-omml"], TargetArg::Omml),
    ] {
        let mut command = vec!["eqntide-cli", "input.docx"];
        command.extend(flags);
        assert_eq!(Args::try_parse_from(command).unwrap().target(), expected);
    }
    for flags in [
        vec!["--upgrade"],
        vec!["-u"],
        vec!["--upgrade-target", "omml"],
        vec!["--to", "omml", "-r"],
        vec!["--to", "mathtype", "--to-omml"],
        vec!["--to", "legacy"],
    ] {
        let mut command = vec!["eqntide-cli", "input.docx"];
        command.extend(flags);
        assert_eq!(run_with_io(command, &mut Vec::new(), &mut Vec::new()), 2);
    }
}

#[test]
fn cli_mixed_three_format_targets_use_canonical_output_suffixes() {
    for (flags, target, expected) in [
        (vec![], "mathtype", 3),
        (vec!["--to", "mathtype"], "mathtype", 3),
        (vec!["--to", "omml"], "omml", 2),
        (vec!["-r"], "omml", 2),
        (vec!["--to-omml"], "omml", 2),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("mixed.docx");
        std::fs::write(&input, eqntide::docx::test_support::mixed_document()).unwrap();
        let mut command = vec!["eqntide-cli", input.to_str().unwrap()];
        command.extend(flags);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        assert_eq!(
            run_with_io(command, &mut stdout, &mut stderr),
            0,
            "{}",
            String::from_utf8_lossy(&stderr)
        );
        assert!(
            String::from_utf8_lossy(&stdout).contains(&format!("Converted {expected}/{expected}"))
        );
        assert!(temp.path().join(format!("mixed_{target}.docx")).is_file());
    }
    for (target, suffix) in [(TargetArg::Omml, "omml"), (TargetArg::Mathtype, "mathtype")] {
        assert_eq!(
            default_dir_output(std::path::Path::new("docs"), target),
            PathBuf::from(format!("docs_{suffix}"))
        );
    }
}

#[test]
fn mathtype_cli_reports_legacy_binary_and_omml_xml_failures_in_one_bundle() {
    use eqntide::docx::test_support::{source_package, LEGACY, NATIVE};
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("mixed.docx");
    let reports = temp.path().join("reports");
    let oversized = format!(
        "<m:oMath><m:r><m:t>{}</m:t></m:r></m:oMath>",
        "W".repeat(300)
    );
    // A missing relationship isolates the legacy failure while retaining its source XML.
    let legacy = LEGACY.replace("legacy", "missing");
    std::fs::write(
        &input,
        source_package(&format!("{legacy}{NATIVE}{oversized}")),
    )
    .unwrap();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            input.to_str().unwrap(),
            "--to",
            "mathtype",
            "--preview",
            "png",
            "--error-report-dir",
            reports.to_str().unwrap(),
        ],
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, 1);
    assert!(String::from_utf8_lossy(&stdout).contains("Converted 1/3"));
    let bundles = list_bundle_dirs(&reports);
    assert_eq!(bundles.len(), 1);
    let name = bundles[0].file_name().unwrap().to_string_lossy();
    assert!(name.ends_with("_convert-mathtype"));
    let report = std::fs::read_to_string(bundles[0].join(format!("{name}.md"))).unwrap();
    assert!(report.contains("ole_decode"));
    assert!(report.contains("render_preview"));
    assert!(report.contains("WWWW"));
    assert!(report.contains("Equation.3"));

    // A corrupt legacy OLE also exports its exact binary source.
    let input = temp.path().join("legacy.docx");
    std::fs::write(
        &input,
        eqntide::docx::test_support::corrupt_legacy_document(),
    )
    .unwrap();
    let reports = temp.path().join("binary-reports");
    let code = run_with_io(
        [
            "eqntide-cli",
            input.to_str().unwrap(),
            "--to",
            "mathtype",
            "--error-report-dir",
            reports.to_str().unwrap(),
        ],
        &mut Vec::new(),
        &mut Vec::new(),
    );
    assert_eq!(code, 1);
    let bundles = list_bundle_dirs(&reports);
    assert_eq!(bundles.len(), 1);
    assert_eq!(
        std::fs::read(bundles[0].join("payloads/oleObject3.bin")).unwrap(),
        b"CORRUPT-LEGACY"
    );
}

#[test]
fn font_size_accepts_auto_and_bounded_fixed_values() {
    for arguments in [
        vec!["eqntide", "input.docx"],
        vec!["eqntide", "input.docx", "--font-size", "auto"],
        vec!["eqntide", "input.docx", "--font-size", "AUTO"],
    ] {
        assert_eq!(Args::try_parse_from(arguments).unwrap().font_size.0, None);
    }
    assert_eq!(
        Args::try_parse_from(["eqntide", "input.docx", "--font-size", "14"])
            .unwrap()
            .font_size
            .0,
        Some(14.0)
    );
    for invalid in ["999", "abc", "NaN"] {
        assert!(Args::try_parse_from(["eqntide", "input.docx", "--font-size", invalid]).is_err());
    }
}

#[test]
fn omml_cli_auto_matches_adjacent_text_and_fixed_size_overrides_context() {
    use eqntide::docx::test_support::{source_package, MODERN};
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("sizing.docx");
    let body = format!(
        r#"<w:pPr><w:rPr><w:sz w:val="28"/></w:rPr></w:pPr><w:r><w:rPr><w:sz w:val="24"/></w:rPr><w:t>visible</w:t></w:r>{MODERN}"#
    );
    std::fs::write(&input, source_package(&body)).unwrap();
    for (flags, expected) in [(vec![], "24"), (vec!["--font-size", "11"], "22")] {
        let output = directory.path().join(format!("sizing_{expected}.docx"));
        let mut arguments = vec![
            "eqntide-cli",
            input.to_str().unwrap(),
            "--to",
            "omml",
            "-o",
            output.to_str().unwrap(),
        ];
        arguments.extend(flags);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        assert_eq!(
            run_with_io(arguments, &mut stdout, &mut stderr),
            0,
            "{}",
            String::from_utf8_lossy(&stderr)
        );
        let bytes = std::fs::read(output).unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut document = String::new();
        std::io::Read::read_to_string(
            &mut archive.by_name("word/document.xml").unwrap(),
            &mut document,
        )
        .unwrap();
        let root = eqntide::xml::parse(document.as_bytes()).unwrap();
        let equation = root
            .iter()
            .into_iter()
            .find(|element| element.is(eqntide::omml::decode::NS_M, "oMath"))
            .unwrap();
        let namespace = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
        for local in ["sz", "szCs"] {
            assert_eq!(
                equation
                    .iter()
                    .into_iter()
                    .find(|element| element.is(namespace, local))
                    .unwrap()
                    .attr(Some(namespace), "val"),
                Some(expected)
            );
        }
    }
}

#[test]
fn server_mode_rejects_non_loopback_hosts_and_accepts_loopback_formats() {
    for bad_host in ["0.0.0.0", "192.168.1.10", "::"] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let code = run_with_io(
            ["eqntide-cli", "--server", "--host", bad_host, "--port", "0"],
            &mut stdout,
            &mut stderr,
        );
        assert_eq!(code, 1, "expected failure for host={bad_host}");
        let err_text = String::from_utf8(stderr).unwrap();
        assert!(
            err_text.contains("loopback"),
            "expected loopback error for host={bad_host}, got: {err_text}"
        );
        assert!(
            stdout.is_empty(),
            "should fail before printing startup banner"
        );
    }

    for good_host in ["127.0.0.1", "::1", "[::1]", "localhost"] {
        let formatted = format_bind_addr(good_host, 0);
        assert!(
            validate_loopback_host(&formatted).is_ok(),
            "expected loopback host {good_host} -> {formatted} to be accepted"
        );
    }
}

#[test]
fn nidooffice_profile_parse_latex_extract_and_search_cli() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("paper.docx");
    let output = temp.path().join("paper_nido.docx");
    std::fs::write(
        &input,
        eqntide::docx::test_support::source_package(
            r#"<w:r><w:t>Simple $x^2 + y^2 = z^2$ and map $A \xrightarrow{f} B$.</w:t></w:r>"#,
        ),
    )
    .unwrap();

    // 1. Convert with --profile nidooffice --json (auto-parses delimited LaTeX and promotes complex)
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_with_io(
        [
            "eqntide-cli",
            input.to_str().unwrap(),
            "-o",
            output.to_str().unwrap(),
            "--profile",
            "nidooffice",
            "--json",
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let conv_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(conv_json["target"], "nidooffice");
    assert_eq!(conv_json["nidooffice"]["parsed_latex"], 2);
    assert_eq!(conv_json["nidooffice"]["kept_omml"], 1);
    assert_eq!(conv_json["nidooffice"]["converted_mathtype"], 1);
    assert!(output.is_file());

    // 2. --extract --json returns both equations (1 OMML + 1 MathType)
    out.clear();
    err.clear();
    let code = run_with_io(
        [
            "eqntide-cli",
            output.to_str().unwrap(),
            "--extract",
            "--json",
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let extract_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(extract_json["total_equations"], 2);

    // 3. --search finds x^2 inside the directory
    out.clear();
    err.clear();
    let code = run_with_io(
        [
            "eqntide-cli",
            temp.path().to_str().unwrap(),
            "--search",
            "x^2",
            "--json",
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let search_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(search_json["total_equations"].as_u64().unwrap() >= 1);

    // 4. --profile nidooffice rejects --omml-fallback (which renders blank in NidoOffice)
    out.clear();
    err.clear();
    let code = run_with_io(
        [
            "eqntide-cli",
            input.to_str().unwrap(),
            "--profile",
            "nidooffice",
            "--omml-fallback",
        ],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 2);
    assert!(String::from_utf8_lossy(&err).contains("incompatible"));

    // 5. --alt-text emits natural spoken accessibility text and verified JSON
    out.clear();
    err.clear();
    let code = run_with_io(
        ["eqntide-cli", "--alt-text", r"A^T x", "--json"],
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    let alt_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert!(alt_json["alt_text"]
        .as_str()
        .unwrap()
        .contains("A transpose"));
    assert_eq!(alt_json["omml_supported"], true);
}
