#!/usr/bin/env python3
"""EqnTide <-> NidoOffice companion workflow suite (v1.13.0+).

Connects `eqntide-cli` (Smart Hybrid DOCX conversion, delimited LaTeX parsing,
equation extraction/search, and built-in MCP server) with `nidooffice` CLI
(document authoring, redline comparison, validation, rendering, slide math,
and live selection roundtrip).

Subcommands:
  publish-md      Markdown/HTML with LaTeX -> NidoOffice DOCX -> Smart Hybrid math -> QA check
  qa-redline      Compare original & converted DOCX -> redline + audit + optional comments + page PNGs
  edit-selection  Read active NidoOffice selection -> edit via EqnTide bridge or convert LaTeX -> reopen block
  slides-insert   Validate/normalize LaTeX with EqnTide -> insert equation on PPTX slide -> audit layout
  mcp-install     Print or register the `eqntide-cli --mcp` config snippet for MCP hosts
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request


def find_eqntide_cli(explicit: str | None = None) -> str:
    """Resolve `eqntide-cli` binary path from explicit flag, sibling bundle, or PATH."""
    if explicit:
        return explicit
    script_dir = Path(__file__).resolve().parent
    candidates = [
        script_dir.parent.parent / "MacOS" / "eqntide-cli",  # inside EqnTide.app
        script_dir.parent / "eqntide-cli",
        script_dir.parent / "eqntide-cli.exe",
        Path("/Applications/EqnTide.app/Contents/MacOS/eqntide-cli"),
        Path.home() / ".local" / "bin" / "eqntide-cli",
        Path("/usr/local/bin/eqntide-cli"),
    ]
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    found = shutil.which("eqntide-cli")
    if found:
        return found
    raise FileNotFoundError(
        "Could not locate `eqntide-cli`. Pass --eqntide-cli or install EqnTide CLI in PATH."
    )


def find_nidooffice(explicit: str | None = None) -> str:
    """Resolve `nidooffice` CLI path from explicit flag, common user locations, or PATH."""
    if explicit:
        return explicit
    candidates = [
        Path.home() / ".local" / "bin" / "nidooffice",
        Path("/usr/local/bin/nidooffice"),
        Path("/opt/homebrew/bin/nidooffice"),
    ]
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    found = shutil.which("nidooffice")
    if found:
        return found
    raise FileNotFoundError(
        "Could not locate `nidooffice` CLI. Install it via NidoOffice -> Install CLI or pass --nidooffice."
    )


def run_cmd(
    cmd: list[str],
    *,
    stdin_text: str | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    """Execute a subprocess command capturing UTF-8 stdout/stderr."""
    proc = subprocess.run(
        cmd,
        input=stdin_text,
        text=True,
        capture_output=True,
        check=False,
    )
    if check and proc.returncode != 0:
        raise RuntimeError(
            f"Command failed ({proc.returncode}): {' '.join(cmd)}\n"
            f"stdout: {proc.stdout.strip()}\n"
            f"stderr: {proc.stderr.strip()}"
        )
    return proc


def parse_json_output(raw: str) -> dict | list:
    """Parse JSON stdout, tolerating leading non-JSON warning lines if present."""
    text = raw.strip()
    if not text:
        return {}
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        for idx, ch in enumerate(text):
            if ch in "{[":
                try:
                    return json.loads(text[idx:])
                except json.JSONDecodeError:
                    continue
        raise


def call_eqntide_mcp(eqntide_cli: str, tool_name: str, arguments: dict) -> dict:
    """Invoke a single tool on `eqntide-cli --mcp` via one-shot JSON-RPC 2.0 stdio."""
    requests = [
        {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {"protocolVersion": "2025-03-26"},
        },
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": tool_name, "arguments": arguments},
        },
    ]
    payload = "\n".join(json.dumps(req) for req in requests) + "\n"
    proc = run_cmd([eqntide_cli, "--mcp"], stdin_text=payload, check=True)
    replies = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    call_reply = next((r for r in replies if r.get("id") == 2), None)
    if call_reply is None:
        raise RuntimeError(f"EqnTide MCP did not return a response for {tool_name}")
    if "error" in call_reply:
        raise RuntimeError(f"EqnTide MCP error: {call_reply['error']}")
    result = call_reply.get("result", {})
    content = result.get("content", [])
    text = content[0].get("text", "") if content else ""
    if result.get("isError"):
        raise RuntimeError(f"EqnTide MCP tool '{tool_name}' failed: {text}")
    return json.loads(text) if text else {}


def cmd_publish_md(args: argparse.Namespace) -> int:
    """Markdown/HTML with LaTeX -> NidoOffice DOCX -> EqnTide Smart Hybrid -> QA check."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    source = Path(args.input).resolve()
    if not source.is_file():
        raise FileNotFoundError(f"Input file not found: {source}")
    output = (
        Path(args.output).resolve()
        if args.output
        else source.with_suffix(".docx")
    )
    output.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="eqntide-publish-") as tmp:
        staging = Path(tmp) / "draft.docx"
        run_cmd(
            [
                nidooffice,
                "create",
                "--type",
                "docx",
                "--from",
                str(source),
                "--out",
                str(staging),
                "--force",
            ]
        )

        conv_cmd = [
            eqntide_cli,
            str(staging),
            "-o",
            str(output),
            "--profile",
            "nidooffice",
            "--preview",
            args.preview,
            "--json",
        ]
        if args.font_size:
            conv_cmd.extend(["--font-size", args.font_size])
        if args.math_font:
            conv_cmd.extend(["--math-font", args.math_font])
        conv_proc = run_cmd(conv_cmd)
        conv_json = parse_json_output(conv_proc.stdout)

    check_proc = run_cmd([nidooffice, "docs", "check", str(output), "--json"])
    check_json = parse_json_output(check_proc.stdout)

    rendered_pages: list[str] = []
    if args.render_dir:
        render_dir = Path(args.render_dir).resolve()
        render_dir.mkdir(parents=True, exist_ok=True)
        run_cmd(
            [
                nidooffice,
                "render",
                str(output),
                "--out",
                str(render_dir),
                "--scale",
                str(args.scale),
            ]
        )
        rendered_pages = sorted(str(p) for p in render_dir.glob("*.png"))

    if args.open:
        run_cmd([nidooffice, "open", str(output)], check=False)

    report = {
        "status": "ok",
        "source": str(source),
        "output": str(output),
        "conversion": conv_json,
        "nidooffice_check": check_json,
        "rendered_pages": rendered_pages,
    }
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return 0


def cmd_qa_redline(args: argparse.Namespace) -> int:
    """Compare original and converted DOCX, audit equations, render PNGs, and optionally comment."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    original = Path(args.original).resolve()
    converted = Path(args.converted).resolve()
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    redline_path = out_dir / f"{converted.stem}_redline.docx"
    render_dir = out_dir / "pages"
    render_dir.mkdir(parents=True, exist_ok=True)

    # 1. Audit converted document with EqnTide MCP (catches hidden AlternateContent, decode errors, complex OMML)
    audit = call_eqntide_mcp(
        eqntide_cli,
        "audit_docx_equations",
        {"input_path": str(converted), "include_delimited_latex": True},
    )

    # 2. Generate tracked-changes redline via NidoOffice docs compare
    compare_proc = run_cmd(
        [
            nidooffice,
            "docs",
            "compare",
            str(original),
            str(converted),
            "--out",
            str(redline_path),
            "--author",
            "EqnTide QA",
            "--force",
            "--json",
        ]
    )
    compare_json = parse_json_output(compare_proc.stdout)

    # 3. Validate converted DOCX via NidoOffice docs check
    check_proc = run_cmd([nidooffice, "docs", "check", str(converted), "--json"])
    check_json = parse_json_output(check_proc.stdout)

    # 4. Optionally attach EqnTide QA review comments onto the redline document
    annotated_comments = 0
    comment_ops = audit.get("suggested_nidooffice_comment_ops", [])
    if args.annotate and comment_ops:
        run_cmd(
            [
                nidooffice,
                "docs",
                "apply",
                str(redline_path),
                "--ops",
                "-",
                "--force",
                "--json",
            ],
            stdin_text=json.dumps(comment_ops),
        )
        annotated_comments = len(comment_ops)

    # 5. Render page PNGs for visual inspection
    rendered_pages: list[str] = []
    if not args.no_render:
        run_cmd(
            [
                nidooffice,
                "render",
                str(converted),
                "--out",
                str(render_dir),
                "--scale",
                str(args.scale),
            ]
        )
        rendered_pages = sorted(str(p) for p in render_dir.glob("*.png"))

    report = {
        "status": "ok" if audit.get("nidooffice_ready", False) else "needs_attention",
        "original": str(original),
        "converted": str(converted),
        "redline": str(redline_path),
        "annotated_comments": annotated_comments,
        "audit": audit,
        "compare": compare_json,
        "nidooffice_check": check_json,
        "rendered_pages": rendered_pages,
    }
    report_path = out_dir / "qa_report.json"
    report_path.write_text(
        json.dumps(report, indent=2, ensure_ascii=False) + "\n", encoding="utf-8"
    )
    print(json.dumps(report, indent=2, ensure_ascii=False))
    return 0


def _read_bridge_token() -> str | None:
    """Locate the per-user EqnTide HTTP bridge token file."""
    candidates: list[Path] = []
    if sys.platform == "darwin":
        candidates.append(
            Path.home() / "Library" / "Application Support" / "EqnTide" / "bridge.token"
        )
    elif os.name == "nt":
        appdata = os.environ.get("APPDATA")
        if appdata:
            candidates.append(Path(appdata) / "EqnTide" / "bridge.token")
    else:
        xdg = os.environ.get("XDG_CONFIG_HOME")
        if xdg:
            candidates.append(Path(xdg) / "eqntide" / "bridge.token")
        candidates.append(Path.home() / ".config" / "eqntide" / "bridge.token")
    for path in candidates:
        if path.is_file():
            token = path.read_text(encoding="utf-8").strip()
            if token:
                return token
    return None


def _open_bridge_editor_session(initial_latex: str, bridge_url: str) -> str:
    """Open an interactive EqnTide Desktop editor session and wait for saved LaTeX."""
    token = _read_bridge_token()
    if not token:
        raise RuntimeError(
            "EqnTide bridge token not found. Start EqnTide Desktop first, or pass --latex directly."
        )
    headers = {
        "Content-Type": "application/json",
        "X-EqnTide-Token": token,
    }
    req = urllib.request.Request(
        f"{bridge_url.rstrip('/')}/session/open",
        data=json.dumps({"data": initial_latex, "from": "latex"}).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        opened = json.loads(resp.read().decode("utf-8"))
    sid = opened["session_id"]

    wait_req = urllib.request.Request(
        f"{bridge_url.rstrip('/')}/session/{sid}/wait?timeout=300",
        headers={"X-EqnTide-Token": token},
        method="GET",
    )
    with urllib.request.urlopen(wait_req, timeout=310) as resp:
        result = json.loads(resp.read().decode("utf-8"))
    if result.get("status") != "saved":
        raise RuntimeError(f"Editor session ended with status: {result.get('status')}")
    return result.get("latex") or result.get("data") or initial_latex


def cmd_edit_selection(args: argparse.Namespace) -> int:
    """Inspect active NidoOffice selection, edit or normalize its math, and jump back to the block."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    doc_path = Path(args.file).resolve()
    if not doc_path.is_file():
        raise FileNotFoundError(f"Document not found: {doc_path}")

    sel_proc = run_cmd([nidooffice, "selection", str(doc_path), "--json"], check=False)
    selection = parse_json_output(sel_proc.stdout) if sel_proc.returncode == 0 else {}
    block_index = (
        args.block
        if args.block is not None
        else selection.get("blockIndex", selection.get("block", 0))
    )

    # Extract existing equations in the document so we can locate the one in this block.
    extracted = call_eqntide_mcp(
        eqntide_cli,
        "extract_equations",
        {"input_path": str(doc_path), "include_delimited_latex": True},
    )
    block_equations = [
        eq
        for eq in extracted.get("equations", [])
        if eq.get("paragraph_index") == block_index
    ]

    initial_latex = args.latex
    if not initial_latex:
        if block_equations and block_equations[0].get("latex"):
            initial_latex = block_equations[0]["latex"]
        else:
            initial_latex = selection.get("text", "").strip()
        if args.interactive:
            initial_latex = _open_bridge_editor_session(initial_latex, args.bridge_url)

    converted_out = Path(args.output).resolve() if args.output else doc_path
    conv_res = call_eqntide_mcp(
        eqntide_cli,
        "convert_docx",
        {
            "input_path": str(doc_path),
            "output_path": str(converted_out),
            "target": "nidooffice",
            "parse_latex": True,
        },
    )

    if args.open:
        run_cmd(
            [nidooffice, "open", str(converted_out), "--block", str(block_index)],
            check=False,
        )

    print(
        json.dumps(
            {
                "status": "ok",
                "file": str(converted_out),
                "block_index": block_index,
                "selection": selection,
                "block_equations_found": len(block_equations),
                "equation_latex": initial_latex,
                "conversion": conv_res,
            },
            indent=2,
            ensure_ascii=False,
        )
    )
    return 0


def cmd_slides_insert(args: argparse.Namespace) -> int:
    """Validate/normalize LaTeX with EqnTide and insert into a NidoOffice PPTX slide, then audit."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    deck = Path(args.file).resolve()
    if not deck.is_file():
        raise FileNotFoundError(f"Presentation not found: {deck}")

    # Validate & normalize LaTeX with EqnTide MCP (fails fast on malformed syntax)
    checked = call_eqntide_mcp(
        eqntide_cli,
        "convert_equation",
        {"data": args.latex, "from": "latex", "to": "latex"},
    )
    normalized_latex = checked.get("latex") or args.latex

    op: dict = {
        "op": "insertEquation",
        "target": {"slide": args.slide},
        "latex": normalized_latex,
    }
    if args.el:
        op["target"]["el"] = args.el
        op["position"] = args.position
    else:
        op["box"] = {
            "x": args.x,
            "y": args.y,
            "cx": args.cx,
            "cy": args.cy,
        }

    apply_cmd = [nidooffice, "slides", "apply", str(deck), "--ops", "-", "--force", "--json"]
    if args.output:
        apply_cmd.extend(["--out", str(Path(args.output).resolve())])
    apply_proc = run_cmd(apply_cmd, stdin_text=json.dumps([op]))
    apply_json = parse_json_output(apply_proc.stdout)

    target_deck = Path(args.output).resolve() if args.output else deck
    audit_proc = run_cmd(
        [nidooffice, "slides", "audit", str(target_deck), "--slide", str(args.slide), "--json"],
        check=False,
    )
    audit_json = parse_json_output(audit_proc.stdout) if audit_proc.returncode == 0 else {}

    print(
        json.dumps(
            {
                "status": "ok",
                "file": str(target_deck),
                "slide": args.slide,
                "normalized_latex": normalized_latex,
                "nidooffice_recommended": checked.get("nidooffice_recommended"),
                "apply": apply_json,
                "slide_audit": audit_json,
            },
            indent=2,
            ensure_ascii=False,
        )
    )
    return 0


def cmd_mcp_install(args: argparse.Namespace) -> int:
    """Emit ready-to-paste MCP server config pairing `eqntide` with `nidooffice`."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    try:
        nidooffice = find_nidooffice(args.nidooffice)
    except FileNotFoundError:
        nidooffice = "nidooffice"

    config = {
        "mcpServers": {
            "eqntide": {
                "command": eqntide_cli,
                "args": ["--mcp"],
            },
            "nidooffice": {
                "command": nidooffice,
                "args": ["mcp"],
            },
        }
    }
    print(json.dumps(config, indent=2))
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="nidooffice_companion.py",
        description="EqnTide <-> NidoOffice companion workflows (publish-md, qa-redline, edit-selection, slides-insert, mcp-install).",
    )
    parser.add_argument(
        "--eqntide-cli",
        help="Explicit path to eqntide-cli binary (auto-detected by default)",
    )
    parser.add_argument(
        "--nidooffice",
        help="Explicit path to nidooffice CLI binary (auto-detected by default)",
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_pub = sub.add_parser(
        "publish-md",
        help="Convert Markdown/HTML with LaTeX into a NidoOffice Smart Hybrid DOCX",
    )
    p_pub.add_argument("input", help="Source .md or .html file")
    p_pub.add_argument("-o", "--output", help="Output .docx path (default: <input>.docx)")
    p_pub.add_argument("--preview", choices=("emf", "png"), default="emf")
    p_pub.add_argument("--font-size", help="Optional font size in pt or 'auto'")
    p_pub.add_argument("--math-font", help="Optional OMML math font name")
    p_pub.add_argument("--render-dir", help="Optional directory to render NidoOffice page PNGs")
    p_pub.add_argument("--scale", type=float, default=2.0, help="Render scale (default: 2.0)")
    p_pub.add_argument("--open", action="store_true", help="Open the output in NidoOffice")
    p_pub.set_defaults(func=cmd_publish_md)

    p_qa = sub.add_parser(
        "qa-redline",
        help="Compare original & converted DOCX, audit equations, render PNGs, and optionally add QA comments",
    )
    p_qa.add_argument("original", help="Original .docx path")
    p_qa.add_argument("converted", help="Converted .docx path")
    p_qa.add_argument("--out-dir", required=True, help="Directory for redline, QA JSON, and PNGs")
    p_qa.add_argument(
        "--annotate",
        action="store_true",
        help="Attach EqnTide QA comments onto the redline .docx via nidooffice docs apply",
    )
    p_qa.add_argument("--no-render", action="store_true", help="Skip page PNG rendering")
    p_qa.add_argument("--scale", type=float, default=2.0, help="Render scale (default: 2.0)")
    p_qa.set_defaults(func=cmd_qa_redline)

    p_sel = sub.add_parser(
        "edit-selection",
        help="Read active NidoOffice selection, optionally open live EqnTide editor, and normalize math",
    )
    p_sel.add_argument("file", help="Target .docx file open in NidoOffice")
    p_sel.add_argument("-o", "--output", help="Optional output .docx path (default: overwrite)")
    p_sel.add_argument("--block", type=int, help="Explicit 0-based block index override")
    p_sel.add_argument("--latex", help="Explicit LaTeX string override")
    p_sel.add_argument(
        "--interactive",
        action="store_true",
        help="Open live EqnTide Desktop editor session via local bridge (127.0.0.1:17890)",
    )
    p_sel.add_argument("--bridge-url", default="http://127.0.0.1:17890")
    p_sel.add_argument("--open", action="store_true", help="Jump back to the block in NidoOffice")
    p_sel.set_defaults(func=cmd_edit_selection)

    p_sl = sub.add_parser(
        "slides-insert",
        help="Validate LaTeX via EqnTide, insert equation onto a NidoOffice PPTX slide, and audit layout",
    )
    p_sl.add_argument("file", help="Target .pptx presentation")
    p_sl.add_argument("-o", "--output", help="Optional output .pptx path")
    p_sl.add_argument("--slide", type=int, default=0, help="0-based slide index (default: 0)")
    p_sl.add_argument("--el", help="Existing element id (e.g. e_12) to append equation to")
    p_sl.add_argument("--position", choices=("end", "start"), default="end")
    p_sl.add_argument("--x", default="1in", help="New text box X (default: 1in)")
    p_sl.add_argument("--y", default="3in", help="New text box Y (default: 3in)")
    p_sl.add_argument("--cx", default="8in", help="New text box width (default: 8in)")
    p_sl.add_argument("--cy", default="1.2in", help="New text box height (default: 1.2in)")
    p_sl.add_argument("--latex", required=True, help="LaTeX formula to validate and insert")
    p_sl.set_defaults(func=cmd_slides_insert)

    p_mcp = sub.add_parser(
        "mcp-install",
        help="Print ready-to-use MCP JSON config pairing `eqntide` and `nidooffice` servers",
    )
    p_mcp.set_defaults(func=cmd_mcp_install)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except Exception as exc:  # noqa: BLE001
        print(f"Error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
