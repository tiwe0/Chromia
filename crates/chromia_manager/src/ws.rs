//! Standardized WebSocket control protocol (`/ws` and `/ws/instances/{id}`).
//!
//! Envelope format:
//! - Request:  `{ "id": "req-1", "method": "...", "params": { ... } }`
//! - Response: `{ "id": "req-1", "ok": true, "result": { ... } }`
//!          or `{ "id": "req-1", "ok": false, "error": { "code": "...", "message": "..." } }`

use crate::error::{ApiError, ErrorDetail};
use crate::routes::{
    activate_tab_impl, close_tab_impl, create_instance_impl, create_tab_impl,
    destroy_instance_impl, evaluate_instance_impl, evaluate_tab_impl, export_instance_state_impl,
    get_instance_impl, get_tab_impl, import_instance_state_impl, list_instances_impl,
    list_tabs_impl, navigate_instance_impl, navigate_tab_impl, query_instance_impl, query_tab_impl,
    save_instance_state_impl,
};
use crate::types::{
    CreateInstanceApiRequest, CreateTabApiRequest, EvaluateRequest, NavigateRequest, QueryRequest,
    WsRequest, WsResponse,
};
use crate::{AppState, SERVER_VERSION};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, State};
use axum::response::IntoResponse;
use chromia::host::FrameTarget;
use chromia::profile_store::PersistedState;
use serde::Deserialize;
use serde_json::{Value, json};

/// Maximum allowed WebSocket message size (4 MiB).
pub const MAX_WS_MESSAGE_SIZE: usize = 4 * 1024 * 1024;

/// Maximum allowed WebSocket frame size (1 MiB).
pub const MAX_WS_FRAME_SIZE: usize = 1024 * 1024;

/// `GET /ws` — multiplexed control channel across all instances.
pub async fn ws_multiplex_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_WS_MESSAGE_SIZE)
        .max_frame_size(MAX_WS_FRAME_SIZE)
        .on_upgrade(move |socket| handle_ws_connection(socket, state, None))
}

/// `GET /ws/instances/{id}` — instance-scoped control channel where `instance_id` defaults to `{id}`.
pub async fn ws_instance_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    // Reject unknown instance IDs with HTTP 404 before upgrading.
    state.instances.instance_info(&id).await?;
    Ok(ws
        .max_message_size(MAX_WS_MESSAGE_SIZE)
        .max_frame_size(MAX_WS_FRAME_SIZE)
        .on_upgrade(move |socket| handle_ws_connection(socket, state, Some(id))))
}

async fn handle_ws_connection(
    mut socket: WebSocket,
    state: AppState,
    bound_instance_id: Option<String>,
) {
    let mut shutdown_rx = state.subscribe_shutdown();
    // If shutdown was already signaled while this WebSocket was upgrading,
    // close immediately rather than blocking on `changed()`.
    if *shutdown_rx.borrow_and_update() {
        let _ = socket.send(Message::Close(None)).await;
        return;
    }

    loop {
        let next_msg = tokio::select! {
            _ = shutdown_rx.changed() => {
                let _ = socket.send(Message::Close(None)).await;
                break;
            }
            msg = socket.recv() => msg,
        };

        let Some(msg_result) = next_msg else {
            break;
        };

        let msg = match msg_result {
            Ok(m) => m,
            Err(err) => {
                tracing::debug!("websocket receive error: {err}");
                break;
            }
        };

        match msg {
            Message::Text(text) => {
                let response = handle_text_frame(&state, bound_instance_id.as_deref(), &text).await;
                match serde_json::to_string(&response) {
                    Ok(payload) => {
                        if socket.send(Message::Text(payload.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        tracing::error!("failed to serialize ws response: {err}");
                        break;
                    }
                }
            }
            Message::Ping(payload) => {
                if socket.send(Message::Pong(payload)).await.is_err() {
                    break;
                }
            }
            Message::Pong(_) => {}
            Message::Binary(_) => {
                let resp = WsResponse::err(
                    None,
                    ErrorDetail {
                        code: "invalid_frame".to_string(),
                        message: "expected UTF-8 JSON text frame".to_string(),
                    },
                );
                if let Ok(payload) = serde_json::to_string(&resp)
                    && socket.send(Message::Text(payload.into())).await.is_err()
                {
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

async fn handle_text_frame(
    state: &AppState,
    bound_instance_id: Option<&str>,
    text: &str,
) -> WsResponse {
    let req: WsRequest = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(err) => {
            return WsResponse::err(
                None,
                ErrorDetail {
                    code: "invalid_json".to_string(),
                    message: format!("failed to parse WebSocket request JSON: {err}"),
                },
            );
        }
    };

    dispatch_ws_request(state, bound_instance_id, req).await
}

/// Dispatches a parsed WebSocket RPC request and produces a [`WsResponse`].
pub async fn dispatch_ws_request(
    state: &AppState,
    bound_instance_id: Option<&str>,
    req: WsRequest,
) -> WsResponse {
    let id = req.id.clone();
    match execute_method(state, bound_instance_id, &req.method, req.params).await {
        Ok(result) => WsResponse {
            id,
            ok: true,
            result: Some(result),
            error: None,
        },
        Err(err) => WsResponse::err(id, err.detail()),
    }
}

async fn execute_method(
    state: &AppState,
    bound_instance_id: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Value, ApiError> {
    match method {
        "ping" => Ok(json!({
            "pong": true,
            "version": SERVER_VERSION,
        })),

        "instance.create" => {
            let api_req: CreateInstanceApiRequest = parse_params(params)?;
            let view = create_instance_impl(state, api_req).await?;
            to_json_value(view)
        }

        "instance.list" => {
            let list = list_instances_impl(state).await;
            to_json_value(list)
        }

        "instance.info" => {
            let p: InstanceIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let view = get_instance_impl(state, &inst_id).await?;
            to_json_value(view)
        }

        "page.navigate" => {
            let p: WsNavigateParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let resp = navigate_instance_impl(
                state,
                &inst_id,
                NavigateRequest {
                    url: p.url,
                    max_iterations: p.max_iterations,
                    timeout_ms: p.timeout_ms,
                    wait_for_selector: p.wait_for_selector,
                    wait_for_function: p.wait_for_function,
                    wait_for_network_idle_ms: p.wait_for_network_idle_ms,
                    network_idle_max_inflight: p.network_idle_max_inflight,
                },
            )
            .await?;
            to_json_value(resp)
        }

        "page.evaluate" => {
            let p: WsEvaluateParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let resp = evaluate_instance_impl(
                state,
                &inst_id,
                EvaluateRequest {
                    script: p.script,
                    await_promise: p.await_promise,
                    timeout_ms: p.timeout_ms,
                    frame: p.frame,
                },
            )
            .await?;
            to_json_value(resp)
        }

        "page.query" => {
            let p: WsQueryParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let resp = query_instance_impl(
                state,
                &inst_id,
                QueryRequest {
                    selector: p.selector,
                    frame: p.frame,
                },
            )
            .await?;
            to_json_value(resp)
        }

        "state.export" => {
            let p: InstanceIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let exported = export_instance_state_impl(state, &inst_id).await?;
            to_json_value(exported)
        }

        "state.save" => {
            let p: InstanceIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let saved = save_instance_state_impl(state, &inst_id).await?;
            to_json_value(saved)
        }

        "state.import" => {
            let p: WsImportStateParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let persisted = p.into_persisted_state();
            let resp = import_instance_state_impl(state, &inst_id, persisted).await?;
            to_json_value(resp)
        }

        "instance.destroy" => {
            let p: WsDestroyParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let resp = destroy_instance_impl(state, &inst_id, p.save_state).await?;
            to_json_value(resp)
        }

        "tab.list" => {
            let p: InstanceIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let resp = list_tabs_impl(state, &inst_id).await?;
            to_json_value(resp)
        }

        "tab.create" => {
            let p: WsCreateTabParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let view = create_tab_impl(
                state,
                &inst_id,
                CreateTabApiRequest {
                    url: p.url,
                    name: p.name,
                    activate: p.activate,
                    max_iterations: p.max_iterations,
                    timeout_ms: p.timeout_ms,
                    wait_for_selector: p.wait_for_selector,
                    wait_for_function: p.wait_for_function,
                    wait_for_network_idle_ms: p.wait_for_network_idle_ms,
                    network_idle_max_inflight: p.network_idle_max_inflight,
                },
            )
            .await?;
            to_json_value(view)
        }

        "tab.info" => {
            let p: WsTabIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let view = get_tab_impl(state, &inst_id, &tab_id).await?;
            to_json_value(view)
        }

        "tab.activate" => {
            let p: WsTabIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let view = activate_tab_impl(state, &inst_id, &tab_id).await?;
            to_json_value(view)
        }

        "tab.close" => {
            let p: WsTabIdParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let resp = close_tab_impl(state, &inst_id, &tab_id).await?;
            to_json_value(resp)
        }

        "tab.navigate" => {
            let p: WsTabNavigateParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let resp = navigate_tab_impl(
                state,
                &inst_id,
                &tab_id,
                NavigateRequest {
                    url: p.url,
                    max_iterations: p.max_iterations,
                    timeout_ms: p.timeout_ms,
                    wait_for_selector: p.wait_for_selector,
                    wait_for_function: p.wait_for_function,
                    wait_for_network_idle_ms: p.wait_for_network_idle_ms,
                    network_idle_max_inflight: p.network_idle_max_inflight,
                },
            )
            .await?;
            to_json_value(resp)
        }

        "tab.evaluate" => {
            let p: WsTabEvaluateParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let resp = evaluate_tab_impl(
                state,
                &inst_id,
                &tab_id,
                EvaluateRequest {
                    script: p.script,
                    await_promise: p.await_promise,
                    timeout_ms: p.timeout_ms,
                    frame: p.frame,
                },
            )
            .await?;
            to_json_value(resp)
        }

        "tab.query" => {
            let p: WsTabQueryParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let resp = query_tab_impl(
                state,
                &inst_id,
                &tab_id,
                QueryRequest {
                    selector: p.selector,
                    frame: p.frame,
                },
            )
            .await?;
            to_json_value(resp)
        }

        #[cfg(feature = "debug")]
        "debug.diagnostics" => {
            let p: WsDiagnosticsParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = p.tab_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            let snap = match tab_id {
                Some(tid) => {
                    crate::routes::debug::get_tab_diagnostics_impl(
                        state,
                        &inst_id,
                        tid,
                        p.max_boxes,
                    )
                    .await?
                }
                None => {
                    crate::routes::debug::get_diagnostics_impl(state, &inst_id, p.max_boxes).await?
                }
            };
            to_json_value(snap)
        }

        #[cfg(feature = "debug")]
        "tab.diagnostics" => {
            let p: WsDiagnosticsParams = parse_params(params)?;
            let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
            let tab_id = require_tab_id(p.tab_id.as_deref())?;
            let snap = crate::routes::debug::get_tab_diagnostics_impl(
                state,
                &inst_id,
                &tab_id,
                p.max_boxes,
            )
            .await?;
            to_json_value(snap)
        }

        other => {
            if other.starts_with("network.") || other == "http.request" {
                if let Some(res) = crate::ws_network::dispatch_network_method(
                    state,
                    bound_instance_id,
                    other,
                    params,
                )
                .await
                {
                    return res;
                }
            } else if other.starts_with("downloads.")
                || other == "page.set_input_files"
                || other == "tab.set_input_files"
            {
                if let Some(res) =
                    crate::ws_files::dispatch_files_method(state, bound_instance_id, other, params)
                        .await
                {
                    return res;
                }
            } else if let Some(res) = crate::ws_frames::dispatch_frame_method(
                state,
                bound_instance_id,
                other,
                params.clone(),
            )
            .await
            {
                return res;
            } else if let Some(res) = crate::ws_locator::dispatch_locator_method(
                state,
                bound_instance_id,
                other,
                params.clone(),
            )
            .await
            {
                return res;
            } else if let Some(res) = crate::ws_interact::dispatch_interact_method(
                state,
                bound_instance_id,
                other,
                params,
            )
            .await
            {
                return res;
            }
            Err(ApiError::bad_request(
                "unknown_method",
                format!("unknown WebSocket method '{other}'"),
            ))
        }
    }
}

pub(crate) fn parse_params<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, ApiError> {
    let normalized = if params.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        params
    };
    serde_json::from_value(normalized)
        .map_err(|e| ApiError::bad_request("invalid_params", format!("invalid params: {e}")))
}

pub(crate) fn to_json_value<T: serde::Serialize>(val: T) -> Result<Value, ApiError> {
    serde_json::to_value(val).map_err(|e| ApiError::internal(format!("serialization error: {e}")))
}

pub(crate) fn resolve_instance_id(
    bound_instance_id: Option<&str>,
    param_instance_id: Option<&str>,
) -> Result<String, ApiError> {
    let param = param_instance_id.map(str::trim).filter(|s| !s.is_empty());
    match (bound_instance_id, param) {
        (Some(bound), Some(given)) if bound != given => Err(ApiError::bad_request(
            "instance_id_mismatch",
            format!("WebSocket is bound to instance '{bound}', cannot target '{given}'"),
        )),
        (Some(bound), _) => Ok(bound.to_string()),
        (None, Some(given)) => Ok(given.to_string()),
        (None, None) => Err(ApiError::bad_request(
            "missing_instance_id",
            "missing required 'instance_id' parameter",
        )),
    }
}

pub(crate) fn require_tab_id(tab_id: Option<&str>) -> Result<String, ApiError> {
    tab_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            ApiError::bad_request("missing_tab_id", "missing required 'tab_id' parameter")
        })
}

fn default_tab_activate() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct InstanceIdParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WsTabIdParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WsCreateTabParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default = "default_tab_activate")]
    activate: bool,
    #[serde(default)]
    max_iterations: Option<u8>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    wait_for_selector: Option<String>,
    #[serde(default)]
    wait_for_function: Option<String>,
    #[serde(default)]
    wait_for_network_idle_ms: Option<u64>,
    #[serde(default)]
    network_idle_max_inflight: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct WsTabNavigateParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    url: String,
    #[serde(default)]
    max_iterations: Option<u8>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    wait_for_selector: Option<String>,
    #[serde(default)]
    wait_for_function: Option<String>,
    #[serde(default)]
    wait_for_network_idle_ms: Option<u64>,
    #[serde(default)]
    network_idle_max_inflight: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct WsTabEvaluateParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    script: String,
    #[serde(default, alias = "awaitPromise")]
    await_promise: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    frame: Option<FrameTarget>,
}

#[derive(Debug, Deserialize)]
struct WsTabQueryParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    selector: String,
    #[serde(default)]
    frame: Option<FrameTarget>,
}

#[derive(Debug, Deserialize)]
struct WsNavigateParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    url: String,
    #[serde(default)]
    max_iterations: Option<u8>,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    wait_for_selector: Option<String>,
    #[serde(default)]
    wait_for_function: Option<String>,
    #[serde(default)]
    wait_for_network_idle_ms: Option<u64>,
    #[serde(default)]
    network_idle_max_inflight: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct WsEvaluateParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    script: String,
    #[serde(default, alias = "awaitPromise")]
    await_promise: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    frame: Option<FrameTarget>,
}

#[derive(Debug, Deserialize)]
struct WsQueryParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    selector: String,
    #[serde(default)]
    frame: Option<FrameTarget>,
}

#[derive(Debug, Deserialize)]
struct WsDestroyParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    save_state: Option<bool>,
}

#[cfg(feature = "debug")]
#[derive(Debug, Default, Deserialize)]
struct WsDiagnosticsParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    max_boxes: Option<usize>,
}

/// Supports both `{ instance_id, state: { cookies, local_storage, indexed_db } }`
/// and flat `{ instance_id, cookies, local_storage, indexed_db }`.
#[derive(Debug, Deserialize)]
struct WsImportStateParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    state: Option<PersistedState>,
    #[serde(flatten)]
    flat: PersistedState,
}

impl WsImportStateParams {
    fn into_persisted_state(self) -> PersistedState {
        self.state.unwrap_or(self.flat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_instance_id_enforces_bound_and_required() {
        assert_eq!(resolve_instance_id(Some("a"), None).unwrap(), "a");
        assert_eq!(resolve_instance_id(Some("a"), Some("a")).unwrap(), "a");
        assert!(resolve_instance_id(Some("a"), Some("b")).is_err());
        assert_eq!(resolve_instance_id(None, Some("x")).unwrap(), "x");
        assert!(resolve_instance_id(None, None).is_err());
        assert!(resolve_instance_id(None, Some("   ")).is_err());
    }

    #[test]
    fn require_tab_id_trims_and_rejects_empty() {
        assert_eq!(require_tab_id(Some(" tab-2 ")).unwrap(), "tab-2");
        assert!(require_tab_id(None).is_err());
        assert!(require_tab_id(Some("")).is_err());
        assert!(require_tab_id(Some("   ")).is_err());
    }
}
