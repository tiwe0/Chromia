//! Browser-level CDP domains: `Browser.*`, `Storage.*`, and `Target.*`
//! browser-context lifecycle (`getBrowserContexts`, `createBrowserContext`,
//! `disposeBrowserContext`).

use crate::cdp::cookies::{CdpCookieParam, clear_cookies, get_cookies, set_cookies};
use crate::cdp::protocol::{
    CDP_PRODUCT, CDP_PROTOCOL_VERSION, CDP_V8_VERSION, CdpErrorObj, CdpEventMsg, CdpResult,
    parse_cdp_params,
};
use crate::cdp::state::{CdpConnState, SessionState};
use crate::cdp::target_domains::dispatch_target_domain;
use chromia::cdp::{CdpTabCmd, ViewportOverride};
use chromia::host::{CreateInstanceRequest, InstanceHandle};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Dispatches `Browser.*`, `Target.*`, and `Storage.*` commands (which may be
/// sent either on the root browser channel or inside a page session).
pub async fn dispatch_browser_domain(
    conn: &Arc<CdpConnState>,
    session: Option<&Arc<SessionState>>,
    method: &str,
    params: Value,
) -> Option<CdpResult<Value>> {
    if let Some(res) = dispatch_target_domain(conn, session, method, params.clone()).await {
        return Some(res);
    }

    match method {
        // ---- Browser.* ----
        "Browser.getVersion" => Some(handle_browser_get_version(conn).await),
        "Browser.getWindowForTarget" => Some(handle_browser_get_window(session)),
        "Browser.setWindowBounds" => Some(handle_browser_set_window_bounds(session, params).await),
        "Browser.setDownloadBehavior"
        | "Browser.grantPermissions"
        | "Browser.resetPermissions"
        | "Browser.cancelDownload" => Some(Ok(json!({}))),
        "Browser.close" => Some(Ok(json!({}))),

        // ---- Target.* (BrowserContext lifecycle) ----
        "Target.getBrowserContexts" => Some(Ok(json!({
            "browserContextIds": conn.non_default_context_ids()
        }))),
        "Target.createBrowserContext" => Some(handle_create_browser_context(conn, params).await),
        "Target.disposeBrowserContext" => Some(handle_dispose_browser_context(conn, params).await),

        // ---- Storage.* ----
        "Storage.getCookies" => Some(handle_storage_get_cookies(conn, params).await),
        "Storage.setCookies" => Some(handle_storage_set_cookies(conn, params).await),
        "Storage.clearCookies" => Some(handle_storage_clear_cookies(conn, params).await),
        "Storage.clearDataForOrigin"
        | "Storage.overrideQuotaForOrigin"
        | "Storage.setCookiesBatch" => Some(Ok(json!({}))),

        _ => None,
    }
}

pub(crate) fn default_cdp_user_agent() -> String {
    chromia::stealth::presets::chrome_160_macos().user_agent
}

pub(crate) async fn spawn_cdp_instance(
    conn: &CdpConnState,
    proxy_override: Option<String>,
    bypass_override: Vec<String>,
) -> CdpResult<(String, Option<String>)> {
    let (proxy, proxy_bypass) = if let Some(p) = proxy_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        (Some(p.to_string()), bypass_override)
    } else if let Some(default_proxy) = conn.app.default_proxy() {
        (
            Some(default_proxy.to_url_string()),
            conn.app.config.default_proxy_bypass.clone(),
        )
    } else {
        (None, Vec::new())
    };

    let req = CreateInstanceRequest {
        profile: Some(chromia::stealth::presets::chrome_160_macos()),
        proxy,
        proxy_bypass,
        ..CreateInstanceRequest::default()
    };
    let info = conn.app.instances.create_instance(req).await?;
    Ok((info.instance_id, info.active_tab_id))
}

pub(crate) async fn ensure_default_instance(conn: &Arc<CdpConnState>) -> CdpResult<String> {
    if let Some(id) = conn.default_instance_id()
        && conn.app.instances.get_instance(&id).await.is_some()
    {
        return Ok(id);
    }
    let _guard = conn.default_context_lock.lock().await;
    if let Some(id) = conn.default_instance_id()
        && conn.app.instances.get_instance(&id).await.is_some()
    {
        return Ok(id);
    }
    let (instance_id, initial_tab) = spawn_cdp_instance(conn, None, Vec::new()).await?;
    conn.set_default_instance(instance_id.clone(), initial_tab, true);
    Ok(instance_id)
}

async fn handle_browser_get_version(conn: &Arc<CdpConnState>) -> CdpResult<Value> {
    let user_agent = match conn.default_instance_id() {
        Some(id) => conn
            .app
            .instances
            .instance_info(&id)
            .await
            .map(|i| i.user_agent)
            .unwrap_or_else(|_| default_cdp_user_agent()),
        None => default_cdp_user_agent(),
    };
    Ok(json!({
        "protocolVersion": CDP_PROTOCOL_VERSION,
        "product": CDP_PRODUCT,
        "revision": "@chromia",
        "userAgent": user_agent,
        "jsVersion": CDP_V8_VERSION,
    }))
}

fn handle_browser_get_window(session: Option<&Arc<SessionState>>) -> CdpResult<Value> {
    let (width, height) = match session {
        Some(sess) => {
            let g = sess.flags.read().unwrap_or_else(|e| e.into_inner());
            (g.viewport_width, g.viewport_height)
        }
        None => (1280, 720),
    };
    Ok(json!({
        "windowId": 1,
        "bounds": {
            "left": 0,
            "top": 0,
            "width": width,
            "height": height,
            "windowState": "normal",
        }
    }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetWindowBoundsParams {
    #[serde(default)]
    bounds: Option<BoundsSpec>,
}

#[derive(Debug, Default, Deserialize)]
struct BoundsSpec {
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

async fn handle_browser_set_window_bounds(
    session: Option<&Arc<SessionState>>,
    params: Value,
) -> CdpResult<Value> {
    let p: SetWindowBoundsParams = parse_cdp_params(params)?;
    if let (Some(sess), Some(bounds)) = (session, p.bounds) {
        let updated = {
            let mut g = sess.flags.write().unwrap_or_else(|e| e.into_inner());
            let mut changed = false;
            if let Some(w) = bounds.width.filter(|&w| w > 0) {
                g.viewport_width = w;
                changed = true;
            }
            if let Some(h) = bounds.height.filter(|&h| h > 0) {
                g.viewport_height = h;
                changed = true;
            }
            changed.then_some((g.viewport_width, g.viewport_height))
        };
        if let Some((width, height)) = updated {
            let _ = sess
                .tab
                .cdp_call(CdpTabCmd::SetDeviceMetricsOverride(ViewportOverride {
                    width,
                    height,
                    device_scale_factor: 1.0,
                    mobile: false,
                }))
                .await;
        }
    }
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateBrowserContextParams {
    /// Accepted for Chrome CDP compatibility; Chromia always disposes ephemeral
    /// WS-owned browser contexts on disconnect so zero instances/threads leak.
    #[serde(default)]
    dispose_on_detach: Option<bool>,
    #[serde(default)]
    proxy_server: Option<String>,
    #[serde(default)]
    proxy_bypass_list: Option<String>,
}

async fn handle_create_browser_context(
    conn: &Arc<CdpConnState>,
    params: Value,
) -> CdpResult<Value> {
    let p: CreateBrowserContextParams = parse_cdp_params(params)?;
    let bypass: Vec<String> = p
        .proxy_bypass_list
        .as_deref()
        .map(|s| {
            s.split([',', ';'])
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let (instance_id, initial_tab) = spawn_cdp_instance(conn, p.proxy_server, bypass).await?;
    tracing::debug!(
        browser_context_id = %instance_id,
        requested_dispose_on_detach = ?p.dispose_on_detach,
        "created isolated CDP browser context"
    );
    conn.register_context(instance_id.clone(), initial_tab);
    Ok(json!({ "browserContextId": instance_id }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisposeBrowserContextParams {
    browser_context_id: String,
}

async fn handle_dispose_browser_context(
    conn: &Arc<CdpConnState>,
    params: Value,
) -> CdpResult<Value> {
    let p: DisposeBrowserContextParams = parse_cdp_params(params)?;
    let ctx_id = p.browser_context_id.trim();
    if ctx_id.is_empty() {
        return Err(CdpErrorObj::invalid_params(
            "browserContextId must not be empty",
        ));
    }

    let session_keys = conn.session_keys_for_instance(ctx_id);
    for key in session_keys {
        if let Some(sess) = conn.detach_session(&key).await {
            if let Some(wire_sid) = sess.wire_session_id.clone() {
                conn.send_event(CdpEventMsg::root(
                    "Target.detachedFromTarget",
                    json!({
                        "sessionId": wire_sid,
                        "targetId": sess.target_id,
                    }),
                ));
            }
            if conn.discover_targets() {
                conn.send_event(CdpEventMsg::root(
                    "Target.targetDestroyed",
                    json!({ "targetId": sess.target_id }),
                ));
            }
        }
    }

    if conn.take_context(ctx_id).is_none() {
        return Err(CdpErrorObj::server(format!(
            "Failed to find context with id {ctx_id}"
        )));
    }
    let _ = conn.app.instances.destroy_instance(ctx_id, false).await;
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageContextParams {
    #[serde(default)]
    browser_context_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageSetCookiesParams {
    #[serde(default)]
    cookies: Vec<CdpCookieParam>,
    #[serde(default)]
    browser_context_id: Option<String>,
}

async fn resolve_storage_instance(
    conn: &Arc<CdpConnState>,
    browser_context_id: Option<&str>,
    create_default_if_missing: bool,
) -> CdpResult<Option<Arc<InstanceHandle>>> {
    let explicit = browser_context_id.map(str::trim).filter(|s| !s.is_empty());
    let inst_id = match explicit {
        Some(id) => id.to_string(),
        None => match conn.default_instance_id() {
            Some(id) => id,
            None if create_default_if_missing => ensure_default_instance(conn).await?,
            None => return Ok(None),
        },
    };
    if !conn.is_instance_accessible(&inst_id) {
        return Err(CdpErrorObj::server(format!(
            "Failed to find context '{inst_id}'"
        )));
    }
    let inst = conn
        .app
        .instances
        .get_instance(&inst_id)
        .await
        .ok_or_else(|| CdpErrorObj::server(format!("Failed to find context '{inst_id}'")))?;
    Ok(Some(inst))
}

async fn handle_storage_get_cookies(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: StorageContextParams = parse_cdp_params(params)?;
    let Some(inst) = resolve_storage_instance(conn, p.browser_context_id.as_deref(), false).await?
    else {
        return Ok(json!({ "cookies": [] }));
    };
    let cookies = get_cookies(&inst, None).await?;
    Ok(json!({ "cookies": cookies }))
}

async fn handle_storage_set_cookies(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: StorageSetCookiesParams = parse_cdp_params(params)?;
    let Some(inst) = resolve_storage_instance(conn, p.browser_context_id.as_deref(), true).await?
    else {
        return Ok(json!({}));
    };
    set_cookies(&inst, &p.cookies).await?;
    Ok(json!({}))
}

async fn handle_storage_clear_cookies(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: StorageContextParams = parse_cdp_params(params)?;
    let Some(inst) = resolve_storage_instance(conn, p.browser_context_id.as_deref(), false).await?
    else {
        return Ok(json!({}));
    };
    clear_cookies(&inst).await?;
    Ok(json!({}))
}
