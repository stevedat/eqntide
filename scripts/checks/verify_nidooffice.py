#!/usr/bin/env python3
"""End-to-end EqnTide x NidoOffice DOCX compatibility verification script.

Generates a representative OMML .docx (or uses --input), runs EqnTide CLI across
all NidoOffice-supported modes (MathType EMF, MathType PNG, and OMML roundtrip),
then verifies every output with `nidooffice docs check` (0 errors/warnings) and
`nidooffice render` (non-empty rendered PNGs).
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import zipfile


CONTENT_TYPES_XML = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
</Types>
"""

ROOT_RELS_XML = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
</Relationships>
"""

DOCUMENT_XML = """<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math">
  <w:body>
    <w:p>
      <w:r><w:t>EqnTide x NidoOffice Verification (Tiếng Việt UTF-8): </w:t></w:r>
      <m:oMath>
        <m:r><m:t>x</m:t></m:r>
        <m:r><m:t>=</m:t></m:r>
        <m:f>
          <m:num>
            <m:r><m:t>-b&#x00B1;</m:t></m:r>
            <m:rad>
              <m:radPr><m:degHide m:val="1"/></m:radPr>
              <m:deg/>
              <m:e>
                <m:sSup>
                  <m:e><m:r><m:t>b</m:t></m:r></m:e>
                  <m:sup><m:r><m:t>2</m:t></m:r></m:sup>
                </m:sSup>
                <m:r><m:t>-4ac</m:t></m:r>
              </m:e>
            </m:rad>
          </m:num>
          <m:den><m:r><m:t>2a</m:t></m:r></m:den>
        </m:f>
      </m:oMath>
    </w:p>
    <w:p>
      <m:oMathPara>
        <m:oMath>
          <m:nary>
            <m:naryPr><m:chr m:val="&#x222B;"/></m:naryPr>
            <m:sub><m:r><m:t>0</m:t></m:r></m:sub>
            <m:sup><m:r><m:t>&#x221E;</m:t></m:r></m:sup>
            <m:e>
              <m:sSup>
                <m:e><m:r><m:t>e</m:t></m:r></m:e>
                <m:sup>
                  <m:r><m:t>-</m:t></m:r>
                  <m:sSup>
                    <m:e><m:r><m:t>x</m:t></m:r></m:e>
                    <m:sup><m:r><m:t>2</m:t></m:r></m:sup>
                  </m:sSup>
                </m:sup>
              </m:sSup>
              <m:r><m:t>dx=</m:t></m:r>
              <m:f>
                <m:num>
                  <m:rad>
                    <m:radPr><m:degHide m:val="1"/></m:radPr>
                    <m:deg/>
                    <m:e><m:r><m:t>&#x03C0;</m:t></m:r></m:e>
                  </m:rad>
                </m:num>
                <m:den><m:r><m:t>2</m:t></m:r></m:den>
              </m:f>
            </m:e>
          </m:nary>
        </m:oMath>
      </m:oMathPara>
    </w:p>
  </w:body>
</w:document>
"""


def write_sample_docx(path: Path) -> None:
    with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        zf.writestr("[Content_Types].xml", CONTENT_TYPES_XML)
        zf.writestr("_rels/.rels", ROOT_RELS_XML)
        zf.writestr("word/document.xml", DOCUMENT_XML)


def run_checked(cmd: list[str]) -> subprocess.CompletedProcess[str]:
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(
            f"Command failed (rc={proc.returncode}): {' '.join(cmd)}\n"
            f"stdout: {proc.stdout}\nstderr: {proc.stderr}"
        )
    return proc


def verify_in_nidooffice(nidooffice: str, docx_path: Path, render_dir: Path) -> dict[str, object]:
    check_proc = run_checked([nidooffice, "docs", "check", str(docx_path), "--json"])
    payload = json.loads(check_proc.stdout)
    detail = payload.get("detail", payload)
    counts = detail.get("counts", {})
    errors = int(counts.get("error", 0))
    warnings = int(counts.get("warning", 0))
    if errors > 0 or warnings > 0:
        raise RuntimeError(f"NidoOffice docs check reported issues for {docx_path.name}: {payload}")

    render_dir.mkdir(parents=True, exist_ok=True)
    run_checked([nidooffice, "render", str(docx_path), "--out", str(render_dir), "--scale", "1.5"])
    pngs = sorted(render_dir.glob("*.png"))
    if not pngs or any(p.stat().st_size == 0 for p in pngs):
        raise RuntimeError(f"NidoOffice render produced no valid PNGs for {docx_path.name}")
    return {
        "file": docx_path.name,
        "bytes": docx_path.stat().st_size,
        "docs_check_errors": errors,
        "docs_check_warnings": warnings,
        "rendered_pages": len(pngs),
        "first_page_bytes": pngs[0].stat().st_size,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default=shutil.which("eqntide-cli") or "eqntide-cli", help="Path to eqntide-cli binary")
    parser.add_argument("--nidooffice", default=shutil.which("nidooffice") or "nidooffice", help="Path to nidooffice CLI")
    parser.add_argument("--input", type=Path, help="Optional input .docx instead of built-in sample")
    args = parser.parse_args()

    if not shutil.which(args.nidooffice) and not Path(args.nidooffice).is_file():
        print(f"ERROR: nidooffice CLI not found: {args.nidooffice}", file=sys.stderr)
        return 1
    if not shutil.which(args.cli) and not Path(args.cli).is_file():
        print(f"ERROR: eqntide-cli binary not found: {args.cli}", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="eqntide-nidooffice-") as tmp:
        work = Path(tmp)
        source = args.input if args.input else (work / "source_omml.docx")
        if not args.input:
            write_sample_docx(source)

        emf_out = work / "mathtype_emf.docx"
        png_out = work / "mathtype_png.docx"
        omml_out = work / "roundtrip_omml.docx"

        run_checked([args.cli, str(source), "-o", str(emf_out), "--to", "mathtype", "--preview", "emf"])
        run_checked([args.cli, str(source), "-o", str(png_out), "--to", "mathtype", "--preview", "png"])
        run_checked([args.cli, str(png_out), "-o", str(omml_out), "--to", "omml"])

        results = [
            verify_in_nidooffice(args.nidooffice, emf_out, work / "render_emf"),
            verify_in_nidooffice(args.nidooffice, png_out, work / "render_png"),
            verify_in_nidooffice(args.nidooffice, omml_out, work / "render_omml"),
        ]
        print(json.dumps({"status": "ok", "cli": args.cli, "nidooffice": args.nidooffice, "results": results}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
