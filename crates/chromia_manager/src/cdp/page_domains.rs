//! Session-scoped `Page.*` commands, FIFO lifecycle job runner, top-level
//! session dispatcher, and safe DevTools domain no-ops.

use crate::cdp::browser_domains::dispatch_browser_domain;
use crate::cdp::dom_input_domains::{dispatch_dom_ax_input, unexpected_resp};
use crate::cdp::nav_events::{
    emit_execution_contexts, emit_initial_lifecycle_snapshot, emit_post_load_lifecycle,
    perform_navigation,
};
use crate::cdp::protocol::{
    CdpErrorObj, CdpEventMsg, CdpReply, CdpResult, build_frame_payload, cdp_timestamp,
    parse_cdp_params,
};
use crate::cdp::runtime_network_domains::{
    dispatch_ordered_session_setup, dispatch_runtime_network_emulation,
};
use crate::cdp::state::{CdpConnState, LifecycleJob, SessionState};
use crate::cdp::target_domains::close_target_inner;
use chromia::cdp::{CdpFrameTree, CdpTabCmd, CdpTabResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Returns `true` for session setup, navigation, input, and mutating DOM
/// commands that must execute strictly FIFO on the session's ordered lifecycle
/// worker so pipelined bursts (`Page.enable` -> `Runtime.enable` ->
/// `Page.navigate`, or `Input.dispatchMouseEvent(mouseMoved -> mousePressed ->
/// mouseReleased)`, or `DOM.focus` -> `Input.insertText`) never reorder.
///
/// `Runtime.evaluate` / `Runtime.callFunctionOn` remain concurrent so
/// re-entrant `exposeFunction` (`deliverBindingResult`) never deadlocks.
pub fn is_ordered_lifecycle_method(method: &str) -> bool {
    matches!(
        method,
        "Page.enable"
            | "Page.disable"
            | "Page.setLifecycleEventsEnabled"
            | "Page.getFrameTree"
            | "Page.navigate"
            | "Page.reload"
            | "Page.setDocumentContent"
            | "Page.createIsolatedWorld"
            | "Page.addScriptToEvaluateOnNewDocument"
            | "Page.removeScriptToEvaluateOnNewDocument"
            | "Runtime.enable"
            | "Runtime.disable"
            | "Runtime.addBinding"
            | "Runtime.removeBinding"
            | "Network.enable"
            | "Network.disable"
            | "Network.setUserAgentOverride"
            | "Emulation.setDeviceMetricsOverride"
            | "Emulation.clearDeviceMetricsOverride"
            | "Emulation.setUserAgentOverride"
            | "DOM.enable"
            | "DOM.disable"
            | "DOM.focus"
            | "DOM.scrollIntoViewIfNeeded"
            | "DOM.setFileInputFiles"
            | "Input.dispatchMouseEvent"
            | "Input.dispatchKeyEvent"
            | "Input.insertText"
            | "Input.dispatchTouchEvent"
            | "Input.setIgnoreInputEvents"
            | "Input.setInterceptDrags"
            | "Input.cancelDragging"
    )
}

/// Executes one ordered lifecycle job on `session`'s FIFO worker.
pub async fn run_lifecycle_job(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    job: LifecycleJob,
) -> CdpReply {
    let res = dispatch_lifecycle_method(conn, session, &job.method, job.params).await;
    match res {
        Ok(val) => CdpReply::ok(job.id, job.wire_session_id, val),
        Err(err) => CdpReply::err(job.id, job.wire_session_id, err),
    }
}

async fn dispatch_lifecycle_method(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    method: &str,
    params: Value,
) -> CdpResult<Value> {
    match method {
        "Page.enable" => {
            session
                .flags
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .page_enabled = true;
            Ok(json!({}))
        }
        "Page.disable" => {
            session
                .flags
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .page_enabled = false;
            Ok(json!({}))
        }
        "Page.setLifecycleEventsEnabled" => {
            let p: EnabledParams = parse_cdp_params(params)?;
            let was_enabled = {
                let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
                let prev = g.lifecycle_events_enabled;
                g.lifecycle_events_enabled = p.enabled;
                prev
            };
            if p.enabled && !was_enabled {
                emit_initial_lifecycle_snapshot(conn, session);
            }
            Ok(json!({}))
        }
        "Page.getFrameTree" => handle_get_frame_tree(session).await,
        "Page.navigate" => {
            let p: PageNavigateParams = parse_cdp_params(params)?;
            perform_navigation(conn, session, &p.url).await
        }
        "Page.reload" => {
            let url = session.current_url();
            perform_navigation(conn, session, &url).await
        }
        "Page.setDocumentContent" => handle_set_document_content(conn, session, params).await,
        "Page.createIsolatedWorld" => handle_create_isolated_world(conn, session, params).await,
        "Page.addScriptToEvaluateOnNewDocument" => handle_add_init_script(session, params).await,
        "Page.removeScriptToEvaluateOnNewDocument" => {
            handle_remove_init_script(session, params).await
        }
        "Runtime.enable" => handle_runtime_enable(conn, session).await,
        "Runtime.disable" => {
            session
                .flags
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .runtime_enabled = false;
            Ok(json!({}))
        }
        "Network.enable" => {
            session
                .flags
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .network_enabled = true;
            Ok(json!({}))
        }
        "Network.disable" => {
            session
                .flags
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .network_enabled = false;
            Ok(json!({}))
        }
        other => {
            if let Some(res) = dispatch_ordered_session_setup(session, other, params.clone()).await
            {
                res
            } else if let Some(res) = dispatch_dom_ax_input(session, other, params).await {
                res
            } else {
                Err(CdpErrorObj::method_not_found(other))
            }
        }
    }
}

/// Dispatches non-lifecycle session-scoped commands concurrently (allowing
/// re-entrant `Runtime.callFunctionOn` / `Runtime.evaluate` while another
/// `awaitPromise: true` evaluation is waiting on a Playwright binding!).
pub async fn dispatch_session_command(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    method: &str,
    params: Value,
) -> CdpResult<Value> {
    if let Some(res) = dispatch_browser_domain(conn, Some(session), method, params.clone()).await {
        return res;
    }
    if let Some(res) = dispatch_dom_ax_input(session, method, params.clone()).await {
        return res;
    }
    if let Some(res) =
        dispatch_runtime_network_emulation(conn, session, method, params.clone()).await
    {
        return res;
    }

    match method {
        // ---- Page.* (non-lifecycle) ----
        "Page.getLayoutMetrics" => handle_get_layout_metrics(session).await,
        "Page.captureScreenshot" => handle_capture_screenshot(session, params).await,
        "Page.bringToFront" => {
            let _ = conn
                .app
                .instances
                .activate_tab(&session.instance_id, &session.tab_id)
                .await;
            Ok(json!({}))
        }
        "Page.close" => {
            close_target_inner(conn, &session.target_id).await?;
            Ok(json!({}))
        }
        "Page.getNavigationHistory" => Ok(json!({
            "currentIndex": 0,
            "entries": [{
                "id": 1,
                "url": session.current_url(),
                "userTypedURL": session.current_url(),
                "title": session.flags.read().unwrap_or_else(|e| e.into_inner()).current_title.clone(),
                "transitionType": "typed",
            }]
        })),
        "Page.setBypassCSP"
        | "Page.setFontFamilies"
        | "Page.stopLoading"
        | "Page.handleJavaScriptDialog"
        | "Page.setInterceptFileChooserDialog"
        | "Page.setWebLifecycleState"
        | "Page.setAdBlockingEnabled"
        | "Page.resetNavigationHistory"
        | "Page.startScreencast"
        | "Page.stopScreencast"
        | "Page.screencastFrameAck"
        | "Page.setInputVisualization" => Ok(json!({})),

        // ---- Safe domain no-ops so Playwright/Puppeteer never hit -32601 ----
        other if is_safe_noop_method(other) => {
            if other == "Debugger.enable" {
                Ok(json!({ "debuggerId": "chromia-debugger-1" }))
            } else {
                Ok(json!({}))
            }
        }

        other => Err(CdpErrorObj::method_not_found(other)),
    }
}

/// Safe auxiliary Chrome DevTools domains invoked opportunistically by
/// Playwright, Puppeteer, and Stagehand during session initialization.
pub fn is_safe_noop_method(method: &str) -> bool {
    let Some((domain, _)) = method.split_once('.') else {
        return false;
    };
    matches!(
        domain,
        "Log"
            | "Inspector"
            | "Performance"
            | "Security"
            | "Audits"
            | "WebMCP"
            | "Overlay"
            | "CSS"
            | "Debugger"
            | "DOMDebugger"
            | "SystemInfo"
            | "Tracing"
            | "ServiceWorker"
            | "CacheStorage"
            | "IndexedDB"
            | "DOMStorage"
            | "HeapProfiler"
            | "Profiler"
            | "Media"
            | "Preload"
            | "Autofill"
            | "FedCm"
            | "BluetoothEmulation"
    )
}

#[derive(Debug, Default, Deserialize)]
struct EnabledParams {
    #[serde(default)]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct PageNavigateParams {
    url: String,
}

async fn handle_get_frame_tree(session: &SessionState) -> CdpResult<Value> {
    let loader_id = session.current_loader_id();
    let fallback_url = session.current_url();
    match session.tab.cdp_call(CdpTabCmd::GetFrameTree).await {
        Ok(CdpTabResponse::FrameTree(tree)) => {
            let formatted = format_frame_tree(&tree, &session.target_id, &loader_id);
            Ok(json!({ "frameTree": formatted }))
        }
        Ok(other) => Err(unexpected_resp("Page.getFrameTree", &other)),
        Err(_) => Ok(json!({
            "frameTree": {
                "frame": build_frame_payload(&session.target_id, None, &loader_id, &fallback_url, None),
                "childFrames": [],
            }
        })),
    }
}

fn format_frame_tree(tree: &CdpFrameTree, main_frame_id: &str, loader_id: &str) -> Value {
    let frame_id = if tree.frame.id.is_empty() || tree.frame.id == "main" {
        main_frame_id
    } else {
        tree.frame.id.as_str()
    };
    let parent_id = tree
        .frame
        .parent_id
        .as_deref()
        .map(|pid| if pid == "main" { main_frame_id } else { pid });
    let frame = build_frame_payload(
        frame_id,
        parent_id,
        loader_id,
        &tree.frame.url,
        (!tree.frame.name.is_empty()).then_some(tree.frame.name.as_str()),
    );
    let child_frames: Vec<Value> = tree
        .child_frames
        .iter()
        .map(|c| format_frame_tree(c, main_frame_id, loader_id))
        .collect();
    json!({
        "frame": frame,
        "childFrames": child_frames,
    })
}

#[derive(Debug, Deserialize)]
struct SetDocumentContentParams {
    html: String,
}

async fn handle_set_document_content(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    params: Value,
) -> CdpResult<Value> {
    let p: SetDocumentContentParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::SetDocumentContent { html: p.html })
        .await?;
    let (url, title, contexts) = match resp {
        CdpTabResponse::PageLoaded {
            url,
            title,
            contexts,
        } => (url, title, contexts),
        other => return Err(unexpected_resp("Page.setDocumentContent", &other)),
    };

    let (loader_id, runtime_enabled, lifecycle_enabled) = {
        let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
        let lid = g.next_loader_id();
        if !url.is_empty() {
            g.current_url = url;
        }
        g.current_title = title;
        g.current_loader_id = lid.clone();
        g.announced_contexts.clear();
        (lid, g.runtime_enabled, g.lifecycle_events_enabled)
    };

    let sid = session.wire_session_id.clone();
    if lifecycle_enabled {
        conn.send_event(CdpEventMsg::session(
            sid.clone(),
            "Page.lifecycleEvent",
            json!({
                "frameId": session.target_id,
                "loaderId": loader_id,
                "name": "init",
                "timestamp": cdp_timestamp(),
            }),
        ));
    }
    if runtime_enabled {
        conn.send_event(CdpEventMsg::session(
            sid,
            "Runtime.executionContextsCleared",
            json!({}),
        ));
    }
    emit_execution_contexts(conn, session, &contexts);
    emit_post_load_lifecycle(conn, session, &loader_id, false);
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateIsolatedWorldParams {
    #[serde(default)]
    frame_id: Option<String>,
    #[serde(default)]
    world_name: Option<String>,
    /// Chrome's canonical CDP protocol parameter has the misspelling `grantUniveralAccess`.
    #[serde(default, alias = "grantUniveralAccess")]
    grant_universal_access: Option<bool>,
}

async fn handle_create_isolated_world(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    params: Value,
) -> CdpResult<Value> {
    let p: CreateIsolatedWorldParams = parse_cdp_params(params)?;
    let frame_id = match p.frame_id.as_deref() {
        None | Some("") => "main".to_string(),
        Some(fid) if fid == session.target_id => "main".to_string(),
        Some(other) => other.to_string(),
    };
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::CreateIsolatedWorld {
            frame_id: Some(frame_id),
            world_name: p.world_name,
            grant_universal_access: p.grant_universal_access.unwrap_or(true),
        })
        .await?;
    match resp {
        CdpTabResponse::IsolatedWorld {
            execution_context_id,
            context,
            created: _,
        } => {
            emit_execution_contexts(conn, session, &[context]);
            Ok(json!({ "executionContextId": execution_context_id }))
        }
        other => Err(unexpected_resp("Page.createIsolatedWorld", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddInitScriptParams {
    source: String,
    #[serde(default)]
    world_name: Option<String>,
}

async fn handle_add_init_script(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: AddInitScriptParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::AddScriptToEvaluateOnNewDocument {
            source: p.source,
            world_name: p.world_name,
        })
        .await?;
    match resp {
        CdpTabResponse::ScriptIdentifier { identifier } => Ok(json!({ "identifier": identifier })),
        other => Err(unexpected_resp(
            "Page.addScriptToEvaluateOnNewDocument",
            &other,
        )),
    }
}

#[derive(Debug, Deserialize)]
struct RemoveInitScriptParams {
    identifier: String,
}

async fn handle_remove_init_script(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: RemoveInitScriptParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::RemoveScriptToEvaluateOnNewDocument {
            identifier: p.identifier,
        })
        .await?;
    Ok(json!({}))
}

async fn handle_runtime_enable(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
) -> CdpResult<Value> {
    session
        .flags
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .runtime_enabled = true;
    let contexts = match session.tab.cdp_call(CdpTabCmd::GetExecutionContexts).await {
        Ok(CdpTabResponse::ExecutionContexts(ctxs)) => ctxs,
        _ => Vec::new(),
    };
    emit_execution_contexts(conn, session, &contexts);
    Ok(json!({}))
}

async fn handle_get_layout_metrics(session: &SessionState) -> CdpResult<Value> {
    let resp = session.tab.cdp_call(CdpTabCmd::GetLayoutMetrics).await?;
    match resp {
        CdpTabResponse::LayoutMetrics(m) => {
            serde_json::to_value(m).map_err(|e| CdpErrorObj::server(e.to_string()))
        }
        other => Err(unexpected_resp("Page.getLayoutMetrics", &other)),
    }
}

#[derive(Debug, Default, Deserialize)]
struct CaptureScreenshotParams {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    quality: Option<u8>,
}

async fn handle_capture_screenshot(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: CaptureScreenshotParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::CaptureScreenshot {
            format: p.format,
            quality: p.quality,
        })
        .await?;
    match resp {
        CdpTabResponse::Screenshot { data_base64 } => Ok(json!({ "data": data_base64 })),
        other => Err(unexpected_resp("Page.captureScreenshot", &other)),
    }
}
