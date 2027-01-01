//! Concurrent `tokio::select!` WebSocket loop for browser-level, per-instance,
//! and direct page-level CDP connections.
//!
//! Guarantees:
//! - Outgoing async events (`Runtime.bindingCalled`, `Runtime.consoleAPICalled`,
//!   `Target.attachedToTarget`, `Page.lifecycleEvent`, `Network.*`) are never
//!   blocked behind long-running commands (`Page.navigate`, `awaitPromise`).
//! - Root browser commands (`Browser.*`, `Target.*`, `Storage.*`) execute
//!   strictly FIFO on a dedicated per-connection worker so pipelined root
//!   operations (e.g. `Storage.clearCookies` -> `Storage.setCookies` ->
//!   `Storage.getCookies`, or `Target.setAutoAttach` -> `Target.createTarget`)
//!   never reorder.
//! - Per-session lifecycle/setup commands execute strictly FIFO while
//!   `Runtime.evaluate` / `Runtime.callFunctionOn` / `DOM.*` / `Input.*` run
//!   concurrently so re-entrant `exposeFunction` (`deliverBindingResult`) never
//!   deadlocks.
//! - `Browser.close` enqueues `OutboundMsg::CloseAfterFlush` strictly after
//!   its JSON-RPC reply so the client always receives the reply before close.
//! - Clean teardown on disconnect, server shutdown, or `Browser.close` destroys
//!   all WS-owned ephemeral instances and detaches every tab event sink.

use crate::AppState;
use crate::cdp::browser_domains::dispatch_browser_domain;
use crate::cdp::nav_events::handle_tab_event;
use crate::cdp::page_domains::{
    dispatch_session_command, is_ordered_lifecycle_method, is_safe_noop_method,
};
use crate::cdp::protocol::{CdpErrorObj, CdpIncoming, CdpReply, ERR_PARSE};
use crate::cdp::state::{CdpConnMode, CdpConnState, LifecycleJob, OutboundMsg, RoutedTabEvent};
use axum::extract::ws::{Message, WebSocket};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

struct RootJob {
    id: u64,
    method: String,
    params: Value,
}

/// Runs one CDP WebSocket connection until client close, `Browser.close`, or
/// server shutdown, performing full resource teardown on exit.
pub async fn run_cdp_websocket(mut socket: WebSocket, state: AppState, mode: CdpConnMode) {
    let mut shutdown_rx = state.subscribe_shutdown();
    if *shutdown_rx.borrow_and_update() {
        let _ = socket.send(Message::Close(None)).await;
        return;
    }

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<OutboundMsg>();
    let (tab_event_tx, mut tab_event_rx) = mpsc::unbounded_channel::<RoutedTabEvent>();
    let conn = CdpConnState::new(state.clone(), mode.clone(), out_tx, tab_event_tx);

    // Direct page-level endpoint (`/devtools/page/{target_id}`) pre-attaches
    // a single default session with `wire_session_id = None`.
    if let CdpConnMode::Page {
        instance_id,
        tab_id,
    } = mode
    {
        let Some(inst) = state.instances.get_instance(&instance_id).await else {
            let _ = socket.send(Message::Close(None)).await;
            return;
        };
        let Some(tab) = inst.get_tab(&tab_id) else {
            let _ = socket.send(Message::Close(None)).await;
            return;
        };
        let _ = conn.attach_session(instance_id.clone(), tab_id, instance_id, tab, true);
    }

    // Dedicated per-connection FIFO worker for root browser commands.
    let (root_tx, mut root_rx) = mpsc::unbounded_channel::<RootJob>();
    let conn_for_root = Arc::clone(&conn);
    let root_worker = tokio::spawn(async move {
        while let Some(job) = root_rx.recv().await {
            let is_browser_close = job.method == "Browser.close";
            let res = match dispatch_browser_domain(&conn_for_root, None, &job.method, job.params)
                .await
            {
                Some(r) => r,
                None if is_safe_noop_method(&job.method) => Ok(json!({})),
                None => Err(CdpErrorObj::method_not_found(&job.method)),
            };
            let reply = match res {
                Ok(val) => CdpReply::ok(job.id, None, val),
                Err(err) => CdpReply::err(job.id, None, err),
            };
            conn_for_root.send_raw(reply.to_json_string());
            if is_browser_close {
                conn_for_root.send_close_after_flush();
                break;
            }
        }
    });

    let mut inflight: JoinSet<()> = JoinSet::new();

    loop {
        tokio::select! {
            biased;

            _ = shutdown_rx.changed() => {
                let _ = socket.send(Message::Close(None)).await;
                break;
            }

            Some(routed) = tab_event_rx.recv() => {
                if let Some(sess) = conn.get_session_by_key(&routed.session_key) {
                    handle_tab_event(&conn, &sess, routed.event);
                }
            }

            Some(outbound) = out_rx.recv() => {
                match outbound {
                    OutboundMsg::Text(payload) => {
                        if socket.send(Message::Text(payload.into())).await.is_err() {
                            break;
                        }
                    }
                    OutboundMsg::CloseAfterFlush => {
                        let _ = socket.send(Message::Close(None)).await;
                        break;
                    }
                }
            }

            Some(_) = inflight.join_next(), if !inflight.is_empty() => {}

            maybe_msg = socket.recv() => {
                let Some(msg_res) = maybe_msg else {
                    break;
                };
                let msg = match msg_res {
                    Ok(m) => m,
                    Err(err) => {
                        tracing::debug!("cdp websocket receive error: {err}");
                        break;
                    }
                };
                match msg {
                    Message::Text(text) => {
                        handle_incoming_text(&conn, &root_tx, &text, &mut inflight);
                    }
                    Message::Ping(payload) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Pong(_) => {}
                    Message::Binary(_) => {
                        let err_frame = json!({
                            "error": {
                                "code": ERR_PARSE,
                                "message": "expected UTF-8 JSON text frame",
                            }
                        })
                        .to_string();
                        if socket.send(Message::Text(err_frame.into())).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => {
                        let _ = socket.send(Message::Close(None)).await;
                        break;
                    }
                }
            }
        }
    }

    drop(root_tx);
    root_worker.abort();
    let _ = root_worker.await;
    inflight.abort_all();
    while inflight.join_next().await.is_some() {}
    conn.cleanup_on_disconnect().await;
}

fn handle_incoming_text(
    conn: &Arc<CdpConnState>,
    root_tx: &mpsc::UnboundedSender<RootJob>,
    text: &str,
    inflight: &mut JoinSet<()>,
) {
    let req: CdpIncoming = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(err) => {
            let err_frame = json!({
                "error": {
                    "code": ERR_PARSE,
                    "message": format!("failed to parse CDP JSON-RPC frame: {err}"),
                }
            })
            .to_string();
            conn.send_raw(err_frame);
            return;
        }
    };

    // Route session-scoped commands (explicit flat `sessionId`, OR direct
    // `/devtools/page/{target_id}` mode where `direct_session` handles
    // unprefixed commands).
    let target_session = match req.session_id.as_deref() {
        Some(sid) => match conn.get_session(Some(sid)) {
            Some(sess) => Some(sess),
            None => {
                let reply = CdpReply::err(
                    req.id,
                    Some(sid.to_string()),
                    CdpErrorObj::server(format!("Session with given id '{sid}' not found")),
                );
                conn.send_raw(reply.to_json_string());
                return;
            }
        },
        None => conn.get_session(None),
    };

    if let Some(sess) = target_session {
        if is_ordered_lifecycle_method(&req.method) {
            let wire_sid = req
                .session_id
                .clone()
                .or_else(|| sess.wire_session_id.clone());
            let _ = sess.lifecycle_tx.send(LifecycleJob {
                id: req.id,
                wire_session_id: wire_sid,
                method: req.method,
                params: req.params,
            });
            return;
        }

        let conn_clone = Arc::clone(conn);
        let wire_sid = req
            .session_id
            .clone()
            .or_else(|| sess.wire_session_id.clone());
        let is_browser_close = req.method == "Browser.close";
        inflight.spawn(async move {
            let res = dispatch_session_command(&conn_clone, &sess, &req.method, req.params).await;
            let reply = match res {
                Ok(val) => CdpReply::ok(req.id, wire_sid, val),
                Err(err) => CdpReply::err(req.id, wire_sid, err),
            };
            conn_clone.send_raw(reply.to_json_string());
            if is_browser_close {
                conn_clone.send_close_after_flush();
            }
        });
        return;
    }

    // Root browser-level command (no `sessionId`, not in direct page mode):
    // enqueue strictly FIFO onto the per-connection root worker.
    let _ = root_tx.send(RootJob {
        id: req.id,
        method: req.method,
        params: req.params,
    });
}
