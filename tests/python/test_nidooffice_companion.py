import io
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/nidooffice"))
import nidooffice_companion  # noqa: E402


def _write_fake_script(path: Path, body: str) -> str:
    """Write a cross-platform mock Python executable script (invoked via sys.executable)."""
    path.write_text(body, encoding="utf-8")
    if os.name != "nt":
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
    return str(path)


class NidoOfficeCompanionTests(unittest.TestCase):
    def test_mcp_install_prints_paired_servers_json(self):
        buf = io.StringIO()
        with mock.patch("sys.stdout", buf):
            code = nidooffice_companion.main(
                [
                    "--eqntide-cli",
                    "/usr/local/bin/eqntide-cli",
                    "--nidooffice",
                    "/usr/local/bin/nidooffice",
                    "mcp-install",
                ]
            )
        self.assertEqual(code, 0)
        cfg = json.loads(buf.getvalue())
        self.assertEqual(cfg["mcpServers"]["eqntide"]["command"], "/usr/local/bin/eqntide-cli")
        self.assertEqual(cfg["mcpServers"]["eqntide"]["args"], ["--mcp"])
        self.assertEqual(cfg["mcpServers"]["nidooffice"]["command"], "/usr/local/bin/nidooffice")
        self.assertEqual(cfg["mcpServers"]["nidooffice"]["args"], ["mcp"])

    def test_publish_md_orchestrates_create_convert_and_check(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            src_md = tmp_path / "paper.md"
            src_md.write_text("# Demo\n\n$E = mc^2$\n", encoding="utf-8")
            out_docx = tmp_path / "paper.docx"
            recorded = []

            def fake_run(cmd, *, stdin_text=None, check=True):
                recorded.append(cmd)
                if "create" in cmd:
                    staging = Path(cmd[cmd.index("--out") + 1])
                    staging.write_bytes(b"PK\x03\x04stub")
                    return mock.Mock(returncode=0, stdout='{"status":"ok"}', stderr="")
                if "--profile" in cmd:
                    dest = Path(cmd[cmd.index("-o") + 1])
                    dest.write_bytes(b"PK\x03\x04converted")
                    return mock.Mock(
                        returncode=0,
                        stdout=json.dumps({"status": "ok", "target": "nidooffice", "found": 1, "converted": 1}),
                        stderr="",
                    )
                if "check" in cmd:
                    return mock.Mock(
                        returncode=0,
                        stdout=json.dumps({"status": "ok", "errors": 0, "warnings": 0}),
                        stderr="",
                    )
                raise AssertionError(f"Unexpected cmd: {cmd}")

            buf = io.StringIO()
            with mock.patch.object(nidooffice_companion, "run_cmd", side_effect=fake_run), mock.patch(
                "sys.stdout", buf
            ):
                code = nidooffice_companion.main(
                    [
                        "--eqntide-cli",
                        "eqntide-cli",
                        "--nidooffice",
                        "nidooffice",
                        "publish-md",
                        str(src_md),
                        "-o",
                        str(out_docx),
                    ]
                )
            self.assertEqual(code, 0)
            self.assertTrue(out_docx.is_file())
            result = json.loads(buf.getvalue())
            self.assertEqual(result["status"], "ok")
            self.assertEqual(result["conversion"]["target"], "nidooffice")
            self.assertEqual(result["nidooffice_check"]["errors"], 0)
            self.assertEqual(len(recorded), 3)

    def test_qa_redline_runs_audit_compare_check_and_optional_comments(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            orig = tmp_path / "orig.docx"
            conv = tmp_path / "conv.docx"
            orig.write_bytes(b"PK\x03\x04orig")
            conv.write_bytes(b"PK\x03\x04conv")
            out_dir = tmp_path / "qa"
            applied_ops = []

            def fake_mcp(cli, tool_name, arguments):
                self.assertEqual(tool_name, "audit_docx_equations")
                return {
                    "nidooffice_ready": False,
                    "total_equations": 2,
                    "suggested_nidooffice_comment_ops": [
                        {
                            "op": "add_comment",
                            "blockIndex": 1,
                            "author": "EqnTide QA",
                            "comment": "Unwrap AlternateContent",
                        }
                    ],
                }

            def fake_run(cmd, *, stdin_text=None, check=True):
                if "compare" in cmd:
                    Path(cmd[cmd.index("--out") + 1]).write_bytes(b"PK\x03\x04redline")
                    return mock.Mock(returncode=0, stdout='{"status":"ok"}', stderr="")
                if "check" in cmd:
                    return mock.Mock(returncode=0, stdout='{"status":"ok","errors":0}', stderr="")
                if "apply" in cmd:
                    applied_ops.extend(json.loads(stdin_text))
                    return mock.Mock(returncode=0, stdout='{"status":"ok"}', stderr="")
                raise AssertionError(f"Unexpected cmd: {cmd}")

            buf = io.StringIO()
            with mock.patch.object(
                nidooffice_companion, "call_eqntide_mcp", side_effect=fake_mcp
            ), mock.patch.object(
                nidooffice_companion, "run_cmd", side_effect=fake_run
            ), mock.patch("sys.stdout", buf):
                code = nidooffice_companion.main(
                    [
                        "--eqntide-cli",
                        "eqntide-cli",
                        "--nidooffice",
                        "nidooffice",
                        "qa-redline",
                        str(orig),
                        str(conv),
                        "--out-dir",
                        str(out_dir),
                        "--annotate",
                        "--no-render",
                    ]
                )
            self.assertEqual(code, 0)
            payload = json.loads(buf.getvalue())
            self.assertEqual(payload["status"], "needs_attention")
            self.assertEqual(payload["annotated_comments"], 1)
            self.assertEqual(len(applied_ops), 1)
            self.assertEqual(applied_ops[0]["op"], "add_comment")
            self.assertTrue((out_dir / "qa_report.json").is_file())

    def test_slides_insert_validates_latex_and_applies_insert_equation_op(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            deck = tmp_path / "talk.pptx"
            deck.write_bytes(b"PK\x03\x04pptx")
            applied_ops = []

            def fake_mcp(cli, tool_name, arguments):
                self.assertEqual(tool_name, "convert_equation")
                return {"latex": r"\frac{a}{b}", "nidooffice_recommended": "omml"}

            def fake_run(cmd, *, stdin_text=None, check=True):
                if "apply" in cmd:
                    applied_ops.extend(json.loads(stdin_text))
                    return mock.Mock(returncode=0, stdout='{"status":"ok"}', stderr="")
                if "audit" in cmd:
                    return mock.Mock(returncode=0, stdout='{"findings":[]}', stderr="")
                raise AssertionError(f"Unexpected cmd: {cmd}")

            buf = io.StringIO()
            with mock.patch.object(
                nidooffice_companion, "call_eqntide_mcp", side_effect=fake_mcp
            ), mock.patch.object(
                nidooffice_companion, "run_cmd", side_effect=fake_run
            ), mock.patch("sys.stdout", buf):
                code = nidooffice_companion.main(
                    [
                        "--eqntide-cli",
                        "eqntide-cli",
                        "--nidooffice",
                        "nidooffice",
                        "slides-insert",
                        str(deck),
                        "--slide",
                        "1",
                        "--latex",
                        r"\frac{a}{b}",
                    ]
                )
            self.assertEqual(code, 0)
            self.assertEqual(len(applied_ops), 1)
            self.assertEqual(applied_ops[0]["op"], "insertEquation")
            self.assertEqual(applied_ops[0]["target"]["slide"], 1)
            self.assertEqual(applied_ops[0]["latex"], r"\frac{a}{b}")

    def test_sanitize_vision_table_html_strips_fences_and_scripts(self):
        raw = '```html\n<table><tr><th onclick="evil()">Metric</th><th>Formula</th></tr><tr><td>Energy</td><td>$E=mc^2$</td></tr></table><script>alert(1)</script>\n```'
        cleaned = nidooffice_companion.sanitize_vision_table_html(raw)
        self.assertTrue(cleaned.startswith("<table>"))
        self.assertNotIn("script", cleaned.lower())
        self.assertNotIn("onclick", cleaned.lower())
        self.assertIn("$E=mc^2$", cleaned)

    def test_import_tex_converts_sections_tables_and_math_into_nidooffice_docx(self):
        tex = r"""
\title{Sample Paper}
\author{EqnTide Team}
\begin{document}
\maketitle
\section{Introduction}
Energy is $E = mc^2$ and \textbf{important}.
\begin{tabular}{lc}
\toprule
Name & Value \\
\midrule
Morphism & $A \xrightarrow{f} B$ \\
\bottomrule
\end{tabular}
\begin{align*}
a &= b + c
\end{align*}
\end{document}
"""
        html_out = nidooffice_companion.tex_document_to_html(tex)
        self.assertIn("<h1>Sample Paper</h1>", html_out)
        self.assertIn("<h1>Introduction</h1>", html_out)
        self.assertIn("<b>important</b>", html_out)
        self.assertIn("<table>", html_out)
        self.assertIn(r"\xrightarrow{f}", html_out)
        self.assertIn(r"\begin{aligned}", html_out)

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            src_tex = tmp_path / "paper.tex"
            src_tex.write_text(tex, encoding="utf-8")
            out_docx = tmp_path / "paper.docx"

            def fake_run(cmd, *, stdin_text=None, check=True):
                if "create" in cmd:
                    Path(cmd[cmd.index("--out") + 1]).write_bytes(b"PK\x03\x04draft")
                    return mock.Mock(returncode=0, stdout='{"status":"ok"}', stderr="")
                if "--profile" in cmd:
                    Path(cmd[cmd.index("-o") + 1]).write_bytes(b"PK\x03\x04hybrid")
                    return mock.Mock(
                        returncode=0,
                        stdout=json.dumps({"status": "ok", "target": "nidooffice", "found": 3, "converted": 3}),
                        stderr="",
                    )
                if "check" in cmd:
                    return mock.Mock(returncode=0, stdout='{"status":"ok","errors":0}', stderr="")
                raise AssertionError(f"Unexpected cmd: {cmd}")

            buf = io.StringIO()
            with mock.patch.object(nidooffice_companion, "run_cmd", side_effect=fake_run), mock.patch(
                "sys.stdout", buf
            ):
                code = nidooffice_companion.main(
                    [
                        "--eqntide-cli",
                        "eqntide-cli",
                        "--nidooffice",
                        "nidooffice",
                        "import-tex",
                        str(src_tex),
                        "-o",
                        str(out_docx),
                    ]
                )
            self.assertEqual(code, 0)
            self.assertTrue(out_docx.is_file())
            payload = json.loads(buf.getvalue())
            self.assertEqual(payload["status"], "ok")

    def test_slides_diagram_computes_non_overlapping_layout_and_connectors(self):
        spec = {
            "title": "Math Pipeline",
            "direction": "right",
            "nodes": [
                {"id": "a", "label": "Source", "shape": "roundRect", "color": "blue"},
                {"id": "b", "label": "EqnTide", "shape": "roundRect", "color": "purple"},
                {"id": "c", "label": "NidoOffice", "shape": "roundRect", "color": "green"},
            ],
            "edges": [{"from": "a", "to": "b"}, {"from": "b", "to": "c"}],
        }
        ops, order, edges = nidooffice_companion.layout_diagram_ops(spec, 0)
        self.assertEqual(len(ops), 4)  # 1 title + 3 nodes
        self.assertEqual(order, ["__title__", "a", "b", "c"])
        # Verify strictly increasing X coordinates across the 3 layers (no overlap)
        xs = [op["offset"]["x"] for op in ops[1:]]
        self.assertTrue(xs[0] < xs[1] < xs[2], f"Expected strictly increasing x: {xs}")

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            deck = tmp_path / "deck.pptx"
            deck.write_bytes(b"PK\x03\x04pptx")
            spec_file = tmp_path / "diagram.json"
            spec_file.write_text(json.dumps(spec), encoding="utf-8")
            captured = []

            def fake_run(cmd, *, stdin_text=None, check=True):
                if "read" in cmd:
                    return mock.Mock(
                        returncode=0,
                        stdout=json.dumps(
                            {
                                "detail": {
                                    "pages": [
                                        {
                                            "index": 0,
                                            "elements": [
                                                {"id": "e_1"},
                                                {"id": "e_2"},
                                                {"id": "e_3"},
                                                {"id": "e_4"},
                                            ],
                                        }
                                    ]
                                }
                            }
                        ),
                        stderr="",
                    )
                if "apply" in cmd:
                    batch = json.loads(stdin_text)
                    captured.append(batch)
                    if batch[0]["op"] == "addElement":
                        return mock.Mock(
                            returncode=0,
                            stdout=json.dumps(
                                {
                                    "detail": {
                                        "records": [
                                            {"op": "addElement", "created": ["spnew_1"]},
                                            {"op": "addElement", "created": ["spnew_2"]},
                                            {"op": "addElement", "created": ["spnew_3"]},
                                            {"op": "addElement", "created": ["spnew_4"]},
                                        ]
                                    }
                                }
                            ),
                            stderr="",
                        )
                    return mock.Mock(returncode=0, stdout='{"status":"ok"}', stderr="")
                if "audit" in cmd:
                    return mock.Mock(returncode=0, stdout='{"findings":[]}', stderr="")
                raise AssertionError(f"Unexpected cmd: {cmd}")

            buf = io.StringIO()
            with mock.patch.object(nidooffice_companion, "run_cmd", side_effect=fake_run), mock.patch(
                "sys.stdout", buf
            ):
                code = nidooffice_companion.main(
                    [
                        "--nidooffice",
                        "nidooffice",
                        "slides-diagram",
                        str(deck),
                        "--spec",
                        str(spec_file),
                        "--slide",
                        "0",
                    ]
                )
            self.assertEqual(code, 0)
            self.assertEqual(len(captured), 2)
            self.assertEqual(captured[1][0]["op"], "addConnector")
            self.assertEqual(captured[1][0]["from"], "e_2")
            self.assertEqual(captured[1][0]["to"], "e_3")


if __name__ == "__main__":
    unittest.main()
