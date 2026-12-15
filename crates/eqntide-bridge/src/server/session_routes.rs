//! HTTP handlers for the equation-editing session lifecycle and window activation.

mod update;

use std::time::Duration;
use update::handle_session_update;

use tiny_http::{Method, Request};

use eqntide::diagnostics::{ReportContext, ReportEntry};
use eqntide::latex::parse_latex_to_mathml;
use eqntide::service::decode_input_to_mathml;

use super::super::protocol::{
    SessionActionResponse, SessionOpenRequest, SessionOpenResponse, SessionWaitResponse,
    TargetRequest, TargetResponse, WindowShowRequest,
};
use super::super::session::{
    decode_diagnostic_binary_payload, infer_session_operation, truncate_diagnostic_preview,
    DiagnosticEvent, SessionManager, SessionState,
};
use super::http::{
    body_error_response, error_response, json_response, parse_query_param, read_body, HttpResponse,
};
use super::{
    spawn_desktop_action, spawn_desktop_editor, DesktopWindowRequest, WindowRequestCallback,
    SESSION_MAX_AGE,
};

/// Resolve session lifecycle routes (`/session/*`) before general endpoint dispatch.
pub(super) fn handle_session_route(
    req: &mut Request,
    method: &Method,
    path: &str,
    query: Option<&str>,
    session_mgr: &SessionManager,
    window_cb: Option<&WindowRequestCallback>,
    origin: Option<&str>,
) -> Option<HttpResponse> {
    match (method, path) {
        (Method::Get, "/target") => Some(handle_target_get(session_mgr, origin)),
        (Method::Post, "/target") => Some(handle_target_post(req, session_mgr, origin)),
        (Method::Get, route_path)
            if route_path.starts_with("/session/")
                && !route_path.ends_with("/wait")
                && !route_path.ends_with("/update")
                && !route_path.ends_with("/submit")
                && !route_path.ends_with("/cancel")
                && !route_path.ends_with("/close")
                && !route_path.ends_with("/ack")
                && route_path != "/session/latest" =>
        {
            let session_id = route_path.strip_prefix("/session/").unwrap_or("");
            Some(match session_mgr.get_session(session_id) {
                Some((mathml, latex, font_pt)) => json_response(
                    200,
                    &serde_json::json!({
                        "status": "ok",
                        "session_id": session_id,
                        "mathml": mathml,
                        "latex": latex,
                        "font_pt": font_pt,
                        "target_mode": session_mgr.metadata(session_id).map(|meta| meta.0),
                        "state": session_mgr.metadata(session_id).map(|meta| meta.1),
                        "source_app": session_mgr.source_app(session_id),
                        "operation": session_mgr.operation(session_id),
                        "action_id": session_mgr.action_id(session_id),
                    }),
                    origin,
                ),
                None => error_response(404, "session not found", origin),
            })
        }
        (Method::Get, "/session/latest") => {
            let active = session_mgr.get_latest_session_id();
            let font_pt = active
                .as_deref()
                .and_then(|id| session_mgr.get_session(id))
                .and_then(|(_, _, font_pt)| font_pt);
            Some(json_response(
                200,
                &serde_json::json!({ "status": "ok", "session_id": active, "font_pt": font_pt }),
                origin,
            ))
        }
        (Method::Post, "/session/open") => {
            Some(handle_session_open(req, session_mgr, window_cb, origin))
        }
        (Method::Get, route_path)
            if route_path.starts_with("/session/") && route_path.ends_with("/wait") =>
        {
            Some(handle_session_wait(path, query, session_mgr, origin))
        }
        (Method::Post, route_path)
            if route_path.starts_with("/session/")
                && (route_path.ends_with("/update") || route_path.ends_with("/submit")) =>
        {
            Some(handle_session_update(req, path, session_mgr, origin))
        }
        (Method::Post, route_path)
            if route_path.starts_with("/session/")
                && (route_path.ends_with("/close") || route_path.ends_with("/cancel")) =>
        {
            Some(handle_session_cancel(path, session_mgr, origin))
        }
        (Method::Post, route_path)
            if route_path.starts_with("/session/") && route_path.ends_with("/ack") =>
        {
            Some(handle_session_ack(path, session_mgr, origin))
        }
        _ => None,
    }
}

/// Focus the desktop UI or open it to a requested tab/session via `POST /window/show`.
pub(super) fn handle_window_show(
    req: &mut Request,
    session_mgr: &SessionManager,
    window_cb: Option<&WindowRequestCallback>,
    origin: Option<&str>,
) -> HttpResponse {
    let body = match read_body(req) {
        Ok(body) => body,
        Err(err) => return body_error_response(err, origin),
    };
    let show_req: WindowShowRequest = serde_json::from_str(&body).unwrap_or_default();
    let session_id = show_req
        .session_id
        .filter(|id| !id.is_empty())
        .unwrap_or_default();
    eprintln!("POST /window/show for session_id='{session_id}'");

    let (mathml, latex, font_pt) = if session_id.is_empty() {
        (None, None, None)
    } else {
        session_mgr
            .get_session(&session_id)
            .map(|(mathml, latex, font_pt)| (Some(mathml), latex, font_pt))
            .unwrap_or((None, None, None))
    };
    if let Some(callback) = window_cb {
        callback(DesktopWindowRequest {
            session_id: session_id.clone(),
            mathml,
            latex,
            font_pt,
            tab: show_req.tab.clone(),
            target_mode: session_mgr.metadata(&session_id).map(|meta| meta.0),
        });
    } else {
        spawn_desktop_action(&session_id, show_req.tab.as_deref());
    }
    json_response(
        200,
        &serde_json::json!({ "status": "ok", "session_id": session_id }),
        origin,
    )
}

fn handle_session_open(
    req: &mut Request,
    session_mgr: &SessionManager,
    window_cb: Option<&WindowRequestCallback>,
    origin: Option<&str>,
) -> HttpResponse {
    session_mgr.cleanup_stale(SESSION_MAX_AGE);
    if req
        .body_length()
        .is_some_and(|len| len > super::MAX_BODY_BYTES)
    {
        return body_error_response(super::http::BodyReadError::TooLarge, origin);
    }
    if req.body_length().is_some() && !session_mgr.has_open_capacity() {
        return error_response(503, "too many active sessions", origin);
    }
    let raw = match super::http::read_body_bytes(req) {
        Ok(raw) => raw,
        Err(err) => return body_error_response(err, origin),
    };
    if req.body_length().is_none() && !session_mgr.has_open_capacity() {
        return error_response(503, "too many active sessions", origin);
    }
    let Ok(body) = String::from_utf8(raw) else {
        return body_error_response(super::http::BodyReadError::Io, origin);
    };
    let open_req: SessionOpenRequest = match serde_json::from_str(&body) {
        Ok(request) => request,
        Err(error) => {
            let msg = format!("invalid JSON payload: {error}");
            record_session_error(
                session_mgr,
                "session_open",
                None,
                None,
                None,
                Some("insert"),
                None,
                None,
                400,
                &msg,
                Some(("json", &body)),
                None,
            );
            return error_response(400, &msg, origin);
        }
    };
    let trimmed_data = open_req.data.trim();
    let operation = infer_session_operation(open_req.operation.as_deref(), trimmed_data.is_empty());
    let session_id = SessionManager::next_session_id();
    eprintln!(
        "POST /session/open received payload len={}",
        trimmed_data.len()
    );
    log::info!(
        "POST /session/open received payload len={}",
        trimmed_data.len()
    );
    let explicit_structured = matches!(
        open_req.format.as_str(),
        "mathml" | "flat_opc" | "omml" | "mathtype"
    );
    let is_latex = open_req.format == "latex"
        || (!explicit_structured
            && (trimmed_data.starts_with('$')
                || trimmed_data.starts_with('\\')
                || trimmed_data.contains("\\frac")
                || trimmed_data.contains("\\sqrt")));
    let (mathml, latex) = if is_latex {
        let clean = trimmed_data.trim_matches('$').trim().to_string();
        let mathml = match parse_latex_to_mathml(trimmed_data) {
            Ok(math) => math.to_xml(),
            Err(error) => {
                let msg = format!("could not parse LaTeX equation data: {error}");
                record_session_error(
                    session_mgr,
                    "session_open",
                    Some(&session_id),
                    open_req.action_id.as_deref(),
                    open_req.source_app.as_deref(),
                    Some(&operation),
                    Some(&open_req.target_mode),
                    open_req.font_pt,
                    422,
                    &msg,
                    Some(("latex", trimmed_data)),
                    None,
                );
                String::new()
            }
        };
        (mathml, Some(clean))
    } else if trimmed_data.is_empty() {
        (String::new(), None)
    } else {
        match decode_input_to_mathml(trimmed_data, &open_req.format) {
            Ok(math) => {
                let latex = math.to_latex();
                eprintln!(
                    "POST /session/open decoded equation (latex_len={})",
                    latex.len()
                );
                (math.to_xml(), Some(latex))
            }
            Err(error) => {
                eprintln!("POST /session/open could not parse equation data: {error}");
                log::warn!(
                    "Could not parse equation data in /session/open ({error}), opening session as empty canvas"
                );
                let msg = format!("could not parse equation data: {error}");
                let binary = decode_diagnostic_binary_payload(trimmed_data, &open_req.format);
                let text = if binary.is_none() {
                    Some((open_req.format.as_str(), trimmed_data))
                } else {
                    None
                };
                record_session_error(
                    session_mgr,
                    "session_open",
                    Some(&session_id),
                    open_req.action_id.as_deref(),
                    open_req.source_app.as_deref(),
                    Some(&operation),
                    Some(&open_req.target_mode),
                    open_req.font_pt,
                    422,
                    &msg,
                    text,
                    binary,
                );
                (String::new(), None)
            }
        }
    };
    let session_id = match session_mgr.try_create_session_with_context_and_id(
        session_id,
        mathml.clone(),
        latex.clone(),
        open_req.font_pt,
        &open_req.target_mode,
        open_req.source_app.clone(),
        open_req.action_id.clone(),
        operation,
        SESSION_MAX_AGE,
    ) {
        Ok(session_id) => session_id,
        Err(message) => return error_response(503, message, origin),
    };
    if let Some(callback) = window_cb {
        callback(DesktopWindowRequest {
            session_id: session_id.clone(),
            mathml: Some(mathml.clone()),
            latex: latex.clone(),
            font_pt: open_req.font_pt,
            tab: None,
            target_mode: Some(open_req.target_mode.clone()),
        });
    } else {
        spawn_desktop_editor(&session_id);
    }
    json_response(
        200,
        &SessionOpenResponse {
            status: "opened".into(),
            session_id,
            mathml,
            latex,
            font_pt: open_req.font_pt,
        },
        origin,
    )
}

fn handle_session_wait(
    path: &str,
    query: Option<&str>,
    session_mgr: &SessionManager,
    origin: Option<&str>,
) -> HttpResponse {
    let session_id = path
        .strip_prefix("/session/")
        .and_then(|rest| rest.strip_suffix("/wait"))
        .unwrap_or("");
    if session_id.is_empty() {
        return error_response(400, "missing session id in path", origin);
    }
    let timeout_secs = query
        .and_then(|query_str| parse_query_param(query_str, "timeout"))
        .and_then(|timeout| timeout.parse::<u64>().ok())
        .unwrap_or(300)
        .clamp(1, 300);
    match session_mgr.wait_session(session_id, Duration::from_secs(timeout_secs)) {
        Some(SessionState::Ready {
            target_mode,
            mathml,
            latex,
            flat_opc,
            omml,
            emf_path,
            png_path,
            pptx_path,
            width_pt,
            height_pt,
            depth_pt,
            font_pt,
        }) => json_response(
            200,
            &SessionWaitResponse {
                status: "ready".into(),
                session_id: session_id.into(),
                target_mode: Some(target_mode),
                mathml: Some(mathml),
                latex,
                flat_opc: Some(flat_opc),
                omml: Some(omml),
                emf_path,
                png_path,
                pptx_path,
                width_pt,
                height_pt,
                depth_pt,
                font_pt,
            },
            origin,
        ),
        Some(SessionState::Cancelled) => {
            session_wait_empty_response("cancelled", session_id, origin)
        }
        Some(SessionState::Waiting) | None => {
            session_wait_empty_response("timeout", session_id, origin)
        }
    }
}

fn handle_target_get(session_mgr: &SessionManager, origin: Option<&str>) -> HttpResponse {
    json_response(
        200,
        &TargetResponse {
            status: "ok".into(),
            target_mode: session_mgr.target_mode(),
        },
        origin,
    )
}

fn handle_target_post(
    req: &mut Request,
    session_mgr: &SessionManager,
    origin: Option<&str>,
) -> HttpResponse {
    let body = match read_body(req) {
        Ok(body) => body,
        Err(err) => return body_error_response(err, origin),
    };
    let payload: TargetRequest = match serde_json::from_str(&body) {
        Ok(parsed) => parsed,
        Err(error) => {
            return error_response(400, &format!("invalid JSON payload: {error}"), origin)
        }
    };
    match session_mgr.set_target_mode(&payload.target_mode) {
        Ok(target_mode) => json_response(
            200,
            &TargetResponse {
                status: "ok".into(),
                target_mode,
            },
            origin,
        ),
        Err(error) => error_response(400, error, origin),
    }
}

fn session_wait_empty_response(
    status: &str,
    session_id: &str,
    origin: Option<&str>,
) -> HttpResponse {
    json_response(
        200,
        &SessionWaitResponse {
            status: status.into(),
            session_id: session_id.into(),
            target_mode: None,
            mathml: None,
            latex: None,
            flat_opc: None,
            omml: None,
            emf_path: None,
            png_path: None,
            pptx_path: None,
            width_pt: None,
            height_pt: None,
            depth_pt: None,
            font_pt: None,
        },
        origin,
    )
}

fn handle_session_cancel(
    path: &str,
    session_mgr: &SessionManager,
    origin: Option<&str>,
) -> HttpResponse {
    let session_id = path
        .strip_prefix("/session/")
        .and_then(|rest| {
            rest.strip_suffix("/close")
                .or_else(|| rest.strip_suffix("/cancel"))
        })
        .unwrap_or("");
    if let Err(error) = session_mgr.cancel_session(session_id) {
        emit_session_error(
            session_mgr,
            "session_cancel",
            Some(session_id),
            None,
            None,
            None,
            404,
            error,
            None,
        );
        return error_response(404, error, origin);
    }
    json_response(
        200,
        &SessionActionResponse {
            status: "cancelled".into(),
            session_id: session_id.into(),
        },
        origin,
    )
}

fn handle_session_ack(
    path: &str,
    session_mgr: &SessionManager,
    origin: Option<&str>,
) -> HttpResponse {
    let session_id = path
        .strip_prefix("/session/")
        .and_then(|rest| rest.strip_suffix("/ack"))
        .unwrap_or("");
    if session_id.is_empty() {
        return error_response(400, "missing session id in path", origin);
    }
    session_mgr.acknowledge_session(session_id);
    json_response(
        200,
        &SessionActionResponse {
            status: "ok".into(),
            session_id: session_id.into(),
        },
        origin,
    )
}

#[allow(clippy::too_many_arguments)]
fn record_session_error(
    session_mgr: &SessionManager,
    stage: &str,
    session_id: Option<&str>,
    action_id: Option<&str>,
    source_app: Option<&str>,
    operation: Option<&str>,
    target_mode: Option<&str>,
    font_pt: Option<f32>,
    status: u16,
    message: &str,
    text_payload: Option<(&str, &str)>,
    binary_payload: Option<(String, Vec<u8>)>,
) {
    let event = DiagnosticEvent {
        source: "server".into(),
        action_id: action_id.map(str::to_owned),
        session_id: session_id.map(str::to_owned),
        source_app: source_app.map(str::to_owned),
        operation: operation.map(str::to_owned),
        stage: stage.to_owned(),
        status: Some(status),
        message: message.to_owned(),
        context_preview: text_payload.map(|(_, content)| truncate_diagnostic_preview(content)),
    };
    session_mgr.emit_diagnostic(event.clone());
    let op = operation
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .unwrap_or("edit")
        .to_owned();
    let runner = source_app
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .unwrap_or("bridge")
        .to_owned();
    let context = ReportContext {
        operation: op,
        runner: Some(runner),
        target_mode: target_mode.map(str::to_owned),
        font_pt,
    };
    let entry = ReportEntry {
        stage: stage.to_owned(),
        message: message.to_owned(),
        document_name: None,
        part_name: None,
        equation_index: None,
        status: Some(status),
        source: Some("server".to_owned()),
        text_payload_label: text_payload.map(|(label, _)| label.to_owned()),
        text_payload: text_payload.map(|(_, content)| content.to_owned()),
        binary_payload,
    };
    session_mgr.record_diagnostic_report(&event, context, entry);
}

#[allow(clippy::too_many_arguments)]
fn emit_session_error(
    session_mgr: &SessionManager,
    stage: &str,
    session_id: Option<&str>,
    action_id: Option<&str>,
    source_app: Option<&str>,
    operation: Option<&str>,
    status: u16,
    message: &str,
    preview: Option<&str>,
) {
    session_mgr.emit_diagnostic(DiagnosticEvent {
        source: "server".into(),
        action_id: action_id.map(str::to_owned),
        session_id: session_id.map(str::to_owned),
        source_app: source_app.map(str::to_owned),
        operation: operation.map(str::to_owned),
        stage: stage.to_owned(),
        status: Some(status),
        message: message.to_owned(),
        context_preview: preview.map(truncate_diagnostic_preview),
    });
}
