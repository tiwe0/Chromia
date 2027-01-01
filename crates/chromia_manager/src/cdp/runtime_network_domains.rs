//! Session-scoped `Runtime.*`, `Network.*`, `Fetch.*`, and `Emulation.*`
//! CDP command handlers.

use crate::cdp::cookies::{
    CdpCookieParam, DeleteCookiesParams, clear_cookies, delete_cookies, get_cookies, set_cookies,
};
use crate::cdp::dom_input_domains::unexpected_resp;
use crate::cdp::protocol::{CdpErrorObj, CdpResult, parse_cdp_params};
use crate::cdp::state::{CdpConnState, SessionState};
use chromia::cdp::{
    CallArgument, CallFunctionOnParams, CdpTabCmd, CdpTabResponse, EvaluateParams,
    GetPropertiesParams, ViewportOverride,
};
use chromia::host::CaptureQuery;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Dispatches session setup/override methods (`Runtime.addBinding`,
/// `Runtime.removeBinding`, `Emulation.*` device/UA overrides, and
/// `Network.setUserAgentOverride`) strictly FIFO via the session's lifecycle
/// worker so they never race pipelined `Page.navigate` or
/// `Page.createIsolatedWorld` commands.
pub async fn dispatch_ordered_session_setup(
    session: &Arc<SessionState>,
    method: &str,
    params: Value,
) -> Option<CdpResult<Value>> {
    match method {
        "Runtime.addBinding" => Some(handle_runtime_add_binding(session, params).await),
        "Runtime.removeBinding" => Some(handle_runtime_remove_binding(session, params).await),
        "Emulation.setDeviceMetricsOverride" => {
            Some(handle_set_device_metrics(session, params).await)
        }
        "Emulation.clearDeviceMetricsOverride" => Some(handle_clear_device_metrics(session).await),
        "Emulation.setUserAgentOverride" | "Network.setUserAgentOverride" => {
            Some(handle_set_user_agent_override(session, params).await)
        }
        _ => None,
    }
}

/// Dispatches `Runtime.*`, `Network.*`, `Fetch.*`, and `Emulation.*` commands
/// for an attached CDP page session. Returns `None` for other domains.
pub async fn dispatch_runtime_network_emulation(
    conn: &Arc<CdpConnState>,
    session: &Arc<SessionState>,
    method: &str,
    params: Value,
) -> Option<CdpResult<Value>> {
    match method {
        // ---- Runtime.* ----
        "Runtime.runIfWaitingForDebugger"
        | "Runtime.discardConsoleEntries"
        | "Runtime.setCustomObjectFormatterEnabled"
        | "Runtime.setMaxCallStackSizeToCapture" => Some(Ok(json!({}))),
        "Runtime.evaluate" => Some(handle_runtime_evaluate(session, params).await),
        "Runtime.callFunctionOn" => Some(handle_runtime_call_function_on(session, params).await),
        "Runtime.getProperties" => Some(handle_runtime_get_properties(session, params).await),
        "Runtime.releaseObject" => Some(handle_runtime_release_object(session, params).await),
        "Runtime.releaseObjectGroup" => {
            Some(handle_runtime_release_object_group(session, params).await)
        }
        "Runtime.addBinding" => Some(handle_runtime_add_binding(session, params).await),
        "Runtime.removeBinding" => Some(handle_runtime_remove_binding(session, params).await),

        // ---- Network.* ----
        "Network.getCookies" => Some(handle_network_get_cookies(conn, session, params).await),
        "Network.setCookies" => Some(handle_network_set_cookies(conn, session, params).await),
        "Network.setCookie" => Some(handle_network_set_cookie(conn, session, params).await),
        "Network.deleteCookies" => Some(handle_network_delete_cookies(conn, session, params).await),
        "Network.clearBrowserCookies" => Some(handle_network_clear_cookies(conn, session).await),
        "Network.clearBrowserCache" => {
            let _ = conn
                .app
                .instances
                .clear_subresource_cache(&session.instance_id)
                .await;
            Some(Ok(json!({})))
        }
        "Network.setExtraHTTPHeaders" => Some(handle_network_extra_headers(session, params)),
        "Network.setUserAgentOverride" => {
            Some(handle_set_user_agent_override(session, params).await)
        }
        "Network.setCacheDisabled" => Some(handle_network_cache_disabled(session, params)),
        "Network.getResponseBody" => {
            Some(handle_network_get_response_body(conn, session, params).await)
        }
        "Network.emulateNetworkConditions"
        | "Network.setBypassServiceWorker"
        | "Network.setBlockedURLs"
        | "Network.setRequestInterception"
        | "Network.setAttachDebugStack" => Some(Ok(json!({}))),

        // ---- Fetch.* ----
        "Fetch.enable"
        | "Fetch.disable"
        | "Fetch.continueRequest"
        | "Fetch.fulfillRequest"
        | "Fetch.failRequest"
        | "Fetch.continueResponse"
        | "Fetch.continueWithAuth" => Some(Ok(json!({}))),

        // ---- Emulation.* ----
        "Emulation.setDeviceMetricsOverride" => {
            Some(handle_set_device_metrics(session, params).await)
        }
        "Emulation.clearDeviceMetricsOverride" => Some(handle_clear_device_metrics(session).await),
        "Emulation.setUserAgentOverride" => {
            Some(handle_set_user_agent_override(session, params).await)
        }
        "Emulation.setEmulatedMedia"
        | "Emulation.setFocusEmulationEnabled"
        | "Emulation.setTouchEmulationEnabled"
        | "Emulation.setTimezoneOverride"
        | "Emulation.setLocaleOverride"
        | "Emulation.setGeolocationOverride"
        | "Emulation.setDefaultBackgroundColorOverride"
        | "Emulation.setScriptExecutionDisabled"
        | "Emulation.setCPUThrottlingRate"
        | "Emulation.setEmitTouchEventsForMouse"
        | "Emulation.setHardwareConcurrencyOverride"
        | "Emulation.setAutoDarkModeOverride"
        | "Emulation.setEmulatedVisionDeficiency"
        | "Emulation.setScrollbarsHidden"
        | "Emulation.setDocumentCookieDisabled"
        | "Emulation.setPageScaleFactor"
        | "Emulation.resetPageScaleFactor" => Some(Ok(json!({}))),

        _ => None,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireEvaluateParams {
    expression: String,
    #[serde(default)]
    context_id: Option<i64>,
    #[serde(default)]
    object_group: Option<String>,
    #[serde(default)]
    return_by_value: bool,
    #[serde(default)]
    await_promise: bool,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    timeout: Option<f64>,
}

async fn handle_runtime_evaluate(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: WireEvaluateParams = parse_cdp_params(params)?;
    let timeout_ms = p
        .timeout
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| ms.min(600_000.0) as u64);
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::RuntimeEvaluate(EvaluateParams {
            expression: p.expression,
            context_id: p.context_id,
            object_group: p.object_group,
            return_by_value: p.return_by_value,
            await_promise: p.await_promise,
            silent: p.silent,
            timeout_ms,
        }))
        .await?;
    match resp {
        CdpTabResponse::Evaluate(ev) => {
            serde_json::to_value(ev).map_err(|e| CdpErrorObj::server(e.to_string()))
        }
        other => Err(unexpected_resp("Runtime.evaluate", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireCallFunctionOnParams {
    function_declaration: String,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    execution_context_id: Option<i64>,
    #[serde(default)]
    arguments: Vec<CallArgument>,
    #[serde(default)]
    return_by_value: bool,
    #[serde(default)]
    await_promise: bool,
    #[serde(default)]
    silent: bool,
    #[serde(default)]
    object_group: Option<String>,
    #[serde(default)]
    timeout: Option<f64>,
}

async fn handle_runtime_call_function_on(
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: WireCallFunctionOnParams = parse_cdp_params(params)?;
    let timeout_ms = p
        .timeout
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| ms.min(600_000.0) as u64);
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::RuntimeCallFunctionOn(CallFunctionOnParams {
            function_declaration: p.function_declaration,
            object_id: p.object_id,
            execution_context_id: p.execution_context_id,
            arguments: p.arguments,
            return_by_value: p.return_by_value,
            await_promise: p.await_promise,
            silent: p.silent,
            object_group: p.object_group,
            timeout_ms,
        }))
        .await?;
    match resp {
        CdpTabResponse::Evaluate(ev) => {
            serde_json::to_value(ev).map_err(|e| CdpErrorObj::server(e.to_string()))
        }
        other => Err(unexpected_resp("Runtime.callFunctionOn", &other)),
    }
}

async fn handle_runtime_get_properties(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: GetPropertiesParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::RuntimeGetProperties(p))
        .await?;
    match resp {
        CdpTabResponse::Properties(props) => {
            serde_json::to_value(props).map_err(|e| CdpErrorObj::server(e.to_string()))
        }
        other => Err(unexpected_resp("Runtime.getProperties", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseObjectParams {
    object_id: String,
}

async fn handle_runtime_release_object(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: ReleaseObjectParams = parse_cdp_params(params)?;
    let _ = session
        .tab
        .cdp_call(CdpTabCmd::RuntimeReleaseObject {
            object_id: p.object_id,
        })
        .await;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReleaseObjectGroupParams {
    object_group: String,
}

async fn handle_runtime_release_object_group(
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: ReleaseObjectGroupParams = parse_cdp_params(params)?;
    let _ = session
        .tab
        .cdp_call(CdpTabCmd::RuntimeReleaseObjectGroup {
            object_group: p.object_group,
        })
        .await;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddBindingParams {
    name: String,
    #[serde(default)]
    execution_context_id: Option<i64>,
    #[serde(default)]
    execution_context_name: Option<String>,
}

async fn handle_runtime_add_binding(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: AddBindingParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::RuntimeAddBinding {
            name: p.name,
            execution_context_id: p.execution_context_id,
            execution_context_name: p.execution_context_name,
        })
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
struct RemoveBindingParams {
    name: String,
}

async fn handle_runtime_remove_binding(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: RemoveBindingParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::RuntimeRemoveBinding { name: p.name })
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
struct NetworkGetCookiesParams {
    #[serde(default)]
    urls: Option<Vec<String>>,
}

async fn handle_network_get_cookies(
    conn: &CdpConnState,
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: NetworkGetCookiesParams = parse_cdp_params(params)?;
    let inst = conn
        .app
        .instances
        .get_instance(&session.instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server("instance not found"))?;
    let fallback_urls: Vec<String>;
    let filter_slice: Option<&[String]> = match p.urls.as_deref() {
        Some(urls) if !urls.is_empty() => Some(urls),
        _ => {
            let cur = session.current_url();
            if cur.starts_with("http://") || cur.starts_with("https://") {
                fallback_urls = vec![cur];
                Some(&fallback_urls)
            } else {
                None
            }
        }
    };
    let cookies = get_cookies(&inst, filter_slice).await?;
    Ok(json!({ "cookies": cookies }))
}

#[derive(Debug, Default, Deserialize)]
struct NetworkSetCookiesParams {
    #[serde(default)]
    cookies: Vec<CdpCookieParam>,
}

async fn handle_network_set_cookies(
    conn: &CdpConnState,
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: NetworkSetCookiesParams = parse_cdp_params(params)?;
    let inst = conn
        .app
        .instances
        .get_instance(&session.instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server("instance not found"))?;
    set_cookies(&inst, &p.cookies).await?;
    Ok(json!({}))
}

async fn handle_network_set_cookie(
    conn: &CdpConnState,
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: CdpCookieParam = parse_cdp_params(params)?;
    let inst = conn
        .app
        .instances
        .get_instance(&session.instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server("instance not found"))?;
    set_cookies(&inst, &[p]).await?;
    Ok(json!({ "success": true }))
}

async fn handle_network_delete_cookies(
    conn: &CdpConnState,
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: DeleteCookiesParams = parse_cdp_params(params)?;
    let inst = conn
        .app
        .instances
        .get_instance(&session.instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server("instance not found"))?;
    delete_cookies(&inst, &p).await?;
    Ok(json!({}))
}

async fn handle_network_clear_cookies(
    conn: &CdpConnState,
    session: &SessionState,
) -> CdpResult<Value> {
    let inst = conn
        .app
        .instances
        .get_instance(&session.instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server("instance not found"))?;
    clear_cookies(&inst).await?;
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
struct ExtraHeadersParams {
    #[serde(default)]
    headers: HashMap<String, String>,
}

fn handle_network_extra_headers(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: ExtraHeadersParams = parse_cdp_params(params)?;
    session
        .flags
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .extra_headers = p.headers;
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CacheDisabledParams {
    #[serde(default)]
    cache_disabled: bool,
}

fn handle_network_cache_disabled(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: CacheDisabledParams = parse_cdp_params(params)?;
    session
        .flags
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .cache_disabled = p.cache_disabled;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetResponseBodyParams {
    request_id: String,
}

async fn handle_network_get_response_body(
    conn: &CdpConnState,
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: GetResponseBodyParams = parse_cdp_params(params)?;
    if let Some((body, base64_encoded)) = session
        .flags
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .find_body(&p.request_id)
    {
        return Ok(json!({
            "body": body,
            "base64Encoded": base64_encoded,
        }));
    }

    let query = CaptureQuery {
        tab_id: Some(session.tab_id.clone()),
        ..CaptureQuery::default()
    };
    if let Ok(exchanges) = conn
        .app
        .instances
        .get_captured_responses(&session.instance_id, &query)
        .await
        && let Some(ex) = exchanges
            .iter()
            .rev()
            .find(|e| e.seq.to_string() == p.request_id || e.url == p.request_id)
    {
        if let Some(ref b64) = ex.body_base64 {
            return Ok(json!({ "body": b64, "base64Encoded": true }));
        }
        return Ok(json!({
            "body": ex.body_text.clone().unwrap_or_default(),
            "base64Encoded": false,
        }));
    }

    Err(CdpErrorObj::server(format!(
        "No resource with given identifier found: {}",
        p.request_id
    )))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceMetricsParams {
    width: u32,
    height: u32,
    #[serde(default = "default_dsf")]
    device_scale_factor: f64,
    #[serde(default)]
    mobile: bool,
}

fn default_dsf() -> f64 {
    1.0
}

async fn handle_set_device_metrics(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DeviceMetricsParams = parse_cdp_params(params)?;
    let width = p.width.max(1);
    let height = p.height.max(1);
    {
        let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
        g.viewport_width = width;
        g.viewport_height = height;
    }
    session
        .tab
        .cdp_call(CdpTabCmd::SetDeviceMetricsOverride(ViewportOverride {
            width,
            height,
            device_scale_factor: if p.device_scale_factor.is_finite() && p.device_scale_factor > 0.0
            {
                p.device_scale_factor
            } else {
                1.0
            },
            mobile: p.mobile,
        }))
        .await?;
    Ok(json!({}))
}

async fn handle_clear_device_metrics(session: &SessionState) -> CdpResult<Value> {
    {
        let mut g = session.flags.write().unwrap_or_else(|e| e.into_inner());
        g.viewport_width = 1280;
        g.viewport_height = 720;
    }
    session
        .tab
        .cdp_call(CdpTabCmd::ClearDeviceMetricsOverride)
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserAgentOverrideParams {
    user_agent: String,
    #[serde(default)]
    accept_language: Option<String>,
    #[serde(default)]
    platform: Option<String>,
}

async fn handle_set_user_agent_override(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: UserAgentOverrideParams = parse_cdp_params(params)?;
    session
        .flags
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .user_agent_override = Some(p.user_agent.clone());
    session
        .tab
        .cdp_call(CdpTabCmd::SetUserAgentOverride {
            user_agent: p.user_agent,
            accept_language: p.accept_language,
            platform: p.platform,
        })
        .await?;
    Ok(json!({}))
}
