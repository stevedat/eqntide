//! GitHub Releases metadata fetch, SemVer comparison, and platform asset matching.

use super::{InstallMode, UpdateAsset, UpdateRelease};
use crate::version::{parse_running_version, parse_stable_semver};
use std::time::Duration;

pub(super) const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/stevedat/eqntide/releases/latest";
const GITHUB_NEW_ISSUE_URL: &str = "https://github.com/stevedat/eqntide/issues/new";
const ALLOWED_RELEASE_URL_PREFIX: &str = "https://github.com/stevedat/eqntide/";
const CHECKSUMS_ASSET_NAME: &str = "SHA256SUMS.txt";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_GITHUB_ISSUE_URL_LEN: usize = 1500;

/// Result returned by a completed GitHub Release update check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// Installed version matches or exceeds the latest stable release.
    UpToDate,
    /// A strictly newer stable release is available on GitHub.
    Available(UpdateRelease),
}

/// Returns `true` when `url` is a clean HTTPS link under the EqnTide GitHub repository.
pub fn is_trusted_release_url(url: &str) -> bool {
    url.starts_with(ALLOWED_RELEASE_URL_PREFIX) && !url.chars().any(char::is_whitespace)
}

/// Builds a percent-encoded pre-filled GitHub new-issue URL validated as a trusted EqnTide link.
pub fn build_github_issue_url(version: &str, os: &str, arch: &str) -> String {
    let safe_version = truncate_chars(version.trim(), 64);
    let safe_os = truncate_chars(os.trim(), 32);
    let safe_arch = truncate_chars(arch.trim(), 32);
    let title = format!("Bug report (EqnTide {safe_version})");
    let body = format!(
        "**Environment**\n\
         - EqnTide version: {safe_version}\n\
         - OS / Arch: {safe_os} ({safe_arch})\n\n\
         **Steps to reproduce**\n\
         1. \n\
         2. \n\n\
         **Expected vs actual behavior**\n\n\n\
         **Error report bundle**\n\
         If EqnTide saved a bundle in About -> Error Reports, please zip and attach the relevant folder."
    );
    let url = format!(
        "{GITHUB_NEW_ISSUE_URL}?title={}&body={}",
        percent_encode_query_component(&title),
        percent_encode_query_component(&body),
    );
    debug_assert!(is_trusted_release_url(&url));
    debug_assert!(url.len() < MAX_GITHUB_ISSUE_URL_LEN);
    url
}

/// Fetches release JSON from `api_url` and evaluates whether a newer stable update exists.
#[cfg(test)]
pub(super) fn check_latest_release(
    api_url: &str,
    current_version: &str,
    install_mode: InstallMode,
    is_windows: bool,
) -> Result<UpdateCheckOutcome, String> {
    check_latest_release_for_platform(
        api_url,
        current_version,
        install_mode,
        is_windows,
        false,
        std::env::consts::ARCH,
    )
}

/// Fetches release JSON from `api_url` and evaluates whether a newer stable update exists for the active platform.
pub(super) fn check_latest_release_for_platform(
    api_url: &str,
    current_version: &str,
    install_mode: InstallMode,
    is_windows: bool,
    is_macos: bool,
    arch: &str,
) -> Result<UpdateCheckOutcome, String> {
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .http_status_as_error(false);
    if is_loopback_http_url(api_url) {
        builder = builder.proxy(None);
    }
    let agent: ureq::Agent = builder.build().into();
    let user_agent = format!("eqntide-desktop/{current_version}");
    let mut response = agent
        .get(api_url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", &user_agent)
        .call()
        .map_err(|err| format!("Could not reach GitHub: {err}"))?;

    let status = response.status().as_u16();
    match status {
        200 => {
            let payload: serde_json::Value = response
                .body_mut()
                .read_json()
                .map_err(|err| format!("Invalid GitHub release response: {err}"))?;
            evaluate_release_payload_for_platform(
                &payload,
                current_version,
                install_mode,
                is_windows,
                is_macos,
                arch,
            )
        }
        403 | 429 => {
            Err("GitHub API rate limit reached. Try again later or open GitHub Releases.".into())
        }
        404 => Err("No published stable release found yet.".into()),
        other => Err(format!("Update check failed (HTTP {other}).")),
    }
}

/// Evaluates a GitHub Release JSON payload against `current_version` and `install_mode`.
#[cfg(test)]
pub(super) fn evaluate_release_payload(
    payload: &serde_json::Value,
    current_version: &str,
    install_mode: InstallMode,
    is_windows: bool,
) -> Result<UpdateCheckOutcome, String> {
    evaluate_release_payload_for_platform(
        payload,
        current_version,
        install_mode,
        is_windows,
        false,
        std::env::consts::ARCH,
    )
}

/// Evaluates a GitHub Release JSON payload against `current_version`, `install_mode`, and target platform.
pub(super) fn evaluate_release_payload_for_platform(
    payload: &serde_json::Value,
    current_version: &str,
    install_mode: InstallMode,
    is_windows: bool,
    is_macos: bool,
    arch: &str,
) -> Result<UpdateCheckOutcome, String> {
    if payload["draft"].as_bool() == Some(true) || payload["prerelease"].as_bool() == Some(true) {
        return Ok(UpdateCheckOutcome::UpToDate);
    }

    let raw_tag = payload["tag_name"]
        .as_str()
        .ok_or_else(|| "GitHub release response is missing tag_name.".to_string())?;
    if is_prerelease_tag(raw_tag) {
        return Ok(UpdateCheckOutcome::UpToDate);
    }

    let remote_semver = parse_stable_semver(raw_tag)
        .ok_or_else(|| format!("Unexpected release tag format: '{raw_tag}'."))?;
    let (current_semver, current_is_prerelease) = parse_running_version(current_version)
        .ok_or_else(|| format!("Invalid application version: '{current_version}'."))?;

    let is_newer_stable = remote_semver > current_semver
        || (remote_semver == current_semver && current_is_prerelease);
    if !is_newer_stable {
        return Ok(UpdateCheckOutcome::UpToDate);
    }

    let release_url = payload["html_url"]
        .as_str()
        .filter(|url| is_trusted_release_url(url))
        .ok_or_else(|| "GitHub release URL failed validation.".to_string())?
        .to_string();

    let windows_setup = select_matching_asset(payload, "-windows-x64-setup.exe")
        .or_else(|| select_matching_asset(payload, "-setup.exe"));
    let macos_arch = macos_arch_label(arch);
    let macos_dmg =
        macos_arch.and_then(|label| select_matching_asset(payload, &format!("-macos-{label}.dmg")));
    let macos_tarball = macos_arch
        .and_then(|label| select_matching_asset(payload, &format!("-macos-{label}.tar.gz")));
    let download_url = if is_windows {
        windows_setup
            .as_ref()
            .map(|item| item.url.clone())
            .unwrap_or_else(|| release_url.clone())
    } else if is_macos {
        macos_dmg
            .as_ref()
            .map(|item| item.url.clone())
            .unwrap_or_else(|| release_url.clone())
    } else {
        release_url.clone()
    };

    let asset = match &install_mode {
        InstallMode::WindowsNsis { .. } => windows_setup,
        InstallMode::LinuxDeb { .. } => select_matching_asset(payload, "-linux-x64.deb")
            .or_else(|| select_matching_asset(payload, ".deb")),
        InstallMode::LinuxRpm { .. } => select_matching_asset(payload, "-linux-x64.rpm")
            .or_else(|| select_matching_asset(payload, ".rpm")),
        InstallMode::LinuxPortableTarGz { .. } => {
            select_matching_asset(payload, "-linux-x64.tar.gz")
                .or_else(|| select_matching_asset(payload, ".tar.gz"))
        }
        InstallMode::MacosAppBundle { .. } => macos_tarball,
        InstallMode::ManualFallback => None,
    };
    let checksums_url = select_exact_asset_url(payload, CHECKSUMS_ASSET_NAME);

    Ok(UpdateCheckOutcome::Available(UpdateRelease {
        version: format!(
            "{}.{}.{}",
            remote_semver.0, remote_semver.1, remote_semver.2
        ),
        release_url,
        download_url,
        asset,
        checksums_url,
        install_mode,
    }))
}

fn macos_arch_label(arch: &str) -> Option<&'static str> {
    match arch {
        "aarch64" => Some("arm64"),
        "x86_64" => Some("x64"),
        _ => None,
    }
}

fn is_loopback_http_url(url: &str) -> bool {
    url.starts_with("http://127.0.0.1:")
        || url.starts_with("http://[::1]:")
        || url.starts_with("http://localhost:")
}

fn is_prerelease_tag(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .strip_prefix('v')
        .or_else(|| raw.trim().strip_prefix('V'))
        .unwrap_or(raw.trim());
    let Some((core, suffix)) = trimmed.split_once('-') else {
        return false;
    };
    !suffix.is_empty() && parse_stable_semver(core).is_some()
}

fn select_matching_asset(payload: &serde_json::Value, suffix: &str) -> Option<UpdateAsset> {
    let assets = payload["assets"].as_array()?;
    assets.iter().find_map(|asset| {
        let name = asset["name"].as_str()?;
        let url = asset["browser_download_url"].as_str()?;
        if name.ends_with(suffix) && is_trusted_release_url(url) {
            Some(UpdateAsset {
                name: name.to_string(),
                url: url.to_string(),
            })
        } else {
            None
        }
    })
}

fn select_exact_asset_url(payload: &serde_json::Value, exact_name: &str) -> Option<String> {
    let assets = payload["assets"].as_array()?;
    assets.iter().find_map(|asset| {
        let name = asset["name"].as_str()?;
        let url = asset["browser_download_url"].as_str()?;
        if name == exact_name && is_trusted_release_url(url) {
            Some(url.to_string())
        } else {
            None
        }
    })
}

fn truncate_chars(text: &str, max_chars: usize) -> &str {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

fn percent_encode_query_component(text: &str) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;

    fn sample_release(tag: &str, draft: bool, prerelease: bool) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "draft": draft,
            "prerelease": prerelease,
            "html_url": format!("https://github.com/stevedat/eqntide/releases/tag/{tag}"),
            "assets": [
                {
                    "name": "eqntide-0.12.0-windows-x64-setup.exe",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-windows-x64-setup.exe"
                },
                {
                    "name": "eqntide-0.12.0-linux-x64.deb",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-linux-x64.deb"
                },
                {
                    "name": "eqntide-0.12.0-linux-x64.rpm",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-linux-x64.rpm"
                },
                {
                    "name": "eqntide-0.12.0-linux-x64.tar.gz",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-linux-x64.tar.gz"
                },
                {
                    "name": "eqntide-0.12.0-macos-arm64.dmg",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-macos-arm64.dmg"
                },
                {
                    "name": "eqntide-0.12.0-macos-arm64.tar.gz",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-macos-arm64.tar.gz"
                },
                {
                    "name": "eqntide-0.12.0-macos-x64.dmg",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-macos-x64.dmg"
                },
                {
                    "name": "eqntide-0.12.0-macos-x64.tar.gz",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-macos-x64.tar.gz"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/SHA256SUMS.txt"
                }
            ]
        })
    }

    #[test]
    fn newer_stable_release_matches_assets_for_each_install_mode() {
        let payload = sample_release("v0.12.0", false, false);

        let win_mode = InstallMode::WindowsNsis {
            install_dir: PathBuf::from(r"C:\Program Files\EqnTide"),
        };
        let win = evaluate_release_payload(&payload, "0.11.0", win_mode.clone(), true).unwrap();
        let UpdateCheckOutcome::Available(win_rel) = win else {
            panic!("expected available release");
        };
        assert!(win_rel.can_self_update());
        assert_eq!(
            win_rel.asset.as_ref().unwrap().name,
            "eqntide-0.12.0-windows-x64-setup.exe"
        );
        assert_eq!(win_rel.download_url, win_rel.asset.as_ref().unwrap().url);

        let deb_mode = InstallMode::LinuxDeb {
            exe_path: PathBuf::from("/usr/bin/eqntide-desktop"),
        };
        let UpdateCheckOutcome::Available(deb_rel) =
            evaluate_release_payload(&payload, "0.11.0", deb_mode, false).unwrap()
        else {
            panic!("expected deb release");
        };
        assert!(deb_rel.can_self_update());
        assert_eq!(
            deb_rel.asset.as_ref().unwrap().name,
            "eqntide-0.12.0-linux-x64.deb"
        );
        assert_eq!(deb_rel.download_url, deb_rel.release_url);

        let manual =
            evaluate_release_payload(&payload, "0.11.0", InstallMode::ManualFallback, false)
                .unwrap();
        let UpdateCheckOutcome::Available(manual_rel) = manual else {
            panic!("expected manual fallback release");
        };
        assert!(!manual_rel.can_self_update());
        assert_eq!(manual_rel.download_url, manual_rel.release_url);

        let mac_mode = InstallMode::MacosAppBundle {
            app_dir: PathBuf::from("/Applications/EqnTide.app"),
        };
        let UpdateCheckOutcome::Available(mac_rel) = evaluate_release_payload_for_platform(
            &payload, "0.11.0", mac_mode, false, true, "aarch64",
        )
        .unwrap() else {
            panic!("expected macOS arm64 release");
        };
        assert!(mac_rel.can_self_update());
        assert_eq!(
            mac_rel.asset.as_ref().unwrap().name,
            "eqntide-0.12.0-macos-arm64.tar.gz"
        );
        assert!(mac_rel
            .download_url
            .ends_with("/eqntide-0.12.0-macos-arm64.dmg"));
    }

    #[test]
    fn release_without_checksums_cannot_self_update_and_falls_back_to_browser() {
        let payload = serde_json::json!({
            "tag_name": "v0.12.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/stevedat/eqntide/releases/tag/v0.12.0",
            "assets": [{
                "name": "eqntide-0.12.0-windows-x64-setup.exe",
                "browser_download_url": "https://github.com/stevedat/eqntide/releases/download/v0.12.0/eqntide-0.12.0-windows-x64-setup.exe"
            }]
        });
        let win_mode = InstallMode::WindowsNsis {
            install_dir: PathBuf::from(r"C:\Program Files\EqnTide"),
        };
        let UpdateCheckOutcome::Available(rel) =
            evaluate_release_payload(&payload, "0.11.0", win_mode, true).unwrap()
        else {
            panic!("expected available release");
        };
        assert!(!rel.can_self_update());
        assert!(rel.checksums_url.is_none());
    }

    #[test]
    fn equal_and_older_releases_report_up_to_date() {
        let equal = sample_release("v0.12.0", false, false);
        assert_eq!(
            evaluate_release_payload(&equal, "0.12.0", InstallMode::ManualFallback, true).unwrap(),
            UpdateCheckOutcome::UpToDate
        );

        let older = sample_release("v0.10.9", false, false);
        assert_eq!(
            evaluate_release_payload(&older, "0.11.0", InstallMode::ManualFallback, false).unwrap(),
            UpdateCheckOutcome::UpToDate
        );

        let newer_major = sample_release("v1.0.0", false, false);
        assert!(matches!(
            evaluate_release_payload(&newer_major, "0.11.0", InstallMode::ManualFallback, false)
                .unwrap(),
            UpdateCheckOutcome::Available(_)
        ));
    }

    #[test]
    fn running_prerelease_sees_matching_stable_as_available_and_older_stable_as_up_to_date() {
        let matching_stable = sample_release("v0.12.0", false, false);
        let win_mode = InstallMode::WindowsNsis {
            install_dir: PathBuf::from(r"C:\Program Files\EqnTide"),
        };
        let UpdateCheckOutcome::Available(rel) =
            evaluate_release_payload(&matching_stable, "0.12.0-beta.1", win_mode, true).unwrap()
        else {
            panic!("expected available");
        };
        assert_eq!(rel.version, "0.12.0");

        let older_stable = sample_release("v0.11.0", false, false);
        assert_eq!(
            evaluate_release_payload(
                &older_stable,
                "0.12.0-beta.1",
                InstallMode::ManualFallback,
                false
            )
            .unwrap(),
            UpdateCheckOutcome::UpToDate
        );

        let remote_prerelease = sample_release("v0.12.0-rc.1", false, false);
        assert_eq!(
            evaluate_release_payload(
                &remote_prerelease,
                "0.12.0-beta.1",
                InstallMode::ManualFallback,
                true
            )
            .unwrap(),
            UpdateCheckOutcome::UpToDate
        );
    }

    #[test]
    fn draft_prerelease_and_malformed_tags_are_never_offered() {
        for (draft, pre, tag) in [
            (true, false, "v0.12.0"),
            (false, true, "v0.12.0"),
            (false, false, "v0.12.0-rc.1"),
        ] {
            let payload = sample_release(tag, draft, pre);
            assert_eq!(
                evaluate_release_payload(&payload, "0.11.0", InstallMode::ManualFallback, true)
                    .unwrap(),
                UpdateCheckOutcome::UpToDate
            );
        }

        let bad_tag = sample_release("release-next", false, false);
        assert!(
            evaluate_release_payload(&bad_tag, "0.11.0", InstallMode::ManualFallback, true)
                .is_err()
        );
    }

    #[test]
    fn untrusted_urls_are_rejected_or_ignored() {
        let bad_asset = serde_json::json!({
            "tag_name": "v0.12.0",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/stevedat/eqntide/releases/tag/v0.12.0",
            "assets": [{
                "name": "eqntide-0.12.0-windows-x64-setup.exe",
                "browser_download_url": "https://evil.example.com/eqntide-0.12.0-windows-x64-setup.exe"
            }]
        });
        let UpdateCheckOutcome::Available(rel) =
            evaluate_release_payload(&bad_asset, "0.11.0", InstallMode::ManualFallback, true)
                .unwrap()
        else {
            panic!("expected available");
        };
        assert_eq!(rel.download_url, rel.release_url);
        assert!(rel.asset.is_none());

        let bad_html = serde_json::json!({
            "tag_name": "v0.12.0",
            "draft": false,
            "prerelease": false,
            "html_url": "javascript:alert(1)",
            "assets": []
        });
        assert!(
            evaluate_release_payload(&bad_html, "0.11.0", InstallMode::ManualFallback, false)
                .is_err()
        );
    }

    #[test]
    fn check_latest_release_handles_mock_http_success_and_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = sample_release("v0.12.0", false, false).to_string();

        let server = std::thread::spawn(move || {
            for (status_line, resp_body) in [
                ("200 OK", body.as_str()),
                ("403 Forbidden", "{}"),
                ("404 Not Found", "{}"),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });

        let url = format!("http://{addr}/releases/latest");
        let ok =
            check_latest_release(&url, "0.12.0-beta.1", InstallMode::ManualFallback, true).unwrap();
        assert!(matches!(ok, UpdateCheckOutcome::Available(_)));

        let rate_err =
            check_latest_release(&url, "0.11.0", InstallMode::ManualFallback, true).unwrap_err();
        assert!(rate_err.contains("rate limit"));

        let missing_err =
            check_latest_release(&url, "0.11.0", InstallMode::ManualFallback, true).unwrap_err();
        assert!(missing_err.contains("No published stable release"));

        server.join().unwrap();
    }

    #[test]
    fn github_issue_url_is_trusted_percent_encoded_and_bounded() {
        let url = build_github_issue_url("1.5.0-beta.1", "windows", "x86_64");
        assert!(url.starts_with("https://github.com/stevedat/eqntide/issues/new?title="));
        assert!(is_trusted_release_url(&url));
        assert!(url.len() < MAX_GITHUB_ISSUE_URL_LEN);
        assert!(!url.chars().any(char::is_whitespace));
        assert!(url.contains("1.5.0-beta.1"));
        assert!(url.contains("Error%20Reports"));
    }
}
