//! Runtime install-mode detection and platform-specific update execution.

use super::{portable, InstallMode, UpdateInstallOutcome};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[cfg(target_os = "linux")]
const LINUX_SYSTEM_LAUNCHER_PATH: &str = "/usr/bin/eqntide-desktop";

/// Detects how the currently running `eqntide-desktop` binary was installed.
pub(crate) fn detect_install_mode() -> InstallMode {
    let Ok(exe_path) = std::env::current_exe() else {
        return InstallMode::ManualFallback;
    };
    let is_windows = cfg!(target_os = "windows");
    let is_linux = cfg!(target_os = "linux");
    let is_macos = cfg!(target_os = "macos");
    let has_pkexec = is_linux && command_exists("pkexec");
    #[cfg(target_os = "linux")]
    let system_launcher = Some(Path::new(LINUX_SYSTEM_LAUNCHER_PATH));
    #[cfg(not(target_os = "linux"))]
    let system_launcher: Option<&Path> = None;

    detect_install_mode_with(
        &exe_path,
        is_windows,
        is_linux,
        is_macos,
        has_pkexec,
        system_launcher,
        |prog, args| Command::new(prog).args(args).output(),
    )
}

/// Formats the silent NSIS command-line parameters with `/D=` unquoted and last.
pub(crate) fn format_nsis_update_args(install_dir: &Path) -> String {
    let normalized = strip_windows_verbatim_prefix(install_dir);
    let raw = normalized.to_string_lossy();
    let trimmed = trim_trailing_separators(raw.as_ref());
    format!("/S /RESTART /D={trimmed}")
}

/// Executes a SHA-256-verified update payload according to `mode`.
pub(super) fn install_verified_update(
    staged_path: &Path,
    mode: &InstallMode,
) -> Result<UpdateInstallOutcome, String> {
    match mode {
        InstallMode::WindowsNsis { install_dir } => {
            run_windows_nsis_install(staged_path, install_dir)
        }
        InstallMode::LinuxDeb { exe_path } => run_linux_deb_install(staged_path, exe_path),
        InstallMode::LinuxRpm { exe_path } => run_linux_rpm_install(staged_path, exe_path),
        InstallMode::LinuxPortableTarGz { install_dir } => {
            portable::run_linux_portable_install(staged_path, install_dir)
        }
        InstallMode::MacosAppBundle { app_dir } => {
            portable::run_macos_bundle_install(staged_path, app_dir)
        }
        InstallMode::ManualFallback => {
            Err("In-app update installation is unavailable for this installation.".into())
        }
    }
}

fn detect_install_mode_with<F>(
    raw_exe_path: &Path,
    is_windows: bool,
    is_linux: bool,
    is_macos: bool,
    has_pkexec: bool,
    system_launcher: Option<&Path>,
    mut run_query: F,
) -> InstallMode
where
    F: FnMut(&str, &[&str]) -> std::io::Result<Output>,
{
    let canonical =
        std::fs::canonicalize(raw_exe_path).unwrap_or_else(|_| raw_exe_path.to_path_buf());
    let exe_path = strip_windows_verbatim_prefix(&canonical);
    if is_dev_target_exe(&exe_path) {
        return InstallMode::ManualFallback;
    }

    if is_windows {
        let Some(install_dir) = exe_path.parent() else {
            return InstallMode::ManualFallback;
        };
        if install_dir.join("eqntide-desktop.exe").is_file() {
            return InstallMode::WindowsNsis {
                install_dir: strip_windows_verbatim_prefix(install_dir),
            };
        }
        return InstallMode::ManualFallback;
    }

    if is_macos {
        if let Some(app_dir) = macos_app_bundle_root(&exe_path) {
            let has_plist = app_dir.join("Contents/Info.plist").is_file();
            let has_cli = app_dir.join("Contents/MacOS/eqntide-cli").is_file();
            if has_plist && has_cli && is_dir_writable(&app_dir) {
                return InstallMode::MacosAppBundle { app_dir };
            }
        }
        return InstallMode::ManualFallback;
    }

    if !is_linux {
        return InstallMode::ManualFallback;
    }

    if has_pkexec {
        let relaunch_path = system_launcher
            .filter(|launcher| launcher.exists())
            .map_or_else(|| exe_path.clone(), Path::to_path_buf);
        let exe_str = exe_path.to_string_lossy();
        if let Ok(output) = run_query("dpkg", &["-S", exe_str.as_ref()]) {
            if output.status.success() && dpkg_owns_eqntide(&output.stdout) {
                return InstallMode::LinuxDeb {
                    exe_path: relaunch_path,
                };
            }
        }
        if let Ok(output) = run_query("rpm", &["-qf", "--qf", "%{NAME}", exe_str.as_ref()]) {
            if output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == "eqntide"
            {
                return InstallMode::LinuxRpm {
                    exe_path: relaunch_path,
                };
            }
        }
    }

    if let Some(install_dir) = exe_path.parent() {
        let has_cli = install_dir.join("eqntide-cli").is_file();
        let has_addin_script = install_dir.join("scripts/install-addin.sh").is_file();
        if has_cli && has_addin_script && is_dir_writable(install_dir) {
            return InstallMode::LinuxPortableTarGz {
                install_dir: install_dir.to_path_buf(),
            };
        }
    }

    InstallMode::ManualFallback
}

fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if let Some(unc_rest) = raw.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc_rest}"));
    }
    if let Some(drive_rest) = raw.strip_prefix(r"\\?\") {
        return PathBuf::from(drive_rest);
    }
    path.to_path_buf()
}

fn macos_app_bundle_root(exe_path: &Path) -> Option<PathBuf> {
    let macos_dir = exe_path.parent()?;
    if macos_dir.file_name().and_then(|name| name.to_str()) != Some("MacOS") {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name().and_then(|name| name.to_str()) != Some("Contents") {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    let app_name = app_dir.file_name().and_then(|name| name.to_str())?;
    if app_name.ends_with(".app") {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

fn is_dev_target_exe(exe_path: &Path) -> bool {
    for ancestor in exe_path.ancestors() {
        if ancestor.file_name().and_then(|name| name.to_str()) == Some("target")
            && ancestor
                .parent()
                .is_some_and(|parent| parent.join("Cargo.toml").is_file())
        {
            return true;
        }
    }
    false
}

fn dpkg_owns_eqntide(stdout: &[u8]) -> bool {
    String::from_utf8_lossy(stdout).lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("eqntide:") || trimmed.starts_with("eqntide,")
    })
}

fn is_dir_writable(dir: &Path) -> bool {
    tempfile::NamedTempFile::new_in(dir).is_ok()
}

fn command_exists(program: &str) -> bool {
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(program).is_file())
}

fn trim_trailing_separators(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() == 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
        return raw;
    }
    raw.trim_end_matches(['\\', '/'])
}

fn resolve_verified_powershell_exe(system_root: Option<&OsStr>) -> Option<PathBuf> {
    let root = PathBuf::from(system_root?);
    if !root.is_absolute() {
        return None;
    }
    let candidate = root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if candidate.is_absolute() && candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

fn run_windows_nsis_install(
    staged_exe: &Path,
    install_dir: &Path,
) -> Result<UpdateInstallOutcome, String> {
    let system_root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("SYSTEMROOT"));
    let Some(powershell_exe) = resolve_verified_powershell_exe(system_root.as_deref()) else {
        return Err(
            "Failed to locate Windows PowerShell under SystemRoot\\System32\\WindowsPowerShell\\v1.0\\powershell.exe."
                .into(),
        );
    };
    let arg_line = format_nsis_update_args(install_dir);
    let script = build_windows_runas_script(staged_exe, &arg_line);
    let encoded = encode_powershell_encoded_command(&script);

    let mut command = Command::new(powershell_exe);
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-EncodedCommand",
        &encoded,
    ]);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let output = command
        .output()
        .map_err(|err| format!("Failed to launch elevated installer: {err}"))?;
    map_windows_runas_exit_code(
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
    )
}

fn build_windows_runas_script(setup_exe: &Path, arg_line: &str) -> String {
    let escaped_setup = escape_ps_single_quoted(&setup_exe.to_string_lossy());
    let escaped_args = escape_ps_single_quoted(arg_line);
    format!(
        "$ErrorActionPreference = 'Stop'\n\
         try {{\n\
             Start-Process -FilePath '{escaped_setup}' -ArgumentList '{escaped_args}' -Verb RunAs\n\
         }} catch {{\n\
             $ex = $_.Exception\n\
             while ($null -ne $ex) {{\n\
                 if ($ex -is [System.ComponentModel.Win32Exception] -and $ex.NativeErrorCode -eq 1223) {{ exit 1223 }}\n\
                 $ex = $ex.InnerException\n\
             }}\n\
             throw\n\
         }}\n"
    )
}

fn escape_ps_single_quoted(value: &str) -> String {
    value.replace('\'', "''")
}

fn encode_powershell_encoded_command(script: &str) -> String {
    let mut utf16_bytes = Vec::with_capacity(script.len() * 2);
    for code_unit in script.encode_utf16() {
        utf16_bytes.extend_from_slice(&code_unit.to_le_bytes());
    }
    encode_base64(&utf16_bytes)
}

fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let byte0 = chunk[0] as u32;
        let byte1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let byte2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (byte0 << 16) | (byte1 << 8) | byte2;
        out.push(char::from(ALPHABET[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(ALPHABET[((triple >> 12) & 0x3F) as usize]));
        out.push(if chunk.len() > 1 {
            char::from(ALPHABET[((triple >> 6) & 0x3F) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(ALPHABET[(triple & 0x3F) as usize])
        } else {
            '='
        });
    }
    out
}

fn map_windows_runas_exit_code(
    status_code: Option<i32>,
    stderr: &str,
) -> Result<UpdateInstallOutcome, String> {
    match status_code {
        Some(0) => Ok(UpdateInstallOutcome::ReadyToRestart(None)),
        Some(1223) => Ok(UpdateInstallOutcome::Cancelled),
        other => {
            let detail = summarize_stderr(stderr);
            if detail.is_empty() {
                Err(format!(
                    "Installer elevation failed (exit code {}).",
                    other.map_or_else(|| "unknown".to_string(), |code| code.to_string())
                ))
            } else {
                Err(format!("Installer elevation failed: {detail}"))
            }
        }
    }
}

fn run_linux_deb_install(
    staged_deb: &Path,
    exe_path: &Path,
) -> Result<UpdateInstallOutcome, String> {
    let args = build_linux_deb_pkexec_args(staged_deb, command_exists("apt-get"));
    run_pkexec_args(&args, exe_path)
}

fn run_linux_rpm_install(
    staged_rpm: &Path,
    exe_path: &Path,
) -> Result<UpdateInstallOutcome, String> {
    let args = build_linux_rpm_pkexec_args(staged_rpm);
    run_pkexec_args(&args, exe_path)
}

fn build_linux_deb_pkexec_args(deb_path: &Path, has_apt_get: bool) -> Vec<String> {
    let path_str = deb_path.to_string_lossy().into_owned();
    if has_apt_get {
        vec![
            "apt-get".into(),
            "-o".into(),
            "APT::Sandbox::User=root".into(),
            "install".into(),
            "-y".into(),
            path_str,
        ]
    } else {
        vec!["dpkg".into(), "-i".into(), path_str]
    }
}

fn build_linux_rpm_pkexec_args(rpm_path: &Path) -> Vec<String> {
    vec![
        "rpm".into(),
        "-U".into(),
        "--replacepkgs".into(),
        "--nosignature".into(),
        rpm_path.to_string_lossy().into_owned(),
    ]
}

fn run_pkexec_args(args: &[String], exe_path: &Path) -> Result<UpdateInstallOutcome, String> {
    let output = Command::new("pkexec")
        .args(args)
        .output()
        .map_err(|err| format!("Failed to invoke pkexec: {err}"))?;
    map_pkexec_exit_code(
        output.status.code(),
        &String::from_utf8_lossy(&output.stderr),
        exe_path,
    )
}

fn map_pkexec_exit_code(
    status_code: Option<i32>,
    stderr: &str,
    exe_path: &Path,
) -> Result<UpdateInstallOutcome, String> {
    match status_code {
        Some(0) => Ok(UpdateInstallOutcome::ReadyToRestart(Some(
            exe_path.to_path_buf(),
        ))),
        Some(126) | Some(127) => Ok(UpdateInstallOutcome::Cancelled),
        other => {
            let detail = summarize_stderr(stderr);
            if detail.is_empty() {
                Err(format!(
                    "Package installation failed (exit code {}).",
                    other.map_or_else(|| "unknown".to_string(), |code| code.to_string())
                ))
            } else {
                Err(format!("Package installation failed: {detail}"))
            }
        }
    }
}

fn summarize_stderr(stderr: &str) -> String {
    let line = stderr
        .lines()
        .map(str::trim)
        .rfind(|text| !text.is_empty())
        .unwrap_or("");
    let max_chars = 220;
    match line.char_indices().nth(max_chars) {
        Some((idx, _)) => format!("{}…", &line[..idx]),
        None => line.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn fake_exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code << 8)
    }

    #[cfg(windows)]
    fn fake_exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::windows::process::ExitStatusExt;
        std::process::ExitStatus::from_raw(code as u32)
    }

    fn fake_output(code: i32, stdout: &str) -> Output {
        Output {
            status: fake_exit_status(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    #[test]
    fn detect_install_mode_handles_dev_builds_windows_deb_rpm_and_portable() {
        let dir = tempfile::tempdir().unwrap();

        let repo_root = dir.path().join("repo");
        std::fs::create_dir_all(repo_root.join("target/debug")).unwrap();
        std::fs::write(repo_root.join("Cargo.toml"), "[workspace]\n").unwrap();
        let dev_exe = repo_root.join("target/debug/eqntide-desktop");
        std::fs::write(&dev_exe, b"bin").unwrap();
        assert_eq!(
            detect_install_mode_with(&dev_exe, false, true, false, true, None, |_, _| Ok(
                fake_output(1, "")
            )),
            InstallMode::ManualFallback
        );
        assert_eq!(
            detect_install_mode_with(&dev_exe, true, false, false, false, None, |_, _| Ok(
                fake_output(1, "")
            )),
            InstallMode::ManualFallback
        );

        let win_dir = dir.path().join("Program Files/EqnTide");
        std::fs::create_dir_all(&win_dir).unwrap();
        let win_exe = win_dir.join("eqntide-desktop.exe");
        std::fs::write(&win_exe, b"exe").unwrap();
        assert_eq!(
            detect_install_mode_with(&win_exe, true, false, false, false, None, |_, _| Ok(
                fake_output(1, "")
            )),
            InstallMode::WindowsNsis {
                install_dir: strip_windows_verbatim_prefix(
                    &std::fs::canonicalize(&win_dir).unwrap()
                )
            }
        );

        let sys_exe = dir.path().join("usr_lib_eqntide_desktop");
        std::fs::write(&sys_exe, b"bin").unwrap();
        let launcher = dir.path().join("usr_bin_eqntide-desktop");
        std::fs::write(&launcher, b"launcher").unwrap();
        assert_eq!(
            detect_install_mode_with(
                &sys_exe,
                false,
                true,
                false,
                true,
                Some(&launcher),
                |prog, _| {
                    if prog == "dpkg" {
                        Ok(fake_output(
                            0,
                            "eqntide: /usr/lib/eqntide/eqntide-desktop\n",
                        ))
                    } else {
                        Ok(fake_output(1, ""))
                    }
                }
            ),
            InstallMode::LinuxDeb {
                exe_path: launcher.clone()
            }
        );
        assert_eq!(
            detect_install_mode_with(
                &sys_exe,
                false,
                true,
                false,
                true,
                Some(&launcher),
                |prog, _| {
                    if prog == "rpm" {
                        Ok(fake_output(0, "eqntide\n"))
                    } else {
                        Ok(fake_output(1, ""))
                    }
                }
            ),
            InstallMode::LinuxRpm { exe_path: launcher }
        );
        assert_eq!(
            detect_install_mode_with(&sys_exe, false, true, false, false, None, |_, _| Ok(
                fake_output(0, "eqntide")
            )),
            InstallMode::ManualFallback
        );

        let portable_dir = dir.path().join("portable");
        std::fs::create_dir_all(portable_dir.join("scripts")).unwrap();
        let portable_exe = portable_dir.join("eqntide-desktop");
        std::fs::write(&portable_exe, b"desktop").unwrap();
        std::fs::write(portable_dir.join("eqntide-cli"), b"cli").unwrap();
        std::fs::write(
            portable_dir.join("scripts/install-addin.sh"),
            b"#!/bin/sh\n",
        )
        .unwrap();
        assert_eq!(
            detect_install_mode_with(&portable_exe, false, true, false, false, None, |_, _| Ok(
                fake_output(1, "")
            )),
            InstallMode::LinuxPortableTarGz {
                install_dir: strip_windows_verbatim_prefix(
                    &std::fs::canonicalize(&portable_dir).unwrap()
                )
            }
        );
        // Non-Linux Unix platforms (e.g. macOS) must never resolve to LinuxPortableTarGz.
        assert_eq!(
            detect_install_mode_with(&portable_exe, false, false, true, false, None, |_, _| Ok(
                fake_output(1, "")
            )),
            InstallMode::ManualFallback
        );

        let app_dir = dir.path().join("EqnTide.app");
        std::fs::create_dir_all(app_dir.join("Contents/MacOS")).unwrap();
        let mac_exe = app_dir.join("Contents/MacOS/eqntide-desktop");
        std::fs::write(&mac_exe, b"desktop").unwrap();
        std::fs::write(app_dir.join("Contents/MacOS/eqntide-cli"), b"cli").unwrap();
        std::fs::write(app_dir.join("Contents/Info.plist"), b"<plist/>").unwrap();
        assert_eq!(
            detect_install_mode_with(&mac_exe, false, false, true, false, None, |_, _| Ok(
                fake_output(1, "")
            )),
            InstallMode::MacosAppBundle {
                app_dir: strip_windows_verbatim_prefix(&std::fs::canonicalize(&app_dir).unwrap())
            }
        );
    }

    #[test]
    fn nsis_argument_formatting_strips_verbatim_prefixes_and_handles_uac_cancel() {
        assert_eq!(
            format_nsis_update_args(Path::new(r"\\?\C:\Program Files\EqnTide\")),
            r"/S /RESTART /D=C:\Program Files\EqnTide"
        );
        assert_eq!(
            format_nsis_update_args(Path::new(r"\\?\UNC\server\share\EqnTide\")),
            r"/S /RESTART /D=\\server\share\EqnTide"
        );
        assert_eq!(
            format_nsis_update_args(Path::new(r"C:\")),
            r"/S /RESTART /D=C:\"
        );

        let script = build_windows_runas_script(
            Path::new(r"C:\Users\O'Brien\AppData\Local\EqnTide\setup.exe"),
            r"/S /RESTART /D=C:\Program Files\EqnTide",
        );
        assert!(script.contains("O''Brien"));
        assert!(script.contains("InnerException"));
        assert!(script.contains("NativeErrorCode -eq 1223"));
        assert!(!encode_powershell_encoded_command(&script).is_empty());

        assert_eq!(
            map_windows_runas_exit_code(Some(0), "").unwrap(),
            UpdateInstallOutcome::ReadyToRestart(None)
        );
        assert_eq!(
            map_windows_runas_exit_code(Some(1223), "").unwrap(),
            UpdateInstallOutcome::Cancelled
        );
        assert!(map_windows_runas_exit_code(Some(5), "Access denied").is_err());
    }

    #[test]
    fn resolve_verified_powershell_exe_requires_absolute_existing_file() {
        let temp_dir = tempfile::tempdir().expect("create tempdir");
        let ps_dir = temp_dir
            .path()
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0");
        std::fs::create_dir_all(&ps_dir).expect("create PowerShell dir");
        assert!(resolve_verified_powershell_exe(Some(temp_dir.path().as_os_str())).is_none());
        assert!(resolve_verified_powershell_exe(Some(OsStr::new("relative/windows"))).is_none());
        assert!(resolve_verified_powershell_exe(None).is_none());

        let ps_path = ps_dir.join("powershell.exe");
        std::fs::write(&ps_path, b"stub").expect("write stub powershell.exe");
        let resolved = resolve_verified_powershell_exe(Some(temp_dir.path().as_os_str()))
            .expect("resolve powershell.exe");
        assert_eq!(resolved, ps_path);
    }

    #[test]
    fn pkexec_exit_codes_and_command_builders_work_correctly() {
        let exe = PathBuf::from("/usr/bin/eqntide-desktop");
        assert_eq!(
            map_pkexec_exit_code(Some(0), "", &exe).unwrap(),
            UpdateInstallOutcome::ReadyToRestart(Some(exe.clone()))
        );
        assert_eq!(
            map_pkexec_exit_code(Some(126), "", &exe).unwrap(),
            UpdateInstallOutcome::Cancelled
        );
        assert_eq!(
            map_pkexec_exit_code(Some(127), "", &exe).unwrap(),
            UpdateInstallOutcome::Cancelled
        );
        assert!(map_pkexec_exit_code(Some(1), "dpkg error", &exe).is_err());

        assert_eq!(
            build_linux_deb_pkexec_args(Path::new("/tmp/app.deb"), true),
            vec![
                "apt-get",
                "-o",
                "APT::Sandbox::User=root",
                "install",
                "-y",
                "/tmp/app.deb"
            ]
        );
        assert_eq!(
            build_linux_deb_pkexec_args(Path::new("/tmp/app.deb"), false),
            vec!["dpkg", "-i", "/tmp/app.deb"]
        );
        assert_eq!(
            build_linux_rpm_pkexec_args(Path::new("/tmp/app.rpm")),
            vec![
                "rpm",
                "-U",
                "--replacepkgs",
                "--nosignature",
                "/tmp/app.rpm"
            ]
        );
    }
}
