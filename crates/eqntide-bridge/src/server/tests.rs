use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;

use super::super::protocol::*;
use super::super::session::SessionState;
use super::*;

#[cfg(target_os = "linux")]
#[test]
fn repeated_desktop_child_exits_are_reaped() {
    let mut children = Vec::new();
    for _ in 0..8 {
        let child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        children.push((child.id(), reap_desktop_child(child)));
    }
    for (pid, reaper) in children {
        reaper.join().unwrap();
        assert!(
            !std::path::Path::new(&format!("/proc/{pid}")).exists(),
            "child {pid} must be reaped, not left as a zombie"
        );
    }
}

struct RawHttpResponse {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

struct TestTempDir(std::path::PathBuf);

impl TestTempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn send_raw_http(addr: SocketAddr, req: &str) -> RawHttpResponse {
    let mut stream = TcpStream::connect(addr).expect("connect to test server");
    stream.write_all(req.as_bytes()).expect("write request");
    let mut response_bytes = Vec::new();
    stream
        .read_to_end(&mut response_bytes)
        .expect("read response");
    let response_str = String::from_utf8_lossy(&response_bytes);

    let (head, body) = response_str
        .split_once("\r\n\r\n")
        .unwrap_or((&response_str, ""));
    let mut lines = head.lines();
    let status_line = lines.next().unwrap_or("");
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|token| token.parse().ok())
        .unwrap_or(0);

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.trim().to_lowercase(), value.trim().to_string());
        }
    }

    RawHttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

#[test]
fn origin_policy_after_legacy_desktop_removal() {
    for origin in [
        "",
        "null",
        "NULL",
        "tauri://app",
        "http://tauri.localhost",
        "vscode-webview://123",
        "http://appsforoffice.microsoft.com",
        "http://wps.cn",
        "https://onedrive.live.com",
        "https://live.com",
        "https://www.microsoft.com",
        "https://microsoft.com",
        "https://share.kdocs.cn",
        "https://kdocs.cn",
    ] {
        assert!(!is_allowed_origin(origin), "should reject origin: {origin}");
    }
    for origin in [
        "file://",
        "file:///opt/wps/addin/index.html",
        "wps-addon://eqntide",
        "http://127.0.0.1:17890",
        "https://127.0.0.1:17890",
        "http://localhost:3000",
        "http://[::1]:17890",
        "https://appsforoffice.microsoft.com",
        "https://office.com",
        "https://word.office.com",
        "https://office365.com",
        "https://portal.office365.com",
        "https://excel.officeapps.live.com",
        "https://wps.cn",
        "https://www.wps.cn",
        "https://wps.com",
        "https://www.wps.com",
    ] {
        assert!(is_allowed_origin(origin), "should allow origin: {origin}");
    }
}

#[test]
fn test_server_health_and_cors() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();

    // 1. Test OPTIONS preflight (PNA & CORS)
    let opt_req = format!(
        "OPTIONS /health HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://localhost:3000\r\nAccess-Control-Request-Private-Network: true\r\nConnection: close\r\n\r\n"
    );
    let resp = send_raw_http(addr, &opt_req);
    assert_eq!(resp.status, 204);
    assert_eq!(
        resp.headers
            .get("access-control-allow-private-network")
            .map(|value| value.as_str()),
        Some("true")
    );
    assert_eq!(
        resp.headers
            .get("access-control-allow-origin")
            .map(|value| value.as_str()),
        Some("http://localhost:3000")
    );
    assert!(resp
        .headers
        .get("access-control-allow-headers")
        .is_some_and(|header| header.contains("X-EqnTide-Token")));

    // 2. Test GET /health without Origin does not emit wildcard Access-Control-Allow-Origin
    let get_req = format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let resp = send_raw_http(addr, &get_req);
    assert_eq!(resp.status, 200);
    assert!(!resp.headers.contains_key("access-control-allow-origin"));
    let health: HealthResponse = serde_json::from_str(&resp.body).expect("json parse");
    assert_eq!(health.status, "ok");
    assert_eq!(health.server, "eqntide-bridge");
}

#[test]
fn test_security_dns_rebinding_and_missing_host_rejected() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();

    // Send a request with spoofed/malicious Host header
    let rebinding_req = format!(
        "GET /health HTTP/1.1\r\nHost: evil-attacker.com:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    let resp = send_raw_http(addr, &rebinding_req);
    assert_eq!(resp.status, 403);
    assert!(resp.body.contains("DNS rebinding"));

    // HTTP/1.0 request without Host header must also be rejected
    let no_host_req = "GET /health HTTP/1.0\r\nConnection: close\r\n\r\n";
    let resp = send_raw_http(addr, no_host_req);
    assert_eq!(resp.status, 403);
    assert!(resp.body.contains("missing Host"));
}

#[test]
fn test_security_untrusted_and_null_origin_rejected() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();

    for bad_origin in [
        "https://malicious-website.xyz",
        "null",
        "http://office.com",
        "https://onedrive.live.com",
        "https://www.microsoft.com",
        "https://share.kdocs.cn",
    ] {
        let req = format!(
            "GET /health HTTP/1.1\r\nHost: {addr}\r\nOrigin: {bad_origin}\r\nConnection: close\r\n\r\n"
        );
        let resp = send_raw_http(addr, &req);
        assert_eq!(resp.status, 403, "origin={bad_origin}");
        assert!(resp.body.contains("untrusted Origin"));
        assert!(!resp.headers.contains_key("access-control-allow-origin"));
    }
}

#[test]
fn test_security_office_add_in_origin_allowed() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();

    // Send request from official Microsoft Office Add-in host
    let req = format!(
        "GET /health HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://appsforoffice.microsoft.com\r\nConnection: close\r\n\r\n"
    );
    let resp = send_raw_http(addr, &req);
    assert_eq!(resp.status, 200);
    assert_eq!(
        resp.headers
            .get("access-control-allow-origin")
            .map(|value| value.as_str()),
        Some("https://appsforoffice.microsoft.com")
    );
}

#[test]
fn test_session_lifecycle_longpoll() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();
    let token = server_handle.auth_token().to_owned();

    // 1. Open a new session with OMML input
    let raw_omml = r#"<w:p xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" xmlns:m=\"http://schemas.openxmlformats.org/officeDocument/2006/math\"><m:oMath><m:r><m:t>x+1</m:t></m:r></m:oMath></w:p>"#;
    let open_payload = format!("{{\"data\": \"{}\", \"format\": \"omml\"}}", raw_omml);
    let open_req = format!(
        "POST /session/open HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        open_payload.len(),
        open_payload
    );
    let resp = send_raw_http(addr, &open_req);
    assert_eq!(resp.status, 200);
    let open_res: SessionOpenResponse = serde_json::from_str(&resp.body).expect("json parse");
    assert_eq!(open_res.status, "opened");
    let session_id = open_res.session_id;

    // 2. In background thread, perform the long-poll wait
    let sid_clone = session_id.clone();
    let token_clone = token.clone();
    let wait_handle = std::thread::spawn(move || {
        let wait_req = format!(
            "GET /session/{sid_clone}/wait?timeout=10 HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token_clone}\r\nConnection: close\r\n\r\n"
        );
        let resp = send_raw_http(addr, &wait_req);
        let wait_res: SessionWaitResponse = serde_json::from_str(&resp.body).expect("json parse");
        wait_res
    });

    // 3. Update the session from the editor side
    std::thread::sleep(Duration::from_millis(50));
    let upd_payload =
        r#"{"mathml": "<math><mi>y</mi><mo>=</mo><mn>2</mn></math>", "target_mode": "omml"}"#;
    let upd_req = format!(
        "POST /session/{session_id}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        upd_payload.len(),
        upd_payload
    );
    let resp = send_raw_http(addr, &upd_req);
    assert_eq!(resp.status, 200);
    let upd_res: SessionActionResponse = serde_json::from_str(&resp.body).expect("json parse");
    assert_eq!(upd_res.status, "ok");

    // 4. Verify the waiting thread woke up with the result
    let wait_result = wait_handle.join().expect("thread join");
    assert_eq!(wait_result.status, "ready");
    assert!(wait_result
        .flat_opc
        .as_ref()
        .unwrap()
        .contains("pkg:package"));
    assert!(wait_result.omml.as_ref().unwrap().contains("m:oMath"));
}

#[test]
fn session_output_honors_the_saved_mode_for_insert_and_edit() {
    let server =
        start_bridge_server_with_window_requests("127.0.0.1:0", Some(Arc::new(|_| {}))).unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    for (initial, saved, data) in [
        ("mathtype", "omml", ""),
        ("mathtype", "omml", "<math><mi>x</mi></math>"),
        ("omml", "mathtype", ""),
        ("omml", "mathtype", "<math><mi>x</mi></math>"),
    ] {
        let body =
            serde_json::json!({"data":data,"format":"mathml","target_mode":initial}).to_string();
        let response = send_raw_http(addr, &format!(
            "POST /session/open HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()));
        assert_eq!(response.status, 200);
        let opened: SessionOpenResponse = serde_json::from_str(&response.body).unwrap();
        let sid = opened.session_id;
        let body =
            serde_json::json!({"mathml":"<math><mi>y</mi></math>","target_mode":saved}).to_string();
        let response = send_raw_http(addr, &format!(
            "POST /session/{sid}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()));
        assert_eq!(response.status, 200);
        let response = send_raw_http(addr, &format!(
            "GET /session/{sid}/wait?timeout=1 HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"));
        assert_eq!(response.status, 200);
        let result: SessionWaitResponse = serde_json::from_str(&response.body).unwrap();
        assert_eq!(result.status, "ready");
        let package = result.flat_opc.unwrap();
        if saved == "omml" {
            assert!(package.contains("m:oMath"));
            assert!(!package.contains("Equation.DSMT4"));
            assert!(result.emf_path.is_none());
            assert!(result.png_path.is_none());
            assert!(result.width_pt.is_none());
            assert!(result.height_pt.is_none());
            assert!(result.depth_pt.is_none());
            if let Some(pptx_path) = result.pptx_path {
                let _ = std::fs::remove_file(pptx_path);
            }
        } else {
            assert!(package.contains("Equation.DSMT4"));
            let path = result.emf_path.expect("MathType must retain EMF insertion");
            let image = std::fs::read(&path).unwrap();
            let mtef = eqntide::extract_mtef_from_emf(&image).unwrap();
            assert!(eqntide::mtef::decode::mtef_to_mathml(&mtef).is_some());
            std::fs::remove_file(path).unwrap();
            if let Some(png_path) = result.png_path {
                let _ = std::fs::remove_file(png_path);
            }
        }
    }
}

#[test]
fn test_convert_snippet_stateless() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();
    let token = server_handle.auth_token().to_owned();

    let snip_payload = r#"{"data": "<math><mi>a</mi><mo>+</mo><mi>b</mi></math>", "from": "mathml", "to": "flat_opc_omml"}"#;
    let snip_req = format!(
        "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        snip_payload.len(),
        snip_payload
    );
    let resp = send_raw_http(addr, &snip_req);
    assert_eq!(resp.status, 200);

    let snip_res: ConvertSnippetResponse = serde_json::from_str(&resp.body).expect("json parse");
    assert_eq!(snip_res.status, "ok");
    assert!(snip_res.result.contains("pkg:package"));
    assert!(snip_res.result.contains("m:oMath"));

    // Test EMF snippet export
    let emf_payload =
        r#"{"data": "<math><mi>x</mi><mo>+</mo><mn>1</mn></math>", "from": "mathml", "to": "emf"}"#;
    let emf_req = format!(
        "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        emf_payload.len(),
        emf_payload
    );
    let resp_emf = send_raw_http(addr, &emf_req);
    assert_eq!(resp_emf.status, 200);
    let emf_res: ConvertSnippetResponse = serde_json::from_str(&resp_emf.body).expect("json parse");
    assert_eq!(emf_res.status, "ok");
    assert!(!emf_res.result.is_empty());

    // Test PNG snippet export
    let png_payload =
        r#"{"data": "<math><mi>x</mi><mo>+</mo><mn>1</mn></math>", "from": "mathml", "to": "png"}"#;
    let png_req = format!(
        "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        png_payload.len(),
        png_payload
    );
    let resp_png = send_raw_http(addr, &png_req);
    assert_eq!(resp_png.status, 200);
    let png_res: ConvertSnippetResponse = serde_json::from_str(&resp_png.body).expect("json parse");
    assert_eq!(png_res.status, "ok");
    assert!(!png_res.result.is_empty());
}

#[test]
fn test_session_open_with_mathml_generates_latex() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();
    let token = server_handle.auth_token().to_owned();

    let open_payload = r#"{"data": "<math><mi>x</mi><mo>=</mo><mfrac><mi>a</mi><mi>b</mi></mfrac></math>", "format": "mathml", "target_mode": "mathtype"}"#;
    let open_req = format!(
        "POST /session/open HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        open_payload.len(),
        open_payload
    );
    let resp = send_raw_http(addr, &open_req);
    assert_eq!(resp.status, 200);
    let open_res: SessionOpenResponse = serde_json::from_str(&resp.body).expect("json parse");
    assert_eq!(open_res.status, "opened");
    assert_eq!(open_res.latex, Some("x=\\frac{a}{b}".into()));
}

#[test]
fn test_server_serves_addin_files() {
    let server_handle = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server_handle.addr();
    let token = server_handle.auth_token().to_owned();

    // Removed Word web endpoints stay unavailable even on upgraded installs.
    // Word now uses the VBA template and the session/conversion API only.
    for path in [
        "/manifest.xml",
        "/word-addin/manifest.xml",
        "/word-addin/commands.js",
    ] {
        let unauth = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        assert_eq!(send_raw_http(addr, &unauth).status, 401);

        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        );
        assert_eq!(send_raw_http(addr, &request).status, 404);
    }

    // 2. WPS Add-in files
    let req_wps =
        format!("GET /wps-addin/ribbon.xml HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let resp_wps = send_raw_http(addr, &req_wps);
    assert_eq!(resp_wps.status, 200);
    assert!(resp_wps.body.contains("TabEqnTide"));
    assert!(resp_wps.body.contains("btnInsertEquation"));

    let req_wps_js =
        format!("GET /wps-addin/main.js HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let resp_wps_js = send_raw_http(addr, &req_wps_js);
    assert_eq!(resp_wps_js.status, 200);
    assert!(resp_wps_js.body.contains("OnAction"));
    assert!(resp_wps_js.body.contains("hostOnAddinLoad"));
    let request = format!(
        "GET /wps-addin/scripts/commands.js HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    );
    let response = send_raw_http(addr, &request);
    assert_eq!(response.status, 200);
    assert!(response.body.contains("InsertEquation"));
    assert!(response.body.contains("WordOpenXML"));
}

#[test]
fn native_callback_receives_batch_tab_and_legacy_callback_remains_compatible() {
    let (tx, rx) = std::sync::mpsc::channel();
    let callback: WindowRequestCallback = Arc::new(move |req| {
        tx.send(req).unwrap();
    });
    let server = start_bridge_server_with_window_requests("127.0.0.1:0", Some(callback)).unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let body = r#"{"tab":"batch"}"#;
    let response = send_raw_http(
        addr,
        &format!(
            "POST /window/show HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(response.status, 200);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap()
            .tab
            .as_deref(),
        Some("batch")
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let callback: WindowCallback = Arc::new(move |id, _, _, _| {
        tx.send(id.to_owned()).unwrap();
    });
    let legacy = start_bridge_server_with_callback("127.0.0.1:0", Some(callback)).unwrap();
    let addr = legacy.addr();
    let token = legacy.auth_token().to_owned();
    let response = send_raw_http(
        addr,
        &format!(
            "POST /window/show HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    );
    assert_eq!(response.status, 200);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "");
}

#[test]
fn session_get_preserves_target_and_reports_completed_state() {
    let callback: WindowCallback = Arc::new(|_, _, _, _| {});
    let server = start_bridge_server_with_callback("127.0.0.1:0", Some(callback)).unwrap();
    let token = server.auth_token().to_owned();
    let id = server.session_manager().create_session_with_target(
        "<math><mi>x</mi></math>".into(),
        None,
        Some(14.0),
        "mathtype",
    );
    let addr = server.addr();
    let get = || {
        send_raw_http(
            addr,
            &format!(
                "GET /session/{id} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
            ),
        )
    };
    let response: serde_json::Value = serde_json::from_str(&get().body).unwrap();
    assert_eq!(response["target_mode"], "mathtype");
    assert_eq!(response["state"], "waiting");
    server.session_manager().cancel_session(&id).unwrap();
    let response: serde_json::Value = serde_json::from_str(&get().body).unwrap();
    assert_eq!(response["state"], "cancelled");
}

#[test]
fn presentation_sessions_force_mathtype_and_reject_omml_updates() {
    let callback: WindowCallback = Arc::new(|_, _, _, _| {});
    let server = start_bridge_server_with_callback("127.0.0.1:0", Some(callback)).unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let post = |path: &str, body: &str| {
        send_raw_http(addr, &format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ))
    };
    for source in ["wps_slides", "powerpoint"] {
        let opened = post(
            "/session/open",
            &serde_json::json!({"source_app": source, "target_mode": "omml"}).to_string(),
        );
        assert_eq!(opened.status, 200);
        let json: serde_json::Value = serde_json::from_str(&opened.body).unwrap();
        let id = json["session_id"].as_str().unwrap();
        let session = send_raw_http(addr, &format!(
        "GET /session/{id} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
    ));
        let json: serde_json::Value = serde_json::from_str(&session.body).unwrap();
        assert_eq!(json["source_app"], source);
        assert_eq!(json["target_mode"], "mathtype");
        let update = post(
            &format!("/session/{id}/update"),
            r#"{"mathml":"<math><mi>x</mi></math>","target_mode":"omml"}"#,
        );
        assert_eq!(update.status, 422);
        assert_eq!(server.session_manager().metadata(id).unwrap().1, "waiting");
    }
}

#[test]
fn legacy_vba_convert_route_uses_the_native_snippet_service() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let body = r#"{"data":"x+1","from":"latex","to":"omml"}"#;
    let response = send_raw_http(
        addr,
        &format!(
            "POST /convert HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(response.status, 200);
    let json: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert!(json["result"].as_str().unwrap().contains("oMath"));
}

#[test]
fn bridge_tracks_longpoll_until_its_response_is_written() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let id = server
        .session_manager()
        .create_session("<math/>".into(), None, None);
    let sid = id.clone();
    let request = std::thread::spawn(move || {
        send_raw_http(
            addr,
            &format!(
                "GET /session/{sid}/wait?timeout=5 HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
            ),
        )
    });
    let start = std::time::Instant::now();
    while server.pending_requests() == 0 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(server.pending_requests(), 1);
    server.session_manager().cancel_session(&id).unwrap();
    assert!(request.join().unwrap().body.contains("cancelled"));
    while server.pending_requests() != 0 && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(server.pending_requests(), 0);
}

#[test]
fn session_update_validates_target_compatibility() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    // 1. OMML session rejects longdiv with 422
    let omml_sid = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(12.0),
        "omml",
    );
    let body = serde_json::json!({
        "mathml": "<math><menclose notation=\"longdiv\"><mn>144</mn></menclose></math>",
        "target_mode": "omml",
        "font_pt": 12.0
    })
    .to_string();
    let resp = send_raw_http(
        addr,
        &format!(
            "POST /session/{omml_sid}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert_eq!(resp.status, 422, "body: {}", resp.body);

    // 2. MathType session accepts longdiv with 200
    let mt_sid = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(12.0),
        "mathtype",
    );
    let body_mt = serde_json::json!({
        "mathml": "<math><menclose notation=\"longdiv\"><mn>144</mn></menclose></math>",
        "target_mode": "mathtype",
        "font_pt": 12.0
    })
    .to_string();
    let resp_mt = send_raw_http(
        addr,
        &format!(
            "POST /session/{mt_sid}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_mt}",
            body_mt.len()
        ),
    );
    assert_eq!(resp_mt.status, 200, "body: {}", resp_mt.body);
    assert!(server.session_manager().remove_session(&mt_sid));

    // 3. MathType session rejects verticalstrike with 422
    let mt_sid2 = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(12.0),
        "mathtype",
    );
    let body_vs = serde_json::json!({
        "mathml": "<math><menclose notation=\"verticalstrike\"><mi>x</mi></menclose></math>",
        "target_mode": "mathtype",
        "font_pt": 12.0
    })
    .to_string();
    let resp_vs = send_raw_http(
        addr,
        &format!(
            "POST /session/{mt_sid2}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body_vs}",
            body_vs.len()
        ),
    );
    assert_eq!(resp_vs.status, 422, "body: {}", resp_vs.body);
}

#[test]
fn unauthenticated_and_wrong_token_requests_are_rejected_with_401() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();

    for (method, path, body) in [
        ("GET", "/session/latest", ""),
        ("POST", "/session/open", "{}"),
        ("POST", "/window/show", "{}"),
        ("POST", "/log", "hi"),
        ("POST", "/convert/snippet", "{}"),
    ] {
        let unauth = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(send_raw_http(addr, &unauth).status, 401, "{method} {path}");

        let wrong = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: wrong-token-value\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(send_raw_http(addr, &wrong).status, 401, "{method} {path}");
    }
}

#[test]
fn addin_static_serving_blocks_traversal_and_drive_prefixes() {
    assert!(!is_safe_relative_addin_path("C:/Windows/win.ini"));
    assert!(!is_safe_relative_addin_path(r"C:\Users\secret.txt"));
    assert!(!is_safe_relative_addin_path("../Cargo.toml"));
    assert!(!is_safe_relative_addin_path("..%2fCargo.toml"));
    assert!(!is_safe_relative_addin_path("bridge-token.js"));
    assert!(!is_safe_relative_addin_path(".hidden"));
    assert!(is_safe_relative_addin_path("main.js"));
    assert!(is_safe_relative_addin_path("assets/icons/tex-32.png"));

    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    for bad_path in [
        "/wps-addin/C:/Windows/win.ini",
        "/wps-addin/C:%5CWindows%5Cwin.ini",
        "/wps-addin/%2e%2e/Cargo.toml",
        "/wps-addin/../Cargo.toml",
        "/wps-addin/bridge-token.js",
    ] {
        let req = format!("GET {bad_path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        assert_eq!(send_raw_http(addr, &req).status, 404, "{bad_path}");
    }
}

#[test]
fn open_folder_and_convert_document_routes_are_removed() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let open_body = r#"{"path":"/tmp"}"#;
    let open_folder = format!(
        "POST /open/folder HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{open_body}",
        open_body.len()
    );
    assert_eq!(send_raw_http(addr, &open_folder).status, 404);

    let doc_body = r#"{"input_path":"sample.docx","target":"omml"}"#;
    let doc_req = format!(
        "POST /convert/document HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc_body}",
        doc_body.len()
    );
    assert_eq!(send_raw_http(addr, &doc_req).status, 404);
}

#[test]
fn invalid_session_update_writes_no_emf_and_oversized_body_returns_413() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let bogus_id = "not-a-uuid-and-missing";
    let expected_emf = crate::artifacts::preview_dir_path().join(format!("eqntide_{bogus_id}.emf"));
    let _ = std::fs::remove_file(&expected_emf);
    let upd_body = r#"{"mathml":"<math><mi>x</mi></math>","target_mode":"mathtype"}"#;
    let upd_req = format!(
        "POST /session/{bogus_id}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{upd_body}",
        upd_body.len()
    );
    assert_eq!(send_raw_http(addr, &upd_req).status, 404);
    assert!(!expected_emf.exists());

    let too_big = "a".repeat(MAX_BODY_BYTES + 16);
    let big_req = format!(
        "POST /log HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{too_big}",
        too_big.len()
    );
    assert_eq!(send_raw_http(addr, &big_req).status, 413);
}

#[test]
fn token_persistence_and_stale_session_cleanup_remove_temp_emfs() {
    let dir = std::env::temp_dir().join(format!(
        "eqntide_tok_test_{}",
        uuid::Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let tok1 = load_or_create_bridge_token_in(&dir).unwrap();
    let tok2 = load_or_create_bridge_token_in(&dir).unwrap();
    assert_eq!(tok1, tok2);
    assert!(tok1.len() >= 32);

    let mgr = SessionManager::new();
    let sid = mgr.create_session_with_target("<math/>".into(), None, Some(12.0), "mathtype");
    let emf_path = dir.join(format!("eqntide_{sid}.emf"));
    std::fs::write(&emf_path, b"emf-data").unwrap();
    mgr.update_session(
        &sid,
        "<math/>".into(),
        "<pkg:package/>".into(),
        "<m:oMath/>".into(),
        Some(emf_path.to_string_lossy().into_owned()),
        Some(10.0),
        Some(10.0),
        Some(2.0),
        Some(12.0),
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    mgr.cleanup_stale(Duration::from_millis(5));
    assert!(mgr.get_session(&sid).is_none());
    assert!(!emf_path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn session_artifacts_follow_host_requirements_and_cleanup_tracks_all_formats() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    // 1. MathType session emits emf_path + png_path + mathml + latex + target_mode; remove_session deletes both.
    let mt_sid = server.session_manager().create_session_with_source(
        "<math/>".into(),
        None,
        Some(18.0),
        "mathtype",
        Some("powerpoint".into()),
    );
    let mt_body = serde_json::json!({
        "mathml": "<math><mi>a</mi><mo>+</mo><mi>b</mi></math>",
        "target_mode": "mathtype",
        "font_pt": 18.0
    })
    .to_string();
    let mt_upd = send_raw_http(
        addr,
        &format!(
            "POST /session/{mt_sid}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mt_body}",
            mt_body.len()
        ),
    );
    assert_eq!(mt_upd.status, 200);
    let mt_wait = send_raw_http(
        addr,
        &format!(
            "GET /session/{mt_sid}/wait?timeout=1 HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(mt_wait.status, 200);
    let mt_res: SessionWaitResponse = serde_json::from_str(&mt_wait.body).unwrap();
    assert_eq!(mt_res.target_mode.as_deref(), Some("mathtype"));
    assert!(mt_res.pptx_path.is_none());
    assert!(mt_res
        .mathml
        .as_deref()
        .is_some_and(|xml| xml.contains("<mi>a</mi>")));
    assert_eq!(mt_res.latex.as_deref(), Some("a+b"));
    let mt_emf = std::path::PathBuf::from(mt_res.emf_path.expect("emf_path"));
    let mt_png = std::path::PathBuf::from(mt_res.png_path.expect("png_path"));
    assert!(mt_emf.is_file());
    assert!(mt_png.is_file());
    assert!(server.session_manager().remove_session(&mt_sid));
    assert!(!mt_emf.exists());
    assert!(!mt_png.exists());

    // 2. Document OMML sessions return Flat OPC without slide files.
    let omml_sid = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(18.0),
        "omml",
    );
    let omml_body = serde_json::json!({
        "mathml": "<math><mfrac><mi>x</mi><mi>y</mi></mfrac></math>",
        "target_mode": "omml",
        "font_pt": 18.0
    })
    .to_string();
    let omml_upd = send_raw_http(
        addr,
        &format!(
            "POST /session/{omml_sid}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{omml_body}",
            omml_body.len()
        ),
    );
    assert_eq!(omml_upd.status, 200);
    let omml_wait = send_raw_http(
        addr,
        &format!(
            "GET /session/{omml_sid}/wait?timeout=1 HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(omml_wait.status, 200);
    let omml_res: SessionWaitResponse = serde_json::from_str(&omml_wait.body).unwrap();
    assert_eq!(omml_res.target_mode.as_deref(), Some("omml"));
    assert!(omml_res.emf_path.is_none());
    assert!(omml_res.png_path.is_none());
    assert_eq!(omml_res.latex.as_deref(), Some(r"\frac{x}{y}"));
    assert!(omml_res.pptx_path.is_none());
    assert!(omml_res.flat_opc.as_deref().unwrap().contains("oMath"));
    server.session_manager().cancel_session(&omml_sid).unwrap();

    // 3. cleanup_stale also removes tracked .png and .pptx artifacts.
    let temp_dir = TestTempDir::new("eqntide_stale_slide");
    let stale_sid = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(18.0),
        "omml",
    );
    let stale_png = temp_dir.path().join("stale.png");
    let stale_pptx = temp_dir.path().join("stale.pptx");
    std::fs::write(&stale_png, b"png").unwrap();
    std::fs::write(&stale_pptx, b"pptx").unwrap();
    server
        .session_manager()
        .update_session_output(
            &stale_sid,
            super::super::session::SessionOutput {
                target_mode: "omml".into(),
                mathml: "<math/>".into(),
                latex: None,
                flat_opc: "<pkg:package/>".into(),
                omml: "<m:oMath/>".into(),
                emf_path: None,
                png_path: Some(stale_png.to_string_lossy().into_owned()),
                pptx_path: Some(stale_pptx.to_string_lossy().into_owned()),
                width_pt: None,
                height_pt: None,
                depth_pt: None,
                font_pt: Some(18.0),
            },
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(20));
    server
        .session_manager()
        .cleanup_stale(Duration::from_millis(5));
    assert!(!stale_png.exists());
    assert!(!stale_pptx.exists());
}

#[test]
fn target_sync_endpoints_enforce_auth_validation_and_settings_fallback() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    // Unauthenticated & wrong-token requests return 401.
    for (method, body) in [("GET", ""), ("POST", r#"{"target_mode":"omml"}"#)] {
        let unauth = format!(
            "{method} /target HTTP/1.1\r\nHost: {addr}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(send_raw_http(addr, &unauth).status, 401);

        let wrong = format!(
            "{method} /target HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: invalid-token\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(send_raw_http(addr, &wrong).status, 401);
    }

    // Default target is "omml".
    let initial = send_raw_http(
        addr,
        &format!(
            "GET /target HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(initial.status, 200);
    let parsed: TargetResponse = serde_json::from_str(&initial.body).unwrap();
    assert_eq!(parsed.target_mode, "omml");

    // Valid POST /target updates GET /target.
    let update_body = r#"{"target_mode":"mathtype"}"#;
    let updated = send_raw_http(
        addr,
        &format!(
            "POST /target HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{update_body}",
            update_body.len()
        ),
    );
    assert_eq!(updated.status, 200);
    let after = send_raw_http(
        addr,
        &format!(
            "GET /target HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    let parsed_after: TargetResponse = serde_json::from_str(&after.body).unwrap();
    assert_eq!(parsed_after.target_mode, "mathtype");

    // Invalid target mode or malformed JSON returns 400 and preserves state.
    for bad_body in [r#"{"target_mode":"latex"}"#, r#"{"target_mode":""}"#, "{"] {
        let bad = send_raw_http(
            addr,
            &format!(
                "POST /target HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_body}",
                bad_body.len()
            ),
        );
        assert_eq!(bad.status, 400, "body={bad_body}");
    }
    let unchanged = send_raw_http(
        addr,
        &format!(
            "GET /target HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(
        serde_json::from_str::<TargetResponse>(&unchanged.body)
            .unwrap()
            .target_mode,
        "mathtype"
    );

    // Settings loader falls back cleanly to "omml" when missing/corrupt/invalid.
    let settings_dir = TestTempDir::new("eqntide_settings_sync");
    let settings_file = settings_dir.path().join("settings.json");
    assert_eq!(
        eqntide::config::load_target_mode_from_settings(&settings_file),
        "omml"
    );
    std::fs::write(&settings_file, "{bad json").unwrap();
    assert_eq!(
        eqntide::config::load_target_mode_from_settings(&settings_file),
        "omml"
    );
    std::fs::write(&settings_file, r#"{"target":"invalid"}"#).unwrap();
    assert_eq!(
        eqntide::config::load_target_mode_from_settings(&settings_file),
        "omml"
    );
    std::fs::write(&settings_file, r#"{"target":"mathtype"}"#).unwrap();
    assert_eq!(
        eqntide::config::load_target_mode_from_settings(&settings_file),
        "mathtype"
    );
}

#[test]
fn wps_slides_addin_serving_token_sync_and_snippet_sweep() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();

    // 1. Valid /wps-slides-addin/* asset serves 200; traversal and secret paths return 404.
    let ok_req = format!(
        "GET /wps-slides-addin/ribbon.xml HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    );
    let ok_resp = send_raw_http(addr, &ok_req);
    assert_eq!(ok_resp.status, 200);
    assert!(ok_resp.body.contains("TabEqnTide"));

    for bad_path in [
        "/wps-slides-addin/%2e%2e/Cargo.toml",
        "/wps-slides-addin/../Cargo.toml",
        "/wps-slides-addin/C:/Windows/win.ini",
        "/wps-slides-addin/bridge-token.js",
    ] {
        let bad_req =
            format!("GET {bad_path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
        assert_eq!(send_raw_http(addr, &bad_req).status, 404, "{bad_path}");
    }

    // 2. Token sync writes bridge-token.js to EqnTide, EqnTide_1.0.0, EqnTideSlides, and EqnTideSlides_1.0.0.
    let jsaddons_base = TestTempDir::new("eqntide_jsaddons_sync");
    let mut target_dirs = Vec::new();
    auth::push_jsaddons_dirs(jsaddons_base.path(), &mut target_dirs);
    for dir in &target_dirs {
        std::fs::create_dir_all(dir).unwrap();
    }
    auth::sync_wps_addin_token_in_dirs("test-sync-token-123456", &target_dirs);
    for expected in [
        "EqnTide",
        "EqnTide_1.0.0",
        "EqnTideSlides",
        "EqnTideSlides_1.0.0",
    ] {
        let token_file = jsaddons_base.path().join(expected).join("bridge-token.js");
        let content = std::fs::read_to_string(&token_file).expect(expected);
        assert!(content.contains("test-sync-token-123456"), "{expected}");
    }

    // 3. Snippet temp sweep removes expired eqntide_snippet_*.{emf,png,pptx} and leaves unrelated files intact.
    let sweep_dir = TestTempDir::new("eqntide_snippet_sweep");
    let expired_emf = sweep_dir.path().join("eqntide_snippet_old.emf");
    let expired_png = sweep_dir.path().join("eqntide_snippet_old.png");
    let expired_pptx = sweep_dir.path().join("eqntide_snippet_old.pptx");
    let unrelated = sweep_dir.path().join("user_notes.pptx");
    std::fs::write(&expired_emf, b"emf").unwrap();
    std::fs::write(&expired_png, b"png").unwrap();
    std::fs::write(&expired_pptx, b"pptx").unwrap();
    std::fs::write(&unrelated, b"keep").unwrap();
    std::thread::sleep(Duration::from_millis(15));
    super::super::session::sweep_stale_snippet_files_in(sweep_dir.path(), Duration::from_millis(5));
    assert!(!expired_emf.exists());
    assert!(!expired_png.exists());
    assert!(!expired_pptx.exists());
    assert!(unrelated.exists());
}

#[test]
fn convert_snippet_http_slide_routes_and_invalid_session_no_temp_writes() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    // 1. Invalid session update writes neither .emf, .png, nor .pptx for both modes.
    let bogus_id = "missing-slide-session";
    let preview_dir = crate::artifacts::preview_dir_path();
    for ext in ["emf", "png", "pptx"] {
        let _ = std::fs::remove_file(preview_dir.join(format!("eqntide_{bogus_id}.{ext}")));
    }
    for mode in ["mathtype", "omml"] {
        let upd_body = serde_json::json!({
            "mathml": "<math><mi>x</mi></math>",
            "target_mode": mode,
            "font_pt": 18.0
        })
        .to_string();
        let upd_req = format!(
            "POST /session/{bogus_id}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{upd_body}",
            upd_body.len()
        );
        assert_eq!(send_raw_http(addr, &upd_req).status, 404);
    }
    for ext in ["emf", "png", "pptx"] {
        assert!(
            !preview_dir
                .join(format!("eqntide_{bogus_id}.{ext}"))
                .exists(),
            "unexpected preview file .{ext}"
        );
    }

    // 2. HTTP /convert/snippet picture & pptx_omml responses + 400/422 validation.
    let pic_body = r#"{"data":"x+1","from":"latex","to":"picture","font_pt":18.0}"#;
    let pic_resp = send_raw_http(
        addr,
        &format!(
            "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pic_body}",
            pic_body.len()
        ),
    );
    assert_eq!(pic_resp.status, 200);
    let pic_json: ConvertSnippetResponse = serde_json::from_str(&pic_resp.body).unwrap();
    let emf_path = pic_json.emf_path.expect("emf_path");
    let png_path = pic_json.png_path.expect("png_path");
    assert!(std::path::Path::new(&emf_path).is_file());
    assert!(std::path::Path::new(&png_path).is_file());
    let _ = std::fs::remove_file(emf_path);
    let _ = std::fs::remove_file(png_path);

    let pptx_body = r#"{"data":"x+1","from":"latex","to":"pptx_omml","font_pt":18.0}"#;
    let pptx_resp = send_raw_http(
        addr,
        &format!(
            "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pptx_body}",
            pptx_body.len()
        ),
    );
    assert_eq!(pptx_resp.status, 200);
    let pptx_json: ConvertSnippetResponse = serde_json::from_str(&pptx_resp.body).unwrap();
    let pptx_path = pptx_json.pptx_path.expect("pptx_path");
    assert!(std::path::Path::new(&pptx_path).is_file());
    assert!(pptx_json
        .omml
        .as_deref()
        .is_some_and(|xml| xml.contains("m:oMath")));
    let _ = std::fs::remove_file(pptx_path);

    let bad_font_body = r#"{"data":"x+1","from":"latex","to":"pptx_omml","font_pt":0.5}"#;
    let bad_font_resp = send_raw_http(
        addr,
        &format!(
            "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_font_body}",
            bad_font_body.len()
        ),
    );
    assert_eq!(bad_font_resp.status, 400);

    let bad_omml_body =
        r#"{"data":"\\enclose{longdiv}{144}","from":"latex","to":"pptx_omml","font_pt":18.0}"#;
    let bad_omml_resp = send_raw_http(
        addr,
        &format!(
            "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bad_omml_body}",
            bad_omml_body.len()
        ),
    );
    assert_eq!(bad_omml_resp.status, 422);
}

#[test]
fn document_session_reupdates_preserve_emf_and_clean_it_when_switching_to_omml() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let sid = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(18.0),
        "mathtype",
    );
    let post_update = |mathml: &str, mode: &str| {
        let body = serde_json::json!({
            "mathml": mathml,
            "target_mode": mode,
            "font_pt": 18.0
        })
        .to_string();
        let resp = send_raw_http(
            addr,
            &format!(
                "POST /session/{sid}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(resp.status, 200);
        let wait_resp = send_raw_http(
            addr,
            &format!(
                "GET /session/{sid}/wait?timeout=1 HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(wait_resp.status, 200);
        serde_json::from_str::<SessionWaitResponse>(&wait_resp.body).unwrap()
    };

    // 1. Document MathType updates retain the legacy EMF path without PNG.
    let first_mt = post_update("<math><mi>x</mi></math>", "mathtype");
    let emf_path = std::path::PathBuf::from(first_mt.emf_path.unwrap());
    assert!(first_mt.png_path.is_none());
    assert!(emf_path.is_file());

    let second_mt = post_update("<math><mi>y</mi></math>", "mathtype");
    assert_eq!(
        second_mt.emf_path.as_deref(),
        Some(emf_path.to_string_lossy().as_ref())
    );
    assert!(second_mt.png_path.is_none());
    assert!(emf_path.is_file(), "re-update must not delete new EMF");

    // 2. Switching to document OMML removes the legacy EMF and creates no PPTX.
    let first_omml = post_update("<math><mi>z</mi></math>", "omml");
    assert!(!emf_path.exists());

    assert!(first_omml.pptx_path.is_none());

    // 3. Further document OMML updates remain free of slide artifacts.
    let second_omml = post_update("<math><mi>w</mi></math>", "omml");
    assert!(second_omml.pptx_path.is_none());

    assert!(server.session_manager().remove_session(&sid));
}

fn session_test_uses_isolated_temp(test_name: &str, missing_directory: bool) -> bool {
    if std::env::var_os("EQNTIDE_SESSION_TEST_CHILD").is_some() {
        return true;
    }
    let directory = tempfile::tempdir().unwrap();
    let temp_path = if missing_directory {
        directory.path().join("missing")
    } else {
        directory.path().to_owned()
    };
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env("EQNTIDE_SESSION_TEST_CHILD", "1")
        .env("TMPDIR", &temp_path)
        .env("TMP", &temp_path)
        .env("TEMP", &temp_path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    false
}

#[test]
fn document_sessions_save_large_mathtype_without_png() {
    if !session_test_uses_isolated_temp(
        "bridge::server::tests::document_sessions_save_large_mathtype_without_png",
        false,
    ) {
        return;
    }
    let xml = format!("<math><mi>{}</mi></math>", "x".repeat(100));
    let math = eqntide::MathNode::parse(&xml).unwrap();
    assert!(eqntide::render_preview(&math, 72.0).is_err());
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let session_id = server.session_manager().create_session_with_target(
        xml.clone(),
        None,
        Some(72.0),
        "mathtype",
    );
    let addr = server.addr();
    let token = server.auth_token();
    let body =
        serde_json::json!({"mathml": xml, "target_mode": "mathtype", "font_pt": 72.0}).to_string();
    let response = send_raw_http(addr, &format!(
        "POST /session/{session_id}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
    ));
    assert_eq!(response.status, 200, "{}", response.body);
    match server
        .session_manager()
        .wait_session(&session_id, Duration::from_secs(1))
        .unwrap()
    {
        SessionState::Ready {
            flat_opc,
            png_path,
            pptx_path,
            emf_path,
            ..
        } => {
            assert!(flat_opc.contains("Equation.DSMT4"));
            assert!(png_path.is_none());
            assert!(pptx_path.is_none());
            assert!(std::path::Path::new(&emf_path.unwrap()).is_file());
        }
        state => panic!("unexpected state: {state:?}"),
    }
    server.session_manager().remove_session(&session_id);
}

#[test]
fn document_sessions_save_omml_without_a_temp_directory() {
    if !session_test_uses_isolated_temp(
        "bridge::server::tests::document_sessions_save_omml_without_a_temp_directory",
        true,
    ) {
        return;
    }
    assert!(!std::env::temp_dir().exists());
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let session_id = server.session_manager().create_session_with_target(
        "<math/>".into(),
        None,
        Some(12.0),
        "omml",
    );
    let addr = server.addr();
    let token = server.auth_token();
    let body = r#"{"mathml":"<math><mi>x</mi></math>","target_mode":"omml","font_pt":12}"#;
    let response = send_raw_http(addr, &format!(
        "POST /session/{session_id}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()
    ));
    assert_eq!(response.status, 200, "{}", response.body);
    match server
        .session_manager()
        .wait_session(&session_id, Duration::from_secs(1))
        .unwrap()
    {
        SessionState::Ready {
            flat_opc,
            png_path,
            pptx_path,
            emf_path,
            ..
        } => {
            assert!(flat_opc.contains("oMath"));
            assert!(png_path.is_none());
            assert!(pptx_path.is_none());
            assert!(emf_path.is_none());
        }
        state => panic!("unexpected state: {state:?}"),
    }
    server.session_manager().remove_session(&session_id);
}

#[test]
fn centralized_compute_and_diagnostic_routes_enforce_auth_host_and_origin() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    for (path, body) in [
        ("/analyze/latex", r#"{"text":"$x$"}"#),
        ("/convert/snippets", r#"{"items":[{"data":"x+1"}]}"#),
        (
            "/diagnostics/client-error",
            r#"{"stage":"test","message":"err"}"#,
        ),
    ] {
        // Missing token -> 401
        let unauth = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(send_raw_http(addr, &unauth).status, 401, "unauth {path}");

        // Wrong token -> 401
        let wrong = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: wrong-token\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(send_raw_http(addr, &wrong).status, 401, "wrong {path}");

        // Spoofed Host -> 403
        let bad_host = format!(
            "POST {path} HTTP/1.1\r\nHost: attacker.example:{}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            addr.port(),
            body.len()
        );
        assert_eq!(send_raw_http(addr, &bad_host).status, 403, "host {path}");

        // Untrusted Origin -> 403
        let bad_origin = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        assert_eq!(
            send_raw_http(addr, &bad_origin).status,
            403,
            "origin {path}"
        );
    }
}

#[test]
fn analyze_latex_http_route_returns_utf16_offsets_caret_and_bare_status() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let post = |body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST /analyze/latex HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };

    let sample = r"Giá \$5 😀, công thức $x+1$ và \[y^2\]";
    let caret_inside_second = r"Giá \$5 😀, công thức $x+1$ và \[y".encode_utf16().count();
    let payload = serde_json::json!({
        "text": sample,
        "caret_utf16": caret_inside_second,
        "mode": "caret"
    })
    .to_string();
    let resp = post(&payload);
    assert_eq!(resp.status, 200, "{}", resp.body);
    let parsed: AnalyzeLatexResponse = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(parsed.status, "ok");
    assert_eq!(parsed.matches.len(), 2);
    assert_eq!(parsed.enclosing_index, Some(1));
    assert!(!parsed.is_bare_latex);
    let units: Vec<u16> = sample.encode_utf16().collect();
    for item in &parsed.matches {
        assert_eq!(
            String::from_utf16(&units[item.utf16_start..item.utf16_end]).unwrap(),
            item.raw
        );
    }

    // Bare check mode
    let bare_resp = post(r#"{"text":"\\frac{1}{2}","mode":"bare_check"}"#);
    assert_eq!(bare_resp.status, 200);
    let bare_parsed: AnalyzeLatexResponse = serde_json::from_str(&bare_resp.body).unwrap();
    assert!(bare_parsed.matches.is_empty());
    assert!(bare_parsed.is_bare_latex);

    // Invalid mode -> 400; malformed JSON -> 400
    assert_eq!(post(r#"{"text":"$x$","mode":"nope"}"#).status, 400);
    assert_eq!(post("{").status, 400);
}

#[test]
fn convert_snippets_http_route_runs_in_parallel_enforces_limits_and_emits_diagnostics() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let events = Arc::new(std::sync::Mutex::new(
        Vec::<super::super::DiagnosticEvent>::new(),
    ));
    let events_clone = Arc::clone(&events);
    server
        .session_manager()
        .set_diagnostic_hook(Some(Arc::new(move |event| {
            events_clone.lock().unwrap().push(event.clone());
        })));

    let post = |body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST /convert/snippets HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };

    // 1. Mixed valid, 422 unsupported, and 400 invalid font_pt items preserve order and isolate errors.
    let mixed = serde_json::json!({
        "action_id": "act-http-batch",
        "source_app": "wps_writer",
        "operation": "toggle_tex",
        "items": [
            {"id": "a", "data": "x+1", "from": "latex", "to": "omml", "font_pt": 12.0},
            {"id": "b", "data": r"\enclose{longdiv}{144}", "from": "latex", "to": "omml", "font_pt": 12.0},
            {"id": "c", "data": "y+2", "from": "latex", "to": "omml", "font_pt": 0.0},
            {"id": "d", "data": r"\frac{1}{2}", "from": "latex", "to": "omml", "font_pt": 12.0}
        ]
    })
    .to_string();
    let resp = post(&mixed);
    assert_eq!(resp.status, 200, "{}", resp.body);
    let parsed: ConvertSnippetsResponse = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(parsed.status, "ok");
    assert_eq!(parsed.action_id.as_deref(), Some("act-http-batch"));
    assert_eq!(
        parsed.summary,
        ConvertSnippetsSummary {
            found: 4,
            converted: 2,
            skipped: 1,
            errors: 1,
        }
    );
    let ids: Vec<&str> = parsed.results.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["a", "b", "c", "d"]);
    assert!(parsed.results[0].ok);
    assert_eq!(parsed.results[1].status, 422);
    assert_eq!(parsed.results[2].status, 400);
    assert!(parsed.results[3].ok);

    // Failed items emitted structured server diagnostic events under the action_id.
    {
        let recorded = events.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert!(recorded.iter().all(|event| event.source == "server"
            && event.stage == "convert_snippets"
            && event.action_id.as_deref() == Some("act-http-batch")
            && event.source_app.as_deref() == Some("wps_writer")
            && event.operation.as_deref() == Some("toggle_tex")));
    }

    // 2. Empty batch, malformed JSON, and oversized batch (> MAX_BATCH_SNIPPETS) return 400.
    assert_eq!(post(r#"{"items":[]}"#).status, 400);
    assert_eq!(post("{bad json").status, 400);

    let too_many_items: Vec<_> = (0..=eqntide::service::MAX_BATCH_SNIPPETS)
        .map(|idx| serde_json::json!({"id": idx.to_string(), "data": "x+1", "from": "latex", "to": "picture"}))
        .collect();
    let oversized_body = serde_json::json!({"items": too_many_items}).to_string();
    let oversized_resp = post(&oversized_body);
    assert_eq!(oversized_resp.status, 400, "{}", oversized_resp.body);
}

#[test]
fn session_open_get_update_tracks_operation_and_legacy_requests_succeed() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let post = |path: &str, body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let get = |path: &str| {
        send_raw_http(
            addr,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
            ),
        )
    };

    // 1. Legacy open with empty data infers "insert"; non-empty data infers "edit".
    let open_insert = post("/session/open", r#"{"data":"","format":"mathml"}"#);
    assert_eq!(open_insert.status, 200);
    let insert_sid = serde_json::from_str::<SessionOpenResponse>(&open_insert.body)
        .unwrap()
        .session_id;
    let insert_meta: serde_json::Value =
        serde_json::from_str(&get(&format!("/session/{insert_sid}")).body).unwrap();
    assert_eq!(insert_meta["operation"], "insert");

    let open_edit = post(
        "/session/open",
        r#"{"data":"<math><mi>x</mi></math>","format":"mathml","action_id":"act-edit-1","source_app":"word"}"#,
    );
    assert_eq!(open_edit.status, 200);
    let edit_sid = serde_json::from_str::<SessionOpenResponse>(&open_edit.body)
        .unwrap()
        .session_id;
    let edit_meta: serde_json::Value =
        serde_json::from_str(&get(&format!("/session/{edit_sid}")).body).unwrap();
    assert_eq!(edit_meta["operation"], "edit");
    assert_eq!(edit_meta["action_id"], "act-edit-1");

    // Subsequent update without operation keeps the tracked "edit" operation.
    let upd = post(
        &format!("/session/{edit_sid}/update"),
        r#"{"mathml":"<math><mi>z</mi></math>","target_mode":"omml"}"#,
    );
    assert_eq!(upd.status, 200);
    let after_meta: serde_json::Value =
        serde_json::from_str(&get(&format!("/session/{edit_sid}")).body).unwrap();
    assert_eq!(after_meta["operation"], "edit");
    assert_eq!(after_meta["action_id"], "act-edit-1");
    server.session_manager().remove_session(&insert_sid);
    server.session_manager().remove_session(&edit_sid);
}

#[test]
fn client_error_route_validates_bounds_correlates_session_and_emits_diagnostic() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let events = Arc::new(std::sync::Mutex::new(
        Vec::<super::super::DiagnosticEvent>::new(),
    ));
    let events_clone = Arc::clone(&events);
    server
        .session_manager()
        .set_diagnostic_hook(Some(Arc::new(move |event| {
            events_clone.lock().unwrap().push(event.clone());
        })));

    let post = |path: &str, body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };

    // 1. Empty stage/message or malformed JSON rejected with 400.
    for bad in [
        r#"{"stage":"","message":"boom"}"#,
        r#"{"stage":"dom_insert","message":"   "}"#,
        "{",
    ] {
        assert_eq!(post("/diagnostics/client-error", bad).status, 400, "{bad}");
    }
    assert!(events.lock().unwrap().is_empty());

    // 2. Submitting with session_id backfills action_id/source_app/operation from session and truncates long fields.
    let open = post(
        "/session/open",
        r#"{"data":"<math><mi>x</mi></math>","format":"mathml","action_id":"act-sess-9","source_app":"word"}"#,
    );
    let sid = serde_json::from_str::<SessionOpenResponse>(&open.body)
        .unwrap()
        .session_id;

    let long_preview = "v".repeat(3000);
    let client_payload = serde_json::json!({
        "session_id": sid,
        "stage": "dom_insert",
        "message": "Word COM rejected InsertXML",
        "context_preview": long_preview
    })
    .to_string();
    let resp = post("/diagnostics/client-error", &client_payload);
    assert_eq!(resp.status, 200, "{}", resp.body);
    let status: StatusResponse = serde_json::from_str(&resp.body).unwrap();
    assert_eq!(status.status, "ok");

    let recorded = events.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    let event = &recorded[0];
    assert_eq!(event.source, "client");
    assert_eq!(event.action_id.as_deref(), Some("act-sess-9"));
    assert_eq!(event.session_id.as_deref(), Some(sid.as_str()));
    assert_eq!(event.source_app.as_deref(), Some("word"));
    assert_eq!(event.operation.as_deref(), Some("edit"));
    assert_eq!(event.stage, "dom_insert");
    assert_eq!(event.message, "Word COM rejected InsertXML");
    assert!(event
        .context_preview
        .as_deref()
        .is_some_and(|preview| preview.ends_with("...") && preview.len() < 2100));
    server.session_manager().remove_session(&sid);
}

fn list_report_bundles(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<std::path::PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(eqntide::diagnostics::BUNDLE_PREFIX))
        })
        .collect();
    dirs.sort();
    dirs
}

#[test]
fn bridge_error_reports_group_toggle_tex_by_action_id_and_decode_binary_payloads() {
    let report_root = tempfile::tempdir().unwrap();
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    server
        .session_manager()
        .set_error_report_dir(Some(report_root.path().to_path_buf()));
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let post = |path: &str, body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };

    let ole_a = eqntide::docx::base64_encode(b"BAD-OLE-ITEM-A");
    let ole_b = eqntide::docx::base64_encode(b"BAD-OLE-ITEM-B");
    let batch_body = serde_json::json!({
        "action_id": "act-toggle-42",
        "source_app": "word",
        "operation": "toggle_tex",
        "items": [
            { "id": "eq1", "data": ole_a, "from": "ole_base64", "to": "latex", "font_pt": 12.0 },
            { "id": "eq2", "data": ole_b, "from": "ole_base64", "to": "latex", "font_pt": 12.0 }
        ]
    })
    .to_string();
    let batch_resp = post("/convert/snippets", &batch_body);
    assert_eq!(batch_resp.status, 200, "{}", batch_resp.body);

    // Follow up with a client-side error sharing the same action_id, carrying token + user path.
    let client_body = serde_json::json!({
        "action_id": "act-toggle-42",
        "source_app": "word",
        "operation": "toggle_tex",
        "stage": "dom_insert",
        "message": format!("Insert failed for /home/alice/private/exam.docx with token {token}")
    })
    .to_string();
    let client_resp = post("/diagnostics/client-error", &client_body);
    assert_eq!(client_resp.status, 200, "{}", client_resp.body);

    let bundles = list_report_bundles(report_root.path());
    assert_eq!(
        bundles.len(),
        1,
        "chunked Toggle TeX + client error with same action_id must share one bundle"
    );
    let bundle_name = bundles[0].file_name().unwrap().to_string_lossy();
    assert!(bundle_name.ends_with("_toggle-tex"), "{bundle_name}");

    let payloads = bundles[0].join("payloads");
    assert_eq!(
        std::fs::read(payloads.join("ole.bin")).unwrap(),
        b"BAD-OLE-ITEM-A"
    );
    assert_eq!(
        std::fs::read(payloads.join("ole_2.bin")).unwrap(),
        b"BAD-OLE-ITEM-B"
    );

    let markdown = std::fs::read_to_string(bundles[0].join(format!("{bundle_name}.md"))).unwrap();
    assert!(markdown.contains("**Total Errors:** 3"));
    assert!(markdown.contains("payloads/ole.bin"));
    assert!(markdown.contains("payloads/ole_2.bin"));
    assert!(!markdown.contains(&token));
    assert!(!markdown.contains("/home/alice"));
    assert!(!markdown.contains("alice"));
}

#[test]
fn bridge_error_reports_group_insert_and_edit_by_session_id() {
    let report_root = tempfile::tempdir().unwrap();
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    server
        .session_manager()
        .set_error_report_dir(Some(report_root.path().to_path_buf()));
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let post = |path: &str, body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };

    // 1. Edit session: /session/open parse failure + /session/:id/update failure + client-error.
    let bad_ole = eqntide::docx::base64_encode(b"CORRUPT-SESSION-OLE");
    let open_edit = post(
        "/session/open",
        &serde_json::json!({
            "data": bad_ole,
            "format": "ole_base64",
            "source_app": "word",
            "target_mode": "omml"
        })
        .to_string(),
    );
    assert_eq!(open_edit.status, 200, "{}", open_edit.body);
    let edit_sid = serde_json::from_str::<SessionOpenResponse>(&open_edit.body)
        .unwrap()
        .session_id;

    let bad_update = post(
        &format!("/session/{edit_sid}/update"),
        r#"{"mathml":"<math><broken","target_mode":"omml"}"#,
    );
    assert_eq!(bad_update.status, 422);

    let client_err = post(
        "/diagnostics/client-error",
        &serde_json::json!({
            "session_id": edit_sid,
            "stage": "dom_insert",
            "message": "Word COM error during edit save"
        })
        .to_string(),
    );
    assert_eq!(client_err.status, 200);

    // 2. Insert session: empty open -> update rejected in PowerPoint for OMML target.
    let open_insert = post(
        "/session/open",
        r#"{"data":"","format":"mathml","source_app":"powerpoint","target_mode":"mathtype"}"#,
    );
    assert_eq!(open_insert.status, 200);
    let insert_sid = serde_json::from_str::<SessionOpenResponse>(&open_insert.body)
        .unwrap()
        .session_id;
    let bad_ppt_update = post(
        &format!("/session/{insert_sid}/update"),
        r#"{"mathml":"<math><mi>x</mi></math>","target_mode":"omml"}"#,
    );
    assert_eq!(bad_ppt_update.status, 422);

    let bundles = list_report_bundles(report_root.path());
    assert_eq!(bundles.len(), 2);

    let edit_bundle = bundles
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("_edit")
        })
        .expect("expected edit bundle");
    let edit_name = edit_bundle.file_name().unwrap().to_string_lossy();
    let edit_md = std::fs::read_to_string(edit_bundle.join(format!("{edit_name}.md"))).unwrap();
    assert!(edit_md.contains("**Total Errors:** 3"));
    assert_eq!(
        std::fs::read(edit_bundle.join("payloads").join("ole.bin")).unwrap(),
        b"CORRUPT-SESSION-OLE"
    );

    let insert_bundle = bundles
        .iter()
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .ends_with("_insert")
        })
        .expect("expected insert bundle");
    let insert_name = insert_bundle.file_name().unwrap().to_string_lossy();
    let insert_md =
        std::fs::read_to_string(insert_bundle.join(format!("{insert_name}.md"))).unwrap();
    assert!(insert_md.contains("**Total Errors:** 1"));
    assert!(!insert_bundle.join("payloads").exists());

    server.session_manager().remove_session(&edit_sid);
    server.session_manager().remove_session(&insert_sid);
}

#[test]
fn flat_opc_batch_endpoint_security_validation_mixed_inline_shapes_and_omaths() {
    let report_root = tempfile::tempdir().unwrap();
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    server
        .session_manager()
        .set_error_report_dir(Some(report_root.path().to_path_buf()));
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let post_with = |host: &str, origin_hdr: &str, tok_hdr: &str, body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST /convert/flat-opc-batch HTTP/1.1\r\nHost: {host}\r\n{origin_hdr}{tok_hdr}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let auth_hdr = format!("{BRIDGE_TOKEN_HEADER}: {token}\r\n");

    // 1. Security checks: untrusted Host -> 403, untrusted Origin -> 403, missing/wrong token -> 401.
    assert_eq!(post_with("evil.example", "", &auth_hdr, "{}").status, 403);
    assert_eq!(
        post_with(
            &addr.to_string(),
            "Origin: https://evil.example\r\n",
            &auth_hdr,
            "{}"
        )
        .status,
        403
    );
    assert_eq!(post_with(&addr.to_string(), "", "", "{}").status, 401);
    assert_eq!(
        post_with(
            &addr.to_string(),
            "",
            &format!("{BRIDGE_TOKEN_HEADER}: wrong-token\r\n"),
            "{}"
        )
        .status,
        401
    );

    // 2. Request validation: empty flat_opc and unknown target_kind -> 400.
    let empty_body = serde_json::json!({
        "flat_opc": "   ",
        "target_kind": "omaths"
    })
    .to_string();
    assert_eq!(
        post_with(&addr.to_string(), "", &auth_hdr, &empty_body).status,
        400
    );
    let bad_kind_body = serde_json::json!({
        "flat_opc": "<pkg:package/>",
        "target_kind": "shapes"
    })
    .to_string();
    assert_eq!(
        post_with(&addr.to_string(), "", &auth_hdr, &bad_kind_body).status,
        400
    );

    // 3. OMaths batch over HTTP with AlternateContent (Choice-only) and bloated styles.xml.
    let omath_pkg = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/word/styles.xml" pkg:contentType="application/xml">
    <pkg:xmlData><w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><m:oMath xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"><m:r><m:t>skip</m:t></m:r></m:oMath></w:styles></pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData>
      <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
                  xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
        <w:body><w:p>
          <m:oMath><m:r><m:t>x+1</m:t></m:r></m:oMath>
          <mc:AlternateContent>
            <mc:Choice Requires="w14"><m:oMath><m:r><m:t>y+2</m:t></m:r></m:oMath></mc:Choice>
            <mc:Fallback><m:oMath><m:r><m:t>ignored</m:t></m:r></m:oMath></mc:Fallback>
          </mc:AlternateContent>
        </w:p></w:body>
      </w:document>
    </pkg:xmlData>
  </pkg:part>
</pkg:package>"#;

    let omath_req = serde_json::json!({
        "flat_opc": omath_pkg,
        "target_kind": "omaths",
        "expected_count": 2,
        "action_id": "act-omath-ok",
        "source_app": "word",
        "operation": "toggle_tex"
    })
    .to_string();
    let omath_resp = post_with(&addr.to_string(), "", &auth_hdr, &omath_req);
    assert_eq!(omath_resp.status, 200, "{}", omath_resp.body);
    let omath_parsed: ConvertFlatOpcBatchResponse = serde_json::from_str(&omath_resp.body).unwrap();
    assert_eq!(omath_parsed.status, "ok");
    assert_eq!(omath_parsed.extracted_count, 2);
    assert_eq!(omath_parsed.items.len(), 2);
    assert_eq!(omath_parsed.items[0].latex.as_deref(), Some("x+1"));
    assert_eq!(omath_parsed.items[1].latex.as_deref(), Some("y+2"));

    // 4. Mixed inline_shapes over HTTP: valid equation, PNG in AlternateContent, floating anchor
    // (ignored), corrupt EMF equation, and corrupt OLE equation -> single correlated bundle with both binaries.
    let math_ok = eqntide::MathNode::parse("<math><mi>a</mi><mo>+</mo><mi>b</mi></math>").unwrap();
    let mtef_ok = eqntide::mathml_to_mtef_bytes(&math_ok).unwrap();
    let ole_ok = eqntide::ole::make_ole(&eqntide::mtef::make_equation_native(&mtef_ok)).unwrap();
    let complete_ok = eqntide::mtef::build_mtef(&mtef_ok);
    let emf_ok = eqntide::render_emf_with_mtef(&math_ok, 12.0, Some(&complete_ok)).unwrap();

    let mixed_pkg = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/word/_rels/document.xml.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>
      <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rIdOle1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/ok.bin"/>
        <Relationship Id="rIdImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/ok.emf"/>
        <Relationship Id="rIdPng" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/photo.png"/>
        <Relationship Id="rIdBadEmf" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/bad.emf"/>
        <Relationship Id="rIdBadOle" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/bad.bin"/>
      </Relationships>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData>
      <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                  xmlns:v="urn:schemas-microsoft-com:vml"
                  xmlns:o="urn:schemas-microsoft-com:office:office"
                  xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing"
                  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                  xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"
                  xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006">
        <w:body><w:p>
          <w:r><w:object><v:shape id="s1" o:ole=""><v:imagedata r:id="rIdImg1"/></v:shape><o:OLEObject ProgID="Equation.DSMT4" r:id="rIdOle1"/></w:object></w:r>
          <w:r><w:drawing><wp:anchor><wp:docPr id="9" name="Floating"/></wp:anchor></w:drawing></w:r>
          <w:r>
            <mc:AlternateContent>
              <mc:Choice Requires="wps">
                <w:drawing><wp:inline><wp:docPr id="2" name="Photo"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="rIdPng"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing>
              </mc:Choice>
              <mc:Fallback><w:pict><v:shape id="fb"><v:imagedata r:id="rIdPng"/></v:shape></w:pict></mc:Fallback>
            </mc:AlternateContent>
          </w:r>
          <w:r><w:pict><v:shape id="s3" alt="EqnTide equation"><v:imagedata r:id="rIdBadEmf"/></v:shape></w:pict></w:r>
          <w:r><w:object><v:shape id="s4" o:ole=""/><o:OLEObject ProgID="Equation.DSMT4" r:id="rIdBadOle"/></w:object></w:r>
        </w:p></w:body>
      </w:document>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/embeddings/ok.bin" pkg:contentType="application/vnd.openxmlformats-officedocument.oleObject"><pkg:binaryData>{}</pkg:binaryData></pkg:part>
  <pkg:part pkg:name="/word/media/ok.emf" pkg:contentType="image/x-emf"><pkg:binaryData>{}</pkg:binaryData></pkg:part>
  <pkg:part pkg:name="/word/media/photo.png" pkg:contentType="image/png"><pkg:binaryData>{}</pkg:binaryData></pkg:part>
  <pkg:part pkg:name="/word/media/bad.emf" pkg:contentType="image/x-emf"><pkg:binaryData>{}</pkg:binaryData></pkg:part>
  <pkg:part pkg:name="/word/embeddings/bad.bin" pkg:contentType="application/vnd.openxmlformats-officedocument.oleObject"><pkg:binaryData>{}</pkg:binaryData></pkg:part>
</pkg:package>"#,
        eqntide::docx::base64_encode(&ole_ok),
        eqntide::docx::base64_encode(&emf_ok.emf),
        eqntide::docx::base64_encode(b"\x89PNG\r\n\x1a\n"),
        eqntide::docx::base64_encode(b"HTTP-CORRUPT-EMF"),
        eqntide::docx::base64_encode(b"HTTP-CORRUPT-OLE"),
    );

    let mixed_req = serde_json::json!({
        "flat_opc": mixed_pkg,
        "target_kind": "inline_shapes",
        "expected_count": 4,
        "action_id": "act-mixed-batch",
        "source_app": "word",
        "operation": "toggle_tex"
    })
    .to_string();
    let mixed_resp = post_with(&addr.to_string(), "", &auth_hdr, &mixed_req);
    assert_eq!(mixed_resp.status, 200, "{}", mixed_resp.body);
    let parsed: ConvertFlatOpcBatchResponse = serde_json::from_str(&mixed_resp.body).unwrap();
    assert_eq!(parsed.status, "ok");
    assert_eq!(parsed.extracted_count, 4);
    assert_eq!(parsed.items.len(), 4);
    assert!(parsed.items[0].is_equation && parsed.items[0].ok);
    assert_eq!(parsed.items[0].latex.as_deref(), Some("a+b"));
    assert!(!parsed.items[1].is_equation && !parsed.items[1].ok);
    assert!(parsed.items[2].is_equation && !parsed.items[2].ok);
    assert!(parsed.items[3].is_equation && !parsed.items[3].ok);

    let bundles = list_report_bundles(report_root.path());
    let correlated = bundles
        .iter()
        .find(|dir| dir.join("payloads").join("ole.bin").exists())
        .expect("expected correlated action bundle with ole.bin");
    assert_eq!(
        std::fs::read(correlated.join("payloads").join("ole.bin")).unwrap(),
        b"HTTP-CORRUPT-OLE"
    );
    assert_eq!(
        std::fs::read(correlated.join("payloads").join("equation.emf")).unwrap(),
        b"HTTP-CORRUPT-EMF"
    );

    // 5. WPS "mathtype" still writes a temp .emf file, while Word "flat_opc_mathtype" does not.
    let wps_resp = crate::compute::convert_snippet(&ConvertSnippetRequest {
        data: r"x+1".into(),
        from: "latex".into(),
        to: "mathtype".into(),
        font_pt: 12.0,
        ..Default::default()
    })
    .unwrap();
    let emf_path = wps_resp
        .emf_path
        .expect("WPS mathtype target must still populate emf_path");
    assert!(std::path::Path::new(&emf_path).exists());
    let _ = std::fs::remove_file(&emf_path);

    let word_resp = crate::compute::convert_snippet(&ConvertSnippetRequest {
        data: r"x+1".into(),
        from: "latex".into(),
        to: "flat_opc_mathtype".into(),
        font_pt: 12.0,
        ..Default::default()
    })
    .unwrap();
    assert!(word_resp.emf_path.is_none());
    assert!(word_resp.width_pt.is_some_and(|val| val > 0.0));
    assert!(word_resp.height_pt.is_some_and(|val| val > 0.0));
    assert!(word_resp.depth_pt.is_some());
}

#[test]
fn flat_opc_batch_route_enforces_auth_handles_mismatch_and_records_failures() {
    use std::io::{Read, Write};
    use std::net::TcpStream;

    fn send_http(addr: std::net::SocketAddr, raw_req: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.write_all(raw_req.as_bytes()).expect("write");
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).expect("read");
        let text = String::from_utf8_lossy(&buf);
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok())
            .unwrap_or(0);
        (status, body.to_owned())
    }

    let report_root = tempfile::tempdir().unwrap();
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    server
        .session_manager()
        .set_error_report_dir(Some(report_root.path().to_path_buf()));
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    // Missing token -> 401
    let unauth_req = format!(
        "POST /convert/flat-opc-batch HTTP/1.1\r\nHost: {addr}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    assert_eq!(send_http(addr, &unauth_req).0, 401);

    let pkg = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/word/_rels/document.xml.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>
      <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rIdBad" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/bad.bin"/>
      </Relationships>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData>
      <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                  xmlns:v="urn:schemas-microsoft-com:vml"
                  xmlns:o="urn:schemas-microsoft-com:office:office">
        <w:body>
          <w:p>
            <w:r>
              <w:object>
                <v:shape id="s1" o:ole=""/>
                <o:OLEObject ProgID="Equation.DSMT4" r:id="rIdBad"/>
              </w:object>
            </w:r>
          </w:p>
        </w:body>
      </w:document>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/embeddings/bad.bin" pkg:contentType="application/vnd.openxmlformats-officedocument.oleObject">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
</pkg:package>"#,
        eqntide::docx::base64_encode(b"BAD-BATCH-OLE")
    );

    let mismatch_body = serde_json::json!({
        "flat_opc": pkg,
        "target_kind": "inline_shapes",
        "expected_count": 2,
        "action_id": "act-mismatch",
        "source_app": "word",
        "operation": "toggle_tex"
    })
    .to_string();
    let mismatch_req = format!(
        "POST /convert/flat-opc-batch HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mismatch_body}",
        mismatch_body.len()
    );
    let (status, resp_body) = send_http(addr, &mismatch_req);
    assert_eq!(status, 200);
    let parsed: ConvertFlatOpcBatchResponse = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(parsed.status, "mismatch");
    assert_eq!(parsed.extracted_count, 1);
    assert!(parsed.items.is_empty());
    assert_eq!(std::fs::read_dir(report_root.path()).unwrap().count(), 0);

    let ok_body = serde_json::json!({
        "flat_opc": pkg,
        "target_kind": "inline_shapes",
        "expected_count": 1,
        "action_id": "act-fail-ole",
        "source_app": "word",
        "operation": "toggle_tex"
    })
    .to_string();
    let ok_req = format!(
        "POST /convert/flat-opc-batch HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ok_body}",
        ok_body.len()
    );
    let (status, resp_body) = send_http(addr, &ok_req);
    assert_eq!(status, 200);
    let parsed: ConvertFlatOpcBatchResponse = serde_json::from_str(&resp_body).unwrap();
    assert_eq!(parsed.status, "ok");
    assert_eq!(parsed.extracted_count, 1);
    assert_eq!(parsed.items.len(), 1);
    assert!(parsed.items[0].is_equation);
    assert!(!parsed.items[0].ok);
    assert!(parsed.items[0].error.is_some());

    let bundles: Vec<_> = std::fs::read_dir(report_root.path())
        .unwrap()
        .filter_map(|entry| entry.ok().map(|item| item.path()))
        .collect();
    assert_eq!(bundles.len(), 1);
    assert_eq!(
        std::fs::read(bundles[0].join("payloads").join("ole.bin")).unwrap(),
        b"BAD-BATCH-OLE"
    );
}

#[test]
fn flat_opc_mathtype_snippet_avoids_temp_emf_and_populates_dimensions() {
    let resp = crate::compute::convert_snippet(&ConvertSnippetRequest {
        data: r"\frac{x}{2}".into(),
        from: "latex".into(),
        to: "flat_opc_mathtype".into(),
        font_pt: 12.0,
        ..Default::default()
    })
    .unwrap();
    assert!(resp.emf_path.is_none());
    assert!(resp.result.contains("Equation.DSMT4"));
    assert!(resp.width_pt.is_some_and(|val| val > 0.0));
    assert!(resp.height_pt.is_some_and(|val| val > 0.0));
    assert!(resp.depth_pt.is_some());
}

#[test]
fn convert_snippet_and_snippets_disambiguate_mixed_flat_opc_with_explicit_from_hints() {
    let server = start_bridge_server("127.0.0.1:0").unwrap();
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let mt_math =
        eqntide::MathNode::parse("<math><mfrac><mi>x</mi><mi>y</mi></mfrac></math>").unwrap();
    let mtef_bytes = eqntide::mtef::encode::mathml_to_mtef_bytes(&mt_math).unwrap();
    let ole_bytes =
        eqntide::ole::make_ole(&eqntide::mtef::make_equation_native(&mtef_bytes)).unwrap();
    let complete_mtef = eqntide::mtef::build_mtef(&mtef_bytes);
    let emf_pic = eqntide::render_emf_with_mtef(&mt_math, 12.0, Some(&complete_mtef)).unwrap();

    let mixed_pkg = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/word/_rels/document.xml.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>
      <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rIdOle1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject" Target="embeddings/oleObject1.bin"/>
        <Relationship Id="rIdImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/equation1.emf"/>
      </Relationships>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData>
      <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                  xmlns:m="http://schemas.openxmlformats.org/officeDocument/2006/math"
                  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"
                  xmlns:v="urn:schemas-microsoft-com:vml"
                  xmlns:o="urn:schemas-microsoft-com:office:office">
        <w:body>
          <w:p>
            <w:r>
              <w:object>
                <v:shape id="s1" o:ole=""><v:imagedata r:id="rIdImg1"/></v:shape>
                <o:OLEObject ProgID="Equation.DSMT4" r:id="rIdOle1"/>
              </w:object>
            </w:r>
            <m:oMath><m:r><m:t>a+b</m:t></m:r></m:oMath>
          </w:p>
        </w:body>
      </w:document>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/embeddings/oleObject1.bin" pkg:contentType="application/vnd.openxmlformats-officedocument.oleObject">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
  <pkg:part pkg:name="/word/media/equation1.emf" pkg:contentType="image/x-emf">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
</pkg:package>"#,
        eqntide::docx::base64_encode(&ole_bytes),
        eqntide::docx::base64_encode(&emf_pic.emf),
    );

    let post = |path: &str, body: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };

    for (from_hint, expected_latex) in [
        ("flat_opc_omml", "a+b"),
        ("flat_opc_mathtype", r"\frac{x}{y}"),
        ("flat_opc", r"\frac{x}{y}"),
        ("auto", r"\frac{x}{y}"),
    ] {
        let body = serde_json::json!({
            "data": mixed_pkg,
            "from": from_hint,
            "to": "latex",
            "font_pt": 12.0,
        })
        .to_string();
        let resp = post("/convert/snippet", &body);
        assert_eq!(resp.status, 200, "from={from_hint}, body={}", resp.body);
        let parsed: ConvertSnippetResponse = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(parsed.result, expected_latex, "from={from_hint}");
    }

    let batch_body = serde_json::json!({
        "action_id": "act-mixed-hints",
        "source_app": "wps_writer",
        "operation": "toggle_tex",
        "items": [
            {"id": "omml-item", "data": mixed_pkg, "from": "flat_opc_omml", "to": "latex", "font_pt": 12.0},
            {"id": "mt-item", "data": mixed_pkg, "from": "flat_opc_mathtype", "to": "latex", "font_pt": 12.0},
            {"id": "auto-item", "data": mixed_pkg, "from": "auto", "to": "latex", "font_pt": 12.0},
        ]
    })
    .to_string();
    let batch_resp = post("/convert/snippets", &batch_body);
    assert_eq!(batch_resp.status, 200, "{}", batch_resp.body);
    let parsed_batch: ConvertSnippetsResponse = serde_json::from_str(&batch_resp.body).unwrap();
    assert_eq!(parsed_batch.summary.converted, 3);
    assert_eq!(parsed_batch.results[0].result.as_deref(), Some("a+b"));
    assert_eq!(
        parsed_batch.results[1].result.as_deref(),
        Some(r"\frac{x}{y}")
    );
    assert_eq!(
        parsed_batch.results[2].result.as_deref(),
        Some(r"\frac{x}{y}")
    );
}

#[test]
fn bridge_rejects_non_loopback_bind_addresses_and_accepts_loopback() {
    for disallowed in ["0.0.0.0:0", "192.168.1.10:0", "[::]:0"] {
        let err = start_bridge_server(disallowed)
            .err()
            .unwrap_or_else(|| panic!("expected bind refusal for {disallowed}"));
        assert!(
            err.to_string().contains("loopback"),
            "unexpected error for {disallowed}: {err}"
        );
    }

    assert!(validate_loopback_bind_addr("127.0.0.1:0").is_ok());
    assert!(validate_loopback_bind_addr("[::1]:0").is_ok());
    assert!(validate_loopback_bind_addr("localhost:0").is_ok());

    let ipv4_handle = start_bridge_server("127.0.0.1:0").expect("bind 127.0.0.1");
    assert!(ipv4_handle.addr().ip().is_loopback());
    ipv4_handle.stop();

    let localhost_handle = start_bridge_server("localhost:0").expect("bind localhost");
    assert!(localhost_handle.addr().ip().is_loopback());
    localhost_handle.stop();
}

#[test]
fn session_open_returns_503_when_active_waiting_sessions_reach_capacity() {
    let window_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let calls_ref = Arc::clone(&window_calls);
    let callback: WindowRequestCallback = Arc::new(move |_| {
        calls_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });
    let server = start_bridge_server_with_window_requests("127.0.0.1:0", Some(callback))
        .expect("start test server");
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let mut existing = Vec::with_capacity(crate::session::MAX_SESSIONS);
    for _ in 0..crate::session::MAX_SESSIONS {
        existing.push(
            server
                .session_manager()
                .create_session("<math/>".into(), None, None),
        );
    }

    let reports = tempfile::tempdir().unwrap();
    server
        .session_manager()
        .set_error_report_dir(Some(reports.path().to_owned()));
    let invalid = r#"{"data":"invalid","format":"ole_base64","target_mode":"omml"}"#;
    let post = |body: &str| {
        send_raw_http(addr, &format!(
        "POST /session/open HTTP/1.1\r\nHost: {addr}\r\nX-EqnTide-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ))
    };
    let resp = post(invalid);
    assert!(list_report_bundles(reports.path()).is_empty());
    assert_eq!(resp.status, 503, "body={}", resp.body);
    assert_eq!(
        server.session_manager().session_count(),
        crate::session::MAX_SESSIONS
    );
    assert_eq!(window_calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    // Cancelling one session allows the next POST /session/open to succeed.
    server
        .session_manager()
        .cancel_session(&existing[0])
        .expect("cancel existing session");
    let resp_ok = post(invalid);
    assert_eq!(list_report_bundles(reports.path()).len(), 1);
    assert_eq!(resp_ok.status, 200, "body={}", resp_ok.body);
    assert_eq!(
        server.session_manager().session_count(),
        crate::session::MAX_SESSIONS
    );
    assert_eq!(window_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn preview_artifacts_are_written_to_private_per_user_previews_dir() {
    let server = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let expected_dir = crate::artifacts::preview_dir_path();
    assert_ne!(expected_dir, std::env::temp_dir());

    // 1. Snippet picture preview artifacts land in the per-user preview directory.
    let pic_body = r#"{"data":"x^2+1","from":"latex","to":"picture","font_pt":14.0}"#;
    let pic_req = format!(
        "POST /convert/snippet HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pic_body}",
        pic_body.len()
    );
    let pic_resp = send_raw_http(addr, &pic_req);
    assert_eq!(pic_resp.status, 200, "{}", pic_resp.body);
    let parsed: ConvertSnippetResponse = serde_json::from_str(&pic_resp.body).unwrap();
    let snippet_emf = std::path::PathBuf::from(parsed.emf_path.expect("snippet emf path"));
    let snippet_png = std::path::PathBuf::from(parsed.png_path.expect("snippet png path"));
    assert_eq!(snippet_emf.parent(), Some(expected_dir.as_path()));
    assert_eq!(snippet_png.parent(), Some(expected_dir.as_path()));
    assert!(snippet_emf.is_file());
    assert!(snippet_png.is_file());
    let _ = std::fs::remove_file(&snippet_emf);
    let _ = std::fs::remove_file(&snippet_png);

    // 2. Session MathType preview artifacts land in the same private preview directory.
    let session_id = server.session_manager().create_session_with_source(
        "<math/>".into(),
        None,
        Some(12.0),
        "mathtype",
        Some("powerpoint".into()),
    );
    let upd_body =
        r#"{"mathml":"<math><mi>x</mi></math>","target_mode":"mathtype","font_pt":12.0}"#;
    let upd_req = format!(
        "POST /session/{session_id}/update HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{upd_body}",
        upd_body.len()
    );
    let upd_resp = send_raw_http(addr, &upd_req);
    assert_eq!(upd_resp.status, 200, "{}", upd_resp.body);
    match server
        .session_manager()
        .wait_session(&session_id, Duration::from_secs(1))
        .unwrap()
    {
        SessionState::Ready {
            emf_path, png_path, ..
        } => {
            let emf = std::path::PathBuf::from(emf_path.expect("session emf"));
            let png = std::path::PathBuf::from(png_path.expect("session png"));
            assert_eq!(emf.parent(), Some(expected_dir.as_path()));
            assert_eq!(png.parent(), Some(expected_dir.as_path()));
            assert!(emf.is_file());
            assert!(png.is_file());
        }
        other => panic!("unexpected state: {other:?}"),
    }
    server.session_manager().remove_session(&session_id);
}

#[test]
fn log_endpoint_sanitizes_control_and_ansi_sequences_and_truncates() {
    let raw = "\x1b[31mred\x1b[0m\r\nline2\x07\x1b]0;title\x07\u{009b}ok";
    let clean = sanitize_log_message(raw);
    assert_eq!(clean, "red  line2ok");
    assert!(!clean.contains('\x1b'));
    assert!(!clean.chars().any(char::is_control));

    let oversized = format!("\x1b[1m{}\x1b[0m", "á".repeat(MAX_LOG_MESSAGE_CHARS + 500));
    let truncated = sanitize_log_message(&oversized);
    assert_eq!(truncated.chars().count(), MAX_LOG_MESSAGE_CHARS);
    assert!(!truncated.contains('\x1b'));

    let server = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server.addr();
    let token = server.auth_token();
    let req = format!(
        "POST /log HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{raw}",
        raw.len()
    );
    let resp = send_raw_http(addr, &req);
    assert_eq!(resp.status, 200, "body={}", resp.body);
}

#[test]
fn desktop_launcher_ignores_cwd_binary_and_relative_env_paths() {
    let cwd_dir = tempfile::tempdir().expect("temp cwd");
    let rogue_unix = cwd_dir.path().join("eqntide-desktop");
    let rogue_win = cwd_dir.path().join("eqntide-desktop.exe");
    std::fs::write(&rogue_unix, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::write(&rogue_win, b"MZ").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&rogue_unix, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let exe_dir = tempfile::tempdir().expect("temp exe dir");
    let fake_cli = exe_dir.path().join("eqntide-cli");

    // Raw candidates must never contain bare relative names.
    let raw_candidates = desktop_binary_candidates(
        Some(std::ffi::OsStr::new("eqntide-desktop")),
        Some(&fake_cli),
        None,
    );
    assert!(
        raw_candidates.iter().all(|path| path.is_absolute()),
        "all launcher candidates must be absolute: {raw_candidates:?}"
    );
    assert!(
        raw_candidates
            .iter()
            .all(|path| !path.starts_with(cwd_dir.path())),
        "CWD binaries must never be candidates: {raw_candidates:?}"
    );

    // Verified candidates reject relative env overrides and ignore CWD binaries.
    let verified = verified_desktop_binary_candidates(
        Some(std::ffi::OsStr::new("./eqntide-desktop")),
        Some(&fake_cli),
        None,
    );
    assert!(verified
        .iter()
        .all(|path| path.is_absolute() && !path.starts_with(cwd_dir.path())));

    // An explicit existing sibling binary is accepted.
    let sibling = exe_dir.path().join("eqntide-desktop");
    std::fs::write(&sibling, b"binary").unwrap();
    let verified_with_sibling = verified_desktop_binary_candidates(None, Some(&fake_cli), None);
    assert_eq!(verified_with_sibling.first(), Some(&sibling));

    // An explicit existing absolute EQNTIDE_DESKTOP_BIN takes priority.
    let override_dir = tempfile::tempdir().expect("temp override dir");
    let override_bin = override_dir.path().join("custom-eqntide-desktop");
    std::fs::write(&override_bin, b"binary").unwrap();
    let verified_with_override =
        verified_desktop_binary_candidates(Some(override_bin.as_os_str()), Some(&fake_cli), None);
    assert_eq!(verified_with_override.first(), Some(&override_bin));
}

#[test]
fn session_ack_endpoint_removes_ready_session_and_is_idempotent() {
    let server = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    let waiting_id = server
        .session_manager()
        .create_session("<math/>".into(), None, None);
    let ready_id = server
        .session_manager()
        .create_session("<math/>".into(), None, None);
    server
        .session_manager()
        .update_session(
            &ready_id,
            "<math><mi>x</mi></math>".into(),
            "opc".into(),
            "<omml/>".into(),
            None,
            None,
            None,
            None,
            None,
        )
        .expect("mark ready");

    let post_ack = |session_id: &str| {
        send_raw_http(
            addr,
            &format!(
                "POST /session/{session_id}/ack HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            ),
        )
    };

    // Acking a Waiting session returns 200 without dropping it.
    let waiting_resp = post_ack(&waiting_id);
    assert_eq!(waiting_resp.status, 200, "{}", waiting_resp.body);
    assert!(server.session_manager().get_session(&waiting_id).is_some());

    // Acking a Ready session removes it immediately; repeated acks remain 200.
    let ready_resp = post_ack(&ready_id);
    assert_eq!(ready_resp.status, 200, "{}", ready_resp.body);
    assert!(server.session_manager().get_session(&ready_id).is_none());

    let repeat_resp = post_ack(&ready_id);
    assert_eq!(repeat_resp.status, 200, "{}", repeat_resp.body);
}

#[test]
fn host_capabilities_requires_auth_and_reports_mathtype_ole_flag() {
    let server = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server.addr();
    let token = server.auth_token().to_owned();

    // Unauthenticated requests are rejected with 401.
    let unauth_resp = send_raw_http(
        addr,
        &format!("GET /host/capabilities HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(unauth_resp.status, 401, "{}", unauth_resp.body);

    // Public /health does not expose host capability inventory.
    let health_resp = send_raw_http(
        addr,
        &format!("GET /health HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert_eq!(health_resp.status, 200);
    assert!(!health_resp.body.contains("mathtype_ole_installed"));

    // Authenticated request returns 200 and JSON capability payload.
    let auth_resp = send_raw_http(
        addr,
        &format!(
            "GET /host/capabilities HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(auth_resp.status, 200, "{}", auth_resp.body);
    let parsed: crate::protocol::HostCapabilitiesResponse =
        serde_json::from_str(&auth_resp.body).expect("parse host capabilities");
    assert_eq!(parsed, detect_host_capabilities());
    #[cfg(not(windows))]
    assert!(!parsed.mathtype_ole_installed);
}

#[test]
fn host_origin_and_token_validation_rejects_malformed_authorities_and_js_metachars() {
    assert!(is_valid_host("127.0.0.1:17890"));
    assert!(is_valid_host("LOCALHOST:17890"));
    assert!(is_valid_host("[::1]:17890"));
    assert!(!is_valid_host("[::1]evil.com"));
    assert!(!is_valid_host("127.0.0.1:notaport"));
    assert!(!is_valid_host("localhost@evil.com"));

    assert!(!is_allowed_origin("https://localhost:443@attacker.com"));
    assert!(!is_allowed_origin("http://[::1]evil.com"));
    assert!(!is_allowed_origin("https://office.com:badport"));

    assert!(is_valid_token_format("abcdef0123456789-_XYZ"));
    assert!(!is_valid_token_format("short"));
    assert!(!is_valid_token_format("abcdef0123456789\";alert(1)//"));
    assert!(!is_valid_token_format("abcdef0123456789\\escape"));
}

#[test]
fn session_open_respects_explicit_mathml_format_even_with_latex_text() {
    let server = start_bridge_server("127.0.0.1:0").expect("start test server");
    let addr = server.addr();
    let token = server.auth_token().to_owned();
    let mathml = r"<math><mtext>use \frac{a}{b}</mtext></math>";
    let body = serde_json::json!({
        "format": "mathml",
        "data": mathml,
        "target_mode": "omml",
        "no_launch": true
    })
    .to_string();
    let req = format!(
        "POST /session/open HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let resp = send_raw_http(addr, &req);
    assert_eq!(resp.status, 200, "{}", resp.body);
    let opened: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
    let session_id = opened["session_id"].as_str().unwrap();
    let get_req = format!(
        "GET /session/{session_id} HTTP/1.1\r\nHost: {addr}\r\n{BRIDGE_TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
    );
    let get_resp = send_raw_http(addr, &get_req);
    assert_eq!(get_resp.status, 200, "{}", get_resp.body);
    let fetched: serde_json::Value = serde_json::from_str(&get_resp.body).unwrap();
    assert_eq!(fetched["mathml"].as_str(), Some(mathml));
}
