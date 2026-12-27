#!/usr/bin/env python3
"""EqnTide <-> NidoOffice companion workflow suite (v1.13.0+).

Connects `eqntide-cli` (Smart Hybrid DOCX conversion, delimited LaTeX parsing,
equation extraction/search, and built-in MCP server) with `nidooffice` CLI
(document authoring, redline comparison, validation, rendering, slide math,
and live selection roundtrip).

Subcommands:
  publish-md      Markdown/HTML with LaTeX -> NidoOffice DOCX -> Smart Hybrid math -> QA check
  import-tex      LaTeX (.tex) article -> restricted HTML -> NidoOffice DOCX -> Smart Hybrid math
  image-to-table  Screenshot/table image -> Vision HTML <table> -> NidoOffice DOCX -> Smart Hybrid math
  image-to-docx   Screenshot/formula image -> EqnTide verified OCR -> NidoOffice Smart Hybrid DOCX
  qa-redline      Compare original & converted DOCX -> redline + audit + optional comments + page PNGs
  edit-selection  Read active NidoOffice selection -> edit via EqnTide bridge or convert LaTeX -> reopen block
  slides-insert   Validate/normalize LaTeX with EqnTide -> insert equation on PPTX slide -> audit layout
  slides-diagram  Semantic diagram JSON -> deterministic collision-free layout -> NidoOffice PPTX + audit
  mcp-install     Print or register the `eqntide-cli --mcp` config snippet for MCP hosts
"""

from __future__ import annotations

import argparse
import base64
from collections import deque
import html
import json
import os
from pathlib import Path
import re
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


# ── Vision Image-to-Table & Image-to-DOCX (clean-room HTML intermediate) ─────

DEFAULT_VISION_URL = "http://127.0.0.1:11434/v1/chat/completions"
DEFAULT_VISION_MODEL = "qwen2.5vl:7b"

TABLE_VISION_PROMPT = (
    "Transcribe the table in this image into ONE clean HTML <table> fragment and nothing else. "
    "Use <thead>/<tbody>/<tr>/<th>/<td> with colspan and rowspan for merged cells. "
    "Preserve every word, number, and unit verbatim. Wrap every mathematical formula inside cells "
    "in inline LaTeX $...$ delimiters. Do not include <script>, <style>, or prose outside <table>."
)


def _detect_image_mime(image_bytes: bytes, path: Path) -> str:
    if image_bytes.startswith(b"\x89PNG\r\n\x1a\n"):
        return "image/png"
    if image_bytes.startswith(b"\xff\xd8\xff"):
        return "image/jpeg"
    if len(image_bytes) >= 12 and image_bytes[:4] == b"RIFF" and image_bytes[8:12] == b"WEBP":
        return "image/webp"
    ext = path.suffix.lower()
    if ext == ".png":
        return "image/png"
    if ext in (".jpg", ".jpeg"):
        return "image/jpeg"
    if ext == ".webp":
        return "image/webp"
    raise ValueError(f"Unsupported image format: {path.name}")


def _call_vision_chat(
    image_path: Path,
    system_prompt: str,
    user_prompt: str,
    *,
    vision_url: str | None = None,
    vision_model: str | None = None,
    api_key: str | None = None,
) -> str:
    endpoint = (
        (vision_url or "").strip()
        or os.environ.get("EQNTIDE_VISION_URL", "").strip()
        or DEFAULT_VISION_URL
    )
    model = (
        (vision_model or "").strip()
        or os.environ.get("EQNTIDE_VISION_MODEL", "").strip()
        or DEFAULT_VISION_MODEL
    )
    key = (api_key or "").strip() or os.environ.get("EQNTIDE_VISION_API_KEY", "").strip()

    raw_bytes = image_path.read_bytes()
    mime = _detect_image_mime(raw_bytes, image_path)
    b64 = base64.b64encode(raw_bytes).decode("ascii")
    payload = {
        "model": model,
        "temperature": 0.0,
        "max_tokens": 2048,
        "messages": [
            {"role": "system", "content": system_prompt},
            {
                "role": "user",
                "content": [
                    {"type": "text", "text": user_prompt},
                    {"type": "image_url", "image_url": {"url": f"data:{mime};base64,{b64}"}},
                ],
            },
        ],
    }
    headers = {"Content-Type": "application/json"}
    if key:
        headers["Authorization"] = f"Bearer {key}"
    req = urllib.request.Request(
        endpoint,
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=90) as resp:
        data = json.loads(resp.read().decode("utf-8"))
    content = data["choices"][0]["message"]["content"]
    if isinstance(content, list):
        content = "\n".join(part.get("text", "") for part in content if isinstance(part, dict))
    return str(content).strip()


def sanitize_vision_table_html(raw: str) -> str:
    """Extract and sanitize a single <table>...</table> fragment from a Vision model reply."""
    text = raw.strip()
    if text.startswith("```"):
        lines = text.splitlines()
        if lines and lines[0].startswith("```"):
            lines = lines[1:]
        if lines and lines[-1].strip() == "```":
            lines = lines[:-1]
        text = "\n".join(lines).strip()
    match = re.search(r"<table\b[\s\S]*?</table>", text, flags=re.IGNORECASE)
    if not match:
        raise ValueError("Vision response did not contain a valid HTML <table>...</table> element")
    table_html = match.group(0)
    # Strip any unsafe script/style tags or inline event handlers.
    table_html = re.sub(r"<(script|style)\b[\s\S]*?</\1>", "", table_html, flags=re.IGNORECASE)
    table_html = re.sub(r"\son[a-z]+\s*=\s*(['\"]).*?\1", "", table_html, flags=re.IGNORECASE)
    return table_html


def cmd_image_to_table(args: argparse.Namespace) -> int:
    """Screenshot of table (with formulas) -> Vision HTML <table> -> NidoOffice DOCX -> Smart Hybrid."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    image = Path(args.image).resolve()
    if not image.is_file():
        raise FileNotFoundError(f"Image file not found: {image}")
    output = Path(args.output).resolve() if args.output else image.with_suffix(".docx")
    output.parent.mkdir(parents=True, exist_ok=True)

    raw_html = _call_vision_chat(
        image,
        TABLE_VISION_PROMPT,
        "Transcribe the table in this image into HTML with LaTeX $...$ math inside cells.",
        vision_url=args.vision_url,
        vision_model=args.vision_model,
        api_key=args.vision_api_key,
    )
    table_html = sanitize_vision_table_html(raw_html)
    title_block = f"<h1>{html.escape(args.title)}</h1>\n" if args.title else ""
    doc_html = f"{title_block}{table_html}\n"

    with tempfile.TemporaryDirectory(prefix="eqntide-imgtable-") as tmp:
        tmp_path = Path(tmp)
        html_file = tmp_path / "table.html"
        staging = tmp_path / "draft.docx"
        html_file.write_text(doc_html, encoding="utf-8")
        run_cmd(
            [
                nidooffice,
                "create",
                "--type",
                "docx",
                "--from",
                str(html_file),
                "--out",
                str(staging),
                "--force",
            ]
        )
        conv_proc = run_cmd(
            [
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
        )
        conv_json = parse_json_output(conv_proc.stdout)

    check_proc = run_cmd([nidooffice, "docs", "check", str(output), "--json"])
    check_json = parse_json_output(check_proc.stdout)
    if args.open:
        run_cmd([nidooffice, "open", str(output)], check=False)

    print(
        json.dumps(
            {
                "status": "ok",
                "image": str(image),
                "output": str(output),
                "table_html": table_html,
                "conversion": conv_json,
                "nidooffice_check": check_json,
            },
            indent=2,
            ensure_ascii=False,
        )
    )
    return 0


def cmd_image_to_docx(args: argparse.Namespace) -> int:
    """Equation image -> EqnTide verified Vision OCR -> NidoOffice Smart Hybrid DOCX."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    image = Path(args.image).resolve()
    if not image.is_file():
        raise FileNotFoundError(f"Image file not found: {image}")
    output = Path(args.output).resolve() if args.output else image.with_suffix(".docx")
    output.parent.mkdir(parents=True, exist_ok=True)

    ocr_cmd = [eqntide_cli, "--from-image", str(image), "--json"]
    if args.vision_url:
        ocr_cmd.extend(["--vision-url", args.vision_url])
    if args.vision_model:
        ocr_cmd.extend(["--vision-model", args.vision_model])
    if args.vision_api_key:
        ocr_cmd.extend(["--vision-api-key", args.vision_api_key])
    ocr_proc = run_cmd(ocr_cmd)
    ocr_json = parse_json_output(ocr_proc.stdout)
    verified = ocr_json.get("verified", {})
    latex = verified.get("cleaned_input") or verified.get("latex", "")
    alt_text = verified.get("alt_text", "")

    with tempfile.TemporaryDirectory(prefix="eqntide-imgdocx-") as tmp:
        tmp_path = Path(tmp)
        md_file = tmp_path / "equation.md"
        staging = tmp_path / "draft.docx"
        lines = []
        if args.title:
            lines.append(f"# {args.title}\n")
        lines.append(f"$$\n{latex}\n$$\n")
        if args.with_alt_text and alt_text:
            lines.append(f"*Alt-text:* {alt_text}\n")
        md_file.write_text("\n".join(lines), encoding="utf-8")
        run_cmd(
            [
                nidooffice,
                "create",
                "--type",
                "docx",
                "--from",
                str(md_file),
                "--out",
                str(staging),
                "--force",
            ]
        )
        conv_proc = run_cmd(
            [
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
        )
        conv_json = parse_json_output(conv_proc.stdout)

    check_proc = run_cmd([nidooffice, "docs", "check", str(output), "--json"])
    check_json = parse_json_output(check_proc.stdout)
    if args.open:
        run_cmd([nidooffice, "open", str(output)], check=False)

    print(
        json.dumps(
            {
                "status": "ok",
                "image": str(image),
                "output": str(output),
                "ocr": ocr_json,
                "conversion": conv_json,
                "nidooffice_check": check_json,
            },
            indent=2,
            ensure_ascii=False,
        )
    )
    return 0


# ── Clean-Room LaTeX (.tex) Document -> Restricted HTML -> NidoOffice DOCX ───


def _strip_tex_comments(tex: str) -> str:
    out_lines = []
    for line in tex.splitlines():
        buf = []
        i = 0
        while i < len(line):
            ch = line[i]
            if ch == "\\" and i + 1 < len(line):
                buf.append(line[i : i + 2])
                i += 2
                continue
            if ch == "%":
                break
            buf.append(ch)
            i += 1
        out_lines.append("".join(buf))
    return "\n".join(out_lines)


def _extract_braced_cmd(tex: str, cmd: str) -> str | None:
    m = re.search(rf"\\{cmd}\s*\{{([^{{}}]+)\}}", tex)
    return m.group(1).strip() if m else None


def _convert_inline_tex_to_html(text: str) -> str:
    """Convert inline prose formatting while preserving $...$ and \\(...\\) math verbatim."""
    # Protect inline math spans from HTML escaping and style replacements.
    placeholders: list[str] = []

    def stash(m: re.Match[str]) -> str:
        placeholders.append(m.group(0))
        return f"\x00MATH{len(placeholders) - 1}\x00"

    protected = re.sub(r"\$\$[\s\S]+?\$\$|\$[^$\n]+?\$|\\\([\s\S]+?\\\)", stash, text)
    escaped = html.escape(protected)
    escaped = re.sub(r"\\textbf\{([^{}]+)\}", r"<b>\1</b>", escaped)
    escaped = re.sub(r"\\(?:textit|emph)\{([^{}]+)\}", r"<i>\1</i>", escaped)
    escaped = re.sub(r"\\texttt\{([^{}]+)\}", r"<code>\1</code>", escaped)
    escaped = escaped.replace(r"\%", "%").replace(r"\&", "&amp;").replace(r"\_", "_").replace("~", " ")

    for idx, math_src in enumerate(placeholders):
        escaped = escaped.replace(f"\x00MATH{idx}\x00", html.escape(math_src))
    return escaped.strip()


def _tabular_to_html(body: str) -> str:
    cleaned = re.sub(
        r"\\(?:hline|toprule|midrule|bottomrule|cline\{[^{}]*\}|cmidrule(?:\([^)]*\))?\{[^{}]*\})",
        "",
        body,
    )
    raw_rows = [r.strip() for r in re.split(r"\\\\(?:\s*\[[^\]]*\])?", cleaned) if r.strip()]
    if not raw_rows:
        return ""
    html_rows = []
    for r_idx, row in enumerate(raw_rows):
        cells = [c.strip() for c in re.split(r"(?<!\\)&", row)]
        tag = "th" if r_idx == 0 else "td"
        rendered_cells = []
        for cell in cells:
            mc = re.match(r"\\multicolumn\{(\d+)\}\{[^{}]*\}\{([\s\S]*)\}$", cell)
            if mc:
                span = int(mc.group(1))
                inner = _convert_inline_tex_to_html(mc.group(2))
                rendered_cells.append(f'<{tag} colspan="{span}">{inner}</{tag}>')
            else:
                rendered_cells.append(f"<{tag}>{_convert_inline_tex_to_html(cell)}</{tag}>")
        html_rows.append("<tr>" + "".join(rendered_cells) + "</tr>")
    return "<table>" + "".join(html_rows) + "</table>"


def tex_document_to_html(tex_source: str) -> str:
    """Convert a standard LaTeX (.tex) article into clean restricted HTML with preserved math."""
    no_comments = _strip_tex_comments(tex_source)
    title = _extract_braced_cmd(no_comments, "title")
    author = _extract_braced_cmd(no_comments, "author")

    body_match = re.search(
        r"\\begin\{document\}([\s\S]*?)\\end\{document\}", no_comments
    )
    body = body_match.group(1) if body_match else no_comments
    body = re.sub(r"\\maketitle\b", "", body)

    blocks: list[str] = []
    if title:
        blocks.append(f"<h1>{_convert_inline_tex_to_html(title)}</h1>")
    if author:
        blocks.append(f"<p><i>{_convert_inline_tex_to_html(author)}</i></p>")

    # Tokenize structured environments first so paragraphs don't tear them apart.
    env_pattern = re.compile(
        r"(\\begin\{(equation\*?|align\*?|gather\*?|multline\*?|itemize|enumerate|tabular\*?|tabularx)\}"
        r"(?:\{[^{}]*\})?(?:\[[^\]]*\])?(?:\{[^{}]*\})?[\s\S]*?\\end\{\2\})"
        r"|(\\\[[\s\S]*?\\\])"
        r"|(\$\$[\s\S]*?\$\$)"
        r"|(\\(?:sub)*section\*?\{[^{}]+\})",
        flags=re.MULTILINE,
    )

    pos = 0
    for match in env_pattern.finditer(body):
        prose = body[pos : match.start()]
        for para in re.split(r"\n\s*\n", prose):
            p = para.strip()
            if p:
                blocks.append(f"<p>{_convert_inline_tex_to_html(p)}</p>")
        pos = match.end()

        if match.group(1):
            env_full = match.group(1)
            env_name = match.group(2)
            inner_m = re.search(
                rf"\\begin\{{{re.escape(env_name)}\}}(?:\{{[^{{}}]*\}})?(?:\[[^\]]*\])?(?:\{{[^{{}}]*\}})?([\s\S]*?)\\end\{{{re.escape(env_name)}\}}",
                env_full,
            )
            inner = inner_m.group(1).strip() if inner_m else ""
            if env_name in ("itemize", "enumerate"):
                tag = "ul" if env_name == "itemize" else "ol"
                items = [it.strip() for it in re.split(r"\\item\b", inner) if it.strip()]
                li_html = "".join(f"<li>{_convert_inline_tex_to_html(it)}</li>" for it in items)
                blocks.append(f"<{tag}>{li_html}</{tag}>")
            elif env_name.startswith("tabular"):
                tbl = _tabular_to_html(inner)
                if tbl:
                    blocks.append(tbl)
            elif env_name.startswith(("align", "gather", "multline")):
                mapped = "aligned" if env_name.startswith("align") else "gathered"
                math_tex = f"$$\\begin{{{mapped}}} {inner} \\end{{{mapped}}}$$"
                blocks.append(f"<p>{html.escape(math_tex)}</p>")
            else:
                blocks.append(f"<p>{html.escape('$$' + inner + '$$')}</p>")
        elif match.group(3):
            inner = match.group(3)[2:-2].strip()
            blocks.append(f"<p>{html.escape('$$' + inner + '$$')}</p>")
        elif match.group(4):
            blocks.append(f"<p>{html.escape(match.group(4).strip())}</p>")
        elif match.group(5):
            sec = match.group(5)
            sm = re.match(r"\\((?:sub)*)section\*?\{([^{}]+)\}", sec)
            if sm:
                level = min(3, 1 + len(sm.group(1)) // 3)
                blocks.append(f"<h{level}>{_convert_inline_tex_to_html(sm.group(2))}</h{level}>")

    tail = body[pos:]
    for para in re.split(r"\n\s*\n", tail):
        p = para.strip()
        if p:
            blocks.append(f"<p>{_convert_inline_tex_to_html(p)}</p>")

    return "\n".join(blocks) + "\n"


def cmd_import_tex(args: argparse.Namespace) -> int:
    """Import a .tex article into a NidoOffice Smart Hybrid DOCX without needing TeX Live."""
    eqntide_cli = find_eqntide_cli(args.eqntide_cli)
    nidooffice = find_nidooffice(args.nidooffice)

    tex_path = Path(args.input).resolve()
    if not tex_path.is_file():
        raise FileNotFoundError(f"LaTeX file not found: {tex_path}")
    output = Path(args.output).resolve() if args.output else tex_path.with_suffix(".docx")
    output.parent.mkdir(parents=True, exist_ok=True)

    doc_html = tex_document_to_html(tex_path.read_text(encoding="utf-8"))

    with tempfile.TemporaryDirectory(prefix="eqntide-importtex-") as tmp:
        tmp_path = Path(tmp)
        html_file = tmp_path / "paper.html"
        staging = tmp_path / "draft.docx"
        html_file.write_text(doc_html, encoding="utf-8")
        run_cmd(
            [
                nidooffice,
                "create",
                "--type",
                "docx",
                "--from",
                str(html_file),
                "--out",
                str(staging),
                "--force",
            ]
        )
        conv_proc = run_cmd(
            [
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
        )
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

    print(
        json.dumps(
            {
                "status": "ok",
                "source": str(tex_path),
                "output": str(output),
                "conversion": conv_json,
                "nidooffice_check": check_json,
                "rendered_pages": rendered_pages,
            },
            indent=2,
            ensure_ascii=False,
        )
    )
    return 0


# ── Deterministic JSON Diagram Layout -> NidoOffice Slides ───────────────────

EMU_PER_PX = 9525
SLIDE_W_PX = 1280
SLIDE_H_PX = 720

DIAGRAM_PALETTE: dict[str, tuple[str, str, str]] = {
    "blue": ("#E8F0FE", "#1A73E8", "#174EA6"),
    "green": ("#E6F4EA", "#1E8E3E", "#137333"),
    "purple": ("#F3E8FD", "#8430CE", "#5E1F9E"),
    "orange": ("#FEF3E6", "#E37400", "#B05A00"),
    "red": ("#FCE8E6", "#D93025", "#A50E0E"),
    "gray": ("#F1F3F4", "#5F6368", "#3C4043"),
}

SHAPE_MAP: dict[str, str] = {
    "box": "rect",
    "rect": "rect",
    "rounded": "roundRect",
    "roundRect": "roundRect",
    "decision": "diamond",
    "diamond": "diamond",
    "circle": "ellipse",
    "ellipse": "ellipse",
    "hexagon": "hexagon",
}


def layout_diagram_ops(spec: dict, slide_index: int) -> tuple[list[dict], list[str], list[dict]]:
    """Compute collision-free NidoOffice slide addElement ops and deferred edge definitions."""
    nodes = spec.get("nodes", [])
    edges = spec.get("edges", [])
    direction = spec.get("direction", "right")
    title = spec.get("title")
    if not nodes:
        raise ValueError("Diagram spec must include a non-empty 'nodes' array")

    node_ids = [n["id"] for n in nodes]
    node_map = {n["id"]: n for n in nodes}
    indegree = {nid: 0 for nid in node_ids}
    adj: dict[str, list[str]] = {nid: [] for nid in node_ids}
    for edge in edges:
        src, dst = edge.get("from"), edge.get("to")
        if src in node_map and dst in node_map and src != dst:
            adj[src].append(dst)
            indegree[dst] += 1

    # Layered topological assignment (cycle-safe fallback puts remaining nodes in next layer).
    layers: dict[str, int] = {}
    queue = deque([nid for nid in node_ids if indegree[nid] == 0])
    if not queue:
        queue.append(node_ids[0])
    for nid in queue:
        layers[nid] = 0
    while queue:
        curr = queue.popleft()
        for nxt in adj[curr]:
            cand = layers[curr] + 1
            if cand > layers.get(nxt, -1) and cand < len(node_ids):
                layers[nxt] = cand
                queue.append(nxt)
    max_assigned = max(layers.values(), default=0)
    for nid in node_ids:
        if nid not in layers:
            max_assigned += 1
            layers[nid] = max_assigned

    grouped: dict[int, list[str]] = {}
    for nid in node_ids:
        grouped.setdefault(layers[nid], []).append(nid)
    num_layers = max(grouped.keys()) + 1

    margin_x = 72
    top_y = 132 if title else 72
    usable_w = SLIDE_W_PX - 2 * margin_x
    usable_h = SLIDE_H_PX - top_y - 64

    ops: list[dict] = []
    created_order: list[str] = []

    if title:
        ops.append(
            {
                "op": "addElement",
                "target": {"slide": slide_index},
                "kind": "textbox",
                "offset": {
                    "x": margin_x * EMU_PER_PX,
                    "y": 40 * EMU_PER_PX,
                    "cx": usable_w * EMU_PER_PX,
                    "cy": 68 * EMU_PER_PX,
                },
                "paragraphs": [
                    {
                        "runs": [
                            {
                                "text": str(title),
                                "bold": True,
                                "fontSize": 28,
                                "color": "#202124",
                            }
                        ],
                        "align": "left",
                    }
                ],
                "bodyPr": {"autoFit": "shrink"},
            }
        )
        created_order.append("__title__")

    for layer_idx in range(num_layers):
        members = grouped.get(layer_idx, [])
        count = max(1, len(members))
        for pos_idx, nid in enumerate(members):
            node = node_map[nid]
            if direction == "down":
                gap_y = 56
                gap_x = 36
                box_h = min(110, max(56, (usable_h - gap_y * (num_layers - 1)) // num_layers))
                box_w = min(280, max(120, (usable_w - gap_x * (count - 1)) // count))
                total_row_w = count * box_w + (count - 1) * gap_x
                total_col_h = num_layers * box_h + (num_layers - 1) * gap_y
                x_px = margin_x + (usable_w - total_row_w) // 2 + pos_idx * (box_w + gap_x)
                y_px = top_y + (usable_h - total_col_h) // 2 + layer_idx * (box_h + gap_y)
            else:
                gap_x = 72
                gap_y = 32
                box_w = min(260, max(120, (usable_w - gap_x * (num_layers - 1)) // num_layers))
                box_h = min(120, max(60, (usable_h - gap_y * (count - 1)) // count))
                total_row_w = num_layers * box_w + (num_layers - 1) * gap_x
                total_col_h = count * box_h + (count - 1) * gap_y
                x_px = margin_x + (usable_w - total_row_w) // 2 + layer_idx * (box_w + gap_x)
                y_px = top_y + (usable_h - total_col_h) // 2 + pos_idx * (box_h + gap_y)

            fill, stroke, text_color = DIAGRAM_PALETTE.get(
                str(node.get("color", "blue")).lower(), DIAGRAM_PALETTE["blue"]
            )
            kind = SHAPE_MAP.get(str(node.get("shape", "roundRect")), "roundRect")
            el_op: dict = {
                "op": "addElement",
                "target": {"slide": slide_index},
                "kind": kind,
                "offset": {
                    "x": int(x_px * EMU_PER_PX),
                    "y": int(y_px * EMU_PER_PX),
                    "cx": int(box_w * EMU_PER_PX),
                    "cy": int(box_h * EMU_PER_PX),
                },
                "fill": fill,
                "stroke": {"color": stroke, "widthEmu": 19050},
                "paragraphs": [
                    {
                        "runs": [
                            {
                                "text": str(node.get("label", nid)),
                                "bold": True,
                                "fontSize": 15,
                                "color": text_color,
                            }
                        ],
                        "align": "center",
                    }
                ],
                "bodyPr": {"autoFit": "shrink", "anchor": "ctr"},
            }
            if kind == "roundRect":
                el_op["adjustments"] = {"adj": 16667}
            ops.append(el_op)
            created_order.append(nid)

    return ops, created_order, edges


def _extract_created_element_ids(apply_json: dict) -> list[str]:
    """Extract created element IDs from NidoOffice `slides apply --json` output."""
    detail = apply_json.get("detail") if isinstance(apply_json, dict) else None
    if isinstance(detail, dict):
        records = detail.get("records")
        if isinstance(records, list):
            collected: list[str] = []
            for rec in records:
                if isinstance(rec, dict):
                    created = rec.get("created")
                    if isinstance(created, list) and created:
                        collected.append(str(created[0]))
            if collected:
                return collected
        flat = detail.get("created")
        if isinstance(flat, list):
            return [str(x) for x in flat]
    top_flat = apply_json.get("created") if isinstance(apply_json, dict) else None
    if isinstance(top_flat, list):
        return [str(x) for x in top_flat]
    return []


def _extract_durable_slide_element_ids(read_json: dict, expected_count: int) -> list[str]:
    """Extract the trailing durable `e_*` element IDs from `nidooffice slides read --json`."""
    detail = read_json.get("detail") if isinstance(read_json, dict) else None
    if not isinstance(detail, dict):
        return []
    pages = detail.get("pages")
    if not isinstance(pages, list) or not pages:
        return []
    elements = pages[0].get("elements") if isinstance(pages[0], dict) else None
    if not isinstance(elements, list) or len(elements) < expected_count:
        return []
    tail = elements[-expected_count:] if expected_count > 0 else []
    return [str(el["id"]) for el in tail if isinstance(el, dict) and el.get("id")]


def cmd_slides_diagram(args: argparse.Namespace) -> int:
    """Render a semantic diagram JSON onto a NidoOffice PPTX slide with collision-free layout + audit."""
    nidooffice = find_nidooffice(args.nidooffice)

    deck = Path(args.file).resolve()
    if not deck.is_file():
        raise FileNotFoundError(f"Presentation not found: {deck}")
    spec_path = Path(args.spec).resolve()
    spec = json.loads(spec_path.read_text(encoding="utf-8"))

    element_ops, created_order, edges = layout_diagram_ops(spec, args.slide)
    target_deck = Path(args.output).resolve() if args.output else deck
    direction = spec.get("direction", "right")

    # Pass 1: create shapes on the slide.
    apply1_cmd = [nidooffice, "slides", "apply", str(deck), "--ops", "-", "--force", "--json"]
    if args.output:
        apply1_cmd.extend(["--out", str(target_deck)])
    apply1_proc = run_cmd(apply1_cmd, stdin_text=json.dumps(element_ops))
    apply1_json = parse_json_output(apply1_proc.stdout)

    # Read durable `e_*` element IDs persisted in the PPTX for Pass 2 connector glueing.
    read_proc = run_cmd(
        [nidooffice, "slides", "read", str(target_deck), "--slide", str(args.slide), "--json"],
        check=False,
    )
    read_json = parse_json_output(read_proc.stdout) if read_proc.returncode == 0 else {}
    created_ids = _extract_durable_slide_element_ids(read_json, len(created_order))
    if len(created_ids) != len(created_order):
        created_ids = _extract_created_element_ids(apply1_json)

    id_map: dict[str, str] = {}
    for logical_id, el_id in zip(created_order, created_ids):
        if logical_id != "__title__":
            id_map[logical_id] = el_id

    # Pass 2: glue connectors between created shapes.
    default_from_side = "bottom" if direction == "down" else "right"
    default_to_side = "top" if direction == "down" else "left"
    connector_ops: list[dict] = []
    for edge in edges:
        src_el = id_map.get(edge.get("from", ""))
        dst_el = id_map.get(edge.get("to", ""))
        if not src_el or not dst_el:
            continue
        conn: dict = {
            "op": "addConnector",
            "target": {"slide": args.slide},
            "from": src_el,
            "to": dst_el,
            "fromSide": edge.get("fromSide", default_from_side),
            "toSide": edge.get("toSide", default_to_side),
            "kind": edge.get("kind", "elbow"),
            "arrow": "both" if edge.get("both") else edge.get("arrow", "end"),
            "line": {
                "color": edge.get("color", "#5F6368"),
                "widthPt": edge.get("widthPt", 2.0),
            },
        }
        if edge.get("dashed"):
            conn["line"]["dash"] = "dash"
        connector_ops.append(conn)

    apply2_json: dict | list = {}
    if connector_ops:
        apply2_proc = run_cmd(
            [nidooffice, "slides", "apply", str(target_deck), "--ops", "-", "--force", "--json"],
            stdin_text=json.dumps(connector_ops),
        )
        apply2_json = parse_json_output(apply2_proc.stdout)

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
                "nodes_created": len(id_map),
                "connectors_created": len(connector_ops),
                "element_apply": apply1_json,
                "connector_apply": apply2_json,
                "slide_audit": audit_json,
            },
            indent=2,
            ensure_ascii=False,
        )
    )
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

    p_imgtbl = sub.add_parser(
        "image-to-table",
        help="Transcribe table image (with math) via Vision HTML <table> into NidoOffice Smart Hybrid DOCX",
    )
    p_imgtbl.add_argument("image", help="Input PNG/JPEG/WebP screenshot of a table")
    p_imgtbl.add_argument("-o", "--output", help="Output .docx path (default: <image>.docx)")
    p_imgtbl.add_argument("--title", help="Optional heading inserted above the table")
    p_imgtbl.add_argument("--preview", choices=("emf", "png"), default="emf")
    p_imgtbl.add_argument("--vision-url", help="OpenAI-compatible Vision endpoint URL")
    p_imgtbl.add_argument("--vision-model", help="Vision model name")
    p_imgtbl.add_argument("--vision-api-key", help="Optional Bearer API key")
    p_imgtbl.add_argument("--open", action="store_true", help="Open output in NidoOffice")
    p_imgtbl.set_defaults(func=cmd_image_to_table)

    p_imgdoc = sub.add_parser(
        "image-to-docx",
        help="OCR an equation image via EqnTide verified Vision bridge into NidoOffice Smart Hybrid DOCX",
    )
    p_imgdoc.add_argument("image", help="Input PNG/JPEG/WebP equation image")
    p_imgdoc.add_argument("-o", "--output", help="Output .docx path (default: <image>.docx)")
    p_imgdoc.add_argument("--title", help="Optional heading above the equation")
    p_imgdoc.add_argument("--with-alt-text", action="store_true", help="Include spoken alt-text caption")
    p_imgdoc.add_argument("--preview", choices=("emf", "png"), default="emf")
    p_imgdoc.add_argument("--vision-url", help="OpenAI-compatible Vision endpoint URL")
    p_imgdoc.add_argument("--vision-model", help="Vision model name")
    p_imgdoc.add_argument("--vision-api-key", help="Optional Bearer API key")
    p_imgdoc.add_argument("--open", action="store_true", help="Open output in NidoOffice")
    p_imgdoc.set_defaults(func=cmd_image_to_docx)

    p_tex = sub.add_parser(
        "import-tex",
        help="Import a .tex article (sections, lists, tables, inline/display math) into NidoOffice Smart Hybrid DOCX",
    )
    p_tex.add_argument("input", help="Source .tex file")
    p_tex.add_argument("-o", "--output", help="Output .docx path (default: <input>.docx)")
    p_tex.add_argument("--preview", choices=("emf", "png"), default="emf")
    p_tex.add_argument("--render-dir", help="Optional directory for NidoOffice page PNGs")
    p_tex.add_argument("--scale", type=float, default=2.0)
    p_tex.add_argument("--open", action="store_true", help="Open output in NidoOffice")
    p_tex.set_defaults(func=cmd_import_tex)

    p_diag = sub.add_parser(
        "slides-diagram",
        help="Lay out a semantic diagram JSON deterministically onto a NidoOffice PPTX slide + audit",
    )
    p_diag.add_argument("file", help="Target .pptx presentation")
    p_diag.add_argument("--spec", required=True, help="JSON diagram specification file")
    p_diag.add_argument("--slide", type=int, default=0, help="0-based slide index (default: 0)")
    p_diag.add_argument("-o", "--output", help="Optional output .pptx path")
    p_diag.set_defaults(func=cmd_slides_diagram)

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
