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


if __name__ == "__main__":
    unittest.main()
