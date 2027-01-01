//! Chrome-faithful navigation execution, execution-context announcements,
//! lifecycle event ordering (`commit` -> `DOMContentLoaded` -> `load` ->
//! `networkAlmostIdle` -> `networkIdle`), and async Layer 1 `CdpEventOut`
//! translation.

use crate::cdp::protocol::{
    CdpErrorObj, CdpEventMsg, CdpResult, build_frame_payload, cdp_timestamp,
};
use crate::cdp::state::{CdpConnState, SessionState};
use crate::routes::DEFAULT_MAX_ITERATIONS;
use crate::routes::instances::resolve_nav_timeout;
use chromia::cdp::{CdpEventOut, CdpTabCmd, CdpTabResponse, ExecutionContextDesc};
use chromia::host::{CaptureQuery, Contents, NavigateOptions};
use serde_json::{Value, json};
use std::sync::Arc;

/// Maps Layer 1's `ExecutionContextDesc` (`frame_id == "main"` for top-level)
/// to Chrome's `Runtime.ExecutionContextDescription` JSON object where the
/// main frame's `frameId` equals the page's `targetId`.
pub fn format_execution_context(ctx: &ExecutionContextDesc, main_frame_id: &str) -> Value {
    let frame_id = if ctx.frame_id.is_empty() || ctx.frame_id == "main" {
        main_frame_id
    } else {
        ctx.frame_id.as_str()
    };
    let aux_type = if ctx.is_default {
        "default"
    } else {
        "isolated"
    };
    json!({
        "id": ctx.id,
        "origin": ctx.origin,
        "name": ctx.name,
        "uniqueId": ctx.unique_id,
        "auxData": {
            "isDefault": ctx.is_default,
            "type": aux_type,
            "frameId": frame_id,
        }
    })
}

/// Emits `Runtime.executionContextCreated` for each unannounced execution
/// context when `Runtime` is enabled on `session`.
pub fn emit_execution_contexts(
    conn: &CdpConnState,
    session: &SessionState,
    contexts: &[ExecutionContextDesc],
) {
    let to_emit: Vec<Value> = {
        let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
        if !g.runtime_enabled {
            return;
        }
        let mut out = Vec::new();
        for ctx in contexts {
            if g.announced_contexts.insert(ctx.id) {
                out.push(format_execution_context(ctx, &session.target_id));
            }
        }
        out
    };

    for payload in to_emit {
        conn.send_event(CdpEventMsg::session(
            session.wire_session_id.clone(),
            "Runtime.executionContextCreated",
            json!({ "context": payload }),
        ));
    }
}

/// Sends the event `method` of the domain `Page` if the client has enabled that.
fn send_page_event(conn: &CdpConnState, session: &SessionState, method: &str, params: Value) {
    let flags = session.flags.read().unwrap_or_else(|e| e.into_inner());
    let is_enabled = flags.page_enabled;
    drop(flags);
    if is_enabled {
        let sid = session.wire_session_id.clone();
        conn.send_event(CdpEventMsg::session(sid, method, params));
    }
}

/// Sends the lifecycle events `names` of the document `loader_id` if the client
/// has enabled them.
fn send_lifecycle(conn: &CdpConnState, session: &SessionState, loader_id: &str, names: &[&str]) {
    let flags = session.flags.read().unwrap_or_else(|e| e.into_inner());
    let is_enabled = flags.lifecycle_events_enabled;
    drop(flags);
    if !is_enabled {
        return;
    }
    let timestamp = cdp_timestamp();
    for name in names {
        conn.send_event(CdpEventMsg::session(
            session.wire_session_id.clone(),
            "Page.lifecycleEvent",
            json!({
                "frameId": session.target_id,
                "loaderId": loader_id,
                "name": name,
                "timestamp": timestamp,
            }),
        ));
    }
}

/// Emits Chrome's post-navigation lifecycle sequence for `loader_id`:
/// `commit` (optional) -> `domContentEventFired` -> `DOMContentLoaded` ->
/// `loadEventFired` -> `load` -> `networkAlmostIdle` -> `networkIdle` ->
/// `frameStoppedLoading`.
pub fn emit_post_load_lifecycle(
    conn: &CdpConnState,
    session: &SessionState,
    loader_id: &str,
    include_commit: bool,
) {
    if include_commit {
        send_lifecycle(conn, session, loader_id, &["commit"]);
    }
    emit_parsed(conn, session, loader_id);
    emit_loaded(conn, session, loader_id);
}

fn emit_parsed(conn: &CdpConnState, session: &SessionState, loader_id: &str) {
    let params = json!({ "timestamp": cdp_timestamp() });
    send_page_event(conn, session, "Page.domContentEventFired", params);
    send_lifecycle(conn, session, loader_id, &["DOMContentLoaded"]);
}

fn emit_loaded(conn: &CdpConnState, session: &SessionState, loader_id: &str) {
    let params = json!({ "timestamp": cdp_timestamp() });
    send_page_event(conn, session, "Page.loadEventFired", params);
    let names = ["load", "networkAlmostIdle", "networkIdle"];
    send_lifecycle(conn, session, loader_id, &names);
    let params = json!({ "frameId": session.target_id });
    send_page_event(conn, session, "Page.frameStoppedLoading", params);
}

/// Emits initial lifecycle events when `Page.setLifecycleEventsEnabled(true)`
/// is called on a session whose document is already loaded.
pub fn emit_initial_lifecycle_snapshot(conn: &CdpConnState, session: &SessionState) {
    let loader_id = session.current_loader_id();
    let names = [
        "init",
        "DOMContentLoaded",
        "load",
        "networkAlmostIdle",
        "networkIdle",
    ];
    send_lifecycle(conn, session, &loader_id, &names);
}

/// Performs a full `Page.navigate` / `Page.reload` on `session`'s tab and
/// emits Chrome's exact navigation, network, execution-context, and lifecycle
/// event sequence before returning `{ frameId, loaderId }`.
pub async fn perform_navigation(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    raw_url: &str,
) -> CdpResult<Value> {
    let url = raw_url.trim();
    if url.is_empty() {
        return Err(CdpErrorObj::invalid_params("url must not be empty"));
    }

    let loader_id = session.next_loader_id();
    let request_id = loader_id.clone();
    let frame_id = session.target_id.clone();
    let sid = session.wire_session_id.clone();
    let ts_start = cdp_timestamp();

    let (page_enabled, lifecycle_enabled, network_enabled) = {
        let g = session.flags.read().unwrap_or_else(|e| e.into_inner());
        (
            g.page_enabled,
            g.lifecycle_events_enabled,
            g.network_enabled,
        )
    };

    if page_enabled {
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Page.frameStartedNavigating",
            json!({
                "frameId": frame_id,
                "url": url,
                "loaderId": loader_id,
                "navigationType": "differentDocument",
            }),
        ));
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Page.frameStartedLoading",
            json!({ "frameId": frame_id }),
        ));
    }
    if lifecycle_enabled {
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Page.lifecycleEvent",
            json!({
                "frameId": frame_id,
                "loaderId": loader_id,
                "name": "init",
                "timestamp": ts_start,
            }),
        ));
    }

    let is_http = url.starts_with("http://") || url.starts_with("https://");
    if network_enabled && is_http {
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Network.requestWillBeSent",
            json!({
                "requestId": request_id,
                "loaderId": loader_id,
                "documentURL": url,
                "request": {
                    "url": url,
                    "method": "GET",
                    "headers": {},
                    "initialPriority": "VeryHigh",
                    "referrerPolicy": "strict-origin-when-cross-origin",
                },
                "timestamp": ts_start,
                "wallTime": ts_start,
                "initiator": { "type": "other" },
                "type": "Document",
                "frameId": frame_id,
            }),
        ));
    }

    let nav_res = if url.eq_ignore_ascii_case("about:blank") {
        session.tab.load_blank("about:blank").await
    } else if let Some(html) = decode_data_html_url(url) {
        let html_for_body = html.clone();
        match session
            .tab
            .cdp_call(CdpTabCmd::SetDocumentContent { html })
            .await
        {
            Ok(CdpTabResponse::PageLoaded { title, .. }) => Ok(chromia::host::PageSnapshot {
                url: url.to_string(),
                title,
                html: html_for_body,
                text: String::new(),
                verdict: "pass".to_string(),
                is_challenge: false,
            }),
            Ok(_) => session.tab.snapshot().await,
            Err(e) => Err(e),
        }
    } else if is_http {
        let options = NavigateOptions {
            max_iterations: DEFAULT_MAX_ITERATIONS,
            timeout: resolve_nav_timeout(None, conn.app.config.default_nav_timeout_ms)
                .map_err(CdpErrorObj::from)?,
            // `Network.getResponseBody` answers with the HTML.
            contents: Contents {
                html: network_enabled,
                text: false,
            },
            ..Default::default()
        };
        session.tab.navigate_with_options(url, options).await
    } else {
        return Err(CdpErrorObj::invalid_params(format!(
            "unsupported navigation URL scheme: '{url}'"
        )));
    };

    let snap = match nav_res {
        Ok(s) => s,
        Err(err) => {
            let err_text = format!(
                "net::ERR_FAILED: {}",
                crate::error::redact_proxy_urls_in_text(&err.to_string())
            );
            if network_enabled && is_http {
                conn.send_event(CdpEventMsg::session(
                    sid.clone(),
                    "Network.loadingFailed",
                    json!({
                        "requestId": request_id,
                        "timestamp": cdp_timestamp(),
                        "type": "Document",
                        "errorText": err_text,
                        "canceled": false,
                    }),
                ));
            }
            if page_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid,
                    "Page.frameStoppedLoading",
                    json!({ "frameId": frame_id }),
                ));
            }
            return Ok(json!({
                "frameId": frame_id,
                "loaderId": loader_id,
                "errorText": err_text,
            }));
        }
    };

    let contexts = match session.tab.cdp_call(CdpTabCmd::GetExecutionContexts).await {
        Ok(CdpTabResponse::ExecutionContexts(ctxs)) => ctxs,
        _ => Vec::new(),
    };

    // Inspect captured HTTP response metadata if available for status/headers.
    let (status_code, resp_headers) =
        lookup_recent_doc_metadata(conn, &session.instance_id, &session.tab_id, &snap.url).await;

    let body_len = snap.html.len();
    let (runtime_enabled, page_enabled_now, network_enabled_now) = {
        let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
        g.current_url = snap.url.clone();
        g.current_title = snap.title.clone();
        g.current_loader_id = loader_id.clone();
        g.pending_nav_loader_id = None;
        g.announced_contexts.clear();
        g.record_body(request_id.clone(), snap.html.clone(), false);
        (g.runtime_enabled, g.page_enabled, g.network_enabled)
    };

    let ts_done = cdp_timestamp();
    if network_enabled_now && is_http {
        let security_state = if snap.url.starts_with("https://") {
            "secure"
        } else {
            "neutral"
        };
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Network.responseReceived",
            json!({
                "requestId": request_id,
                "loaderId": loader_id,
                "timestamp": ts_done,
                "type": "Document",
                "response": {
                    "url": snap.url,
                    "status": status_code,
                    "statusText": http_status_reason(status_code),
                    "headers": resp_headers,
                    "mimeType": "text/html",
                    "charset": "utf-8",
                    "connectionReused": false,
                    "connectionId": 1,
                    "encodedDataLength": body_len,
                    "protocol": "http/1.1",
                    "securityState": security_state,
                },
                "frameId": frame_id,
            }),
        ));
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Network.loadingFinished",
            json!({
                "requestId": request_id,
                "timestamp": ts_done,
                "encodedDataLength": body_len,
            }),
        ));
    }

    if runtime_enabled {
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Runtime.executionContextsCleared",
            json!({}),
        ));
    }

    if page_enabled_now {
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Page.frameNavigated",
            json!({
                "frame": build_frame_payload(&frame_id, None, &loader_id, &snap.url, None),
                "type": "Navigation",
            }),
        ));
    }

    emit_execution_contexts(conn, session, &contexts);
    emit_post_load_lifecycle(conn, session, &loader_id, true);

    if conn.discover_targets() {
        conn.send_event(CdpEventMsg::root(
            "Target.targetInfoChanged",
            json!({ "targetInfo": session.target_info_json(true) }),
        ));
    }

    Ok(json!({
        "frameId": frame_id,
        "loaderId": loader_id,
    }))
}

/// Translates an asynchronous Layer 1 [`CdpEventOut`] into Chrome CDP wire
/// event(s) on `session`.
pub fn handle_tab_event(conn: &CdpConnState, session: &SessionState, event: CdpEventOut) {
    let sid = session.wire_session_id.clone();
    let frame_id = session.target_id.as_str();

    match event {
        CdpEventOut::BindingCalled {
            name,
            payload,
            execution_context_id,
        } => {
            conn.send_event(CdpEventMsg::session(
                sid,
                "Runtime.bindingCalled",
                json!({
                    "name": name,
                    "payload": payload,
                    "executionContextId": execution_context_id,
                }),
            ));
        }
        CdpEventOut::ConsoleApiCalled {
            kind,
            args,
            execution_context_id,
            timestamp,
        } => {
            let runtime_enabled = session
                .flags
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .runtime_enabled;
            if runtime_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid,
                    "Runtime.consoleAPICalled",
                    json!({
                        "type": kind,
                        "args": args,
                        "executionContextId": execution_context_id,
                        "timestamp": timestamp,
                    }),
                ));
            }
        }
        CdpEventOut::DocumentOpened { url } => {
            let loader_id = session.current_loader_id();
            let frame = build_frame_payload(frame_id, None, &loader_id, &url, None);
            let params = json!({ "frame": frame });
            send_page_event(conn, session, "Page.documentOpened", params);
            send_lifecycle(conn, session, &loader_id, &["init"]);
        }
        CdpEventOut::DocumentParsed => {
            emit_parsed(conn, session, &session.current_loader_id());
        }
        CdpEventOut::DocumentContentUpdated { url, title } => {
            let loader_id = {
                let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
                if !url.is_empty() {
                    g.current_url = url;
                }
                g.current_title = title;
                g.current_loader_id.clone()
            };
            emit_loaded(conn, session, &loader_id);
        }
        CdpEventOut::FrameStartedLoading { url } => {
            let (loader_id, page_enabled, lifecycle_enabled) = {
                let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
                let lid = g.next_loader_id();
                g.pending_nav_loader_id = Some(lid.clone());
                (lid, g.page_enabled, g.lifecycle_events_enabled)
            };
            let ts = cdp_timestamp();
            if page_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid.clone(),
                    "Page.frameStartedNavigating",
                    json!({
                        "frameId": frame_id,
                        "url": url,
                        "loaderId": loader_id,
                        "navigationType": "differentDocument",
                    }),
                ));
                conn.send_event(CdpEventMsg::session(
                    sid.clone(),
                    "Page.frameStartedLoading",
                    json!({ "frameId": frame_id }),
                ));
            }
            if lifecycle_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid,
                    "Page.lifecycleEvent",
                    json!({
                        "frameId": frame_id,
                        "loaderId": loader_id,
                        "name": "init",
                        "timestamp": ts,
                    }),
                ));
            }
        }
        CdpEventOut::FrameNavigated {
            url,
            title,
            contexts,
        } => {
            let (loader_id, runtime_enabled, page_enabled) = {
                let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
                let lid = g
                    .pending_nav_loader_id
                    .take()
                    .unwrap_or_else(|| g.next_loader_id());
                g.current_url = url.clone();
                g.current_title = title;
                g.current_loader_id = lid.clone();
                g.announced_contexts.clear();
                (lid, g.runtime_enabled, g.page_enabled)
            };

            if runtime_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid.clone(),
                    "Runtime.executionContextsCleared",
                    json!({}),
                ));
            }
            if page_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid,
                    "Page.frameNavigated",
                    json!({
                        "frame": build_frame_payload(frame_id, None, &loader_id, &url, None),
                        "type": "Navigation",
                    }),
                ));
            }
            emit_execution_contexts(conn, session, &contexts);
            emit_post_load_lifecycle(conn, session, &loader_id, true);

            if conn.discover_targets() {
                conn.send_event(CdpEventMsg::root(
                    "Target.targetInfoChanged",
                    json!({ "targetInfo": session.target_info_json(true) }),
                ));
            }
        }
        CdpEventOut::TargetCrashed => {
            conn.send_event(CdpEventMsg::session(
                sid,
                "Inspector.targetCrashed",
                json!({}),
            ));
        }
        CdpEventOut::NavigatedWithinDocument { url } => {
            let page_enabled = {
                let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
                g.current_url = url.clone();
                g.page_enabled
            };
            if page_enabled {
                conn.send_event(CdpEventMsg::session(
                    sid,
                    "Page.navigatedWithinDocument",
                    json!({
                        "frameId": frame_id,
                        "url": url,
                    }),
                ));
            }
        }
    }
}

async fn lookup_recent_doc_metadata(
    conn: &CdpConnState,
    instance_id: &str,
    tab_id: &str,
    url: &str,
) -> (u16, Value) {
    let query = CaptureQuery {
        tab_id: Some(tab_id.to_string()),
        ..CaptureQuery::default()
    };
    if let Ok(exchanges) = conn
        .app
        .instances
        .get_captured_responses(instance_id, &query)
        .await
        && let Some(ex) = exchanges.iter().rev().find(|e| e.url == url)
    {
        return (ex.status, json!(ex.response_headers));
    }
    (200, json!({ "content-type": "text/html; charset=utf-8" }))
}

fn http_status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

fn decode_data_html_url(url: &str) -> Option<String> {
    let rest = url.strip_prefix("data:")?;
    let (meta, body) = rest.split_once(',')?;
    let meta_lower = meta.to_ascii_lowercase();
    if !meta_lower.is_empty() && !meta_lower.starts_with("text/html") {
        return None;
    }
    let is_base64 = meta_lower
        .split(';')
        .skip(1)
        .any(|param| param.trim() == "base64");
    if is_base64 {
        let decoded_str = percent_decode_lossy(body);
        decode_base64_utf8(&decoded_str)
    } else {
        Some(percent_decode_lossy(body))
    }
}

fn decode_base64_utf8(input: &str) -> Option<String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut valid_chars: usize = 0;
    let mut saw_pad = false;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            saw_pad = true;
            continue;
        }
        if saw_pad {
            return None;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        valid_chars += 1;
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if valid_chars % 4 == 1 {
        return None;
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn percent_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_data_html_supports_plain_and_base64() {
        assert_eq!(
            decode_data_html_url("data:text/html,%3Ch1%3EHi%3C%2Fh1%3E").as_deref(),
            Some("<h1>Hi</h1>")
        );
        assert_eq!(
            decode_data_html_url("data:text/html;charset=utf-8;base64,PGgxPkJhc2U2NDwvaDE+")
                .as_deref(),
            Some("<h1>Base64</h1>")
        );
        assert_eq!(decode_data_html_url("data:text/plain,nope"), None);
        assert_eq!(
            decode_data_html_url("data:text/html;base64,@@@bad@@@"),
            None
        );
    }
}
