"""Check installed/portable paths without installing into the user's profile."""
import importlib.util
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPTS_DIR = ROOT / "scripts/install"
PACKAGING_DIR = ROOT / "scripts/packaging"
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))
if str(PACKAGING_DIR) not in sys.path:
    sys.path.insert(0, str(PACKAGING_DIR))

spec = importlib.util.spec_from_file_location("package_native", PACKAGING_DIR / "package_native.py")
pack = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pack)


class NativeIntegration(unittest.TestCase):
    def stage(self, root, windows):
        binaries = root / "bin"
        binaries.mkdir()
        for name in ("eqntide-cli", "eqntide-desktop"):
            file = binaries / (name + (".exe" if windows else ""))
            file.write_bytes(b"test executable")
            file.chmod(0o755)
        stage = root / "portable folder"
        stage.mkdir()
        pack.populate(stage, binaries, windows)
        return stage

    def test_windows_installer_inputs_and_uri_target_exist(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = self.stage(Path(tmp), True)
            self.assertIn("eqntide-desktop.exe", (stage / "register-uri.ps1").read_text())
            self.assertIn("EQNTIDE_DESKTOP_BIN=", (stage / "start-server.bat").read_text())
            installer = (pack.ROOT / "scripts/packaging/installer.nsi").read_text()
            self.assertIn(r'OutFile "${PACKAGE_DIR}\eqntide-${APP_VERSION}-windows-${APP_ARCH}-setup.exe"', installer)
            icons = re.findall(r'^!define MUI_(?:UN)?ICON "([^"]+)"', installer, re.M)
            self.assertEqual(len(icons), 2)
            for icon in icons:
                prefix = '${PACKAGE_DIR}\\windows-stage\\'
                self.assertTrue(icon.startswith(prefix), icon)
                self.assertTrue((stage / icon.removeprefix(prefix).replace('\\', '/')).is_file(), icon)
            for path in re.findall(r'^\s*File(?: /r)? "\$\{PACKAGE_DIR\}\\windows-stage\\([^"]+)"', installer, re.M):
                path = path.replace("\\", "/")
                self.assertTrue(list(stage.glob(path)), path)
            self.assertNotIn("src-tauri", installer)
            self.assertFalse((stage / "word-addin").exists())
            self.assertIn(r'RMDir /r "$LOCALAPPDATA\EqnTide"', installer)
            self.assertIn(r'RMDir /r "$LOCALAPPDATA\eqntide\EqnTide"', installer)
            self.assertIn("addin_uninstall_retry:", installer)
            self.assertIn("Close Microsoft Word, PowerPoint, and WPS Office", installer)
            self.assertIn(r'Delete "$APPDATA\Microsoft\AddIns\EqnTide.ppam"', installer)
            self.assertIn(r'DeleteRegKey HKCU "Software\Microsoft\Office\16.0\PowerPoint\AddIns\EqnTide"', installer)
            self.assertIn(r'RMDir /r "$APPDATA\Kingsoft\wps\jsaddons\EqnTideSlides"', installer)
            self.assertIn(r'RMDir /r "$APPDATA\Kingsoft\wps\jsaddons\EqnTideSlides_1.0.0"', installer)
            self.assertIn(r'RMDir /r "$INSTDIR\wps-slides-addin"', installer)
            self.assertIn(r'RMDir /r "$INSTDIR\powerpoint-template"', installer)
            template = stage / "word-template/EqnTide.dotm"
            import zipfile
            with zipfile.ZipFile(template) as archive:
                self.assertIn("word/vbaProject.bin", archive.namelist())
                self.assertIn("customUI/customUI14.xml", archive.namelist())
            ppt_template = stage / "powerpoint-template/EqnTide.ppam"
            self.assertTrue(ppt_template.is_file())
            with zipfile.ZipFile(ppt_template) as archive:
                self.assertIn("ppt/presentation.xml", archive.namelist())
                self.assertIn("ppt/vbaProject.bin", archive.namelist())
                self.assertIn("customUI/customUI14.xml", archive.namelist())
            self.assertTrue((stage / "wps-slides-addin/main.js").is_file())
            self.assertTrue((stage / "wps-slides-addin/index.html").is_file())
            self.assertTrue((stage / "wps-slides-addin/ribbon.xml").is_file())
            for source_host, installed_host in [("wps-docs", "wps-addin"), ("wps-slides", "wps-slides-addin")]:
                source_root = ROOT / "addins" / source_host
                expected = {path.relative_to(source_root) for path in source_root.rglob("*") if path.is_file()}
                actual = {path.relative_to(stage / installed_host) for path in (stage / installed_host).rglob("*") if path.is_file()}
                self.assertEqual(actual, expected)
                for relative in expected:
                    self.assertEqual((stage / installed_host / relative).read_bytes(), (source_root / relative).read_bytes())

            ps = (stage / "scripts/install-addin.ps1").read_text()
            self.assertIn("word-template\\EqnTide.dotm", ps)
            self.assertIn("powerpoint-template\\EqnTide.ppam", ps)
            self.assertIn("wps-slides-addin", ps)
            self.assertIn("EqnTideSlides", ps)
            self.assertIn("PowerPoint\\AddIns\\EqnTide", ps)
            self.assertIn("AutoLoad", ps)
            self.assertNotIn("Set-ItemProperty", ps)
            self.assertNotIn("CheckNetIsolation.exe", ps)
            bat_uninstall = (stage / "scripts/uninstall-addin.bat").read_text()
            self.assertIn(r"HKCU\Software\Classes\eqntide", bat_uninstall)
            self.assertEqual(
                (stage / "scripts/install-bridge-startup.bat").read_bytes(),
                (SCRIPTS_DIR / "install-bridge-startup.bat").read_bytes(),
            )
            for script in ("install-session-addins.ps1", "launch-session-setup.vbs"):
                self.assertEqual(
                    (stage / "scripts" / script).read_bytes(),
                    (SCRIPTS_DIR / script).read_bytes(),
                )
            self.assertEqual(
                (stage / "register-uri.ps1").read_bytes(),
                (SCRIPTS_DIR / "register-uri.ps1").read_bytes(),
            )

    def test_windows_all_user_nsis_configuration_legacy_retirement_and_restart(self):
        installer = (pack.ROOT / "scripts/packaging/installer.nsi").read_text(encoding="utf-8")

        # 64-bit all-user NSIS configuration
        self.assertIn('RequestExecutionLevel admin', installer)
        self.assertNotIn('RequestExecutionLevel user', installer)
        self.assertIn(r'InstallDir "$PROGRAMFILES64\EqnTide"', installer)
        self.assertNotIn(r'InstallDir "$LOCALAPPDATA\Programs\EqnTide"', installer)
        self.assertIn(
            r'InstallDirRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\EqnTide" "InstallLocation"',
            installer,
        )
        self.assertIn(r'IfFileExists "$WINDIR\sysnative\WindowsPowerShell\v1.0\powershell.exe"', installer)
        self.assertNotIn('WriteRegStr HKCU', installer)

        # Machine-wide HKLM protocol, uninstall metadata, and per-user login hook
        self.assertIn(r'WriteRegStr HKLM "Software\Classes\eqntide" "" "URL:EqnTide Protocol"', installer)
        self.assertIn(
            r"""WriteRegStr HKLM "Software\Classes\eqntide\shell\open\command" "" '$\"$INSTDIR\eqntide-desktop.exe$\" $\"%1$\"'""",
            installer,
        )
        self.assertIn(r'WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\EqnTide" "InstallLocation" "$INSTDIR"', installer)
        self.assertIn(
            r"""WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\EqnTide" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'""",
            installer,
        )
        self.assertIn(
            r"""WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "EqnTideSession" 'wscript.exe "$INSTDIR\scripts\launch-session-setup.vbs"'""",
            installer,
        )

        # De-elevated relaunch from Finish page (unchecked by default) and silent /RESTART flag
        self.assertIn('!define MUI_FINISHPAGE_RUN_FUNCTION LaunchDesktopAsUser', installer)
        self.assertIn('!define MUI_FINISHPAGE_RUN_NOTCHECKED', installer)
        self.assertLess(
            installer.index('!define MUI_FINISHPAGE_RUN_NOTCHECKED'),
            installer.index('!insertmacro MUI_PAGE_FINISH'),
        )
        self.assertNotIn(r'!define MUI_FINISHPAGE_RUN "$INSTDIR\eqntide-desktop.exe"', installer)
        self.assertIn(r"""Exec '"$WINDIR\explorer.exe" "$INSTDIR\eqntide-desktop.exe"'""", installer)
        self.assertIn('${GetParameters} $0', installer)
        self.assertIn('${GetOptions} $0 "/RESTART" $1', installer)
        self.assertIn('IfSilent 0 +2\n            Call LaunchDesktopAsUser', installer)

        # Every MessageBox must declare /SD so silent /S installs/uninstalls never block
        for line in installer.splitlines():
            if "MessageBox " in line and not line.lstrip().startswith(";"):
                self.assertIn("/SD ", line, line)

        # Verify section-level shell/registry contexts and safe $APPDATA scoping
        sec01 = installer.split('Section "MainSection" SEC01', 1)[1].split('SectionEnd', 1)[0]
        uninstall = installer.split('Section "Uninstall"', 1)[1].split('SectionEnd', 1)[0]
        on_init = installer.split('Function .onInit', 1)[1].split('FunctionEnd', 1)[0]
        un_on_init = installer.split('Function un.onInit', 1)[1].split('FunctionEnd', 1)[0]

        for block_name, block in (("onInit", on_init), ("un.onInit", un_on_init), ("SEC01", sec01), ("Uninstall", uninstall)):
            self.assertIn('SetRegView 64', block, block_name)
            self.assertIn('SetShellVarContext all', block, block_name)

        # Legacy <= v1.10.0 per-user retirement must preserve %APPDATA%\eqntide\EqnTide\config\
        self.assertIn(r'-BaseDir "$LOCALAPPDATA\Programs\EqnTide" -Stop -IncludeDesktop', sec01)
        self.assertIn(r'DeleteRegKey HKCU "Software\Classes\eqntide"', sec01)
        self.assertIn(r'DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\EqnTide"', sec01)
        self.assertIn(r'${If} $INSTDIR != "$LOCALAPPDATA\Programs\EqnTide"', sec01)
        self.assertIn(r'RMDir /r "$LOCALAPPDATA\Programs\EqnTide"', sec01)
        self.assertNotIn(r'$appdata\eqntide', installer.lower())

        # Every $APPDATA path deletion/removal must execute while SetShellVarContext current is active
        # and restore SetShellVarContext all afterward.
        for block_name, block in (("SEC01", sec01), ("Uninstall", uninstall)):
            context = "all"
            for line in block.splitlines():
                stripped = line.strip()
                if stripped == "SetShellVarContext current":
                    context = "current"
                elif stripped == "SetShellVarContext all":
                    context = "all"
                elif "$APPDATA" in stripped and not stripped.startswith(";"):
                    self.assertEqual(context, "current", f"{block_name}: $APPDATA used under SetShellVarContext {context}: {stripped}")
            self.assertEqual(context, "all", f"{block_name} must end with SetShellVarContext all")

        # Uninstaller cleans HKLM keys and All Users shortcuts while running under all-user context
        self.assertIn(r'DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "EqnTideSession"', uninstall)
        self.assertIn(r'DeleteRegKey HKLM "Software\Classes\eqntide"', uninstall)
        self.assertIn(r'DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\EqnTide"', uninstall)

    def test_windows_session_setup_and_all_user_powershell_helpers(self):
        session_ps = (SCRIPTS_DIR / "install-session-addins.ps1").read_text(encoding="utf-8")
        launcher_vbs = (SCRIPTS_DIR / "launch-session-setup.vbs").read_text(encoding="utf-8")
        bridge_ps = (SCRIPTS_DIR / "install-bridge-startup.ps1").read_text(encoding="utf-8")
        uri_ps = (SCRIPTS_DIR / "register-uri.ps1").read_text(encoding="utf-8")

        # Hidden VBS launcher runs install-session-addins.ps1 without flashing a console
        self.assertIn('install-session-addins.ps1', launcher_vbs)
        self.assertIn('-WindowStyle Hidden', launcher_vbs)
        self.assertIn('Run cmd, 0, False', launcher_vbs)

        # Per-user session setup script: idempotent stamp, WPS 1.0.0 paths, legacy cleanup, no service
        self.assertIn("session-setup-stamp.txt", session_ps)
        self.assertIn("$Version|$BaseDir", session_ps)
        self.assertIn("$null -ne $RawStamp", session_ps)
        self.assertIn("Move-Item -LiteralPath $TempStamp -Destination $StampFile -Force", session_ps)
        self.assertIn(r"Microsoft\Word\STARTUP\EqnTide.dotm", session_ps)
        self.assertIn(r"Microsoft\AddIns\EqnTide.ppam", session_ps)
        self.assertIn(r"EqnTide_1.0.0\main.js", session_ps)
        self.assertIn(r"EqnTideSlides_1.0.0\main.js", session_ps)
        self.assertIn(r"HKCU:\Software\Classes\eqntide", session_ps)
        self.assertIn(r"Startup\EqnTide Bridge.vbs", session_ps)
        self.assertIn(r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\EqnTide", session_ps)
        self.assertIn("& $BridgeScript -BaseDir $BaseDir -NoStartup", session_ps)

        # WOW64-safe 64-bit Program Files + HKLM Registry64 handling across all 3 scripts
        for name, script in (
            ("install-session-addins.ps1", session_ps),
            ("install-bridge-startup.ps1", bridge_ps),
            ("register-uri.ps1", uri_ps),
        ):
            self.assertIn("$env:ProgramW6432", script, name)
            self.assertIn("[Microsoft.Win32.RegistryView]::Registry64", script, name)
            self.assertNotIn("New-Service", script, name)
            self.assertNotIn("sc.exe", script.lower(), name)

        # Bridge startup script skips duplicate per-user Startup VBS in all-user installs & quotes spaces
        self.assertIn("[switch]$NoStartup", bridge_ps)
        self.assertIn("Test-AllUserInstall", bridge_ps)
        self.assertIn('''('"' + $PSCommandPath + '"')''', bridge_ps)
        self.assertIn('''('"' + $BaseDir + '"')''', bridge_ps)

        # URI registration script targets HKLM when elevated under Program Files and clears stale HKCU
        self.assertIn("[switch]$AllUsers", uri_ps)
        self.assertIn("Set-HklmUriProtocol", uri_ps)
        self.assertIn("Remove-HklmUriProtocol", uri_ps)
        self.assertIn("""$CommandValue = '"' + $Exe + '" "%1"'""", uri_ps)

    def test_windows_nsis_compiles_without_warnings_when_makensis_is_available(self):
        import shutil
        makensis = shutil.which("makensis")
        if makensis is None:
            self.skipTest("makensis not installed")
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            stage = self.stage(base, True)
            pkg = base / "pkg"
            shutil.copytree(stage, pkg / "windows-stage")
            pack.windows_installer_config(pkg, pack.VERSION, "x64")
            flag = "/" if sys.platform == "win32" else "-"
            result = subprocess.run(
                [makensis, f"{flag}WX", f"{flag}DPACKAGE_DIR={pkg}", str(PACKAGING_DIR / "installer.nsi")],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(result.stderr.strip(), "")
            output_exe = pkg / f"eqntide-{pack.VERSION}-windows-x64-setup.exe"
            self.assertTrue(output_exe.is_file())
            self.assertGreater(output_exe.stat().st_size, 0)

    def test_staged_fonts_exclude_pdfs_and_keep_licenses(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = self.stage(Path(tmp), False)
            fonts_dir = stage / "fonts"
            self.assertEqual(list(fonts_dir.rglob("*.pdf")), [])
            self.assertTrue((fonts_dir / "stixfonts-2.13b171/STIXTwoMath-Regular.ttf").is_file())
            self.assertTrue((fonts_dir / "stixfonts-2.13b171/OFL.txt").is_file())
            self.assertTrue((fonts_dir / "Nunito/Nunito-Regular.ttf").is_file())
            self.assertTrue((fonts_dir / "Nunito/OFL.txt").is_file())
            self.assertTrue((fonts_dir / "JetBrainsMono-2.304/JetBrainsMonoNL-Regular.ttf").is_file())
            self.assertFalse((fonts_dir / "JetBrainsMono-2.304/JetBrainsMono-Regular.ttf").exists())
            self.assertTrue((fonts_dir / "JetBrainsMono-2.304/OFL.txt").is_file())

    def test_windows_repack_stages_installer_only_and_removes_stale_web_payload(self):
        from unittest.mock import patch
        import shutil
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            stage = self.stage(base, True)
            output = base / 'out'
            version_dir = output / 'windows' / pack.VERSION
            stale = version_dir / 'windows-stage/word-addin'
            stale.mkdir(parents=True)
            (stale / 'manifest.xml').write_text('obsolete')
            def populate(target, binary_dir, windows):
                shutil.copytree(stage, target, dirs_exist_ok=True)
            with patch.object(pack, 'resolve_release_version', return_value=pack.VERSION), patch.object(pack, 'populate', side_effect=populate), patch.object(sys, 'argv', ['package_native.py', '--target', 'x86_64-pc-windows-msvc', '--output', str(output)]):
                pack.main()
            self.assertFalse(stale.exists())
            config = (version_dir / 'installer-config.nsh').read_text()
            self.assertIn(f'!define APP_VERSION "{pack.VERSION}"', config)
            self.assertIn('!define APP_ARCH "x64"', config)
            self.assertFalse((version_dir / 'README-WINDOWS.txt').exists())
            self.assertEqual(list(version_dir.glob('*.zip')), [])
            self.assertTrue((version_dir / 'windows-stage/word-template/EqnTide.dotm').exists())
            self.assertTrue((version_dir / 'windows-stage/powerpoint-template/EqnTide.ppam').exists())
            self.assertTrue((version_dir / 'windows-stage/wps-addin/main.js').exists())
            self.assertTrue((version_dir / 'windows-stage/wps-slides-addin/main.js').exists())

    def test_outputs_are_isolated_by_platform_and_version(self):
        from unittest.mock import patch
        import shutil
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            fixture = self.stage(base, False)
            output = base / 'custom output'
            def populate(target, binary_dir, windows):
                shutil.copytree(fixture, target, dirs_exist_ok=True)
            linux_archives = []
            for version in ('1.2.3', '1.3.0', '1.3.0-beta.1'):
                with patch.object(pack, 'validate_versions'), patch.object(pack, 'validate_linux_elf_abi'), patch.object(pack, 'VERSION', '1.3.0' if 'beta' in version else version), patch.object(pack, 'resolve_release_version', return_value=version), patch.object(pack, 'populate', side_effect=populate), patch.object(sys, 'argv', ['package_native.py', '--target', 'x86_64-unknown-linux-gnu', '--output', str(output)]):
                    pack.main()
                folder = output / 'linux' / version
                archive = folder / f'eqntide-{version}-linux-x64.tar.gz'
                self.assertTrue(archive.is_file(), archive)
                linux_archives.append((archive, archive.read_bytes()))

                with patch.object(pack, 'validate_versions'), patch.object(pack, 'VERSION', '1.3.0' if 'beta' in version else version), patch.object(pack, 'resolve_release_version', return_value=version), patch.object(pack, 'populate', side_effect=populate), patch.object(sys, 'argv', ['package_native.py', '--target', 'x86_64-pc-windows-msvc', '--output', str(output)]):
                    pack.main()
                win_folder = output / 'windows' / version
                self.assertIn(f'!define APP_VERSION "{version}"', (win_folder / 'installer-config.nsh').read_text())
                self.assertEqual(list(win_folder.glob('*.zip')), [])
            for archive, content in linux_archives:
                self.assertEqual(archive.read_bytes(), content)
            self.assertFalse((output / 'windows-stage').exists())

    def test_resolve_release_version_handles_tags_and_fallbacks(self):
        self.assertEqual(pack.resolve_release_version('1.2.3', 'v1.2.3-beta.1'), '1.2.3-beta.1')
        self.assertEqual(pack.resolve_release_version('1.2.3', 'V1.2.3-rc.2'), '1.2.3-rc.2')
        self.assertEqual(pack.resolve_release_version('1.2.3', 'v1.2.3'), '1.2.3')
        self.assertEqual(pack.resolve_release_version('1.2.3', 'v1.2.4-beta.1'), '1.2.3')
        self.assertEqual(pack.resolve_release_version('1.2.3', 'main'), '1.2.3')
        self.assertEqual(pack.resolve_release_version('1.2.3', 'v1.2.3-'), '1.2.3')
        self.assertEqual(pack.resolve_release_version('1.2.3', 'v1.2.3-beta+meta'), '1.2.3')
        self.assertEqual(pack.deb_package_version('1.2.3', '1.2.3-beta.1'), '1.2.3~beta.1')
        self.assertEqual(pack.rpm_version_release('1.2.3', '1.2.3-beta.1'), ('1.2.3', '0.beta.1'))
        self.assertEqual(pack.rpm_version_release('1.2.3', '1.2.3'), ('1.2.3', '1'))

    def test_validate_versions_rejects_prerelease_base(self):
        pack.validate_versions(pack.VERSION)
        with self.assertRaises(RuntimeError):
            pack.validate_versions(pack.VERSION + '-beta.1')

    def test_repo_skills_follow_agent_skills_spec(self):
        for skill_name in ('eqntide-release', 'eqntide-precommit'):
            skill_path = ROOT / f'.agents/skills/{skill_name}/SKILL.md'
            text = skill_path.read_text(encoding='utf-8')
            self.assertTrue(text.startswith(f'---\nname: {skill_name}\ndescription: '), skill_path)

    def test_linux_wayland_adwaita_csd_dependencies_and_packaging_metadata(self):
        import tomllib

        desktop_manifest = tomllib.loads((ROOT / "apps/desktop/Cargo.toml").read_text(encoding="utf-8"))
        shared_winit = desktop_manifest["dependencies"]["winit"]
        self.assertIs(shared_winit.get("default-features"), False)
        self.assertEqual(shared_winit.get("features", []), [])

        linux_winit = desktop_manifest["target"]['cfg(target_os = "linux")']["dependencies"]["winit"]
        self.assertIs(linux_winit.get("default-features"), False)
        self.assertIn("wayland-csd-adwaita-crossfont", linux_winit["features"])
        self.assertNotIn("wayland-csd-adwaita", linux_winit["features"])

        cargo_lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
        self.assertNotIn('name = "ab_glyph"', cargo_lock)
        self.assertNotIn('name = "ttf-parser"', cargo_lock)
        self.assertIn('name = "sctk-adwaita"', cargo_lock)
        self.assertIn('name = "crossfont"', cargo_lock)

        deny_config = tomllib.loads((ROOT / "deny.toml").read_text(encoding="utf-8"))
        self.assertNotIn("MPL-2.0", deny_config["licenses"]["allow"])
        mpl_exceptions = [
            exc["name"]
            for exc in deny_config["licenses"].get("exceptions", [])
            if "MPL-2.0" in exc.get("allow", [])
        ]
        self.assertEqual(mpl_exceptions, ["dwrote"])

        ci_workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertIn("libfontconfig1-dev", ci_workflow)
        self.assertIn("libfreetype-dev", ci_workflow)

        build_workflow = (ROOT / ".github/workflows/build-native.yml").read_text(encoding="utf-8")
        self.assertIn("build_linux_portable.py", build_workflow)
        containerfile = (PACKAGING_DIR / "linux-build.Containerfile").read_text(encoding="utf-8")
        self.assertIn("fontconfig-devel", containerfile)
        self.assertIn("freetype-devel", containerfile)

        package_script = (PACKAGING_DIR / "package_native.py").read_text(encoding="utf-8")
        depends_match = re.search(r'"Depends: ([^"\\]+)\\n"', package_script)
        self.assertIsNotNone(depends_match)
        deb_depends = [item.strip() for item in depends_match.group(1).split(",")]
        self.assertIn("libfontconfig1", deb_depends)
        self.assertIn("libfreetype6", deb_depends)

    @unittest.skipIf(sys.platform == 'win32', 'Linux systemd installer')
    def test_portable_service_resolves_bundled_executables(self):
        if sys.platform != 'linux':
            self.skipTest('Linux systemd installer')
        with tempfile.TemporaryDirectory() as tmp:
            stage = self.stage(Path(tmp), False)
            result = subprocess.run(["bash", str(stage / "scripts/install-bridge-service.sh"), "--print-unit"], capture_output=True, text=True, check=True)
            self.assertIn(f'ExecStart="{stage}/eqntide-cli" --server', result.stdout)
            self.assertIn(f'EQNTIDE_DESKTOP_BIN={stage}/eqntide-desktop', result.stdout)
            self.assertNotIn("target/release", result.stdout)
            self.assertTrue((stage / "scripts/install-addin.sh").is_file())


class WpsConfig(unittest.TestCase):
    def test_install_uninstall_preserve_other_addins(self):
        import configure_wps
        import json
        import xml.etree.ElementTree as ET
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / 'publish.xml').write_text(
                '<jsplugins>'
                '<jsplugin name="Other" type="wps" url="other/"/>'
                '<jsplugin name="OtherSlides" type="wpp" url="other-slides/"/>'
                '</jsplugins>'
            )
            (root / 'authaddin.json').write_text(json.dumps({
                'wps': {'namelist': 'Other', 'Other': {'mode': 2}},
                'wpp': {'namelist': 'OtherSlides', 'OtherSlides': {'mode': 3}},
            }))
            configure_wps.configure(root)
            configure_wps.configure(root)
            nodes = list(ET.parse(root / 'publish.xml').getroot())
            self.assertEqual(len([n for n in nodes if n.get('name') == 'Other']), 1)
            self.assertEqual(len([n for n in nodes if n.get('name') == 'OtherSlides']), 1)
            wps_nodes = [n for n in nodes if n.get('name') == 'EqnTide']
            wpp_nodes = [n for n in nodes if n.get('name') == 'EqnTideSlides']
            self.assertEqual(len(wps_nodes), 1)
            self.assertEqual(wps_nodes[0].get('type'), 'wps')
            self.assertEqual(wps_nodes[0].get('url'), 'EqnTide_1.0.0/')
            self.assertEqual(len(wpp_nodes), 1)
            self.assertEqual(wpp_nodes[0].get('type'), 'wpp')
            self.assertEqual(wpp_nodes[0].get('url'), 'EqnTideSlides_1.0.0/')

            installed_auth = json.loads((root / 'authaddin.json').read_text())
            self.assertEqual(installed_auth['wps']['namelist'], 'Other,EqnTide')
            self.assertEqual(installed_auth['wps']['EqnTide']['path'], 'EqnTide_1.0.0/')
            self.assertEqual(installed_auth['wpp']['namelist'], 'OtherSlides,EqnTideSlides')
            self.assertEqual(installed_auth['wpp']['EqnTideSlides']['path'], 'EqnTideSlides_1.0.0/')

            configure_wps.configure(root, uninstall=True)
            remaining_nodes = list(ET.parse(root / 'publish.xml').getroot())
            self.assertEqual([n.get('name') for n in remaining_nodes], ['Other', 'OtherSlides'])
            config = json.loads((root / 'authaddin.json').read_text())
            self.assertEqual(config['wps']['Other'], {'mode': 2})
            self.assertEqual(config['wps']['namelist'], 'Other')
            self.assertNotIn('EqnTide', config['wps'])
            self.assertEqual(config['wpp']['OtherSlides'], {'mode': 3})
            self.assertEqual(config['wpp']['namelist'], 'OtherSlides')
            self.assertNotIn('EqnTideSlides', config['wpp'])

    def test_uninstall_prunes_empty_section_only_when_other_section_remains(self):
        import configure_wps
        import json
        import xml.etree.ElementTree as ET
        with tempfile.TemporaryDirectory() as tmp:
            kingsoft = Path(tmp) / 'Kingsoft'
            jsaddons = kingsoft / 'wps/jsaddons'
            jsaddons.mkdir(parents=True)
            (jsaddons / 'publish.xml').write_text('<jsplugins><jsplugin name="OtherSlides" type="wpp" url="other-slides/"/></jsplugins>')
            (jsaddons / 'authaddin.json').write_text(json.dumps({
                'wpp': {'namelist': 'OtherSlides', 'OtherSlides': {'mode': 3}},
            }))
            configure_wps.configure(jsaddons)
            configure_wps.configure(jsaddons, uninstall=True)
            self.assertTrue(kingsoft.exists())
            remaining_nodes = list(ET.parse(jsaddons / 'publish.xml').getroot())
            self.assertEqual([n.get('name') for n in remaining_nodes], ['OtherSlides'])
            config = json.loads((jsaddons / 'authaddin.json').read_text())
            self.assertNotIn('wps', config)
            self.assertEqual(config['wpp']['OtherSlides'], {'mode': 3})

    def test_uninstall_removes_empty_wps_files_and_dirs(self):
        import configure_wps
        import json
        with tempfile.TemporaryDirectory() as tmp:
            kingsoft = Path(tmp) / 'Kingsoft'
            jsaddons = kingsoft / 'wps/jsaddons'
            configure_wps.configure(jsaddons)
            self.assertTrue((jsaddons / 'publish.xml').exists())
            self.assertTrue((jsaddons / 'authaddin.json').exists())
            auth = json.loads((jsaddons / 'authaddin.json').read_text())
            self.assertIn('EqnTide', auth['wps'])
            self.assertIn('EqnTideSlides', auth['wpp'])
            configure_wps.configure(jsaddons, uninstall=True)
            self.assertFalse(kingsoft.exists())

    def test_uninstall_on_unconfigured_dir_creates_no_files(self):
        import configure_wps
        with tempfile.TemporaryDirectory() as tmp:
            jsaddons = Path(tmp) / 'Kingsoft/wps/jsaddons'
            jsaddons.mkdir(parents=True)
            configure_wps.configure(jsaddons, uninstall=True)
            self.assertFalse((jsaddons / 'publish.xml').exists())
            self.assertFalse((jsaddons / 'authaddin.json').exists())
            self.assertFalse((Path(tmp) / 'Kingsoft').exists())


@unittest.skipUnless(sys.platform == 'linux', 'Linux desktop package layout')
class LinuxMigration(unittest.TestCase):
    def test_previous_tauri_desktop_id_launches_native_binary(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            source = base / 'stage'
            source.mkdir()
            for name in ('eqntide-cli', 'eqntide-desktop'):
                (source / name).write_bytes(b'test')
            (source / 'icons').mkdir()
            (source / 'icons/icon.png').write_bytes(b'icon')
            tree = base / 'root'
            pack.linux_tree(source, tree)
            alias = (tree / 'usr/share/applications/EqnTide.desktop').read_text()
            self.assertIn('Exec=/usr/bin/eqntide-desktop %u', alias)
            self.assertIn('Name=EqnTide\n', alias)
            self.assertIn('NoDisplay=true', alias)
            self.assertTrue((tree / 'usr/bin/eqntide-cli').exists())


@unittest.skipUnless(sys.platform == 'linux', 'Linux package/session setup')
class SessionAddins(unittest.TestCase):
    def test_source_checkout_session_setup_refresh_and_removal(self):
        import os
        from unittest.mock import patch

        spec = importlib.util.spec_from_file_location('session_addins', SCRIPTS_DIR / 'install-session-addins.py')
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        self.assertEqual(helper.BASE, ROOT)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            checkout = NativeIntegration().stage(root, False)
            (checkout / 'Cargo.toml').write_text('[workspace]\n')
            (checkout / 'addins').mkdir()
            for installed, source in [('wps-addin', 'wps-docs'), ('wps-slides-addin', 'wps-slides'),
                                      ('word-template', 'word'), ('powerpoint-template', 'powerpoint')]:
                (checkout / installed).rename(checkout / 'addins' / source)
            (checkout / 'scripts').rename(checkout / 'setup-scripts')
            (checkout / 'scripts').mkdir()
            (checkout / 'setup-scripts').rename(checkout / 'scripts/install')
            home = root / 'home'
            home.mkdir()
            tools = root / 'tools'
            tools.mkdir()
            systemctl = tools / 'systemctl'
            systemctl.write_text('#!/bin/sh\nexit 0\n')
            systemctl.chmod(0o755)
            state = home / '.local/state'
            env = dict(HOME=str(home), XDG_STATE_HOME=str(state), XDG_DATA_HOME=str(home / '.local/share'),
                       PATH=str(tools) + ':' + os.environ['PATH'])
            with patch.dict(os.environ, env), patch.object(helper.os, 'getuid', return_value=1001):
                helper.configure_session(checkout)
                for source_host, installed_host in [("wps-docs", "EqnTide"), ("wps-slides", "EqnTideSlides")]:
                    source_root = checkout / "addins" / source_host
                    for profile in ("wps", "wps_intl"):
                        installed_root = home / ".local/share/Kingsoft" / profile / "jsaddons" / installed_host
                        for script in source_root.rglob("*.js"):
                            self.assertEqual((installed_root / script.relative_to(source_root)).read_bytes(), script.read_bytes())

                unit = home / '.config/systemd/user/eqntide.service'
                self.assertIn(f'ExecStart="{checkout}/eqntide-cli" --server', unit.read_text())
                marker = state / 'eqntide/addins.sha256'
                for host, installed in [('wps-docs', 'EqnTide'), ('wps-slides', 'EqnTideSlides')]:
                    old_digest = marker.read_text()
                    (checkout / 'addins' / host / 'main.js').write_text(f'// updated {host}')
                    helper.install_for_session(checkout)
                    self.assertNotEqual(marker.read_text(), old_digest)
                    for profile in ('wps', 'wps_intl'):
                        target = home / '.local/share/Kingsoft' / profile / 'jsaddons' / installed / 'main.js'
                        self.assertEqual(target.read_text(), f'// updated {host}')
                with patch.object(helper.subprocess, 'run') as run:
                    helper.install_for_session(checkout)
                    run.assert_not_called()
                helper.remove_session(checkout)
                self.assertFalse(unit.exists())
                self.assertFalse(marker.exists())
                self.assertFalse((home / '.local/share/Kingsoft/wps/jsaddons/EqnTide').exists())
                self.assertFalse((home / '.local/share/Kingsoft/wps/jsaddons/EqnTideSlides').exists())

    def test_session_install_retries_and_updates_only_when_needed(self):
        from unittest.mock import patch
        spec = importlib.util.spec_from_file_location('session_addins', SCRIPTS_DIR / 'install-session-addins.py')
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            home = root / 'home'
            home.mkdir()
            stage = NativeIntegration().stage(root, False)
            import os
            with patch.dict(os.environ, {'HOME': str(home), 'XDG_STATE_HOME': str(home / '.local/state')}), patch.object(helper.os, 'getuid', return_value=1000):
                helper.install_for_session(stage)
                marker = home / '.local/state/eqntide/addins.sha256'
                old_digest = marker.read_text()
                with patch.object(helper.subprocess, 'run') as run:
                    helper.install_for_session(stage)
                    run.assert_not_called()
                (stage / 'wps-addin/main.js').write_text('// new revision')
                helper.install_for_session(stage)
                self.assertNotEqual(marker.read_text(), old_digest)
                target = home / '.local/share/Kingsoft/wps/jsaddons/EqnTide/main.js'
                slides_target = home / '.local/share/Kingsoft/wps/jsaddons/EqnTideSlides/main.js'
                self.assertEqual(target.read_text(), '// new revision')
                self.assertTrue(slides_target.is_file())
                self.assertTrue((home / '.local/share/Kingsoft/wps_intl/jsaddons/EqnTideSlides/main.js').is_file())

                digest_after_writer = marker.read_text()
                (stage / 'wps-slides-addin/main.js').write_text('// new slides revision')
                helper.install_for_session(stage)
                self.assertNotEqual(marker.read_text(), digest_after_writer)
                self.assertEqual(slides_target.read_text(), '// new slides revision')

                target.unlink()
                helper.install_for_session(stage)
                self.assertTrue(target.exists())

                slides_target.unlink()
                helper.install_for_session(stage)
                self.assertTrue(slides_target.exists())

    def test_package_setup_drops_privileges_and_ignores_root(self):
        from unittest.mock import patch
        from types import SimpleNamespace
        import os
        spec = importlib.util.spec_from_file_location('session_addins', SCRIPTS_DIR / 'install-session-addins.py')
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        with tempfile.TemporaryDirectory() as tmp:
            account = SimpleNamespace(pw_name='desktop', pw_dir=tmp, pw_gid=1001)
            with patch.dict(os.environ, {'SUDO_UID': '1001', 'PKEXEC_UID': '0'}, clear=True), patch.object(helper.pwd, 'getpwuid', return_value=account), patch.object(helper.os, 'getgrouplist', return_value=[1001]), patch.object(helper.subprocess, 'run', return_value=SimpleNamespace(stdout='')) as run:
                helper.package_install()
                self.assertEqual(run.call_count, 2)
                kwargs = run.call_args.kwargs
                self.assertEqual(kwargs['user'], 1001)
                self.assertEqual(kwargs['group'], 1001)
                self.assertEqual(kwargs['env']['HOME'], tmp)

    def test_deb_and_rpm_naming_prerelease_and_migration_metadata(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as tmp:
            output = Path(tmp) / 'out'
            stage = NativeIntegration().stage(Path(tmp), False)
            import shutil
            def populate(target, binary_dir, windows):
                shutil.copytree(stage, target, dirs_exist_ok=True)
            def inspect_deb(args, **kwargs):
                self.assertEqual(args[0], 'dpkg-deb')
                tree = Path(args[-2])
                out_deb = Path(args[-1])
                self.assertEqual(out_deb.name, f'eqntide-{pack.VERSION}-beta.1-linux-x64.deb')
                control_text = (tree / 'DEBIAN/control').read_text()
                self.assertIn('Package: eqntide\n', control_text)
                self.assertIn(f'Version: {pack.VERSION}~beta.1\n', control_text)
                self.assertIn('Conflicts: eqn-tide, eqntide-native-preview\n', control_text)
                self.assertIn('Replaces: eqn-tide, eqntide-native-preview\n', control_text)
                self.assertIn('Provides: eqn-tide, eqntide-native-preview\n', control_text)
                depends_line = next(
                    (line for line in control_text.splitlines() if line.startswith('Depends: ')),
                    '',
                )
                self.assertIn('libc6 (>= 2.34)', depends_line)
                self.assertIn('libfontconfig1', depends_line)
                self.assertIn('libfreetype6', depends_line)
                hook = tree / 'DEBIAN/postinst'
                self.assertTrue(hook.stat().st_mode & 0o111)
                self.assertIn('"$1" = configure', hook.read_text())
                self.assertIn('--package-install', hook.read_text())
                removal = tree / 'DEBIAN/prerm'
                self.assertIn('--package-remove', removal.read_text())
                self.assertIn('remove|deconfigure', removal.read_text())
                subprocess.run_original(['sh', '-n', str(removal)], check=True)
                subprocess.run_original(['sh', '-n', str(hook)], check=True)
                self.assertTrue((tree / 'etc/xdg/autostart/eqntide-addins.desktop').exists())
                self.assertTrue((tree / 'usr/lib/eqntide/scripts/install-session-addins.py').exists())
            original = subprocess.run
            with patch.object(pack, 'validate_versions'), patch.object(pack, 'validate_linux_elf_abi'), patch.object(pack, 'resolve_release_version', return_value=f'{pack.VERSION}-beta.1'), patch.object(pack.shutil, 'which', side_effect=lambda tool: '/test/bin/dpkg-deb' if tool == 'dpkg-deb' else None), patch.object(pack, 'populate', side_effect=populate), patch.object(subprocess, 'run_original', original, create=True), patch.object(pack.subprocess, 'run', side_effect=inspect_deb), patch.object(sys, 'argv', ['package_native.py', '--target', 'x86_64-unknown-linux-gnu', '--format', 'deb', '--output', str(output)]):
                pack.main()

            def inspect_rpm(args, **kwargs):
                self.assertEqual(args[0], 'rpmbuild')
                spec_path = Path(args[-1])
                spec_text = spec_path.read_text()
                self.assertIn('Name: eqntide\n', spec_text)
                self.assertIn(f'Version: {pack.VERSION}\n', spec_text)
                self.assertIn('Release: 0.beta.1\n', spec_text)
                self.assertIn('Provides: eqntide-native-preview = %{version}-%{release}\n', spec_text)
                self.assertIn('Obsoletes: eqntide-native-preview\n', spec_text)
                top_dir = spec_path.parents[1]
                built = top_dir / 'RPMS/x86_64/eqntide-1.0.0-0.beta.1.x86_64.rpm'
                built.parent.mkdir(parents=True, exist_ok=True)
                built.write_bytes(b'fake-rpm')
            with patch.object(pack, 'validate_versions'), patch.object(pack, 'validate_linux_elf_abi'), patch.object(pack, 'resolve_release_version', return_value=f'{pack.VERSION}-beta.1'), patch.object(pack.shutil, 'which', side_effect=lambda tool: '/test/bin/rpmbuild' if tool == 'rpmbuild' else None), patch.object(pack, 'populate', side_effect=populate), patch.object(pack.subprocess, 'run', side_effect=inspect_rpm), patch.object(sys, 'argv', ['package_native.py', '--target', 'x86_64-unknown-linux-gnu', '--format', 'rpm', '--output', str(output)]):
                pack.main()
            self.assertTrue((output / f'linux/{pack.VERSION}-beta.1/eqntide-{pack.VERSION}-beta.1-linux-x64.rpm').is_file())

    def test_service_enable_reuse_and_cleanup_in_isolated_home(self):
        import os
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stage = NativeIntegration().stage(root, False)
            home = root / 'home'
            home.mkdir()
            fake = root / 'tools'
            fake.mkdir()
            log = root / 'systemctl.log'
            command = fake / 'systemctl'
            command.write_text('#!/bin/sh\nprintf "%s\\n" "$*" >> "$TEST_SYSTEMCTL_LOG"\n')
            command.chmod(0o755)
            env = dict(os.environ, HOME=str(home), PATH=str(fake) + ':' + os.environ['PATH'], TEST_SYSTEMCTL_LOG=str(log))
            script = str(stage / 'scripts/install-bridge-service.sh')
            subprocess.run(['bash', script], env=env, check=True, capture_output=True)
            subprocess.run(['bash', script, '--ensure'], env=env, check=True, capture_output=True)
            unit = home / '.config/systemd/user/eqntide.service'
            self.assertTrue(unit.exists())
            self.assertIn(f'WorkingDirectory={stage}', unit.read_text())
            import shutil
            if shutil.which('systemd-analyze'):
                subprocess.run(['systemd-analyze', '--user', 'verify', str(unit)], check=True, capture_output=True)
            calls = log.read_text()
            self.assertEqual(calls.count('restart eqntide.service'), 1)
            self.assertIn('enable --now eqntide.service', calls)
            subprocess.run(['bash', script, '--uninstall'], env=env, check=True, capture_output=True)
            self.assertFalse(unit.exists())
            self.assertIn('disable --now eqntide.service', log.read_text())

    def test_server_failure_does_not_skip_addin_setup(self):
        from unittest.mock import patch
        import os
        spec = importlib.util.spec_from_file_location('session_addins', SCRIPTS_DIR / 'install-session-addins.py')
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        with tempfile.TemporaryDirectory() as tmp:
            with patch.dict(os.environ, {'HOME': tmp}), patch.object(helper.os, 'getuid', return_value=1001), patch.object(helper.subprocess, 'run', side_effect=subprocess.CalledProcessError(1, 'systemctl')), patch.object(helper, 'install_for_session') as install:
                with self.assertRaises(RuntimeError):
                    helper.configure_session(Path(tmp))
                install.assert_called_once()

    def test_service_removal_requires_matching_installation_marker(self):
        from unittest.mock import patch
        import os
        spec = importlib.util.spec_from_file_location('session_addins', SCRIPTS_DIR / 'install-session-addins.py')
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp) / 'installed'
            state = Path(tmp) / '.local/state/eqntide'
            state.mkdir(parents=True)
            marker = state / 'server-managed'
            with patch.dict(os.environ, {'HOME': tmp}), patch.object(helper.os, 'getuid', return_value=1001), patch.object(helper.subprocess, 'run') as run:
                marker.write_text('/different/installation')
                helper.remove_server(base)
                run.assert_not_called()
                marker.write_text(str(base.resolve()))
                helper.remove_server(base)
                self.assertEqual(run.call_args.args[0][-1], '--uninstall')
                self.assertFalse(marker.exists())

    def test_session_removal_cleans_addins_markers_and_data_dir(self):
        from unittest.mock import patch
        import os
        spec = importlib.util.spec_from_file_location('session_addins', SCRIPTS_DIR / 'install-session-addins.py')
        helper = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(helper)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            stage = NativeIntegration().stage(root, False)
            home = root / 'home'
            home.mkdir()
            fake = root / 'tools'
            fake.mkdir()
            command = fake / 'systemctl'
            command.write_text('#!/bin/sh\nexit 0\n')
            command.chmod(0o755)
            state_home = home / '.local/state'
            data_home = home / '.local/share'
            env = {
                'HOME': str(home),
                'XDG_STATE_HOME': str(state_home),
                'XDG_DATA_HOME': str(data_home),
                'PATH': str(fake) + ':' + os.environ['PATH'],
            }
            with patch.dict(os.environ, env), patch.object(helper.os, 'getuid', return_value=1001):
                helper.configure_session(stage, refresh=True)
                data_dir = data_home / 'eqntide'
                data_dir.mkdir(parents=True, exist_ok=True)
                (data_dir / 'desktop.lock').write_text('')
                self.assertTrue((home / '.local/share/Kingsoft/wps/jsaddons/EqnTide/main.js').is_file())
                self.assertTrue((home / '.local/share/Kingsoft/wps/jsaddons/EqnTideSlides/main.js').is_file())
                self.assertTrue((home / '.config/systemd/user/eqntide.service').is_file())

                # Different installation marker must leave session intact.
                (state_home / 'eqntide/server-managed').write_text('/other/install')
                helper.remove_session(stage)
                self.assertTrue((home / '.local/share/Kingsoft/wps/jsaddons/EqnTide/main.js').is_file())
                self.assertTrue((home / '.local/share/Kingsoft/wps/jsaddons/EqnTideSlides/main.js').is_file())
                self.assertTrue(data_dir.exists())

                # Matching installation removes service, WPS add-ins, markers, and data dir.
                (state_home / 'eqntide/server-managed').write_text(str(stage.resolve()))
                helper.remove_session(stage)
                self.assertFalse((home / '.config/systemd/user/eqntide.service').exists())
                self.assertFalse((home / '.local/share/Kingsoft').exists())
                self.assertFalse((state_home / 'eqntide').exists())
                self.assertFalse(data_dir.exists())


class SupportedPlatforms(unittest.TestCase):
    def test_missing_package_tools_are_reported_before_staging(self):
        import contextlib
        import io
        from unittest.mock import patch
        scenarios = [
            ('deb', {}, ['dpkg-deb']),
            ('rpm', {}, ['rpmbuild']),
            ('all', {}, ['dpkg-deb', 'rpmbuild']),
            ('all', {'rpmbuild': '/test/bin/rpmbuild'}, ['dpkg-deb']),
            ('all', {'dpkg-deb': '/test/bin/dpkg-deb'}, ['rpmbuild']),
        ]
        with tempfile.TemporaryDirectory() as temporary:
            output = Path(temporary) / 'dist'
            for package_format, available, missing in scenarios:
                stderr = io.StringIO()
                arguments = ['package_native.py', '--target', 'x86_64-unknown-linux-gnu',
                             '--format', package_format, '--output', str(output)]
                with self.subTest(package_format=package_format, available=available), \
                        patch.object(pack, 'validate_versions'), \
                        patch.object(pack, 'resolve_release_version', return_value=pack.VERSION), \
                        patch.object(pack.shutil, 'which', side_effect=available.get), \
                        patch.object(pack, 'populate') as populate, \
                        patch.object(sys, 'argv', arguments), \
                        contextlib.redirect_stderr(stderr), \
                        self.assertRaises(SystemExit) as error:
                    pack.main()
                self.assertEqual(error.exception.code, 2)
                self.assertIn('Missing packaging tools in PATH: ' + ', '.join(missing), stderr.getvalue())
                self.assertIn('--format portable', stderr.getvalue())
                self.assertNotIn('Traceback', stderr.getvalue())
                populate.assert_not_called()
                self.assertFalse(output.exists(), 'missing tools must not create partial output')

    def test_macos_packaging_layout_icns_macho_and_hdiutil_gate(self):
        import contextlib
        import io
        import plistlib
        import struct
        from unittest.mock import patch

        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            # 1. Missing hdiutil fails fast before staging when --format dmg or all is requested.
            output = tmp_path / 'dmg-missing-tool'
            stderr = io.StringIO()
            with patch.object(pack, 'validate_versions'), \
                    patch.object(pack, 'resolve_release_version', return_value=pack.VERSION), \
                    patch.object(pack.shutil, 'which', return_value=None), \
                    patch.object(pack, 'populate_macos_app') as populate_mac, \
                    patch.object(sys, 'argv', ['package_native.py', '--target', 'aarch64-apple-darwin', '--format', 'all', '--output', str(output)]), \
                    contextlib.redirect_stderr(stderr), \
                    self.assertRaises(SystemExit) as error:
                pack.main()
            self.assertEqual(error.exception.code, 2)
            self.assertIn('Missing packaging tools in PATH: hdiutil', stderr.getvalue())
            populate_mac.assert_not_called()
            self.assertFalse(output.exists())

            # 2. Mach-O validator accepts matching thin 64-bit Mach-O and rejects wrong CPU/ELF.
            bin_dir = tmp_path / 'bins'
            bin_dir.mkdir()
            arm64_header = struct.pack('<4I', 0xFEEDFACF, 0x0100000C, 0, 2) + (b'\x00' * 16)
            x64_header = struct.pack('<4I', 0xFEEDFACF, 0x01000007, 0, 2) + (b'\x00' * 16)
            for name in ('eqntide-cli', 'eqntide-desktop'):
                (bin_dir / name).write_bytes(arm64_header)
            pack.validate_macos_binaries(bin_dir, 'aarch64-apple-darwin')
            with self.assertRaises(RuntimeError):
                pack.validate_macos_binaries(bin_dir, 'x86_64-apple-darwin')
            for name in ('eqntide-cli', 'eqntide-desktop'):
                (bin_dir / name).write_bytes(x64_header)
            pack.validate_macos_binaries(bin_dir, 'x86_64-apple-darwin')

            # 3. populate_macos_app creates codesign-clean layout (only binaries in Contents/MacOS, icon & scripts in Contents/Resources).
            app_dir = tmp_path / 'EqnTide.app'
            pack.populate_macos_app(app_dir, bin_dir, pack.VERSION, codesign_bundle=False)
            plist = plistlib.loads((app_dir / 'Contents/Info.plist').read_bytes())
            self.assertEqual(plist['CFBundleIconFile'], 'EqnTide')
            self.assertEqual(plist['CFBundleExecutable'], 'eqntide-desktop')
            self.assertEqual(sorted(p.name for p in (app_dir / 'Contents/MacOS').iterdir()), ['eqntide-cli', 'eqntide-desktop'])
            self.assertTrue((app_dir / 'Contents/Resources/EqnTide.icns').is_file())
            self.assertTrue((app_dir / 'Contents/Resources/scripts/install-macos.sh').is_file())
            self.assertIn('NidoOffice', pack.macos_readme_text(pack.VERSION))


class LinuxPortableBuildAndAbiGateTests(unittest.TestCase):
    def _load_portable_module(self):
        portable_spec = importlib.util.spec_from_file_location(
            'build_linux_portable', PACKAGING_DIR / 'build_linux_portable.py'
        )
        portable = importlib.util.module_from_spec(portable_spec)
        portable_spec.loader.exec_module(portable)
        return portable

    def _sample_readelf(self, libs, glibc_versions):
        lines = [
            f' 0x0000000000000001 (NEEDED)             Shared library: [{lib}]'
            for lib in libs
        ]
        lines.append("Version needs section '.gnu.version_r' contains 2 entries:")
        for index, ver in enumerate(glibc_versions, start=1):
            lines.append(f'  0x00{index:02x}:   Name: GLIBC_{ver}  Flags: none  Version: {index}')
        return '\n'.join(lines) + '\n'

    def test_portable_builder_engine_selection_and_image_tag(self):
        portable = self._load_portable_module()
        tag = portable.compute_image_tag()
        self.assertRegex(tag, r'^eqntide-linux-builder:[0-9a-f]{12}$')

        self.assertEqual(
            portable.detect_container_engine(
                env={},
                which=lambda cmd: f'/usr/bin/{cmd}' if cmd in ('podman', 'docker') else None,
            ),
            'podman',
        )
        self.assertEqual(
            portable.detect_container_engine(
                env={},
                which=lambda cmd: '/usr/bin/docker' if cmd == 'docker' else None,
            ),
            'docker',
        )
        self.assertEqual(
            portable.detect_container_engine(
                env={'EQNTIDE_CONTAINER_ENGINE': 'docker'},
                which=lambda cmd: f'/usr/bin/{cmd}' if cmd in ('podman', 'docker') else None,
            ),
            'docker',
        )
        with self.assertRaises(RuntimeError):
            portable.detect_container_engine(env={'EQNTIDE_CONTAINER_ENGINE': 'nerdctl'}, which=lambda _: '/bin/x')
        with self.assertRaises(RuntimeError):
            portable.detect_container_engine(env={}, which=lambda _: None)

    def test_portable_builder_container_run_command_for_podman_and_docker(self):
        portable = self._load_portable_module()
        self.assertEqual(
            portable.default_cargo_cache_dir(env={}, home=Path('/home/alice')),
            Path('/home/alice/.cache/eqntide-portable-cargo'),
        )
        self.assertEqual(
            portable.default_cargo_cache_dir(env={'XDG_CACHE_HOME': '/tmp/xdg'}, home=Path('/home/alice')),
            Path('/tmp/xdg/eqntide-portable-cargo'),
        )
        self.assertEqual(
            portable.default_cargo_cache_dir(
                env={'EQNTIDE_PORTABLE_CARGO_HOME': '/opt/cargo-cache', 'XDG_CACHE_HOME': '/tmp/xdg'},
                home=Path('/home/alice'),
            ),
            Path('/opt/cargo-cache'),
        )
        repo = Path('/repo/eqntide')
        cache = Path('/home/alice/.cache/eqntide-portable-cargo')

        podman_cmd = portable.build_container_run_command(
            engine='podman',
            image='eqntide-linux-builder:abcdef123456',
            repo_root=repo,
            cargo_cache=cache,
            selinux_enforcing=True,
            uid=1000,
            gid=1000,
        )
        self.assertEqual(podman_cmd[:4], ['podman', 'run', '--rm', '--userns=keep-id'])
        self.assertIn(f'{repo}:/workspace:Z', podman_cmd)
        self.assertIn(f'{cache}:/cargo-cache:Z', podman_cmd)
        self.assertNotIn('-u', podman_cmd)
        self.assertIn('--release', podman_cmd)
        self.assertIn('x86_64-unknown-linux-gnu', podman_cmd)

        docker_cmd = portable.build_container_run_command(
            engine='docker',
            image='eqntide-linux-builder:abcdef123456',
            repo_root=repo,
            cargo_cache=cache,
            selinux_enforcing=True,
            uid=1001,
            gid=1002,
        )
        self.assertEqual(docker_cmd[:5], ['docker', 'run', '--rm', '-u', '1001:1002'])
        self.assertIn(f'{repo}:/workspace', docker_cmd)
        self.assertIn(f'{cache}:/cargo-cache', docker_cmd)
        self.assertNotIn('--userns=keep-id', docker_cmd)

    def test_linux_elf_abi_gate_accepts_glibc_2_34_and_rejects_newer_or_unexpected_libs(self):
        import contextlib
        import io
        from types import SimpleNamespace

        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = Path(tmp)
            for name in ('eqntide-cli', 'eqntide-desktop'):
                binary = bin_dir / name
                binary.write_bytes(b'elf')
                binary.chmod(0o755)

            cli_ok = self._sample_readelf(
                ['libc.so.6', 'libm.so.6', 'libgcc_s.so.1'],
                ['2.2.5', '2.17', '2.32', '2.34'],
            )
            desktop_ok = self._sample_readelf(
                ['libc.so.6', 'libm.so.6', 'libgcc_s.so.1', 'libfreetype.so.6', 'libfontconfig.so.1'],
                ['2.2.5', '2.29', '2.33', '2.34'],
            )

            def fake_run_ok(cmd, **_kwargs):
                stdout = cli_ok if cmd[-1].endswith('eqntide-cli') else desktop_ok
                return SimpleNamespace(stdout=stdout, returncode=0)

            pack.validate_linux_elf_abi(
                bin_dir,
                allow_host_glibc=False,
                run=fake_run_ok,
                which=lambda tool: '/usr/bin/readelf' if tool == 'readelf' else None,
            )

            # Reject GLIBC_2.43 / GLIBC_2.44 without opt-in flag.
            desktop_too_new = self._sample_readelf(
                ['libc.so.6', 'libm.so.6', 'libgcc_s.so.1', 'libfreetype.so.6', 'libfontconfig.so.1'],
                ['2.2.5', '2.34', '2.43', '2.44'],
            )

            def fake_run_too_new(cmd, **_kwargs):
                stdout = cli_ok if cmd[-1].endswith('eqntide-cli') else desktop_too_new
                return SimpleNamespace(stdout=stdout, returncode=0)

            with self.assertRaises(RuntimeError) as error:
                pack.validate_linux_elf_abi(
                    bin_dir,
                    allow_host_glibc=False,
                    run=fake_run_too_new,
                    which=lambda tool: '/usr/bin/readelf' if tool == 'readelf' else None,
                )
            self.assertIn('GLIBC_2.43', str(error.exception))
            self.assertIn('GLIBC_2.44', str(error.exception))
            self.assertIn('build_linux_portable.py', str(error.exception))

            # Explicit --allow-host-glibc downgrades the GLIBC ceiling check to a warning.
            stderr = io.StringIO()
            with contextlib.redirect_stderr(stderr):
                pack.validate_linux_elf_abi(
                    bin_dir,
                    allow_host_glibc=True,
                    run=fake_run_too_new,
                    which=lambda tool: '/usr/bin/readelf' if tool == 'readelf' else None,
                )
            self.assertIn('WARNING:', stderr.getvalue())
            self.assertIn('GLIBC_2.43', stderr.getvalue())

            # Unexpected DT_NEEDED must still fail even when --allow-host-glibc is set.
            desktop_extra_lib = self._sample_readelf(
                ['libc.so.6', 'libm.so.6', 'libgcc_s.so.1', 'libfreetype.so.6', 'libfontconfig.so.1', 'libssl.so.3'],
                ['2.2.5', '2.34'],
            )

            def fake_run_extra_lib(cmd, **_kwargs):
                stdout = cli_ok if cmd[-1].endswith('eqntide-cli') else desktop_extra_lib
                return SimpleNamespace(stdout=stdout, returncode=0)

            with self.assertRaises(RuntimeError) as lib_error:
                pack.validate_linux_elf_abi(
                    bin_dir,
                    allow_host_glibc=True,
                    run=fake_run_extra_lib,
                    which=lambda tool: '/usr/bin/readelf' if tool == 'readelf' else None,
                )
            self.assertIn('libssl.so.3', str(lib_error.exception))
