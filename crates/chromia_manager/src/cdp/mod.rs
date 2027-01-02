//! Chrome DevTools Protocol (CDP) HTTP discovery (`/json/*`) and multiplexed
//! WebSocket (`/devtools/browser`, `/devtools/page/{target_id}`, and
//! Browserbase-style `/cdp/instances/{id}`) adapter for `chromia-manager`.

mod browser_domains;
mod cookies;
mod dom_input_domains;
mod nav_events;
mod page_domains;
pub mod protocol;
mod runtime_network_domains;
mod state;
mod target_domains;
mod ws_loop;

use crate::AppState;
use crate::auth::extract_raw_query_token;
use crate::cdp::browser_domains::default_cdp_user_agent;
use crate::cdp::protocol::{
    CDP_PRODUCT, CDP_PROTOCOL_VERSION, CDP_V8_VERSION, CDP_WEBKIT_VERSION, decode_target_id,
    encode_target_id, resolve_ws_origin,
};
use crate::cdp::state::CdpConnMode;
use crate::cdp::ws_loop::run_cdp_websocket;
use crate::error::ApiError;
use crate::routes::DEFAULT_MAX_ITERATIONS;
use crate::routes::instances::resolve_nav_timeout;
use crate::ws::{MAX_WS_FRAME_SIZE, MAX_WS_MESSAGE_SIZE};
use axum::Json;
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, Uri};
use axum::response::IntoResponse;
use chromia::host::{Contents, CreateInstanceRequest, CreateTabRequest, NavigateOptions};
use serde_json::{Value, json};

/// Maximum CDP WebSocket message size (16 MiB — accommodates large Playwright
/// injected scripts, DOM snapshots, and base64 screenshots).
pub const MAX_CDP_WS_MESSAGE_SIZE: usize = 16 * 1024 * 1024;

/// `GET /json/version` and `GET /json/version/`
pub async fn http_json_version(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> Json<Value> {
    let (ws_scheme, host) = resolve_ws_origin(&headers, state.config.bind_addr);
    let token_suffix = preserved_token_suffix(&state, uri.query());
    let browser_id = state.cdp_browser_id();
    let ws_url = format!("{ws_scheme}://{host}/devtools/browser/{browser_id}{token_suffix}");

    Json(json!({
        "Browser": CDP_PRODUCT,
        "Protocol-Version": CDP_PROTOCOL_VERSION,
        "User-Agent": default_cdp_user_agent(),
        "V8-Version": CDP_V8_VERSION,
        "WebKit-Version": CDP_WEBKIT_VERSION,
        "webSocketDebuggerUrl": ws_url,
    }))
}

/// `GET /json`, `GET /json/`, `GET /json/list`, and `GET /json/list/`
pub async fn http_json_list(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> Json<Value> {
    let (ws_scheme, host) = resolve_ws_origin(&headers, state.config.bind_addr);
    let token_suffix = preserved_token_suffix(&state, uri.query());
    let mut targets = Vec::new();

    for info in state.instances.list_instances().await {
        if state.is_cdp_private_instance(&info.instance_id) {
            continue;
        }
        if let Some(inst) = state.instances.get_instance(&info.instance_id).await {
            for tab in inst.list_tabs() {
                let target_id = encode_target_id(&info.instance_id, &tab.tab_id);
                let url = tab.url.unwrap_or_else(|| "about:blank".to_string());
                let title = tab.title.unwrap_or_default();
                let ws_url =
                    format!("{ws_scheme}://{host}/devtools/page/{target_id}{token_suffix}");
                targets.push(target_descriptor_json(&target_id, &title, &url, &ws_url));
            }
        }
    }

    Json(Value::Array(targets))
}

/// `GET /json/new` and `PUT /json/new` (optionally `?https://...` or `?url=...`).
pub async fn http_json_new(
    State(state): State<AppState>,
    headers: HeaderMap,
    uri: Uri,
) -> Result<Json<Value>, ApiError> {
    let (ws_scheme, host) = resolve_ws_origin(&headers, state.config.bind_addr);
    let token_suffix = preserved_token_suffix(&state, uri.query());
    let requested_url = parse_json_new_url(uri.query()).unwrap_or_else(|| "about:blank".into());

    // Reuse an existing non-private instance if available, otherwise spawn a fresh one.
    let existing_id = state
        .instances
        .list_instances()
        .await
        .into_iter()
        .find(|i| !state.is_cdp_private_instance(&i.instance_id))
        .map(|i| i.instance_id);

    let (instance_id, tab_id, title, url) = if let Some(inst_id) = existing_id {
        let timeout = resolve_nav_timeout(None, state.config.default_nav_timeout_ms)?;
        let tab_info = state
            .instances
            .create_tab(
                &inst_id,
                CreateTabRequest {
                    url: Some(requested_url.clone()),
                    name: None,
                    activate: true,
                    max_iterations: Some(DEFAULT_MAX_ITERATIONS),
                    timeout,
                    wait: None,
                },
            )
            .await?;
        (
            inst_id,
            tab_info.tab_id,
            tab_info.title.unwrap_or_default(),
            tab_info.url.unwrap_or(requested_url),
        )
    } else {
        let (proxy, proxy_bypass) = match state.default_proxy() {
            Some(p) => (
                Some(p.to_url_string()),
                state.config.default_proxy_bypass.clone(),
            ),
            None => (None, Vec::new()),
        };
        let inst_info = state
            .instances
            .create_instance(CreateInstanceRequest {
                profile: Some(chromia::stealth::presets::chrome_160_macos()),
                proxy,
                proxy_bypass,
                ..CreateInstanceRequest::default()
            })
            .await?;
        let tab_id = inst_info
            .active_tab_id
            .unwrap_or_else(|| "tab-1".to_string());
        if let Some(inst) = state.instances.get_instance(&inst_info.instance_id).await
            && let Some(tab) = inst.get_tab(&tab_id)
        {
            if requested_url.eq_ignore_ascii_case("about:blank") {
                let _ = tab.load_blank("about:blank").await;
            } else if requested_url.starts_with("http://") || requested_url.starts_with("https://")
            {
                let options = NavigateOptions {
                    max_iterations: DEFAULT_MAX_ITERATIONS,
                    timeout: resolve_nav_timeout(None, state.config.default_nav_timeout_ms)?,
                    contents: Contents::NONE,
                    ..Default::default()
                };
                let _ = tab.navigate_with_options(&requested_url, options).await;
            }
            let ti = tab.info(true);
            (
                inst_info.instance_id,
                tab_id,
                ti.title.unwrap_or_default(),
                ti.url.unwrap_or(requested_url),
            )
        } else {
            (inst_info.instance_id, tab_id, String::new(), requested_url)
        }
    };

    let target_id = encode_target_id(&instance_id, &tab_id);
    let ws_url = format!("{ws_scheme}://{host}/devtools/page/{target_id}{token_suffix}");
    Ok(Json(target_descriptor_json(
        &target_id, &title, &url, &ws_url,
    )))
}

/// `GET /json/close/{target_id}`
pub async fn http_json_close(
    State(state): State<AppState>,
    Path(target_id): Path<String>,
) -> Result<&'static str, ApiError> {
    let (instance_id, tab_id) = decode_target_id(&target_id).ok_or_else(|| {
        ApiError::not_found("not_found", format!("target '{target_id}' not found"))
    })?;
    if state.is_cdp_private_instance(instance_id) {
        return Err(ApiError::not_found(
            "not_found",
            format!("target '{target_id}' not found"),
        ));
    }
    state.instances.close_tab(instance_id, tab_id).await?;
    Ok("Target is closing")
}

/// `GET /json/activate/{target_id}`
pub async fn http_json_activate(
    State(state): State<AppState>,
    Path(target_id): Path<String>,
) -> Result<&'static str, ApiError> {
    let (instance_id, tab_id) = decode_target_id(&target_id).ok_or_else(|| {
        ApiError::not_found("not_found", format!("target '{target_id}' not found"))
    })?;
    if state.is_cdp_private_instance(instance_id) {
        return Err(ApiError::not_found(
            "not_found",
            format!("target '{target_id}' not found"),
        ));
    }
    state.instances.activate_tab(instance_id, tab_id).await?;
    Ok("Target activated")
}

/// `GET /devtools/browser` and `GET /devtools/browser/{id}` — browser-level
/// multiplexed flat-session CDP WebSocket for Playwright & Puppeteer.
pub async fn ws_browser_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.max_message_size(MAX_CDP_WS_MESSAGE_SIZE.max(MAX_WS_MESSAGE_SIZE))
        .max_frame_size(MAX_CDP_WS_MESSAGE_SIZE.max(MAX_WS_FRAME_SIZE))
        .on_upgrade(move |socket| run_cdp_websocket(socket, state, CdpConnMode::Browser))
}

/// `GET /devtools/page/{target_id}` — direct page-level CDP WebSocket.
pub async fn ws_page_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(target_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let (instance_id, tab_id) = decode_target_id(&target_id).ok_or_else(|| {
        ApiError::not_found("not_found", format!("target '{target_id}' not found"))
    })?;
    if state.is_cdp_private_instance(instance_id) {
        return Err(ApiError::not_found(
            "not_found",
            format!("target '{target_id}' not found"),
        ));
    }
    state.instances.tab_info(instance_id, tab_id).await?;
    let mode = CdpConnMode::Page {
        instance_id: instance_id.to_string(),
        tab_id: tab_id.to_string(),
    };
    Ok(ws
        .max_message_size(MAX_CDP_WS_MESSAGE_SIZE.max(MAX_WS_MESSAGE_SIZE))
        .max_frame_size(MAX_CDP_WS_MESSAGE_SIZE.max(MAX_WS_FRAME_SIZE))
        .on_upgrade(move |socket| run_cdp_websocket(socket, state, mode)))
}

/// `GET /cdp/instances/{id}` — Browserbase-style per-instance CDP WebSocket
/// attaching directly to an existing Chromia instance (sharing its profile,
/// cookies, proxy, and stealth fingerprint).
pub async fn ws_instance_cdp_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    if state.is_cdp_private_instance(&id) {
        return Err(ApiError::not_found(
            "not_found",
            format!("instance '{id}' not found"),
        ));
    }
    state.instances.instance_info(&id).await?;
    let mode = CdpConnMode::Instance { instance_id: id };
    Ok(ws
        .max_message_size(MAX_CDP_WS_MESSAGE_SIZE.max(MAX_WS_MESSAGE_SIZE))
        .max_frame_size(MAX_CDP_WS_MESSAGE_SIZE.max(MAX_WS_FRAME_SIZE))
        .on_upgrade(move |socket| run_cdp_websocket(socket, state, mode)))
}

fn preserved_token_suffix(state: &AppState, query: Option<&str>) -> String {
    if !state.auth.is_enabled() {
        return String::new();
    }
    match extract_raw_query_token(query) {
        Some(raw) => format!("?token={raw}"),
        None => String::new(),
    }
}

fn target_descriptor_json(target_id: &str, title: &str, url: &str, ws_url: &str) -> Value {
    json!({
        "description": "",
        "devtoolsFrontendUrl": format!("/devtools/inspector.html?ws={}", ws_url.trim_start_matches("ws://").trim_start_matches("wss://")),
        "id": target_id,
        "title": title,
        "type": "page",
        "url": url,
        "webSocketDebuggerUrl": ws_url,
    })
}

fn parse_json_new_url(query: Option<&str>) -> Option<String> {
    let q = query?.trim();
    if q.is_empty() {
        return None;
    }
    // Support `?url=https://...` (optionally alongside `&token=...`).
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "url"
            && !v.is_empty()
        {
            let decoded = url::form_urlencoded::parse(pair.as_bytes())
                .next()
                .map(|(_, val)| val.into_owned())
                .unwrap_or_else(|| v.to_string());
            if is_allowed_json_new_url(&decoded) {
                return Some(decoded);
            }
            return None;
        }
    }
    // Support Chrome's raw `?https://example.com` form while stripping any
    // trailing `&token=...` auth parameter so credentials never leak to targets.
    let without_token: String = q
        .split('&')
        .filter(|part| !part.starts_with("token="))
        .collect::<Vec<_>>()
        .join("&");
    if is_allowed_json_new_url(&without_token) {
        return Some(without_token);
    }
    None
}

fn is_allowed_json_new_url(raw: &str) -> bool {
    raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.eq_ignore_ascii_case("about:blank")
}
