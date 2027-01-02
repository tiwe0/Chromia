//! `Target.*` target lifecycle, flat-session attachment, auto-attach, and
//! discovery handlers.

use crate::cdp::browser_domains::ensure_default_instance;
use crate::cdp::protocol::{
    CdpErrorObj, CdpEventMsg, CdpResult, decode_target_id, encode_target_id, parse_cdp_params,
};
use crate::cdp::state::{CdpConnMode, CdpConnState, SessionState};
use chromia::cdp::{CdpTabCmd, ViewportOverride};
use chromia::host::{Contents, CreateTabRequest, NavigateOptions, TabHandle};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Dispatches `Target.*` page-target & session-attachment commands.
pub async fn dispatch_target_domain(
    conn: &Arc<CdpConnState>,
    session: Option<&Arc<SessionState>>,
    method: &str,
    params: Value,
) -> Option<CdpResult<Value>> {
    match method {
        "Target.createTarget" => Some(handle_create_target(conn, params).await),
        "Target.closeTarget" => Some(handle_close_target(conn, params).await),
        "Target.attachToTarget" => Some(handle_attach_to_target(conn, params).await),
        "Target.detachFromTarget" => Some(handle_detach_from_target(conn, session, params).await),
        "Target.setAutoAttach" => Some(handle_set_auto_attach(conn, session, params).await),
        "Target.setDiscoverTargets" => Some(handle_set_discover_targets(conn, params).await),
        "Target.getTargets" => Some(handle_get_targets(conn).await),
        "Target.getTargetInfo" => Some(handle_get_target_info(conn, session, params).await),
        "Target.activateTarget" => Some(handle_activate_target(conn, params).await),
        "Target.setRemoteLocations" | "Target.exposeDevToolsProtocol" => Some(Ok(json!({}))),
        _ => None,
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateTargetParams {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    browser_context_id: Option<String>,
    #[serde(default)]
    background: Option<bool>,
}

async fn handle_create_target(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: CreateTargetParams = parse_cdp_params(params)?;
    let requested_ctx = p
        .browser_context_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let instance_id = match requested_ctx {
        Some(ctx_id) => {
            if !conn.is_instance_accessible(ctx_id)
                || conn.app.instances.get_instance(ctx_id).await.is_none()
            {
                return Err(CdpErrorObj::server(format!(
                    "Failed to find browser context with id {ctx_id}"
                )));
            }
            ctx_id.to_string()
        }
        None => ensure_default_instance(conn).await?,
    };

    let instance = conn
        .app
        .instances
        .get_instance(&instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server(format!("instance '{instance_id}' not found")))?;

    let raw_url = p.url.as_deref().map(str::trim).unwrap_or("about:blank");
    let effective_url = if raw_url.is_empty() {
        "about:blank"
    } else {
        raw_url
    };

    let (tab_id, tab_handle) = if let Some(claimed_id) = conn.claim_initial_tab(&instance_id)
        && let Some(tab) = instance.get_tab(&claimed_id)
    {
        if effective_url.eq_ignore_ascii_case("about:blank") {
            let _ = tab.load_blank("about:blank").await;
        } else if effective_url.starts_with("http://") || effective_url.starts_with("https://") {
            let options = NavigateOptions {
                max_iterations: crate::routes::DEFAULT_MAX_ITERATIONS,
                timeout: crate::routes::instances::resolve_nav_timeout(
                    None,
                    conn.app.config.default_nav_timeout_ms,
                )
                .map_err(CdpErrorObj::from)?,
                contents: Contents::NONE,
                ..Default::default()
            };
            let _ = tab.navigate_with_options(effective_url, options).await;
        }
        (claimed_id, tab)
    } else {
        let nav_url = if effective_url.eq_ignore_ascii_case("about:blank")
            || effective_url.starts_with("http://")
            || effective_url.starts_with("https://")
        {
            Some(effective_url.to_string())
        } else {
            Some("about:blank".to_string())
        };
        let timeout = crate::routes::instances::resolve_nav_timeout(
            None,
            conn.app.config.default_nav_timeout_ms,
        )
        .map_err(CdpErrorObj::from)?;
        let tab_info = instance
            .create_tab(CreateTabRequest {
                url: nav_url,
                name: None,
                activate: !p.background.unwrap_or(false),
                max_iterations: Some(crate::routes::DEFAULT_MAX_ITERATIONS),
                timeout,
                wait: None,
            })
            .await?;
        let tab = instance
            .get_tab(&tab_info.tab_id)
            .ok_or_else(|| CdpErrorObj::server("newly created tab disappeared"))?;
        (tab_info.tab_id, tab)
    };

    let initial_viewport = match (p.width.filter(|&v| v > 0), p.height.filter(|&v| v > 0)) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    };
    if let Some((width, height)) = initial_viewport {
        let _ = tab_handle
            .cdp_call(CdpTabCmd::SetDeviceMetricsOverride(ViewportOverride {
                width,
                height,
                device_scale_factor: 1.0,
                mobile: false,
            }))
            .await;
    }

    let target_id = encode_target_id(&instance_id, &tab_id);
    let browser_context_id = instance_id.clone();
    let (auto_attach, wait_for_debugger) = conn.auto_attach_settings();

    let attached_sess = if auto_attach {
        let (sess, newly_attached) = conn.attach_session_if_absent(
            instance_id.clone(),
            tab_id.clone(),
            browser_context_id.clone(),
            Arc::clone(&tab_handle),
        );
        if let Some((w, h)) = initial_viewport {
            let mut g = sess.flags.write().unwrap_or_else(|e| e.into_inner());
            g.viewport_width = w;
            g.viewport_height = h;
        }
        newly_attached.then_some(sess)
    } else {
        None
    };

    let target_info = match &attached_sess {
        Some(sess) => sess.target_info_json(true),
        None => {
            let ti = tab_handle.info(false);
            json!({
                "targetId": target_id,
                "type": "page",
                "title": ti.title.unwrap_or_default(),
                "url": ti.url.unwrap_or_else(|| "about:blank".to_string()),
                "attached": conn.has_session_for_target(&target_id),
                "canAccessOpener": false,
                "browserContextId": browser_context_id,
            })
        }
    };

    if conn.discover_targets() {
        conn.send_event(CdpEventMsg::root(
            "Target.targetCreated",
            json!({ "targetInfo": target_info }),
        ));
    }

    if let Some(sess) = attached_sess
        && let Some(wire_sid) = sess.wire_session_id.clone()
    {
        conn.send_event(CdpEventMsg::root(
            "Target.attachedToTarget",
            json!({
                "sessionId": wire_sid,
                "targetInfo": target_info,
                "waitingForDebugger": wait_for_debugger,
            }),
        ));
    }

    Ok(json!({ "targetId": target_id }))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TargetIdParams {
    target_id: String,
}

async fn handle_close_target(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: TargetIdParams = parse_cdp_params(params)?;
    close_target_inner(conn, &p.target_id).await?;
    Ok(json!({ "success": true }))
}

/// Shared close implementation used by both `Target.closeTarget` and `Page.close`.
pub async fn close_target_inner(conn: &Arc<CdpConnState>, target_id: &str) -> CdpResult<()> {
    let (instance_id, tab_id) = decode_target_id(target_id)
        .ok_or_else(|| CdpErrorObj::server(format!("No target with given id '{target_id}'")))?;
    if !conn.is_instance_accessible(instance_id) {
        return Err(CdpErrorObj::server(format!(
            "No target with given id '{target_id}'"
        )));
    }

    let keys = conn.session_keys_for_target(target_id);
    for key in keys {
        if let Some(sess) = conn.detach_session(&key).await
            && let Some(wire_sid) = sess.wire_session_id.clone()
        {
            conn.send_event(CdpEventMsg::root(
                "Target.detachedFromTarget",
                json!({
                    "sessionId": wire_sid,
                    "targetId": target_id,
                }),
            ));
        }
    }

    if let Some(inst) = conn.app.instances.get_instance(instance_id).await {
        let _ = inst.close_tab(tab_id).await;
    }

    if conn.discover_targets() {
        conn.send_event(CdpEventMsg::root(
            "Target.targetDestroyed",
            json!({ "targetId": target_id }),
        ));
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttachToTargetParams {
    target_id: String,
    #[serde(default)]
    flatten: Option<bool>,
}

async fn handle_attach_to_target(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: AttachToTargetParams = parse_cdp_params(params)?;
    let _flatten = p.flatten.unwrap_or(true);
    let (instance_id, tab_id) = decode_target_id(&p.target_id)
        .ok_or_else(|| CdpErrorObj::server(format!("No target with given id '{}'", p.target_id)))?;
    if !conn.is_instance_accessible(instance_id) {
        return Err(CdpErrorObj::server(format!(
            "No target with given id '{}'",
            p.target_id
        )));
    }

    let inst = conn
        .app
        .instances
        .get_instance(instance_id)
        .await
        .ok_or_else(|| CdpErrorObj::server(format!("No target with given id '{}'", p.target_id)))?;
    let tab = inst
        .get_tab(tab_id)
        .ok_or_else(|| CdpErrorObj::server(format!("No target with given id '{}'", p.target_id)))?;

    let sess = conn.attach_session(
        instance_id.to_string(),
        tab_id.to_string(),
        instance_id.to_string(),
        tab,
        false,
    );
    let wire_sid = sess
        .wire_session_id
        .clone()
        .unwrap_or_else(|| sess.session_key.clone());
    conn.send_event(CdpEventMsg::root(
        "Target.attachedToTarget",
        json!({
            "sessionId": wire_sid,
            "targetInfo": sess.target_info_json(true),
            "waitingForDebugger": false,
        }),
    ));
    Ok(json!({ "sessionId": wire_sid }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DetachFromTargetParams {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    target_id: Option<String>,
}

async fn handle_detach_from_target(
    conn: &Arc<CdpConnState>,
    session: Option<&Arc<SessionState>>,
    params: Value,
) -> CdpResult<Value> {
    let p: DetachFromTargetParams = parse_cdp_params(params)?;
    let key_to_detach = p
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| session.map(|s| s.session_key.clone()))
        .or_else(|| {
            p.target_id
                .as_deref()
                .and_then(|tid| conn.session_keys_for_target(tid).into_iter().next())
        });

    if let Some(key) = key_to_detach
        && let Some(sess) = conn.detach_session(&key).await
        && let Some(wire_sid) = sess.wire_session_id.clone()
    {
        conn.send_event(CdpEventMsg::root(
            "Target.detachedFromTarget",
            json!({
                "sessionId": wire_sid,
                "targetId": sess.target_id,
            }),
        ));
    }
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetAutoAttachParams {
    #[serde(default)]
    auto_attach: bool,
    #[serde(default)]
    wait_for_debugger_on_start: bool,
    #[serde(default)]
    flatten: Option<bool>,
}

async fn handle_set_auto_attach(
    conn: &Arc<CdpConnState>,
    session: Option<&Arc<SessionState>>,
    params: Value,
) -> CdpResult<Value> {
    let p: SetAutoAttachParams = parse_cdp_params(params)?;
    let _flatten = p.flatten.unwrap_or(true);

    if let Some(sess) = session {
        sess.flags
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .auto_attach = p.auto_attach;
        return Ok(json!({}));
    }

    conn.set_auto_attach_settings(p.auto_attach, p.wait_for_debugger_on_start);
    if p.auto_attach {
        let targets = list_visible_tabs(conn).await;
        for (inst_id, tab_id, tab) in targets {
            let (sess, newly_attached) =
                conn.attach_session_if_absent(inst_id.clone(), tab_id, inst_id, tab);
            if newly_attached && let Some(wire_sid) = sess.wire_session_id.clone() {
                conn.send_event(CdpEventMsg::root(
                    "Target.attachedToTarget",
                    json!({
                        "sessionId": wire_sid,
                        "targetInfo": sess.target_info_json(true),
                        "waitingForDebugger": p.wait_for_debugger_on_start,
                    }),
                ));
            }
        }
    }
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
struct SetDiscoverTargetsParams {
    #[serde(default)]
    discover: bool,
}

async fn handle_set_discover_targets(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: SetDiscoverTargetsParams = parse_cdp_params(params)?;
    conn.set_discover_targets(p.discover);
    if p.discover {
        let targets = list_visible_target_infos(conn).await;
        for info in targets {
            conn.send_event(CdpEventMsg::root(
                "Target.targetCreated",
                json!({ "targetInfo": info }),
            ));
        }
    }
    Ok(json!({}))
}

async fn handle_get_targets(conn: &Arc<CdpConnState>) -> CdpResult<Value> {
    let infos = list_visible_target_infos(conn).await;
    Ok(json!({ "targetInfos": infos }))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetTargetInfoParams {
    #[serde(default)]
    target_id: Option<String>,
}

async fn handle_get_target_info(
    conn: &Arc<CdpConnState>,
    session: Option<&Arc<SessionState>>,
    params: Value,
) -> CdpResult<Value> {
    let p: GetTargetInfoParams = parse_cdp_params(params)?;
    let requested = p
        .target_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(tid) = requested {
        if tid == conn.app.cdp_browser_id() {
            return Ok(json!({ "targetInfo": browser_target_info(conn) }));
        }
        if let Some((inst_id, tab_id)) = decode_target_id(tid)
            && conn.is_instance_accessible(inst_id)
            && let Some(inst) = conn.app.instances.get_instance(inst_id).await
            && let Some(tab) = inst.get_tab(tab_id)
        {
            let ti = tab.info(false);
            return Ok(json!({
                "targetInfo": {
                    "targetId": tid,
                    "type": "page",
                    "title": ti.title.unwrap_or_default(),
                    "url": ti.url.unwrap_or_else(|| "about:blank".to_string()),
                    "attached": conn.has_session_for_target(tid),
                    "canAccessOpener": false,
                    "browserContextId": inst_id,
                }
            }));
        }
        return Err(CdpErrorObj::server(format!(
            "No target with given id '{tid}'"
        )));
    }

    if let Some(sess) = session {
        return Ok(json!({ "targetInfo": sess.target_info_json(true) }));
    }

    Ok(json!({ "targetInfo": browser_target_info(conn) }))
}

fn browser_target_info(conn: &CdpConnState) -> Value {
    json!({
        "targetId": conn.app.cdp_browser_id(),
        "type": "browser",
        "title": "",
        "url": "",
        "attached": true,
        "canAccessOpener": false,
    })
}

async fn handle_activate_target(conn: &Arc<CdpConnState>, params: Value) -> CdpResult<Value> {
    let p: TargetIdParams = parse_cdp_params(params)?;
    let (instance_id, tab_id) = decode_target_id(&p.target_id)
        .ok_or_else(|| CdpErrorObj::server(format!("No target with given id '{}'", p.target_id)))?;
    if !conn.is_instance_accessible(instance_id) {
        return Err(CdpErrorObj::server(format!(
            "No target with given id '{}'",
            p.target_id
        )));
    }
    conn.app.instances.activate_tab(instance_id, tab_id).await?;
    Ok(json!({}))
}

async fn list_visible_tabs(conn: &CdpConnState) -> Vec<(String, String, Arc<TabHandle>)> {
    let mut out = Vec::new();
    match &conn.mode {
        CdpConnMode::Instance { instance_id } => {
            if let Some(inst) = conn.app.instances.get_instance(instance_id).await {
                for ti in inst.list_tabs() {
                    if let Some(tab) = inst.get_tab(&ti.tab_id) {
                        out.push((instance_id.clone(), ti.tab_id, tab));
                    }
                }
            }
            for ctx_id in conn.non_default_context_ids() {
                if ctx_id == *instance_id {
                    continue;
                }
                if let Some(inst) = conn.app.instances.get_instance(&ctx_id).await {
                    for ti in inst.list_tabs() {
                        if conn.is_unclaimed_tab(&ctx_id, &ti.tab_id) {
                            continue;
                        }
                        if let Some(tab) = inst.get_tab(&ti.tab_id) {
                            out.push((ctx_id.clone(), ti.tab_id, tab));
                        }
                    }
                }
            }
        }
        CdpConnMode::Page {
            instance_id,
            tab_id,
            ..
        } => {
            if let Some(inst) = conn.app.instances.get_instance(instance_id).await
                && let Some(tab) = inst.get_tab(tab_id)
            {
                out.push((instance_id.clone(), tab_id.clone(), tab));
            }
        }
        CdpConnMode::Browser => {
            for info in conn.app.instances.list_instances().await {
                let id = &info.instance_id;
                let visible = conn.is_owned_context(id) || !conn.app.is_cdp_private_instance(id);
                if !visible {
                    continue;
                }
                if let Some(inst) = conn.app.instances.get_instance(id).await {
                    for ti in inst.list_tabs() {
                        if conn.is_unclaimed_tab(id, &ti.tab_id) {
                            continue;
                        }
                        if let Some(tab) = inst.get_tab(&ti.tab_id) {
                            out.push((id.clone(), ti.tab_id, tab));
                        }
                    }
                }
            }
        }
    }
    out
}

async fn list_visible_target_infos(conn: &CdpConnState) -> Vec<Value> {
    let tabs = list_visible_tabs(conn).await;
    tabs.into_iter()
        .map(|(inst_id, tab_id, tab)| {
            let tid = encode_target_id(&inst_id, &tab_id);
            let ti = tab.info(false);
            json!({
                "targetId": tid,
                "type": "page",
                "title": ti.title.unwrap_or_default(),
                "url": ti.url.unwrap_or_else(|| "about:blank".to_string()),
                "attached": conn.has_session_for_target(&tid),
                "canAccessOpener": false,
                "browserContextId": inst_id,
            })
        })
        .collect()
}
