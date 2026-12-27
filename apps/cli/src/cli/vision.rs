//! Local / OpenAI-compatible Vision OCR bridge for equation images.
//!
//! Sends a PNG/JPEG/WebP equation image to any OpenAI-compatible `/v1/chat/completions`
//! endpoint (such as local Ollama, LM Studio, `llama-server`, or a cloud Vision API),
//! then verifies and normalizes the returned LaTeX through EqnTide's strict parser —
//! automatically performing one compiler-verified correction retry if parsing fails.

use std::path::Path;
use std::time::Duration;

use eqntide::{base64_encode, normalize_and_verify_latex, VerifiedLatex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Default local OpenAI-compatible Vision endpoint (Ollama).
pub(super) const DEFAULT_VISION_URL: &str = "http://127.0.0.1:11434/v1/chat/completions";
/// Default Vision model identifier (override with `--vision-model` or `EQNTIDE_VISION_MODEL`).
pub(super) const DEFAULT_VISION_MODEL: &str = "qwen2.5vl:7b";

const EQUATION_OCR_SYSTEM_PROMPT: &str =
    "Transcribe the mathematical formula in the image into pure LaTeX. \
     Return ONLY the LaTeX expression with no markdown fences, no $ delimiters, \
     no explanation, and no equation numbers. Use \\begin{aligned} for multi-line formulas.";

/// Configuration for an OpenAI-compatible Vision OCR request.
#[derive(Debug, Clone)]
pub(super) struct VisionConfig {
    pub(super) endpoint: String,
    pub(super) model: String,
    pub(super) api_key: Option<String>,
    pub(super) timeout_secs: u64,
}

impl VisionConfig {
    /// Resolve configuration from explicit overrides, environment variables, and local defaults.
    pub(super) fn resolve(
        endpoint: Option<&str>,
        model: Option<&str>,
        api_key: Option<&str>,
    ) -> Self {
        let resolved_url = endpoint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("EQNTIDE_VISION_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_VISION_URL.to_owned());
        let resolved_model = model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("EQNTIDE_VISION_MODEL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_VISION_MODEL.to_owned());
        let resolved_key = api_key
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                std::env::var("EQNTIDE_VISION_API_KEY")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });
        Self {
            endpoint: resolved_url,
            model: resolved_model,
            api_key: resolved_key,
            timeout_secs: 60,
        }
    }
}

/// Verified result of an image-to-equation OCR run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct OcrEquationResult {
    pub(super) endpoint: String,
    pub(super) model: String,
    pub(super) attempts: usize,
    pub(super) raw_reply: String,
    pub(super) verified: VerifiedLatex,
}

/// Read an image file from disk and transcribe + verify its mathematical formula.
pub(super) fn ocr_equation_from_file(
    image_path: &Path,
    config: &VisionConfig,
) -> Result<OcrEquationResult, String> {
    if !image_path.is_file() {
        return Err(format!("image file not found: {}", image_path.display()));
    }
    let bytes = std::fs::read(image_path)
        .map_err(|err| format!("failed reading '{}': {err}", image_path.display()))?;
    let mime = detect_image_mime(&bytes, image_path.extension().and_then(|e| e.to_str()))?;
    ocr_equation_from_bytes(&bytes, mime, config)
}

/// Transcribe raw image bytes (PNG/JPEG/WebP) into EqnTide-verified LaTeX/OMML/MathML/alt-text.
pub(super) fn ocr_equation_from_bytes(
    image_bytes: &[u8],
    mime: &str,
    config: &VisionConfig,
) -> Result<OcrEquationResult, String> {
    if image_bytes.is_empty() {
        return Err("image payload is empty".into());
    }
    let data_uri = format!("data:{mime};base64,{}", base64_encode(image_bytes));
    let user_content = json!([
        { "type": "text", "text": "Transcribe this equation to LaTeX." },
        { "type": "image_url", "image_url": { "url": data_uri } }
    ]);

    let first_messages = vec![
        json!({ "role": "system", "content": EQUATION_OCR_SYSTEM_PROMPT }),
        json!({ "role": "user", "content": user_content.clone() }),
    ];
    let first_reply = post_vision_completion(config, &first_messages)?;
    match normalize_and_verify_latex(&first_reply) {
        Ok(verified) => Ok(OcrEquationResult {
            endpoint: config.endpoint.clone(),
            model: config.model.clone(),
            attempts: 1,
            raw_reply: first_reply,
            verified,
        }),
        Err(first_err) => {
            // One automatic compiler-verified retry feeding EqnTide's exact parse error back.
            let retry_messages = vec![
                json!({ "role": "system", "content": EQUATION_OCR_SYSTEM_PROMPT }),
                json!({ "role": "user", "content": user_content }),
                json!({ "role": "assistant", "content": first_reply }),
                json!({
                    "role": "user",
                    "content": format!(
                        "That LaTeX failed EqnTide verification with error: {first_err}. \
                         Return ONLY corrected, balanced LaTeX for the formula."
                    )
                }),
            ];
            let second_reply = post_vision_completion(config, &retry_messages)?;
            let verified = normalize_and_verify_latex(&second_reply).map_err(|second_err| {
                format!("OCR LaTeX failed verification after retry: {second_err} (reply: {second_reply})")
            })?;
            Ok(OcrEquationResult {
                endpoint: config.endpoint.clone(),
                model: config.model.clone(),
                attempts: 2,
                raw_reply: second_reply,
                verified,
            })
        }
    }
}

/// Detect image MIME type from magic header bytes (falling back to extension).
pub(super) fn detect_image_mime(bytes: &[u8], ext: Option<&str>) -> Result<&'static str, String> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok("image/gif");
    }
    match ext.map(str::to_ascii_lowercase).as_deref() {
        Some("png") => Ok("image/png"),
        Some("jpg") | Some("jpeg") => Ok("image/jpeg"),
        Some("webp") => Ok("image/webp"),
        Some("gif") => Ok("image/gif"),
        _ => Err("unsupported image format (expected PNG, JPEG, WebP, or GIF)".into()),
    }
}

fn post_vision_completion(config: &VisionConfig, messages: &[Value]) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(config.timeout_secs)))
        .build()
        .into();

    let body = json!({
        "model": config.model,
        "temperature": 0.0,
        "max_tokens": 512,
        "messages": messages,
    });

    let mut req = agent.post(&config.endpoint);
    if let Some(ref key) = config.api_key {
        req = req.header("Authorization", &format!("Bearer {key}"));
    }

    let mut response = req.send_json(&body).map_err(|err| {
        format!(
            "vision endpoint '{}' request failed: {err}",
            config.endpoint
        )
    })?;
    let json_resp: Value = response
        .body_mut()
        .read_json()
        .map_err(|err| format!("invalid JSON from vision endpoint: {err}"))?;

    extract_completion_text(&json_resp)
        .ok_or_else(|| format!("vision response missing assistant content: {json_resp}"))
}

fn extract_completion_text(resp: &Value) -> Option<String> {
    let content = resp.pointer("/choices/0/message/content")?;
    if let Some(text) = content.as_str() {
        return Some(text.trim().to_owned());
    }
    if let Some(parts) = content.as_array() {
        let joined: Vec<&str> = parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Some(joined.join("\n").trim().to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Drains an HTTP/1.1 request (headers + `Content-Length` body) completely before
    /// responding so Windows Winsock never sends TCP RST (os error 10054) on close.
    fn drain_http_request(stream: &mut TcpStream) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut raw = Vec::new();
        let mut buf = [0u8; 4096];
        let mut header_end: Option<usize> = None;
        let mut content_length: usize = 0;

        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let end = pos + 4;
                            header_end = Some(end);
                            let headers = String::from_utf8_lossy(&raw[..pos]);
                            for line in headers.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_length = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_length {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
    }

    #[test]
    fn vision_ocr_retries_and_verifies_via_local_openai_endpoint() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);

        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                drain_http_request(&mut stream);
                let attempt = hits_clone.fetch_add(1, Ordering::SeqCst) + 1;
                let reply_content = if attempt == 1 {
                    r"\frac{a+b"
                } else {
                    "```latex\n$$E = mc^2$$\n```"
                };
                let body = json!({
                    "choices": [{
                        "message": { "role": "assistant", "content": reply_content }
                    }]
                })
                .to_string();
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(http.as_bytes());
                let _ = stream.flush();
                let _ = stream.shutdown(Shutdown::Write);
                let mut eof = [0u8; 64];
                while matches!(stream.read(&mut eof), Ok(n) if n > 0) {}
            }
        });

        let fake_png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
        let cfg = VisionConfig {
            endpoint: format!("http://{addr}/v1/chat/completions"),
            model: "mock-vlm".into(),
            api_key: None,
            timeout_secs: 10,
        };
        let res = ocr_equation_from_bytes(&fake_png, "image/png", &cfg).unwrap();
        server.join().unwrap();

        assert_eq!(res.attempts, 2);
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert_eq!(res.verified.cleaned_input, "E = mc^2");
        assert!(res.verified.omml_supported);
        assert!(res.verified.alt_text.contains("c squared"));
    }
}
