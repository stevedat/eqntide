//! On-demand GitHub Releases update checker, streaming SHA-256 downloader, and platform installer.
//!
//! ```text
//! About "Check for updates"
//!          |
//!          v
//!   check::check_latest_release (GitHub API + detect_install_mode)
//!          |
//!          v
//!   UpdateState::Available / ConfirmRestart (session/draft guard)
//!          |
//!          v
//!   download (allowlisted HTTPS redirects + SHA256SUMS.txt + atomic staging)
//!          |
//!          v
//!   install (Windows NSIS /S /RESTART, Linux pkexec deb/rpm, Linux portable swap)
//!          |
//!          v
//!   Drop Instance lock + respawn / exit
//! ```

mod check;
mod download;
mod install;
mod portable;

use crate::{Event, EventSender as Sender};
use std::path::{Path, PathBuf};
use std::sync::{atomic::AtomicBool, Arc};

/// Public GitHub Releases page used as a safe fallback link.
pub(crate) const GITHUB_RELEASES_PAGE_URL: &str = "https://github.com/stevedat/eqntide/releases";

pub use check::{build_github_issue_url, is_trusted_release_url, UpdateCheckOutcome};

/// Detected installation layout determining how in-app updates are applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallMode {
    /// Windows machine-wide or installed NSIS layout (`eqntide-desktop.exe` outside `target/`).
    WindowsNsis {
        /// Installed application root directory passed to NSIS `/D=`.
        install_dir: PathBuf,
    },
    /// Linux Debian/Ubuntu `.deb` package owned by `dpkg` with `pkexec` available.
    LinuxDeb {
        /// Resolved executable path to relaunch after package upgrade.
        exe_path: PathBuf,
    },
    /// Linux Fedora/RHEL `.rpm` package owned by `rpm` with `pkexec` available.
    LinuxRpm {
        /// Resolved executable path to relaunch after package upgrade.
        exe_path: PathBuf,
    },
    /// User-writable Linux portable `.tar.gz` bundle directory.
    LinuxPortableTarGz {
        /// Extracted portable root containing binaries and `scripts/`.
        install_dir: PathBuf,
    },
    /// User-writable macOS `EqnTide.app` bundle directory.
    MacosAppBundle {
        /// Root `.app` bundle directory containing `Contents/MacOS/eqntide-desktop`.
        app_dir: PathBuf,
    },
    /// Development `target/` build, missing `pkexec`, or unknown layout (browser fallback).
    ManualFallback,
}

/// Validated release asset candidate matched to the active platform and install mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateAsset {
    /// Expected asset filename matching an entry in `SHA256SUMS.txt`.
    pub name: String,
    /// Validated GitHub release asset download URL.
    pub url: String,
}

/// Metadata for a newer stable GitHub Release validated for in-app update or browser handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateRelease {
    /// Normalized `major.minor.patch` version string without a leading `v`.
    pub version: String,
    /// Validated HTTPS URL to the GitHub Release page.
    pub release_url: String,
    /// Validated HTTPS URL to open when downloading via browser fallback.
    pub download_url: String,
    /// Matched platform asset for in-app downloading, if available.
    pub asset: Option<UpdateAsset>,
    /// Validated HTTPS URL for `SHA256SUMS.txt`, if attached to the release.
    pub checksums_url: Option<String>,
    /// Active runtime installation mode evaluated when the release was checked.
    pub install_mode: InstallMode,
}

impl UpdateRelease {
    /// Returns `true` when this release can be downloaded, verified, and installed in-app.
    pub fn can_self_update(&self) -> bool {
        self.install_mode != InstallMode::ManualFallback
            && self.asset.is_some()
            && self.checksums_url.is_some()
    }
}

/// Streaming download progress counters reported to the About UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct UpdateProgress {
    /// Bytes received and written to the temporary staging file so far.
    pub(crate) downloaded: u64,
    /// Total expected byte length from `Content-Length`, if provided.
    pub(crate) total: Option<u64>,
}

/// Result returned after SHA-256 verification and platform installer execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UpdateInstallOutcome {
    /// Update succeeded; `Some(exe)` spawns the new Linux binary after dropping the lock,
    /// while `None` on Windows lets the elevated NSIS `/RESTART` process relaunch desktop.
    ReadyToRestart(Option<PathBuf>),
    /// User cancelled download, Windows UAC elevation, or Linux Polkit authentication.
    Cancelled,
}

/// UI state machine for the manual update checker and in-app updater in the About tab.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub(crate) enum UpdateState {
    /// No check has run in this session yet.
    #[default]
    Idle,
    /// An on-demand GitHub check is currently running in the background.
    Checking,
    /// Installed build is up to date with the latest stable GitHub Release.
    UpToDate,
    /// A newer stable release was found and is ready for in-app update or browser handoff.
    Available(UpdateRelease),
    /// Awaiting explicit user confirmation because an Office session or equation draft is active.
    ConfirmRestart(UpdateRelease),
    /// Streaming the verified release asset into `<data_local_dir>/updates/`.
    Downloading {
        /// Release currently being downloaded.
        release: UpdateRelease,
        /// Latest byte/percentage progress counters.
        progress: UpdateProgress,
    },
    /// Verifying the downloaded asset's SHA-256 digest against `SHA256SUMS.txt`.
    Verifying(UpdateRelease),
    /// Executing the elevated platform installer or portable archive swap.
    Installing(UpdateRelease),
    /// The most recent check or update step failed with a human-readable error message.
    Error(String),
}

/// Spawns a background thread that checks GitHub for a newer stable release.
pub(crate) fn spawn_update_check(tx: Sender<Event>, seq: u64) {
    std::thread::spawn(move || {
        let mode = install::detect_install_mode();
        let result = check::check_latest_release_for_platform(
            check::GITHUB_LATEST_RELEASE_URL,
            crate::version::app_version(),
            mode,
            cfg!(target_os = "windows"),
            cfg!(target_os = "macos"),
            std::env::consts::ARCH,
        );
        let _ = tx.send(Event::UpdateCheck(seq, result));
    });
}

/// Spawns a background thread that downloads, SHA-256 verifies, and installs `release`.
pub(crate) fn spawn_update_download_and_install(
    tx: Sender<Event>,
    seq: u64,
    release: UpdateRelease,
    cancel: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let result = download_verify_and_install(&tx, seq, &release, &cancel);
        let _ = tx.send(Event::UpdateInstallFinished(seq, result));
    });
}

/// Best-effort startup cleanup of stale files left under `<data_local_dir>/updates/`.
pub(crate) fn cleanup_updates_dir() {
    if let Some(local_dir) = eqntide::config::data_local_dir() {
        cleanup_updates_dir_in(&local_dir.join("updates"));
    }
}

/// Best-effort cleanup of stale files inside `updates_dir`.
pub(crate) fn cleanup_updates_dir_in(updates_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn download_verify_and_install(
    tx: &Sender<Event>,
    seq: u64,
    release: &UpdateRelease,
    cancel: &Arc<AtomicBool>,
) -> Result<UpdateInstallOutcome, String> {
    if release.install_mode == InstallMode::ManualFallback {
        return Err("In-app updates are unavailable for this installation.".into());
    }
    let asset = release
        .asset
        .as_ref()
        .ok_or_else(|| "Release is missing a matching platform asset.".to_string())?;
    let checksums_url = release
        .checksums_url
        .as_deref()
        .ok_or_else(|| "Release is missing SHA256SUMS.txt.".to_string())?;
    let updates_dir = eqntide::config::data_local_dir()
        .map(|dir| dir.join("updates"))
        .ok_or_else(|| "Could not locate local application data directory.".to_string())?;

    let manifest = match download::fetch_checksums_manifest(checksums_url, &release.version, cancel)
    {
        Ok(text) => text,
        Err(download::DownloadError::Cancelled) => return Ok(UpdateInstallOutcome::Cancelled),
        Err(download::DownloadError::Failed(err)) => return Err(err),
    };
    let expected_digest = download::parse_sha256sums(&manifest, &asset.name)?;

    let staged_path = match download::download_and_verify_asset(
        download::DownloadRequest {
            url: &asset.url,
            asset_name: &asset.name,
            expected_hex: &expected_digest,
            updates_dir: &updates_dir,
            user_version: &release.version,
            cancel,
        },
        |progress| {
            let _ = tx.send(Event::UpdateDownloadProgress(seq, progress));
        },
        || {
            let _ = tx.send(Event::UpdateVerifying(seq));
        },
    ) {
        Ok(path) => path,
        Err(download::DownloadError::Cancelled) => return Ok(UpdateInstallOutcome::Cancelled),
        Err(download::DownloadError::Failed(err)) => return Err(err),
    };

    let _ = tx.send(Event::UpdateInstalling(seq));
    let outcome = install::install_verified_update(&staged_path, &release.install_mode);
    match &outcome {
        Ok(UpdateInstallOutcome::Cancelled) | Err(_) => {
            let _ = std::fs::remove_file(&staged_path);
        }
        Ok(UpdateInstallOutcome::ReadyToRestart(Some(_))) => {
            let _ = std::fs::remove_file(&staged_path);
        }
        Ok(UpdateInstallOutcome::ReadyToRestart(None)) => {
            // Keep staged NSIS installer on Windows while elevated Setup executes;
            // startup cleanup purges <data_local_dir>/updates/ on next launch.
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_updates_dir_removes_stale_files_and_ignores_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing-updates");
        cleanup_updates_dir_in(&missing);

        let updates = dir.path().join("updates");
        std::fs::create_dir_all(updates.join("nested")).unwrap();
        std::fs::write(updates.join("old-setup.exe"), b"stale").unwrap();
        std::fs::write(updates.join("nested/file.tmp"), b"stale2").unwrap();

        cleanup_updates_dir_in(&updates);
        assert!(updates.is_dir());
        assert_eq!(std::fs::read_dir(&updates).unwrap().count(), 0);
    }
}
