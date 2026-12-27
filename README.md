# EqnTide

A standalone, high-performance **bidirectional math equation converter and editor** for `.docx` documents between **OMML** (Word's native Office Math Markup Language), **MathType** (`Equation.DSMT4` / `Equation.3` OLE objects with EMF/WMF/PNG previews), and **LaTeX** — without requiring Microsoft Word, MathType, or Windows for conversion.

![EqnTide Desktop Equation Editor in Ayu Light and Ayu Dark themes](docs/screenshots/yarutheme.png)

---

## Features

- **NidoOffice Smart Hybrid (`--profile nidooffice`)**: Keeps standard formulas as editable native OMML (`<m:oMath>`), automatically promotes complex constructs (`\xrightarrow`, `\cancel`, `\boxed`, multi-accent stacks, etc.) to crisp STIX Two Math MathType EMF/PNG with automatic spoken accessibility alt-text (`<v:shape alt="...">`), scans delimited LaTeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`), and unwraps `<mc:AlternateContent>` so every formula renders cleanly in NidoOffice.
- **Built-in MCP Server (`eqntide-cli --mcp`, 9 tools)**: Zero-overhead JSON-RPC 2.0 stdio server (`convert_docx`, `parse_latex_docx`, `extract_equations`, `search_equations`, `audit_docx_equations`, `convert_equation`, `render_equation`, `verify_equation`, `ocr_equation`) designed to pair directly with `nidooffice mcp`.
- **Optional Vision OCR (`--from-image` / Desktop OCR / MCP `ocr_equation`, new in v1.14.0)**: Transcribes PNG/JPEG/WebP equation screenshots via any local or OpenAI-compatible Vision endpoint (Ollama, LM Studio, `llama-server`, etc.) with automatic compiler-verified retry through EqnTide's strict parser — keeping the core binary ~16 MB with zero bundled AI runtime bloat.
- **Live LaTeX Auto-Mend, Autocomplete & Fuzzy Command Palette (new in v1.14.0)**: Preview-only auto-mending keeps the Desktop canvas smooth while typing incomplete LaTeX (`\frac{a+b`, `\left(x+1`, `\begin{pmatrix}...`), paired with inline `\command` autocomplete in `LaTeX source` and a `Ctrl+Shift+K` / `F1` fuzzy Command Palette across all actions and 524+ symbols.
- **Pure-Rust Math-to-Speech Alt-Text (`--alt-text`, new in v1.14.0)**: Generates natural spoken descriptions directly from the `MathNode` AST (handling `A^T` transpose, norms, conditional probability, fractions, roots, integrals, cancel/boxed) and automatically embeds them as accessibility alt-text on MathType previews in `.docx`.
- **To Modern MathType & To OMML**: Converts mixed OMML, legacy `Equation.3` / `Equation.2` OLE and WMF/EMF equations, and existing MathType in one pass, across single `.docx` files or entire folder trees recursively, with one-click **Open in NidoOffice** in the Desktop Batch view.
- **Equation Extraction, Search & JSON Output**: Inspect or search formulas across entire `.docx` folders (including binary MathType OLEs) with `--extract`, `--search <QUERY>`, and `--json`.
- **Desktop Editor & Office Add-ins**: Lightweight visual structural equation editor with live LaTeX sync, integrated with NidoOffice companion scripts (`publish-md`, `import-tex`, `image-to-table`, `image-to-docx`, `slides-diagram`, `qa-redline`), Microsoft Word, Microsoft PowerPoint, and WPS Office via a local offline bridge.

---

## Installation & Office Integration

> **Platform scope:** Full native releases are built and checksum-verified for **Windows (x64)**, **Linux (x64)**, and **macOS (Apple Silicon `arm64` & Intel `x64`)**.
> - **Default tested Office suite on macOS:** **NidoOffice** (verified 0-error via `nidooffice docs check` & visual `nidooffice render` across both **To OMML** and **To Modern MathType** EMF/PNG modes; keep `--omml-fallback` disabled for NidoOffice).
> - **Also supported:** Microsoft Word & PowerPoint (VBA `.dotm` / `.ppam` on Windows) and WPS Office Writer/Presentation (JS add-ins). All integrations talk locally to `http://127.0.0.1:17890` — fully offline with no telemetry (only **About → Check for updates** queries GitHub Releases on demand).

### macOS (Apple Silicon & Intel — Default Tested with NidoOffice)

1. Download **`eqntide-<version>-macos-arm64.dmg`** (Apple Silicon M1–M4) or **`eqntide-<version>-macos-x64.dmg`** (Intel) from [GitHub Releases](https://github.com/stevedat/eqntide/releases/latest) (or the matching `.tar.gz` bundle).
2. Open the `.dmg` and drag **`EqnTide.app`** into **`Applications`**.
3. **First launch (unsigned open-source build):** Clear macOS Gatekeeper quarantine once in Terminal, then open EqnTide normally:
   ```bash
   xattr -cr /Applications/EqnTide.app
   open /Applications/EqnTide.app
   ```
4. **Using with NidoOffice (recommended defaults):**
   - **NidoOffice Smart (`--profile nidooffice` / Desktop Batch "NidoOffice Smart"):** Editable OMML for standard math + crisp MathType EMF/PNG for complex constructs + automatic `$...$`/`$$...$$` LaTeX parsing + `<mc:AlternateContent>` unwrapping.
   - **To OMML / To Modern MathType:** Fully supported (`--preview emf` or `--preview png`); keep `--omml-fallback` disabled for NidoOffice (NidoOffice skips `<mc:AlternateContent>` equations).
   - **NidoOffice Companion Workflows** (bundled inside `EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py`):
     ```bash
     # Markdown with LaTeX -> NidoOffice Smart Hybrid DOCX + QA check + open
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py publish-md paper.md -o paper.docx --open

     # Full .tex paper -> NidoOffice Smart Hybrid DOCX (zero TeX Live required)
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py import-tex paper.tex -o paper.docx --open

     # Screenshot of table (with formulas) -> Vision HTML <table> -> NidoOffice Smart Hybrid DOCX
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py image-to-table table.png -o table.docx

     # Semantic diagram JSON -> collision-free NidoOffice PPTX layout + slides audit
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py slides-diagram deck.pptx --spec diagram.json --slide 0

     # Tracked-changes redline + equation audit + visual PNG QA
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py qa-redline orig.docx paper.docx --out-dir ./qa --annotate

     # Print ready-to-paste MCP JSON config pairing `eqntide-cli --mcp` and `nidooffice mcp`
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py mcp-install
     ```
   - Run the reproducible verification check anytime: `python3 scripts/checks/verify_nidooffice.py`.
5. **Optional CLI symlink & background bridge (`127.0.0.1:17890`):**
   ```bash
   bash /Applications/EqnTide.app/Contents/Resources/scripts/install-macos.sh
   # Add --uninstall to remove the CLI symlink and LaunchAgent
   ```

### Windows

Download and run **`eqntide-<version>-windows-x64-setup.exe`** from [GitHub Releases](https://github.com/stevedat/eqntide/releases/latest) (prompts for Administrator UAC). It installs EqnTide under `C:\Program Files\EqnTide` and automatically configures Word, PowerPoint, and WPS add-ins plus the per-user local bridge for every Windows account. Close Word, PowerPoint, and WPS before upgrading.

### Linux

- **DEB / RPM (recommended):** Automatically installs binaries under `/usr/bin` & `/usr/lib/eqntide`, registers WPS Writer & Presentation add-ins, and configures the per-user `eqntide.service`:
  ```bash
  # Debian / Ubuntu / Mint / LMDE
  sudo apt-get install ./eqntide-<version>-linux-x64.deb

  # Fedora / RHEL / openSUSE
  sudo dnf install ./eqntide-<version>-linux-x64.rpm
  ```
- **Portable (`eqntide-<version>-linux-x64.tar.gz`):** Extract to a stable folder and run:
  ```bash
  ./install-user.sh                       # Register eqntide:// desktop entry
  bash scripts/install-addin.sh           # Register WPS Writer & Presentation add-ins (--uninstall to remove)
  bash scripts/install-bridge-service.sh  # Optional systemd user bridge (--print-unit to preview)
  ```

### Troubleshooting

- **Bridge health:** Open or curl `http://127.0.0.1:17890/health` (expects `"status":"ok"`).
- **Error reports:** Failed conversions save redacted diagnostic bundles under **About → Error Reports** (`--error-report-dir` in CLI).
- **Logs:** `journalctl --user -u eqntide.service -n 50 --no-pager` (Linux) or `%LOCALAPPDATA%\EqnTide\logs` (Windows).

<details>
<summary>Advanced installation details, silent flags &amp; manual add-in sideloading</summary>

- **Windows silent / enterprise install:** Supports `/S` for silent installs and `/S /RESTART` to relaunch `eqntide-desktop.exe` non-elevated. Machine-wide registration lives under 64-bit `HKLM` with a per-user login hook (`HKLM\Software\Microsoft\Windows\CurrentVersion\Run\EqnTideSession`); upgrading from legacy `<= v1.10.0` per-user installs automatically cleans old `HKCU`/`%LOCALAPPDATA%\Programs\EqnTide` entries while keeping `%APPDATA%\eqntide\EqnTide\config\`.
- **Windows bridge / add-in repair:** Run `scripts\install-bridge-startup.bat` (`-Stop` / `-Uninstall`) or `scripts\install-session-addins.ps1 -Force` from the install directory.
- **Manual add-in sideloading** (paths refer to an installed/extracted package; in a source checkout use `addins/` and `scripts/install/`, and start `eqntide-desktop` or `eqntide-cli --server` first):
  - **Word (Windows):** Copy `word-template/EqnTide.dotm` to `%APPDATA%\Microsoft\Word\STARTUP\` (macro policy must allow loading).
  - **PowerPoint (Windows):** Copy `powerpoint-template/EqnTide.ppam` to `%APPDATA%\Microsoft\AddIns\EqnTide.ppam` and set `Path` + `AutoLoad = 1` (`REG_DWORD`) under `HKCU\Software\Microsoft\Office\16.0\PowerPoint\AddIns\EqnTide` (or run `scripts/install-addin.ps1`).
  - **WPS Office (Windows / Linux):** Copy `wps-addin/` to `<jsaddons>/EqnTide_1.0.0/` and `wps-slides-addin/` to `<jsaddons>/EqnTideSlides_1.0.0/` (`%APPDATA%\Kingsoft\wps\jsaddons\` on Windows; `~/.local/share/Kingsoft/wps/jsaddons/` or `wps_intl` on Linux), register `EqnTide` (`wps`) and `EqnTideSlides` (`wpp`) in `publish.xml` and `authaddin.json` (or run `scripts/install-addin.sh` / `scripts/install-addin.ps1`), and restart WPS Office.

</details>

---

## CLI & Library Usage

```bash
# NidoOffice Smart Hybrid: parses $...$/$$...$$ LaTeX, keeps editable OMML, promotes complex math to MathType
eqntide-cli paper.docx --profile nidooffice --json --open-nidooffice

# Extract & search equations across .docx folders (including binary MathType OLEs)
eqntide-cli ./papers --search "x^2" --json
eqntide-cli paper.docx --extract --json

# Start the built-in MCP stdio server (9 tools, pair with `nidooffice mcp`)
eqntide-cli --mcp

# Vision OCR an equation screenshot via local Ollama / LM Studio / OpenAI-compatible endpoint
eqntide-cli --from-image formula.png --json

# Generate natural spoken accessibility alt-text & verified JSON for any LaTeX formula
eqntide-cli --alt-text "A^T x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}" --json

# To Modern MathType (default): writes <input>_mathtype.docx or <dir>_mathtype/
eqntide-cli input.docx
eqntide-cli ./my_documents -o ./my_documents_mathtype

# To OMML: legacy and modern MathType -> Word OMML (-r is shorthand for --to omml)
eqntide-cli input.docx --to omml --math-font "Cambria Math"
eqntide-cli mixed.docx -r

# Run the standalone HTTP bridge for Office/WPS add-ins
eqntide-cli --server
```

| Flag / Option | Description |
| --- | --- |
| `<INPUT>` | Source `.docx` file or directory (scanned recursively). Required unless `--server` or `--mcp` is set. |
| `-o, --output <PATH>` | Output `.docx` file or directory path. |
| `--profile <standard\|nidooffice>` | Conversion profile (`nidooffice` enables Smart Hybrid + delimited LaTeX parsing + AlternateContent unwrapping). |
| `--to <mathtype\|omml\|nidooffice>` | Smart conversion target (`hybrid` is an alias for `nidooffice`; default: `mathtype`). |
| `-r, --to-omml` | Shorthand for `--to omml`. |
| `--parse-latex` / `--no-parse-latex` | Scan and convert delimited LaTeX (`$...$`, `$$...$$`, `\(...\)`, `\[...\]`) in plain text paragraphs (on by default for `nidooffice`). |
| `--extract` | Extract equations (OMML, MathType OLE, metafiles, AlternateContent) without modifying files. |
| `--search <QUERY>` | Search equations whose decoded LaTeX matches `QUERY` (implies `--extract`, normalizes spaces and single-token braces). |
| `--json` | Emit structured machine-readable JSON on stdout. |
| `--open-nidooffice` | Open converted single `.docx` directly in NidoOffice when finished. |
| `--mcp` | Start the built-in MCP JSON-RPC 2.0 stdio server (`convert_docx`, `parse_latex_docx`, `extract_equations`, `search_equations`, `audit_docx_equations`, `convert_equation`, `render_equation`, `verify_equation`, `ocr_equation`). |
| `--from-image <IMAGE>` | Transcribe an equation screenshot via local/OpenAI-compatible Vision endpoint (`--vision-url`, `--vision-model`, `--vision-api-key`) with automatic parser-verified retry. |
| `--alt-text <LATEX>` | Print natural spoken accessibility alt-text (or full verified JSON with `--json`) for a LaTeX equation. |
| `--math-font <FONT>` | Font applied to converted OMML runs (`<w:rFonts>`) for OMML / Smart Hybrid targets. |
| `--preview <FORMAT>` | Preview image format for MathType mode: `emf` (vector, default) or `png` (raster). |
| `--font-size <auto\|PT>` | Contextual Auto sizing (default), or a fixed equation size for both targets (`4`–`72` pt). |
| `--omml-fallback` | Keep OMML visible via `mc:AlternateContent` with MathType stored in background (incompatible with `--profile nidooffice`). |
| `-j, --jobs <N>` | Maximum parallel worker threads (default: all CPU cores). |
| `--error-report-dir <DIR>` | Override directory for privacy-safe error report bundles. |
| `-s, --server` | Start local HTTP bridge (`--host 127.0.0.1`, `--port 17890`). |
| `-v, --verbose` / `-q, --quiet` | Increase progress logging or suppress info output. |

### Rust Library (`eqntide`)

```toml
eqntide = { git = "https://github.com/stevedat/eqntide.git", branch = "main" }
```

```rust
use eqntide::{convert, convert_bytes_to_omml_with, ToOmmlOptions};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let summary = convert("document.docx", "document_mathtype.docx")?;
    println!("To Modern MathType: {}/{}", summary.converted, summary.found);

    let docx_bytes = std::fs::read("document.docx")?;
    let opts = ToOmmlOptions { math_font: Some("Cambria Math".into()), ..ToOmmlOptions::default() };
    let (omml_bytes, _) = convert_bytes_to_omml_with(&docx_bytes, &opts)?;
    std::fs::write("document_omml.docx", omml_bytes)?;
    Ok(())
}
```

See `cargo doc --workspace --no-deps --open` for `Options`, `convert_bytes_with`, and low-level `omml` / `mtef` / `ole` codecs.

---

## Building, Testing & Packaging

All platforms need a stable Rust toolchain via [rustup](https://rustup.rs/), Python 3.11+ (for packaging and VBA builders), and Node.js/npm (for WPS tests). `cargo build` targets `eqntide-cli` by default; pass `--workspace` for the full product or `-p eqntide` for the core library.

### Linux (Fedora / Ubuntu / Debian / LMDE)

**1. One-time setup** (includes build headers, `dpkg-deb`, `rpmbuild`, `readelf`, and `podman` for portable builds; no WebKit required):

```bash
# Fedora
sudo dnf install git gcc gcc-c++ make pkgconf-pkg-config python3 binutils dpkg rpm-build podman \
  fontconfig-devel freetype-devel libX11-devel libXi-devel libXrandr-devel libxkbcommon-devel \
  mesa-libGL-devel wayland-devel

# Ubuntu / Debian / LMDE
sudo apt-get update && sudo apt-get install -y git build-essential pkg-config python3 binutils dpkg rpm podman \
  libfontconfig1-dev libfreetype-dev libx11-dev libxi-dev libxrandr-dev libxkbcommon-dev \
  libgl1-mesa-dev libwayland-dev
```

*Runtime requirements:* OpenGL, X11 or Wayland, XDG Desktop Portal, and `zenity`.

**2. Daily build & tests** (runs natively on host):

```bash
cargo build --workspace --release --locked
./tests/run_all.sh --quick   # Rust workspace + conversion matrix + Python + WPS Node tests
```

**3. Distributable packages (`dist/linux/<version>/` -> `.tar.gz`, `.deb`, `.rpm`):**

```bash
python3 scripts/packaging/build_linux_portable.py
python3 scripts/packaging/package_native.py --target x86_64-unknown-linux-gnu --format all
```

- `build_linux_portable.py` auto-detects `podman` or `docker` and compiles inside a pinned AlmaLinux 9 (`glibc 2.34`) container so one universal package runs on Ubuntu 22.04+, Mint 21+, Debian 12+, LMDE 6/7, RHEL/Rocky/AlmaLinux 9+, Fedora, and Arch.
- `package_native.py` enforces `GLIBC <= 2.34` via `readelf` before staging (pass `--allow-host-glibc` only for same-machine test packages). Use `--format portable`, `deb`, `rpm`, or `all`.

### Windows

**1. Prerequisites:** Visual Studio C++ Build Tools + Windows SDK (`.cargo/config.toml` links static CRT), Python 3.11+, and NSIS (`makensis`) for the Setup installer.

**2. Build & tests** (Command Prompt or PowerShell; supports default, `--quick`, and `--visual`):

```bat
py -3 -m pip install -r addins/shared/test-requirements.txt
cargo build --workspace --release --locked
.\tests\run_all.bat --quick
```

**3. Package NSIS Setup (`dist/windows/<version>/eqntide-<version>-windows-x64-setup.exe`):**

```powershell
cargo build --workspace --release --locked --target x86_64-pc-windows-msvc
python scripts/packaging/package_native.py --target x86_64-pc-windows-msvc
$version = python scripts/packaging/package_native.py --print-version
makensis "/DPACKAGE_DIR=$((Resolve-Path "dist/windows/$version").Path)" scripts/packaging/installer.nsi
```

### Cross-Build for Windows on Linux

**1. Prerequisites:** `cargo-xwin` (`cargo install cargo-xwin`), the `x86_64-pc-windows-msvc` Rust target (`rustup target add x86_64-pc-windows-msvc`), LLVM/Clang + `lld`, Python 3.11+, and NSIS (`makensis`).

**2. Build & package NSIS Setup (`dist/windows/<version>/eqntide-<version>-windows-x64-setup.exe`):**

```bash
cargo xwin build --workspace --release --locked --target x86_64-pc-windows-msvc
python3 scripts/packaging/package_native.py --target x86_64-pc-windows-msvc
makensis -DPACKAGE_DIR="$(pwd)/dist/windows/$(python3 scripts/packaging/package_native.py --print-version)" scripts/packaging/installer.nsi
```

### Rebuild Office VBA Add-ins & Releases

Run after editing `addins/word/EqnTide.bas`, `addins/powerpoint/EqnTide.bas`, shared VBA helpers, or embedded Ribbon icons:

```bash
python3 -m pip install -r addins/shared/test-requirements.txt
python3 addins/word/build_dotm.py
python3 addins/powerpoint/build_ppam.py
```

> **CI & release versioning:** Set clean `X.Y.Z` once in root `[workspace.package].version` (all workspace members inherit it). Push `vX.Y.Z` for stable releases or `vX.Y.Z-beta.1` / `vX.Y.Z-rc.1` for prereleases. GitHub Actions (`.github/workflows/ci.yml`, `build-native.yml`, `release.yml`) runs full Rust/Python/WPS/license checks, compiles Linux packages in the pinned AlmaLinux 9 container, smoke-tests `.deb` on Ubuntu 22.04 and Debian 13 (LMDE 7), builds Windows NSIS Setup, and publishes all assets with `SHA256SUMS.txt`.

---

## Architecture & Repository Layout

```text
               .docx: OMML + legacy OLE/WMF/EMF + MathType
                                    |
                    Discover equations in story parts
                                    |
               +--------------------+--------------------+
               |                                         |
     To Modern MathType                               To OMML
    (OMML / OLE / metafile)                      (OLE / metafile MTEF;
               |                                  preserve native OMML)
               v                                         v
      MathNode (MathML AST)                     MathNode (MathML AST)
               |                                         |
   MTEF encode + render previews                     OMML encode
               |                                         |
      Equation.DSMT4 + EMF/PNG                        <m:oMath>
               |                                         |
               +--------------------+--------------------+
                                    |
            Rewrite XML & relationships; prune stale parts; write .docx
```

| Path | Description |
| --- | --- |
| `crates/` | Core conversion engine (`eqntide`), structural editor state (`eqntide-editor`), and local HTTP bridge (`eqntide-bridge`). |
| `apps/` | Command-line tool (`cli/`) and desktop equation editor (`desktop/`). |
| `addins/` | Microsoft Word (`.dotm`), PowerPoint (`.ppam`), and WPS Writer/Presentation JS add-ins plus shared VBA builders. |
| `scripts/` | Portable packaging, release validation, NSIS installer, asset icon generation, and add-in install helpers. |
| `tests/` | Shared fixtures, Python packaging/DOTM tests, WPS Node.js tests, and Bash/Batch test runners. |
| `docs/` | Architecture/coding conventions, testing guide, and known issues. |

## Documentation & Known Issues

- **[docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md):** Host-specific caveats, presentation output limits, software renderer fallback, and workarounds.
- **[docs/TESTING.md](docs/TESTING.md):** Focused regression suites (`run_all.sh --quick` / `--visual`), conversion matrix, and visual layout tests.
- **[docs/CODING_CONVENTIONS.md](docs/CODING_CONVENTIONS.md):** Workspace module layout and coding rules for contributors.

---

## Credits & License

EqnTide builds upon specifications and open-source reference work from:
1. [omml-converter](https://github.com/bohdanbodnarenko/omml-converter) (Bohdan Bodnarenko) — forward `.docx` packaging, OLE CFB, and MTEF 5.0 generation.
2. [mathtypejx](https://github.com/a917470154/mathtypejx) & [mathtype_to_mathml](https://github.com/jure/mathtype_to_mathml) (Jure Triglav) — MTEF v3/v5 decoding, WMF `MTra` extraction, and MathType character mappings.
3. Design Science MTEF v3 & v5 specifications, ECMA-376 (§22.1 OMML), Microsoft OpenType `MATH` table specification, Donald E. Knuth's *The TeXbook* (Appendix G), and W3C MathML Core.
4. [STIX Fonts](https://github.com/stipub/stixfonts), [Nunito](https://github.com/googlefonts/nunito), [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono), [Tabler Icons](https://github.com/tabler/tabler-icons), and [Ayu](https://github.com/ayu-theme/ayu-colors) / [Zed Ayu](https://github.com/zed-industries/zed/tree/main/assets/themes/ayu).

- **Source code:** [MIT License](LICENSE).
- **Bundled fonts, icons & third-party notices:** See [NOTICE](NOTICE).
