//! Blocking I/O adapters. All bridge requests run off the GUI thread.

use crate::Event;
use crate::EventSender as Sender;
use eqntide_bridge::{DesktopWindowRequest, HealthResponse, WindowRequestCallback};
use std::sync::Arc;
use std::time::Duration;

/// Creates an HTTP client agent configured for loopback bridge calls with a 15-second timeout.
pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .proxy(None)
        .build()
        .into()
}

/// Loads the per-user authentication token used to talk to the local bridge server.
pub fn bridge_token() -> Result<String, String> {
    let path = eqntide_bridge::bridge_token_path()
        .ok_or_else(|| "Could not resolve per-user bridge token path".to_string())?;
    let raw = std::fs::read_to_string(&path)
        .map_err(|err| format!("Failed to read bridge token '{}': {err}", path.display()))?;
    let token = raw.trim();
    if token.is_empty() {
        return Err("Bridge authentication token is empty".into());
    }
    Ok(token.to_owned())
}

/// Performs an authenticated GET request against `base_url` and parses JSON.
pub fn get_with_base(base_url: &str, path: &str, token: &str) -> Result<serde_json::Value, String> {
    agent()
        .get(format!("{base_url}{path}"))
        .header(eqntide_bridge::BRIDGE_TOKEN_HEADER, token)
        .call()
        .map_err(|err| err.to_string())?
        .body_mut()
        .read_json()
        .map_err(|err| err.to_string())
}

/// Performs an authenticated JSON POST request against `base_url` and parses the response JSON.
pub fn post_with_base(
    base_url: &str,
    path: &str,
    body: &impl serde::Serialize,
    token: &str,
) -> Result<serde_json::Value, String> {
    agent()
        .post(format!("{base_url}{path}"))
        .header(eqntide_bridge::BRIDGE_TOKEN_HEADER, token)
        .send_json(body)
        .map_err(|err| err.to_string())?
        .body_mut()
        .read_json()
        .map_err(|err| err.to_string())
}

/// Performs an authenticated GET request against the local EqnTide bridge.
pub fn get(path: &str) -> Result<serde_json::Value, String> {
    let token = bridge_token()?;
    get_with_base("http://127.0.0.1:17890", path, &token)
}

/// Performs an authenticated JSON POST request against the local EqnTide bridge.
pub fn post(path: &str, body: &impl serde::Serialize) -> Result<serde_json::Value, String> {
    let token = bridge_token()?;
    post_with_base("http://127.0.0.1:17890", path, body, &token)
}

/// Spawns or attaches to the local EqnTide bridge HTTP server on port 17890.
pub fn start_bridge(tx: Sender<Event>) {
    std::thread::spawn(move || {
        let events = tx.clone();
        let callback: WindowRequestCallback = Arc::new(move |req: DesktopWindowRequest| {
            let _ = events.send(Event::Window(req));
        });
        let result = match eqntide_bridge::start_bridge_server_with_window_requests(
            "127.0.0.1:17890",
            Some(callback),
        ) {
            Ok(handle) => Ok(Some(handle)),
            Err(err) => healthy()
                .map(|_| None)
                .map_err(|_| format!("Bridge unavailable: {err}")),
        };
        let _ = tx.send(Event::Bridge(result));
    });
}

/// Opens `path` (or its parent directory if `path` is a file) in the system file manager.
pub fn open_folder(path: &std::path::Path) -> Result<(), String> {
    let path = if path.is_file() {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let program = "xdg-open";
    std::process::Command::new(program)
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Opens a converted `.docx` document directly in NidoOffice when installed, falling back to the OS opener.
pub fn open_in_nidooffice(path: &std::path::Path) -> Result<(), String> {
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        candidates.push(home.join(".local/bin/nidooffice"));
    }
    candidates.push(std::path::PathBuf::from("/usr/local/bin/nidooffice"));
    candidates.push(std::path::PathBuf::from("/opt/homebrew/bin/nidooffice"));
    for cli in candidates {
        if cli.is_file() {
            return std::process::Command::new(cli)
                .arg("open")
                .arg(path)
                .spawn()
                .map(|_| ())
                .map_err(|err| format!("Failed launching NidoOffice: {err}"));
        }
    }
    if let Ok(child) = std::process::Command::new("nidooffice")
        .arg("open")
        .arg(path)
        .spawn()
    {
        drop(child);
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        if std::path::Path::new("/Applications/NidoOffice.app").exists() {
            return std::process::Command::new("open")
                .args(["-a", "NidoOffice"])
                .arg(path)
                .spawn()
                .map(|_| ())
                .map_err(|err| format!("Failed opening NidoOffice.app: {err}"));
        }
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

/// Default local Ollama OpenAI-compatible Vision chat completions endpoint.
pub const DEFAULT_VISION_URL: &str = "http://127.0.0.1:11434/v1/chat/completions";
/// Default Vision model identifier used when neither settings nor env specify one.
pub const DEFAULT_VISION_MODEL: &str = "qwen2.5vl:7b";

/// Sends an equation image to a configured local/OpenAI-compatible Vision endpoint and
/// verifies the resulting LaTeX via EqnTide's strict parser (with 1 compiler-verified retry).
pub fn ocr_equation_from_image(
    path: &std::path::Path,
    endpoint_override: Option<&str>,
    model_override: Option<&str>,
) -> Result<eqntide::VerifiedLatex, String> {
    let bytes = std::fs::read(path)
        .map_err(|err| format!("Failed reading image '{}': {err}", path.display()))?;
    if bytes.is_empty() {
        return Err("Selected image file is empty".into());
    }
    let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        return Err("Unsupported image format (use PNG, JPEG, or WebP)".into());
    };
    let endpoint = endpoint_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("EQNTIDE_VISION_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_VISION_URL.to_owned());
    let model = model_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            std::env::var("EQNTIDE_VISION_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| DEFAULT_VISION_MODEL.to_owned());
    let api_key = std::env::var("EQNTIDE_VISION_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty());

    let data_uri = format!("data:{mime};base64,{}", eqntide::base64_encode(&bytes));
    let system_prompt = "Transcribe the mathematical formula in the image into pure LaTeX. \
        Return ONLY the LaTeX expression with no markdown fences, no $ delimiters, \
        no explanation, and no equation numbers. Use \\begin{aligned} for multi-line formulas.";
    let user_content = serde_json::json!([
        { "type": "text", "text": "Transcribe this equation to LaTeX." },
        { "type": "image_url", "image_url": { "url": data_uri } }
    ]);

    let first_reply = post_vision_messages(
        &endpoint,
        &model,
        api_key.as_deref(),
        &[
            serde_json::json!({ "role": "system", "content": system_prompt }),
            serde_json::json!({ "role": "user", "content": user_content.clone() }),
        ],
    )?;
    match eqntide::normalize_and_verify_latex(&first_reply) {
        Ok(verified) => Ok(verified),
        Err(first_err) => {
            let second_reply = post_vision_messages(
                &endpoint,
                &model,
                api_key.as_deref(),
                &[
                    serde_json::json!({ "role": "system", "content": system_prompt }),
                    serde_json::json!({ "role": "user", "content": user_content }),
                    serde_json::json!({ "role": "assistant", "content": first_reply }),
                    serde_json::json!({
                        "role": "user",
                        "content": format!(
                            "That LaTeX failed EqnTide verification with error: {first_err}. \
                             Return ONLY corrected, balanced LaTeX for the formula."
                        )
                    }),
                ],
            )?;
            eqntide::normalize_and_verify_latex(&second_reply)
                .map_err(|err| format!("Vision OCR output failed verification: {err}"))
        }
    }
}

fn post_vision_messages(
    endpoint: &str,
    model: &str,
    api_key: Option<&str>,
    messages: &[serde_json::Value],
) -> Result<String, String> {
    let client: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into();
    let payload = serde_json::json!({
        "model": model,
        "temperature": 0.0,
        "max_tokens": 512,
        "messages": messages,
    });
    let mut req = client.post(endpoint);
    if let Some(key) = api_key {
        req = req.header("Authorization", &format!("Bearer {key}"));
    }
    let resp: serde_json::Value = req
        .send_json(&payload)
        .map_err(|err| format!("Vision endpoint '{endpoint}' unreachable: {err}"))?
        .body_mut()
        .read_json()
        .map_err(|err| format!("Invalid Vision JSON response: {err}"))?;
    let content = resp
        .pointer("/choices/0/message/content")
        .ok_or_else(|| "Vision response missing assistant content".to_owned())?;
    if let Some(text) = content.as_str() {
        return Ok(text.trim().to_owned());
    }
    if let Some(parts) = content.as_array() {
        let joined: Vec<&str> = parts
            .iter()
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect();
        if !joined.is_empty() {
            return Ok(joined.join("\n").trim().to_owned());
        }
    }
    Err("Vision response contained empty text".into())
}

fn healthy() -> Result<(), String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(2)))
        .proxy(None)
        .build()
        .into();
    let health: HealthResponse = agent
        .get("http://127.0.0.1:17890/health")
        .call()
        .map_err(|err| err.to_string())?
        .body_mut()
        .read_json()
        .map_err(|err| err.to_string())?;
    if health.status == "ok" && health.server == "eqntide-bridge" {
        Ok(())
    } else {
        Err("Port 17890 is occupied by another service".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_client_authenticates_against_token_protected_bridge() {
        let token = "test-bridge-token-0123456789abcdef".to_string();
        let server =
            eqntide_bridge::start_bridge_server_with_token("127.0.0.1:0", None, token.clone())
                .unwrap();
        let base = format!("http://{}", server.addr());
        let sid = server.session_manager().create_session(
            "<math><mi>x</mi></math>".into(),
            None,
            Some(12.0),
        );

        assert!(get_with_base(&base, &format!("/session/{sid}"), "wrong-token").is_err());
        let fetched =
            get_with_base(&base, &format!("/session/{sid}"), server.auth_token()).unwrap();
        assert_eq!(fetched["session_id"], sid);

        let updated = post_with_base(
            &base,
            &format!("/session/{sid}/cancel"),
            &serde_json::json!({}),
            server.auth_token(),
        )
        .unwrap();
        assert_eq!(updated["status"], "cancelled");
    }
}
