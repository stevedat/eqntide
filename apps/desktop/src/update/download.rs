//! Streaming HTTPS downloader with redirect host allowlisting, cancellation, and SHA-256 verification.

use super::UpdateProgress;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tempfile::NamedTempFile;

const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
const MAX_REDIRECTS: usize = 5;
const MAX_MANIFEST_BYTES: usize = 256 * 1024;
const STREAM_CHUNK_BYTES: usize = 16 * 1024;
const PROGRESS_BYTE_STEP: u64 = 64 * 1024;
const PROGRESS_TIME_STEP: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);

const PRODUCTION_POLICY: DownloadPolicy = DownloadPolicy {
    require_https: true,
    allowed_hosts: ALLOWED_DOWNLOAD_HOSTS,
};

#[derive(Debug)]
pub(super) enum DownloadError {
    Cancelled,
    Failed(String),
}

/// Parameters for downloading and SHA-256-verifying a release asset into `updates_dir`.
pub(super) struct DownloadRequest<'a> {
    pub(super) url: &'a str,
    pub(super) asset_name: &'a str,
    pub(super) expected_hex: &'a str,
    pub(super) updates_dir: &'a Path,
    pub(super) user_version: &'a str,
    pub(super) cancel: &'a Arc<AtomicBool>,
}

/// Downloads `SHA256SUMS.txt` over allowlisted HTTPS redirects, respecting `cancel`.
pub(super) fn fetch_checksums_manifest(
    url: &str,
    user_version: &str,
    cancel: &Arc<AtomicBool>,
) -> Result<String, DownloadError> {
    fetch_checksums_manifest_with_policy(url, user_version, cancel, PRODUCTION_POLICY)
}

/// Parses `SHA256SUMS.txt` and returns the lowercase 64-hex SHA-256 digest for `expected_name`.
pub(super) fn parse_sha256sums(manifest: &str, expected_name: &str) -> Result<String, String> {
    let mut entries: HashMap<&str, String> = HashMap::new();
    for (line_idx, raw_line) in manifest.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((digest_raw, name_raw)) = split_checksum_line(trimmed) else {
            return Err(format!(
                "Malformed entry in SHA256SUMS.txt at line {}.",
                line_idx + 1
            ));
        };
        if digest_raw.len() != 64 || !digest_raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!(
                "Invalid SHA-256 digest in SHA256SUMS.txt at line {}.",
                line_idx + 1
            ));
        }
        let digest = digest_raw.to_ascii_lowercase();
        let file_name = name_raw.strip_prefix('*').unwrap_or(name_raw);
        if file_name.is_empty() || file_name.contains('/') || file_name.contains('\\') {
            return Err(format!(
                "Invalid asset name in SHA256SUMS.txt at line {}.",
                line_idx + 1
            ));
        }
        if let Some(previous) = entries.insert(file_name, digest.clone()) {
            if previous != digest {
                return Err(format!(
                    "Conflicting SHA-256 entries for '{file_name}' in SHA256SUMS.txt."
                ));
            }
        }
    }

    entries
        .remove(expected_name)
        .ok_or_else(|| format!("SHA256SUMS.txt does not contain an entry for '{expected_name}'."))
}

/// Streams `request.url` into `updates_dir`, verifies SHA-256 against `expected_hex`, and persists atomically.
pub(super) fn download_and_verify_asset<OnProgress, OnVerifying>(
    request: DownloadRequest<'_>,
    on_progress: OnProgress,
    on_verifying: OnVerifying,
) -> Result<PathBuf, DownloadError>
where
    OnProgress: FnMut(UpdateProgress),
    OnVerifying: FnOnce(),
{
    download_and_verify_with_policy(request, PRODUCTION_POLICY, on_progress, on_verifying)
}

#[derive(Clone, Copy)]
struct DownloadPolicy {
    require_https: bool,
    allowed_hosts: &'static [&'static str],
}

/// Pure-Rust streaming FIPS 180-4 SHA-256 implementation (`#![forbid(unsafe_code)]`).
#[derive(Clone)]
struct Sha256 {
    state: [u32; 8],
    total_bytes: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Sha256 {
    const INITIAL_STATE: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const ROUND_CONSTANTS: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::INITIAL_STATE,
            total_bytes: 0,
            buffer: [0_u8; 64],
            buffer_len: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(input.len() as u64);
        if self.buffer_len > 0 {
            let needed = 64 - self.buffer_len;
            let copy_len = needed.min(input.len());
            self.buffer[self.buffer_len..self.buffer_len + copy_len]
                .copy_from_slice(&input[..copy_len]);
            self.buffer_len += copy_len;
            input = &input[copy_len..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                Self::compress_block(&mut self.state, &block);
                self.buffer_len = 0;
            }
        }
        while input.len() >= 64 {
            let (block, rest) = input.split_at(64);
            let block_arr: &[u8; 64] = block.try_into().expect("64-byte slice");
            Self::compress_block(&mut self.state, block_arr);
            input = rest;
        }
        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.buffer_len = input.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.saturating_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..].fill(0);
            let block = self.buffer;
            Self::compress_block(&mut self.state, &block);
            self.buffer_len = 0;
        }
        self.buffer[self.buffer_len..56].fill(0);
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.buffer;
        Self::compress_block(&mut self.state, &final_block);

        use std::fmt::Write;
        let mut hex = String::with_capacity(64);
        for word in self.state {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }

    fn compress_block(state: &mut [u32; 8], block: &[u8; 64]) {
        let mut words = [0_u32; 64];
        let (chunks, _) = block.as_chunks::<4>();
        for (word_slot, chunk) in words[..16].iter_mut().zip(chunks) {
            *word_slot = u32::from_be_bytes(*chunk);
        }
        for idx in 16..64 {
            let sig0 = words[idx - 15].rotate_right(7)
                ^ words[idx - 15].rotate_right(18)
                ^ (words[idx - 15] >> 3);
            let sig1 = words[idx - 2].rotate_right(17)
                ^ words[idx - 2].rotate_right(19)
                ^ (words[idx - 2] >> 10);
            words[idx] = words[idx - 16]
                .wrapping_add(sig0)
                .wrapping_add(words[idx - 7])
                .wrapping_add(sig1);
        }

        let [mut reg_a, mut reg_b, mut reg_c, mut reg_d, mut reg_e, mut reg_f, mut reg_g, mut reg_h] =
            *state;

        for (round_const, word) in Self::ROUND_CONSTANTS.iter().zip(words.iter()) {
            let sum1 = reg_e.rotate_right(6) ^ reg_e.rotate_right(11) ^ reg_e.rotate_right(25);
            let ch = (reg_e & reg_f) ^ ((!reg_e) & reg_g);
            let temp1 = reg_h
                .wrapping_add(sum1)
                .wrapping_add(ch)
                .wrapping_add(*round_const)
                .wrapping_add(*word);
            let sum0 = reg_a.rotate_right(2) ^ reg_a.rotate_right(13) ^ reg_a.rotate_right(22);
            let maj = (reg_a & reg_b) ^ (reg_a & reg_c) ^ (reg_b & reg_c);
            let temp2 = sum0.wrapping_add(maj);

            reg_h = reg_g;
            reg_g = reg_f;
            reg_f = reg_e;
            reg_e = reg_d.wrapping_add(temp1);
            reg_d = reg_c;
            reg_c = reg_b;
            reg_b = reg_a;
            reg_a = temp1.wrapping_add(temp2);
        }

        let deltas = [reg_a, reg_b, reg_c, reg_d, reg_e, reg_f, reg_g, reg_h];
        for (slot, delta) in state.iter_mut().zip(deltas) {
            *slot = slot.wrapping_add(delta);
        }
    }
}

fn fetch_checksums_manifest_with_policy(
    url: &str,
    user_version: &str,
    cancel: &Arc<AtomicBool>,
    policy: DownloadPolicy,
) -> Result<String, DownloadError> {
    if cancel.load(Ordering::Acquire) {
        return Err(DownloadError::Cancelled);
    }
    let (mut reader, _) = open_allowlisted_stream(url, user_version, cancel, policy)?;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        let read_count = reader.read(&mut chunk).map_err(|err| {
            DownloadError::Failed(format!("Failed reading SHA256SUMS.txt: {err}"))
        })?;
        if read_count == 0 {
            break;
        }
        if bytes.len() + read_count > MAX_MANIFEST_BYTES {
            return Err(DownloadError::Failed(
                "SHA256SUMS.txt exceeded maximum supported size.".into(),
            ));
        }
        bytes.extend_from_slice(&chunk[..read_count]);
    }
    String::from_utf8(bytes)
        .map_err(|err| DownloadError::Failed(format!("SHA256SUMS.txt is not valid UTF-8: {err}")))
}

fn download_and_verify_with_policy<OnProgress, OnVerifying>(
    request: DownloadRequest<'_>,
    policy: DownloadPolicy,
    mut on_progress: OnProgress,
    on_verifying: OnVerifying,
) -> Result<PathBuf, DownloadError>
where
    OnProgress: FnMut(UpdateProgress),
    OnVerifying: FnOnce(),
{
    if request.cancel.load(Ordering::Acquire) {
        return Err(DownloadError::Cancelled);
    }
    let safe_name = sanitize_asset_filename(request.asset_name).map_err(DownloadError::Failed)?;
    eqntide::config::ensure_private_dir(request.updates_dir).map_err(|err| {
        DownloadError::Failed(format!("Could not prepare updates directory: {err}"))
    })?;

    let (mut reader, total) =
        open_allowlisted_stream(request.url, request.user_version, request.cancel, policy)?;
    let mut temp_file = NamedTempFile::new_in(request.updates_dir)
        .map_err(|err| DownloadError::Failed(format!("Could not stage update file: {err}")))?;

    let mut sha256 = Sha256::new();
    let mut buffer = vec![0_u8; STREAM_CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    let mut last_reported_bytes: u64 = 0;
    let mut last_reported_at = Instant::now();

    on_progress(UpdateProgress { downloaded, total });

    loop {
        if request.cancel.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        let read_count = reader
            .read(&mut buffer)
            .map_err(|err| DownloadError::Failed(format!("Update download failed: {err}")))?;
        if request.cancel.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        if read_count == 0 {
            break;
        }
        let slice = &buffer[..read_count];
        temp_file
            .write_all(slice)
            .map_err(|err| DownloadError::Failed(format!("Failed writing update file: {err}")))?;
        sha256.update(slice);
        downloaded = downloaded.saturating_add(read_count as u64);

        let now = Instant::now();
        if downloaded.saturating_sub(last_reported_bytes) >= PROGRESS_BYTE_STEP
            || now.duration_since(last_reported_at) >= PROGRESS_TIME_STEP
        {
            last_reported_bytes = downloaded;
            last_reported_at = now;
            on_progress(UpdateProgress { downloaded, total });
        }
    }

    on_progress(UpdateProgress { downloaded, total });
    on_verifying();

    temp_file
        .as_file_mut()
        .flush()
        .and_then(|()| temp_file.as_file().sync_all())
        .map_err(|err| DownloadError::Failed(format!("Failed flushing staged update: {err}")))?;

    let actual_hex = sha256.finalize_hex();
    if !actual_hex.eq_ignore_ascii_case(request.expected_hex) {
        // Drop `temp_file` without persisting so corrupt payloads never reach the target path.
        return Err(DownloadError::Failed(format!(
            "SHA-256 verification failed for {safe_name}."
        )));
    }

    let final_path = request.updates_dir.join(&safe_name);
    temp_file
        .persist(&final_path)
        .map_err(|err| DownloadError::Failed(format!("Failed saving verified update: {err}")))?;
    Ok(final_path)
}

fn open_allowlisted_stream(
    initial_url: &str,
    user_version: &str,
    cancel: &Arc<AtomicBool>,
    policy: DownloadPolicy,
) -> Result<(Box<dyn Read + Send>, Option<u64>), DownloadError> {
    let mut builder = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_response(Some(IO_TIMEOUT))
        .timeout_recv_body(Some(IO_TIMEOUT));
    if !policy.require_https {
        builder = builder.proxy(None);
    }
    let agent: ureq::Agent = builder.build().into();
    let user_agent = format!("eqntide-desktop/{user_version}");
    let mut current_url = initial_url.to_string();

    for hop in 0..=MAX_REDIRECTS {
        if cancel.load(Ordering::Acquire) {
            return Err(DownloadError::Cancelled);
        }
        validate_url_against_policy(&current_url, policy).map_err(DownloadError::Failed)?;
        let response = agent
            .get(&current_url)
            .header("User-Agent", &user_agent)
            .call()
            .map_err(|err| DownloadError::Failed(format!("Could not reach update host: {err}")))?;

        let status = response.status().as_u16();
        match status {
            200 => {
                let total = response
                    .headers()
                    .get("content-length")
                    .and_then(|val| val.to_str().ok())
                    .and_then(|text| text.trim().parse::<u64>().ok());
                return Ok((Box::new(response.into_body().into_reader()), total));
            }
            301 | 302 | 303 | 307 | 308 => {
                if hop == MAX_REDIRECTS {
                    return Err(DownloadError::Failed(
                        "Too many redirects while downloading update.".into(),
                    ));
                }
                let location = response
                    .headers()
                    .get("location")
                    .and_then(|val| val.to_str().ok())
                    .ok_or_else(|| {
                        DownloadError::Failed("Redirect response missing Location header.".into())
                    })?;
                validate_url_against_policy(location, policy).map_err(DownloadError::Failed)?;
                current_url = location.to_string();
            }
            403 | 429 => {
                return Err(DownloadError::Failed(
                    "GitHub rate limit reached while downloading. Try again later or open Releases."
                        .into(),
                ));
            }
            other => {
                return Err(DownloadError::Failed(format!(
                    "Update download failed (HTTP {other})."
                )));
            }
        }
    }

    Err(DownloadError::Failed(
        "Too many redirects while downloading update.".into(),
    ))
}

fn validate_url_against_policy(raw_url: &str, policy: DownloadPolicy) -> Result<(), String> {
    if raw_url.is_empty() || raw_url.chars().any(char::is_whitespace) {
        return Err("Update URL is empty or contains whitespace.".into());
    }
    let rest = if let Some(after_https) = raw_url.strip_prefix("https://") {
        after_https
    } else if !policy.require_https {
        raw_url
            .strip_prefix("http://")
            .ok_or_else(|| "Untrusted update URL scheme.".to_string())?
    } else {
        return Err(format!("Rejected non-HTTPS update URL: {raw_url}"));
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("Rejected malformed update URL authority.".into());
    }
    let host = extract_host(authority, policy.require_https)?;
    let normalized = host.to_ascii_lowercase();
    if policy
        .allowed_hosts
        .iter()
        .any(|allowed| *allowed == normalized)
    {
        Ok(())
    } else {
        Err(format!("Rejected untrusted redirect host: '{host}'."))
    }
}

fn extract_host(authority: &str, require_https: bool) -> Result<&str, String> {
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let Some((host, remainder)) = after_bracket.split_once(']') else {
            return Err("Malformed IPv6 host in update URL.".into());
        };
        if !remainder.is_empty() {
            let port_str = remainder
                .strip_prefix(':')
                .ok_or_else(|| "Invalid authority suffix in update URL.".to_string())?;
            validate_port(port_str, require_https)?;
        }
        return Ok(host);
    }
    if let Some((host, port_str)) = authority.split_once(':') {
        validate_port(port_str, require_https)?;
        return Ok(host);
    }
    Ok(authority)
}

fn validate_port(port_str: &str, require_https: bool) -> Result<(), String> {
    let port: u16 = port_str
        .parse()
        .map_err(|_| "Invalid port in update URL.".to_string())?;
    if require_https && port != 443 {
        return Err(format!("Rejected non-443 HTTPS port in update URL: {port}"));
    }
    Ok(())
}

fn sanitize_asset_filename(name: &str) -> Result<String, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(format!("Invalid update asset filename: '{name}'."));
    }
    Ok(name.to_string())
}

fn split_checksum_line(line: &str) -> Option<(&str, &str)> {
    if let Some((digest, rest)) = line.split_once("  ") {
        return Some((digest, rest));
    }
    if let Some((digest, rest)) = line.split_once(" *") {
        return Some((digest, rest));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    const LOCALHOST_POLICY: DownloadPolicy = DownloadPolicy {
        require_https: false,
        allowed_hosts: &["127.0.0.1"],
    };

    #[test]
    fn sha256_matches_nist_fips_180_4_test_vectors() {
        let mut empty = Sha256::new();
        empty.update(b"");
        assert_eq!(
            empty.finalize_hex(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut abc = Sha256::new();
        abc.update(b"abc");
        assert_eq!(
            abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let mut multi_block = Sha256::new();
        for chunk in b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".chunks(7) {
            multi_block.update(chunk);
        }
        assert_eq!(
            multi_block.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        let mut million_a = Sha256::new();
        let block = [b'a'; 1000];
        for _ in 0..1000 {
            million_a.update(&block);
        }
        assert_eq!(
            million_a.finalize_hex(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn production_policy_rejects_http_downgrade_and_untrusted_hosts() {
        assert!(validate_url_against_policy(
            "https://github.com/vananh2801/eqntide/releases/download/v1.0.0/app.deb",
            PRODUCTION_POLICY
        )
        .is_ok());
        assert!(validate_url_against_policy(
            "https://objects.githubusercontent.com/github-production-release-asset/123",
            PRODUCTION_POLICY
        )
        .is_ok());
        assert!(validate_url_against_policy(
            "https://release-assets.githubusercontent.com/github-production-release-asset/123",
            PRODUCTION_POLICY
        )
        .is_ok());

        assert!(validate_url_against_policy(
            "http://github.com/vananh2801/eqntide/releases/download/v1.0.0/app.deb",
            PRODUCTION_POLICY
        )
        .is_err());
        assert!(
            validate_url_against_policy("https://evil.example.com/app.deb", PRODUCTION_POLICY)
                .is_err()
        );
        assert!(validate_url_against_policy(
            "https://user@github.com/vananh2801/eqntide",
            PRODUCTION_POLICY
        )
        .is_err());
    }

    #[test]
    fn mock_http_streaming_download_verifies_sha256_and_rejects_mismatch_or_bad_redirect() {
        let dir = tempfile::tempdir().unwrap();
        let payload = b"EqnTide verified binary payload bytes".repeat(400);
        let mut hasher = Sha256::new();
        hasher.update(&payload);
        let expected_hex = hasher.finalize_hex();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_copy = payload.clone();

        let server = std::thread::spawn(move || {
            // 1. Redirect from /asset -> /cdn -> 200 OK payload.
            {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/cdn/asset.deb\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(reply.as_bytes()).unwrap();
            }
            {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_copy.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&payload_copy).unwrap();
            }
            // 2. Same payload, tested against wrong digest -> must not persist.
            {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_copy.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(&payload_copy).unwrap();
            }
            // 3. Redirect to untrusted host -> must fail immediately.
            {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let reply = "HTTP/1.1 302 Found\r\nLocation: https://evil.example.com/evil.deb\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                stream.write_all(reply.as_bytes()).unwrap();
            }
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let mut updates = Vec::new();
        let mut verified = false;
        let updates_dir = dir.path().join("updates");

        let ok_url = format!("http://{addr}/asset");
        let ok_path = download_and_verify_with_policy(
            DownloadRequest {
                url: &ok_url,
                asset_name: "eqntide-1.11.0-linux-x64.deb",
                expected_hex: &expected_hex,
                updates_dir: &updates_dir,
                user_version: "1.10.0",
                cancel: &cancel,
            },
            LOCALHOST_POLICY,
            |progress| updates.push(progress),
            || verified = true,
        )
        .unwrap();
        assert!(verified);
        assert!(ok_path.is_file());
        assert_eq!(std::fs::read(&ok_path).unwrap(), payload);
        assert_eq!(updates.last().unwrap().downloaded, payload.len() as u64);

        let mismatch_dir = dir.path().join("updates-mismatch");
        let wrong_hex = "0".repeat(64);
        let err = download_and_verify_with_policy(
            DownloadRequest {
                url: &ok_url,
                asset_name: "eqntide-1.11.0-linux-x64.deb",
                expected_hex: &wrong_hex,
                updates_dir: &mismatch_dir,
                user_version: "1.10.0",
                cancel: &cancel,
            },
            LOCALHOST_POLICY,
            |_| {},
            || {},
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Failed(msg) if msg.contains("SHA-256")));
        assert_eq!(std::fs::read_dir(&mismatch_dir).unwrap().count(), 0);

        let redirect_url = format!("http://{addr}/evil-redirect");
        let redirect_err = download_and_verify_with_policy(
            DownloadRequest {
                url: &redirect_url,
                asset_name: "eqntide-1.11.0-linux-x64.deb",
                expected_hex: &expected_hex,
                updates_dir: &mismatch_dir,
                user_version: "1.10.0",
                cancel: &cancel,
            },
            LOCALHOST_POLICY,
            |_| {},
            || {},
        )
        .unwrap_err();
        assert!(matches!(redirect_err, DownloadError::Failed(msg) if msg.contains("untrusted")));

        server.join().unwrap();
    }

    #[test]
    fn cancelled_download_stops_and_removes_partial_files() {
        let dir = tempfile::tempdir().unwrap();
        let updates_dir = dir.path().join("updates-cancel");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 1024];
            let _ = stream.read(&mut buf);
            let chunk = vec![b'x'; 32 * 1024];
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                chunk.len() * 4
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&chunk);
            std::thread::sleep(Duration::from_millis(50));
            let _ = stream.write_all(&chunk);
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_clone = cancel.clone();
        let slow_url = format!("http://{addr}/slow");
        let expected = "a".repeat(64);
        let result = download_and_verify_with_policy(
            DownloadRequest {
                url: &slow_url,
                asset_name: "eqntide-1.11.0-linux-x64.tar.gz",
                expected_hex: &expected,
                updates_dir: &updates_dir,
                user_version: "1.10.0",
                cancel: &cancel,
            },
            LOCALHOST_POLICY,
            move |progress| {
                if progress.downloaded > 0 {
                    cancel_clone.store(true, Ordering::Release);
                }
            },
            || {},
        );
        assert!(matches!(result, Err(DownloadError::Cancelled)));
        assert_eq!(std::fs::read_dir(&updates_dir).unwrap().count(), 0);
        server.join().unwrap();
    }

    #[test]
    fn parse_sha256sums_validates_format_normalization_and_rejects_malformed_manifests() {
        let upper_hex = "A".repeat(64);
        let lower_hex = "b".repeat(64);
        let manifest = format!(
            "{upper_hex}  eqntide-1.11.0-windows-x64-setup.exe\n\
             {lower_hex} *eqntide-1.11.0-linux-x64.deb\n"
        );
        assert_eq!(
            parse_sha256sums(&manifest, "eqntide-1.11.0-windows-x64-setup.exe").unwrap(),
            "a".repeat(64)
        );
        assert_eq!(
            parse_sha256sums(&manifest, "eqntide-1.11.0-linux-x64.deb").unwrap(),
            lower_hex
        );
        assert!(parse_sha256sums(&manifest, "eqntide-1.11.0-linux-x64.rpm").is_err());
        assert!(parse_sha256sums("not-hex  file.deb\n", "file.deb").is_err());
        assert!(parse_sha256sums(
            &format!("{}  ../escape.deb\n", "c".repeat(64)),
            "../escape.deb"
        )
        .is_err());
        let conflict = format!("{}  app.deb\n{}  app.deb\n", "1".repeat(64), "2".repeat(64));
        assert!(parse_sha256sums(&conflict, "app.deb").is_err());
    }

    #[test]
    fn excessive_redirects_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let updates_dir = dir.path().join("updates-redirects");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            for hop in 0..=MAX_REDIRECTS {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 1024];
                let _ = stream.read(&mut buf);
                let reply = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/hop/{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    hop + 1
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let start_url = format!("http://{addr}/hop/0");
        let expected = "0".repeat(64);
        let err = download_and_verify_with_policy(
            DownloadRequest {
                url: &start_url,
                asset_name: "eqntide-1.11.0-linux-x64.deb",
                expected_hex: &expected,
                updates_dir: &updates_dir,
                user_version: "1.10.0",
                cancel: &cancel,
            },
            LOCALHOST_POLICY,
            |_| {},
            || {},
        )
        .unwrap_err();
        assert!(matches!(err, DownloadError::Failed(msg) if msg.contains("Too many redirects")));
        server.join().unwrap();
    }
}
