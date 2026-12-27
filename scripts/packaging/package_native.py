#!/usr/bin/env python3
"""Package already-built native binaries; never builds or uploads a release."""
import argparse
import os
from pathlib import Path
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import zipfile

from workspace_version import validate_workspace, workspace_version

ROOT = Path(__file__).resolve().parents[2]
VERSION = workspace_version(ROOT)

MAX_LINUX_GLIBC = (2, 34)
MAX_LINUX_GLIBC_LABEL = ".".join(str(part) for part in MAX_LINUX_GLIBC)
ALLOWED_LINUX_DT_NEEDED = {
    "eqntide-cli": frozenset({"libc.so.6", "libm.so.6", "libgcc_s.so.1"}),
    "eqntide-desktop": frozenset(
        {"libc.so.6", "libm.so.6", "libgcc_s.so.1", "libfreetype.so.6", "libfontconfig.so.1"}
    ),
}
DT_NEEDED_RE = re.compile(r"\(NEEDED\)\s+Shared library:\s+\[([^\]]+)\]")
GLIBC_VERSION_NEED_RE = re.compile(r"\bName:\s+GLIBC_([0-9]+(?:\.[0-9]+)+)\b")

# Both package managers run this as root; the helper drops privileges first.
SESSION_POSTINSTALL = """/usr/bin/python3 /usr/lib/eqntide/scripts/install-session-addins.py --package-install || true
"""


def validate_versions(package_version, root=ROOT, metadata=None):
    """Validate inherited versions using the complete Cargo workspace membership."""
    return validate_workspace(root, package_version, metadata=metadata)


def parse_glibc_version(version_str):
    """Parse a dotted GLIBC version label such as '2.34' into an integer tuple."""
    return tuple(int(part) for part in version_str.split("."))


def parse_readelf_output(readelf_text):
    """Extract DT_NEEDED library names and GLIBC version requirements from `readelf -d -V`."""
    needed = set(DT_NEEDED_RE.findall(readelf_text))
    glibc_versions = set(GLIBC_VERSION_NEED_RE.findall(readelf_text))
    return needed, glibc_versions


def validate_linux_elf_abi(
    binary_dir,
    allow_host_glibc=False,
    max_glibc=MAX_LINUX_GLIBC,
    run=None,
    which=None,
):
    """Verify Linux binaries meet the portable GLIBC ceiling and approved DT_NEEDED surface."""
    run_cmd = subprocess.run if run is None else run
    which_cmd = shutil.which if which is None else which
    readelf = which_cmd("readelf")
    if readelf is None:
        raise RuntimeError(
            "Missing 'readelf' in PATH (install binutils) to validate Linux ELF ABI compatibility."
        )
    max_label = ".".join(str(part) for part in max_glibc)
    for name in ("eqntide-cli", "eqntide-desktop"):
        binary = binary_dir / name
        if not binary.is_file():
            raise FileNotFoundError(
                f"Missing built binary '{binary}'. Build portable Linux binaries first "
                "(e.g. `python3 scripts/packaging/build_linux_portable.py`)."
            )
        result = run_cmd(
            [readelf, "-d", "-V", str(binary)],
            capture_output=True,
            text=True,
            check=True,
        )
        needed, glibc_versions = parse_readelf_output(result.stdout)
        unexpected = sorted(needed - ALLOWED_LINUX_DT_NEEDED[name])
        if unexpected:
            raise RuntimeError(
                f"Unexpected DT_NEEDED shared libraries in {name} ({binary}): {', '.join(unexpected)}. "
                f"Approved set: {', '.join(sorted(ALLOWED_LINUX_DT_NEEDED[name]))}."
            )
        exceeding = sorted(
            (ver for ver in glibc_versions if parse_glibc_version(ver) > max_glibc),
            key=parse_glibc_version,
        )
        if exceeding:
            formatted = ", ".join(f"GLIBC_{ver}" for ver in exceeding)
            message = (
                f"Linux binary {name} ({binary}) requires {formatted}, exceeding the portable "
                f"GLIBC_{max_label} ceiling. Build portable Linux binaries with "
                "`python3 scripts/packaging/build_linux_portable.py` before packaging "
                "(or pass `--allow-host-glibc` for local same-machine testing only)."
            )
            if allow_host_glibc:
                print(f"WARNING: {message}", file=sys.stderr)
            else:
                raise RuntimeError(message)


def _is_valid_prerelease_suffix(suffix):
    return bool(suffix) and all(
        bool(ident) and bool(re.fullmatch(r"[0-9A-Za-z-]+", ident))
        for ident in suffix.split(".")
    )


def _git_exact_tag(root=ROOT):
    try:
        result = subprocess.run(
            ["git", "describe", "--tags", "--exact-match", "HEAD"],
            cwd=root,
            capture_output=True,
            text=True,
            check=False,
        )
    except OSError:
        return ""
    if result.returncode != 0:
        return ""
    return result.stdout.strip()


def resolve_release_version(crate_version=VERSION, raw_tag=None, root=ROOT):
    if raw_tag is None:
        raw_tag = (
            os.environ.get("EQNTIDE_BUILD_TAG", "").strip()
            or os.environ.get("GITHUB_REF_NAME", "").strip()
            or _git_exact_tag(root=root)
        )
    candidate = raw_tag.strip()
    if candidate.startswith(("v", "V")):
        candidate = candidate[1:]
    if "-" in candidate:
        core, suffix = candidate.split("-", 1)
        if core == crate_version and _is_valid_prerelease_suffix(suffix):
            return f"{core}-{suffix}"
    return crate_version


def arch_label_for_target(target):
    if target.startswith("x86_64"):
        return "x64"
    if target.startswith("aarch64"):
        return "arm64"
    raise RuntimeError(f"Unsupported target architecture: '{target}'.")


def deb_package_version(crate_version, release_version):
    if release_version == crate_version:
        return crate_version
    _, suffix = release_version.split("-", 1)
    sanitized_suffix = suffix.replace("-", ".")
    return f"{crate_version}~{sanitized_suffix}"


def rpm_version_release(crate_version, release_version):
    if release_version == crate_version:
        return crate_version, "1"
    _, suffix = release_version.split("-", 1)
    sanitized_suffix = suffix.replace("-", ".")
    return crate_version, f"0.{sanitized_suffix}"


def platform_name_for_target(target):
    if "windows" in target:
        return "windows"
    if "apple" in target or "darwin" in target:
        return "macos"
    if "linux" in target:
        return "linux"
    raise RuntimeError(f"Unsupported target platform: '{target}'.")


def output_directory(root, target, version=VERSION):
    return root / platform_name_for_target(target) / version


def windows_installer_config(output, release_version=VERSION, arch_label="x64"):
    (output / "installer-config.nsh").write_text(
        f'!define APP_VERSION "{release_version}"\n!define APP_ARCH "{arch_label}"\n',
        encoding="utf-8",
    )


def validate_macos_binaries(binary_dir, target):
    """Require valid 64-bit Mach-O executables matching the requested Darwin target."""
    cpu = {"aarch64-apple-darwin": 0x0100000C, "x86_64-apple-darwin": 0x01000007}.get(target)
    if cpu is None:
        raise RuntimeError(f"Unsupported macOS target: '{target}'.")
    for name in ("eqntide-cli", "eqntide-desktop"):
        binary = binary_dir / name
        if not binary.is_file():
            raise FileNotFoundError(
                f"Missing built binary '{binary}'. Build with `cargo build --workspace --release --locked --target {target}`."
            )
        with binary.open("rb") as stream:
            header = stream.read(32)
        if len(header) >= 4:
            be_magic = struct.unpack_from(">I", header)[0]
            if be_magic in (0xCAFEBABE, 0xBEBAFECA):
                continue
        if len(header) == 32:
            magic, cpu_type, _cpu_sub, file_type = struct.unpack_from("<4I", header)
            if magic == 0xFEEDFACF and cpu_type == cpu and file_type == 2:
                continue
        raise RuntimeError(f"macOS binary '{binary}' is not a valid Mach-O executable for {target}.")


def macos_info_plist(release_version=VERSION):
    """Build Apple Info.plist bytes for EqnTide.app with icon and eqntide:// URI scheme."""
    return plistlib.dumps(
        {
            "CFBundleDevelopmentRegion": "en",
            "CFBundleDisplayName": "EqnTide",
            "CFBundleExecutable": "eqntide-desktop",
            "CFBundleIconFile": "EqnTide",
            "CFBundleIdentifier": "io.github.stevedat.eqntide",
            "CFBundleInfoDictionaryVersion": "6.0",
            "CFBundleName": "EqnTide",
            "CFBundlePackageType": "APPL",
            "CFBundleShortVersionString": VERSION,
            "CFBundleVersion": release_version,
            "LSMinimumSystemVersion": "13.0",
            "NSHighResolutionCapable": True,
            "CFBundleURLTypes": [
                {
                    "CFBundleTypeRole": "Editor",
                    "CFBundleURLName": "EqnTide Session URI",
                    "CFBundleURLSchemes": ["eqntide"],
                }
            ],
        },
        fmt=plistlib.FMT_XML,
        sort_keys=True,
    )


def macos_readme_text(release_version=VERSION):
    return f"""EqnTide {release_version} for macOS
==================================================

1. Install / Cài đặt:
   Drag EqnTide.app into Applications.
   Kéo EqnTide.app vào thư mục Applications.

2. First Launch (unsigned open-source build) / Mở lần đầu:
   Because this release is not Apple-notarized, clear Gatekeeper quarantine once:
     xattr -cr /Applications/EqnTide.app
   Then open /Applications/EqnTide.app normally.

3. Default Tested Office Suite — NidoOffice:
   - Recommended mode: "NidoOffice Smart" (`--profile nidooffice`) — keeps standard
     formulas as editable native OMML, promotes complex constructs to crisp MathType
     EMF/PNG with automatic spoken alt-text, parses delimited LaTeX ($...$, $$...$$),
     and unwraps <mc:AlternateContent>.
   - Desktop shortcuts: press Ctrl+Shift+K (Cmd+Shift+K) or F1 for the fuzzy Command
     Palette (524+ symbols, Copy Alt-Text, Vision OCR from Image).
   - Built-in MCP Server: `eqntide-cli --mcp` (9 tools; pair with `nidooffice mcp`).
   - Companion workflows (publish-md, import-tex, image-to-table, slides-diagram, qa-redline):
     python3 /Applications/EqnTide.app/Contents/Resources/scripts/nidooffice_companion.py --help

4. Optional CLI & Local Bridge (127.0.0.1:17890):
   bash /Applications/EqnTide.app/Contents/Resources/scripts/install-macos.sh
   (Run with --uninstall to remove the CLI symlink and LaunchAgent.)
"""


def populate_macos_app(app_dir, binary_dir, release_version=VERSION, codesign_bundle=True):
    """Assemble an Apple-standard, codesign-clean EqnTide.app bundle."""
    import importlib.util

    render_spec = importlib.util.spec_from_file_location("render_icons", ROOT / "scripts/assets/render_icons.py")
    render_mod = importlib.util.module_from_spec(render_spec)
    render_spec.loader.exec_module(render_mod)
    if render_mod.check_all() != 0:
        raise RuntimeError("Rendered Tabler PNG icons are out of sync; run python3 scripts/assets/render_icons.py")

    brand_spec = importlib.util.spec_from_file_location("export_brand_icons", ROOT / "scripts/assets/export_brand_icons.py")
    brand_mod = importlib.util.module_from_spec(brand_spec)
    brand_spec.loader.exec_module(brand_mod)
    if brand_mod.check_all() != 0:
        raise RuntimeError("Brand icons (including assets/brand/icon.icns) failed validation.")

    contents = app_dir / "Contents"
    macos_dir = contents / "MacOS"
    resources = contents / "Resources"
    macos_dir.mkdir(parents=True, exist_ok=True)
    resources.mkdir(parents=True, exist_ok=True)

    (contents / "Info.plist").write_bytes(macos_info_plist(release_version))

    for name in ("eqntide-cli", "eqntide-desktop"):
        binary = binary_dir / name
        if not binary.is_file():
            raise FileNotFoundError(
                f"Missing built binary '{binary}'. Build the full workspace first "
                "(e.g. `cargo build --workspace --release --locked`)."
            )
        dst = macos_dir / name
        shutil.copy2(binary, dst)
        dst.chmod(0o755)

    shutil.copy2(ROOT / "assets/brand/icon.icns", resources / "EqnTide.icns")
    shutil.copytree(ROOT / "addins/wps-docs", resources / "wps-addin")
    shutil.copytree(ROOT / "addins/wps-slides", resources / "wps-slides-addin")
    (resources / "word-template").mkdir()
    shutil.copy2(ROOT / "addins/word/EqnTide.dotm", resources / "word-template/EqnTide.dotm")
    (resources / "powerpoint-template").mkdir()
    shutil.copy2(ROOT / "addins/powerpoint/EqnTide.ppam", resources / "powerpoint-template/EqnTide.ppam")
    for name in ("README.md", "LICENSE", "NOTICE"):
        shutil.copy2(ROOT / name, resources / name)
    (resources / "icons").mkdir()
    shutil.copy2(ROOT / "assets/brand/icon.png", resources / "icons/icon.png")
    shutil.copy2(ROOT / "assets/brand/icon.icns", resources / "icons/icon.icns")
    shutil.copy2(ROOT / "assets/icons/sources/tabler/LICENSE.txt", resources / "icons/tabler-LICENSE.txt")
    shutil.copytree(ROOT / "assets/fonts", resources / "fonts", ignore=shutil.ignore_patterns("*.pdf"))
    (resources / "scripts").mkdir()
    for script in ("install-macos.sh", "install-addin.sh", "configure_wps.py"):
        dst_script = resources / "scripts" / script
        shutil.copy2(ROOT / "scripts/install" / script, dst_script)
        if script.endswith(".sh"):
            dst_script.chmod(0o755)
    companion_dst = resources / "scripts" / "nidooffice_companion.py"
    shutil.copy2(ROOT / "scripts/nidooffice/nidooffice_companion.py", companion_dst)
    companion_dst.chmod(0o755)

    if codesign_bundle and sys.platform == "darwin" and shutil.which("codesign"):
        subprocess.run(
            ["codesign", "--force", "--deep", "--sign", "-", str(app_dir)],
            check=True,
        )


def desktop_entry(executable):
    return f"""[Desktop Entry]
Type=Application
Name=EqnTide
Comment=Equation editor, DOCX converter, and Office/WPS bridge
Exec={executable} %u
Icon=eqntide
Terminal=false
Categories=Office;Education;Math;
MimeType=x-scheme-handler/eqntide;
StartupNotify=true
"""


def populate(stage, binary_dir, windows):
    import importlib.util
    render_spec = importlib.util.spec_from_file_location("render_icons", ROOT / "scripts/assets/render_icons.py")
    render_mod = importlib.util.module_from_spec(render_spec)
    render_spec.loader.exec_module(render_mod)
    if render_mod.check_all() != 0:
        raise RuntimeError("Rendered Tabler PNG icons are out of sync; run python3 scripts/assets/render_icons.py")

    suffix = ".exe" if windows else ""
    for name in ("eqntide-cli", "eqntide-desktop"):
        binary = binary_dir / (name + suffix)
        if not binary.is_file():
            raise FileNotFoundError(
                f"Missing built binary '{binary}'. Build the full workspace first "
                "(e.g. `cargo build --workspace --release --locked`)."
            )
        shutil.copy2(binary, stage / (name + suffix))
    shutil.copytree(ROOT / "addins/wps-docs", stage / "wps-addin")
    shutil.copytree(ROOT / "addins/wps-slides", stage / "wps-slides-addin")
    (stage / "word-template").mkdir()
    shutil.copy2(ROOT / "addins/word/EqnTide.dotm", stage / "word-template/EqnTide.dotm")
    (stage / "powerpoint-template").mkdir()
    shutil.copy2(ROOT / "addins/powerpoint/EqnTide.ppam", stage / "powerpoint-template/EqnTide.ppam")
    for name in ("README.md", "LICENSE", "NOTICE"):
        shutil.copy2(ROOT / name, stage / name)
    (stage / "icons").mkdir()
    shutil.copy2(ROOT / "assets/brand/icon.png", stage / "icons/icon.png")
    shutil.copy2(ROOT / "assets/brand/icon.ico", stage / "icons/icon.ico")
    shutil.copy2(ROOT / "assets/icons/sources/tabler/LICENSE.txt", stage / "icons/tabler-LICENSE.txt")
    shutil.copytree(ROOT / "assets/fonts", stage / "fonts", ignore=shutil.ignore_patterns("*.pdf"))
    (stage / "scripts").mkdir()
    for script in ("install-addin.sh", "install-addin.ps1", "install-addin.bat", "uninstall-addin.bat", "install-bridge-service.sh", "configure_wps.py", "install-session-addins.py", "install-bridge-startup.ps1", "install-bridge-startup.bat"):
        shutil.copy2(ROOT / "scripts/install" / script, stage / "scripts" / script)
        if script.endswith('.sh'):
            (stage / "scripts" / script).chmod(0o755)
    shutil.copy2(
        ROOT / "scripts/nidooffice/nidooffice_companion.py",
        stage / "scripts" / "nidooffice_companion.py",
    )
    if not windows:
        (stage / "scripts" / "nidooffice_companion.py").chmod(0o755)
    if windows:
        for script in ("install-session-addins.ps1", "launch-session-setup.vbs"):
            shutil.copy2(ROOT / "scripts/install" / script, stage / "scripts" / script)
        (stage / "install-addins.bat").write_text('@echo off\ncall "%~dp0scripts\\install-addin.bat"\nexit /b %errorlevel%\n')
        shutil.copy2(ROOT / "scripts/install/register-uri.ps1", stage / "register-uri.ps1")
        (stage / "start-server.bat").write_text('@echo off\ncd /d "%~dp0"\nset "EQNTIDE_DESKTOP_BIN=%~dp0eqntide-desktop.exe"\neqntide-cli.exe --server\n')
    else:
        (stage / "eqntide.desktop").write_text(desktop_entry("eqntide-desktop"))
        (stage / "install-user.sh").write_text('''#!/bin/sh
set -eu
app_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$HOME/.local/share/applications"
python3 - "$app_dir" "$HOME/.local/share/applications/eqntide.desktop" <<'PY'
import pathlib, sys
root = pathlib.Path(sys.argv[1]).resolve()
exe = str(root / 'eqntide-desktop')
for c in ('\\\\', '"', '`', '$'):
    exe = exe.replace(c, '\\\\' + c)
text = (root / 'eqntide.desktop').read_text().replace('Exec=eqntide-desktop %u', 'Exec="' + exe + '" %u')
pathlib.Path(sys.argv[2]).write_text(text)
PY
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
xdg-mime default eqntide.desktop x-scheme-handler/eqntide
''')
        (stage / "install-user.sh").chmod(0o755)


def linux_tree(stage, tree):
    lib = tree / "usr/lib/eqntide"
    lib.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(stage, lib)
    bins = tree / "usr/bin"
    bins.mkdir(parents=True)
    for name in ("eqntide-cli", "eqntide-desktop"):
        (bins / name).symlink_to("../lib/eqntide/" + name)
    desktop = tree / "usr/share/applications"
    desktop.mkdir(parents=True)
    (desktop / "eqntide.desktop").write_text(desktop_entry("/usr/bin/eqntide-desktop"))
    # Preserve the desktop-file ID used by existing Tauri URI associations.
    (desktop / "EqnTide.desktop").write_text(desktop_entry("/usr/bin/eqntide-desktop") + "NoDisplay=true\n")
    autostart = tree / "etc/xdg/autostart"
    autostart.mkdir(parents=True)
    (autostart / "eqntide-addins.desktop").write_text("""[Desktop Entry]
Type=Application
Name=EqnTide Background Setup
Exec=/usr/bin/python3 /usr/lib/eqntide/scripts/install-session-addins.py
TryExec=/usr/bin/eqntide-desktop
Terminal=false
NoDisplay=true
X-GNOME-Autostart-enabled=true
""")
    icons = tree / "usr/share/icons/hicolor/128x128/apps"
    icons.mkdir(parents=True)
    shutil.copy2(stage / "icons/icon.png", icons / "eqntide.png")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target")
    parser.add_argument("--print-version", action="store_true", help="Print the resolved release version and exit")
    parser.add_argument("--profile", default="release")
    parser.add_argument("--format", choices=("portable", "deb", "rpm", "dmg", "all"), default="portable")
    parser.add_argument(
        "--allow-host-glibc",
        action="store_true",
        help="Downgrade the Linux GLIBC ceiling check to a warning for local same-machine testing only",
    )
    parser.add_argument("--output", type=Path, default=ROOT / "dist", help="Output root; packages go under <root>/<platform>/<version>/")
    args = parser.parse_args()
    validate_versions(VERSION)
    release_version = resolve_release_version(VERSION)
    if args.print_version:
        print(release_version)
        return
    if not args.target:
        parser.error("--target is required when packaging")
    try:
        platform_label = platform_name_for_target(args.target)
    except RuntimeError as error:
        parser.error(str(error))
    windows = platform_label == "windows"
    macos = platform_label == "macos"
    arch_label = arch_label_for_target(args.target)
    if macos:
        if args.format in ("deb", "rpm"):
            parser.error(f"Format '--format {args.format}' is only supported on Linux targets.")
        if args.format in ("dmg", "all") and shutil.which("hdiutil") is None:
            parser.error(
                "Missing packaging tools in PATH: hdiutil. "
                "Run macOS DMG packaging on macOS or use --format portable for TAR.GZ only."
            )
    elif not windows:
        if args.format == "dmg":
            parser.error("Format '--format dmg' is only supported on macOS targets.")
        missing_tools = [
            tool for tool, formats in (("dpkg-deb", ("deb", "all")), ("rpmbuild", ("rpm", "all")))
            if args.format in formats and shutil.which(tool) is None
        ]
        if missing_tools:
            parser.error(
                f"Missing packaging tools in PATH: {', '.join(missing_tools)}. "
                "Install dpkg for DEB and rpm-build/rpm for RPM, "
                "or use --format portable for TAR.GZ only."
            )
    binary_dir = ROOT / "target" / args.target / args.profile
    if not binary_dir.exists():
        binary_dir = ROOT / "target" / args.profile
    if macos:
        validate_macos_binaries(binary_dir, args.target)
    elif not windows:
        validate_linux_elf_abi(binary_dir, allow_host_glibc=args.allow_host_glibc)
    args.output = output_directory(args.output, args.target, release_version)
    args.output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="eqntide-package-") as temp:
        temp = Path(temp)
        label = f"eqntide-{release_version}-{platform_label}-{arch_label}"
        if macos:
            app_dir = temp / "EqnTide.app"
            populate_macos_app(app_dir, binary_dir, release_version)
            if args.format in ("portable", "all"):
                archive = args.output / f"{label}.tar.gz"
                with tarfile.open(archive, "w:gz") as file:
                    file.add(app_dir, arcname="EqnTide.app")
                print(archive)
            if args.format in ("dmg", "all"):
                dmg_stage = temp / "dmg-stage"
                dmg_stage.mkdir()
                shutil.copytree(app_dir, dmg_stage / "EqnTide.app", symlinks=True)
                (dmg_stage / "Applications").symlink_to("/Applications")
                (dmg_stage / "README-macOS.txt").write_text(
                    macos_readme_text(release_version),
                    encoding="utf-8",
                )
                dmg_output = args.output / f"{label}.dmg"
                subprocess.run(
                    [
                        "hdiutil",
                        "create",
                        "-volname",
                        f"EqnTide {release_version}",
                        "-srcfolder",
                        str(dmg_stage),
                        "-ov",
                        "-format",
                        "UDZO",
                        str(dmg_output),
                    ],
                    check=True,
                )
                print(dmg_output)
            return
        stage = temp / label
        stage.mkdir()
        populate(stage, binary_dir, windows)
        if windows:
            windows_stage = args.output / "windows-stage"
            if windows_stage.exists():
                shutil.rmtree(windows_stage)
            shutil.copytree(stage, windows_stage)
            windows_installer_config(args.output, release_version, arch_label)
            print(windows_stage)
            return
        if args.format in ("portable", "all"):
            archive = args.output / (label + ".tar.gz")
            with tarfile.open(archive, "w:gz") as file:
                file.add(stage, arcname=label)
            print(archive)
        if args.format in ("deb", "all"):
            tree = temp / "deb"
            linux_tree(stage, tree)
            control = tree / "DEBIAN"
            control.mkdir()
            deb_arch = "amd64" if args.target.startswith("x86_64") else "arm64"
            deb_ver = deb_package_version(VERSION, release_version)
            (control / "control").write_text(
                f"Package: eqntide\nVersion: {deb_ver}\nArchitecture: {deb_arch}\nMaintainer: EqnTide contributors\n"
                "Conflicts: eqn-tide, eqntide-native-preview\n"
                "Replaces: eqn-tide, eqntide-native-preview\n"
                "Provides: eqn-tide, eqntide-native-preview\n"
                f"Depends: libc6 (>= {MAX_LINUX_GLIBC_LABEL}), libgcc-s1, libgl1, libx11-6, libxcb1, libxkbcommon0, libwayland-client0, libfontconfig1, libfreetype6, libdbus-1-3, xdg-desktop-portal, zenity, python3\n"
                "Description: EqnTide native Rust equation editor, DOCX converter, and Office/WPS bridge\n"
            )
            (control / "postinst").write_text('#!/bin/sh\nset -e\nif [ "$1" = configure ]; then\n' + SESSION_POSTINSTALL + 'fi\nexit 0\n')
            (control / "postinst").chmod(0o755)
            (control / "prerm").write_text('#!/bin/sh\ncase "$1" in remove|deconfigure)\n/usr/bin/python3 /usr/lib/eqntide/scripts/install-session-addins.py --package-remove || true\n;;\nesac\nexit 0\n')
            (control / "prerm").chmod(0o755)
            deb_output = args.output / f"{label}.deb"
            subprocess.run(["dpkg-deb", "--build", "--root-owner-group", str(tree), str(deb_output)], check=True)
            print(deb_output)
        if args.format in ("rpm", "all"):
            tree = temp / "rpm-tree"
            linux_tree(stage, tree)
            top = temp / "rpmbuild"
            for name in ("BUILD", "BUILDROOT", "RPMS", "SOURCES", "SPECS", "SRPMS"):
                (top / name).mkdir(parents=True)
            rpm_ver, rpm_rel = rpm_version_release(VERSION, release_version)
            spec = top / "SPECS/eqntide.spec"
            spec.write_text(f"""Name: eqntide
Version: {rpm_ver}
Release: {rpm_rel}
Summary: Native Rust equation editor, DOCX converter, and Office/WPS bridge
License: MIT
Provides: eqn-tide = %{{version}}-%{{release}}
Provides: eqntide-native-preview = %{{version}}-%{{release}}
Obsoletes: eqn-tide <= %{{version}}-%{{release}}
Obsoletes: eqntide-native-preview
Requires: libX11.so.6()(64bit), libxcb.so.1()(64bit), libxkbcommon.so.0()(64bit), libwayland-client.so.0()(64bit), libwayland-cursor.so.0()(64bit), libwayland-egl.so.1()(64bit), libGL.so.1()(64bit), libdbus-1.so.3()(64bit), xdg-desktop-portal, zenity, python3
# Keep ELF dependency generation enabled for libc/libgcc ABI requirements.
# SONAME capabilities also cover dynamically loaded UI libraries regardless
# of distribution-specific package names (e.g. Fedora 45 split Wayland).
%description
EqnTide equation editor, DOCX conversion tools, and Office/WPS add-in bridge.
%install
mkdir -p %{{buildroot}}
cp -a {tree}/usr {tree}/etc %{{buildroot}}/
%post
{SESSION_POSTINSTALL}
%preun
if [ "$1" -eq 0 ]; then
/usr/bin/python3 /usr/lib/eqntide/scripts/install-session-addins.py --package-remove || true
fi
%files
/etc/xdg/autostart/eqntide-addins.desktop
/usr/bin/eqntide-cli
/usr/bin/eqntide-desktop
/usr/lib/eqntide
/usr/share/applications/eqntide.desktop
/usr/share/applications/EqnTide.desktop
/usr/share/icons/hicolor/128x128/apps/eqntide.png
""")
            subprocess.run(["rpmbuild", "-bb", "--define", f"_topdir {top}", "--define", "_build_id_links none", str(spec)], check=True)
            rpm_output = args.output / f"{label}.rpm"
            built_rpms = list((top / "RPMS").rglob("*.rpm"))
            if not built_rpms:
                raise RuntimeError("rpmbuild completed without producing an .rpm package")
            shutil.copy2(built_rpms[0], rpm_output)
            print(rpm_output)


if __name__ == "__main__":
    main()
