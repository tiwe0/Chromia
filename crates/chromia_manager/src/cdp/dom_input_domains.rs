//! Session-scoped `DOM.*`, `Accessibility.*`, and `Input.*` CDP command
//! bridging directly to Layer 1 [`chromia::host::TabHandle::cdp_call`].

use crate::cdp::protocol::{CdpErrorObj, CdpResult, parse_cdp_params};
use crate::cdp::state::SessionState;
use chromia::cdp::{CdpTabCmd, CdpTabResponse, KeyEventParams, MouseEventParams, NodeDesc};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Dispatches `DOM.*`, `Accessibility.*`, and `Input.*` commands onto `session`'s
/// dedicated V8 tab thread. Returns `None` if `method` is in another domain.
pub async fn dispatch_dom_ax_input(
    session: &Arc<SessionState>,
    method: &str,
    params: Value,
) -> Option<CdpResult<Value>> {
    match method {
        // ---- DOM.* ----
        "DOM.enable" | "DOM.disable" => Some(handle_dom_toggle(session, method == "DOM.enable")),
        "DOM.getDocument" => Some(handle_dom_get_document(session, params).await),
        "DOM.describeNode" => Some(handle_dom_describe_node(session, params).await),
        "DOM.resolveNode" => Some(handle_dom_resolve_node(session, params).await),
        "DOM.requestNode" => Some(handle_dom_request_node(session, params).await),
        "DOM.querySelector" => Some(handle_dom_query_selector(session, params).await),
        "DOM.querySelectorAll" => Some(handle_dom_query_selector_all(session, params).await),
        "DOM.getOuterHTML" => Some(handle_dom_get_outer_html(session, params).await),
        "DOM.getAttributes" => Some(handle_dom_get_attributes(session, params).await),
        "DOM.focus" => Some(handle_dom_focus(session, params).await),
        "DOM.getFrameOwner" => Some(handle_dom_get_frame_owner(session, params).await),
        "DOM.getContentQuads" => Some(handle_dom_get_content_quads(session, params).await),
        "DOM.getBoxModel" => Some(handle_dom_get_box_model(session, params).await),
        "DOM.scrollIntoViewIfNeeded" => Some(handle_dom_scroll_into_view(session, params).await),
        "DOM.setFileInputFiles" => Some(handle_dom_set_file_input_files(session, params).await),
        "DOM.markUndoableState" | "DOM.hideHighlight" | "DOM.highlightNode" => Some(Ok(json!({}))),

        // ---- Accessibility.* ----
        "Accessibility.enable" | "Accessibility.disable" => Some(Ok(json!({}))),
        "Accessibility.getFullAXTree" => Some(handle_ax_get_full_tree(session, params).await),
        "Accessibility.queryAXTree" => Some(handle_ax_query_tree(session, params).await),

        // ---- Input.* ----
        "Input.dispatchMouseEvent" => Some(handle_input_mouse(session, params).await),
        "Input.dispatchKeyEvent" => Some(handle_input_key(session, params).await),
        "Input.insertText" => Some(handle_input_insert_text(session, params).await),
        "Input.dispatchTouchEvent"
        | "Input.setIgnoreInputEvents"
        | "Input.setInterceptDrags"
        | "Input.cancelDragging" => Some(Ok(json!({}))),

        _ => None,
    }
}

fn handle_dom_toggle(session: &SessionState, enabled: bool) -> CdpResult<Value> {
    session
        .flags
        .write()
        .unwrap_or_else(|e| e.into_inner())
        .dom_enabled = enabled;
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomGetDocumentParams {
    #[serde(default)]
    depth: Option<i64>,
    #[serde(default)]
    pierce: Option<bool>,
}

/// Rewrites Layer 1's `"main"` `frame_id` to `main_frame_id` (`session.target_id`)
/// recursively across `NodeDesc` so Playwright's `_getOwnerFrame` (`DOM.describeNode`
/// on `document.documentElement`) matches `Page.getFrameTree` / `Page.frameNavigated`.
fn rewrite_node_frame_ids(node: &mut NodeDesc, main_frame_id: &str) {
    if node.frame_id.as_deref() == Some("main") {
        node.frame_id = Some(main_frame_id.to_string());
    }
    if let Some(children) = node.children.as_mut() {
        for child in children {
            rewrite_node_frame_ids(child, main_frame_id);
        }
    }
    let inside = [&mut node.content_document, &mut node.template_content];
    for root in inside.into_iter().filter_map(|root| root.as_deref_mut()) {
        rewrite_node_frame_ids(root, main_frame_id);
    }
    if let Some(shadows) = node.shadow_roots.as_mut() {
        for root in shadows {
            rewrite_node_frame_ids(root, main_frame_id);
        }
    }
}

async fn handle_dom_get_document(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomGetDocumentParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomGetDocument {
            depth: p.depth,
            pierce: p.pierce.unwrap_or(false),
        })
        .await?;
    match resp {
        CdpTabResponse::Node(mut node) => {
            rewrite_node_frame_ids(&mut node, &session.target_id);
            Ok(json!({ "root": node }))
        }
        other => Err(unexpected_resp("DOM.getDocument", &other)),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomNodeRefParams {
    #[serde(default)]
    node_id: Option<i64>,
    #[serde(default)]
    backend_node_id: Option<i64>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    depth: Option<i64>,
    #[serde(default)]
    pierce: Option<bool>,
}

async fn handle_dom_describe_node(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeRefParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomDescribeNode {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
            depth: p.depth,
            pierce: p.pierce.unwrap_or(false),
        })
        .await?;
    match resp {
        CdpTabResponse::Node(mut node) => {
            rewrite_node_frame_ids(&mut node, &session.target_id);
            Ok(json!({ "node": node }))
        }
        other => Err(unexpected_resp("DOM.describeNode", &other)),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomResolveNodeParams {
    #[serde(default)]
    node_id: Option<i64>,
    #[serde(default)]
    backend_node_id: Option<i64>,
    #[serde(default)]
    object_group: Option<String>,
    #[serde(default)]
    execution_context_id: Option<i64>,
}

async fn handle_dom_resolve_node(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomResolveNodeParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomResolveNode {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_group: p.object_group,
            execution_context_id: p.execution_context_id,
        })
        .await?;
    match resp {
        CdpTabResponse::RemoteObject(obj) => Ok(json!({ "object": obj })),
        other => Err(unexpected_resp("DOM.resolveNode", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomRequestNodeParams {
    object_id: String,
}

async fn handle_dom_request_node(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomRequestNodeParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomRequestNode {
            object_id: p.object_id,
        })
        .await?;
    match resp {
        CdpTabResponse::NodeId { node_id } => Ok(json!({ "nodeId": node_id })),
        other => Err(unexpected_resp("DOM.requestNode", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomQueryParams {
    node_id: i64,
    selector: String,
}

async fn handle_dom_query_selector(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomQueryParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomQuerySelector {
            node_id: p.node_id,
            selector: p.selector,
        })
        .await?;
    match resp {
        CdpTabResponse::NodeId { node_id } => Ok(json!({ "nodeId": node_id })),
        other => Err(unexpected_resp("DOM.querySelector", &other)),
    }
}

async fn handle_dom_query_selector_all(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomQueryParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomQuerySelectorAll {
            node_id: p.node_id,
            selector: p.selector,
        })
        .await?;
    match resp {
        CdpTabResponse::NodeIds { node_ids } => Ok(json!({ "nodeIds": node_ids })),
        other => Err(unexpected_resp("DOM.querySelectorAll", &other)),
    }
}

async fn handle_dom_get_outer_html(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeRefParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomGetOuterHtml {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
        })
        .await?;
    match resp {
        CdpTabResponse::OuterHtml { outer_html } => Ok(json!({ "outerHTML": outer_html })),
        other => Err(unexpected_resp("DOM.getOuterHTML", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomNodeIdOnlyParams {
    node_id: i64,
}

async fn handle_dom_get_attributes(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeIdOnlyParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomGetAttributes { node_id: p.node_id })
        .await?;
    match resp {
        CdpTabResponse::Attributes { attributes } => Ok(json!({ "attributes": attributes })),
        other => Err(unexpected_resp("DOM.getAttributes", &other)),
    }
}

async fn handle_dom_focus(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeRefParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::DomFocus {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
        })
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomGetFrameOwnerParams {
    frame_id: String,
}

async fn handle_dom_get_frame_owner(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomGetFrameOwnerParams = parse_cdp_params(params)?;
    let frame_id = if p.frame_id == session.target_id {
        "main".to_string()
    } else {
        p.frame_id
    };
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomGetFrameOwner { frame_id })
        .await?;
    match resp {
        CdpTabResponse::FrameOwner {
            backend_node_id,
            node_id,
        } => {
            let mut obj = json!({ "backendNodeId": backend_node_id });
            if let (Some(nid), Some(map)) = (node_id, obj.as_object_mut()) {
                map.insert("nodeId".to_string(), json!(nid));
            }
            Ok(obj)
        }
        other => Err(unexpected_resp("DOM.getFrameOwner", &other)),
    }
}

async fn handle_dom_get_content_quads(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeRefParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomGetContentQuads {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
        })
        .await?;
    match resp {
        CdpTabResponse::ContentQuads { quads } => Ok(json!({ "quads": quads })),
        other => Err(unexpected_resp("DOM.getContentQuads", &other)),
    }
}

async fn handle_dom_get_box_model(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeRefParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::DomGetBoxModel {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
        })
        .await?;
    match resp {
        CdpTabResponse::BoxModel(model) => Ok(json!({ "model": model })),
        other => Err(unexpected_resp("DOM.getBoxModel", &other)),
    }
}

async fn handle_dom_scroll_into_view(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: DomNodeRefParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::DomScrollIntoViewIfNeeded {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
        })
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DomSetFileInputFilesParams {
    files: Vec<String>,
    #[serde(default)]
    node_id: Option<i64>,
    #[serde(default)]
    backend_node_id: Option<i64>,
    #[serde(default)]
    object_id: Option<String>,
}

async fn handle_dom_set_file_input_files(
    session: &SessionState,
    params: Value,
) -> CdpResult<Value> {
    let p: DomSetFileInputFilesParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::DomSetFileInputFiles {
            files: p.files,
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
        })
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AxFullTreeParams {
    #[serde(default)]
    depth: Option<i64>,
    #[serde(default)]
    max_depth: Option<i64>,
}

async fn handle_ax_get_full_tree(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: AxFullTreeParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::AxGetFullTree {
            depth: p.depth,
            max_depth: p.max_depth,
        })
        .await?;
    match resp {
        CdpTabResponse::AxNodes { nodes } => Ok(json!({ "nodes": nodes })),
        other => Err(unexpected_resp("Accessibility.getFullAXTree", &other)),
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AxQueryTreeParams {
    #[serde(default)]
    node_id: Option<i64>,
    #[serde(default)]
    backend_node_id: Option<i64>,
    #[serde(default)]
    object_id: Option<String>,
    #[serde(default)]
    accessible_name: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

async fn handle_ax_query_tree(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: AxQueryTreeParams = parse_cdp_params(params)?;
    let resp = session
        .tab
        .cdp_call(CdpTabCmd::AxQueryTree {
            node_id: p.node_id,
            backend_node_id: p.backend_node_id,
            object_id: p.object_id,
            accessible_name: p.accessible_name,
            role: p.role,
        })
        .await?;
    match resp {
        CdpTabResponse::AxNodes { nodes } => Ok(json!({ "nodes": nodes })),
        other => Err(unexpected_resp("Accessibility.queryAXTree", &other)),
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireMouseEventParams {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    modifiers: i32,
    #[serde(default)]
    button: Option<String>,
    #[serde(default)]
    buttons: Option<i32>,
    #[serde(default)]
    click_count: Option<i32>,
    #[serde(default)]
    delta_x: Option<f64>,
    #[serde(default)]
    delta_y: Option<f64>,
}

async fn handle_input_mouse(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: WireMouseEventParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::InputDispatchMouseEvent(MouseEventParams {
            event_type: p.event_type,
            x: p.x,
            y: p.y,
            modifiers: p.modifiers,
            button: p.button,
            buttons: p.buttons,
            click_count: p.click_count,
            delta_x: p.delta_x.unwrap_or(0.0),
            delta_y: p.delta_y.unwrap_or(0.0),
        }))
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireKeyEventParams {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    modifiers: i32,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    unmodified_text: Option<String>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    windows_virtual_key_code: Option<i32>,
    #[serde(default)]
    auto_repeat: bool,
    #[serde(default)]
    commands: Vec<String>,
}

async fn handle_input_key(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: WireKeyEventParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::InputDispatchKeyEvent(KeyEventParams {
            event_type: p.event_type,
            modifiers: p.modifiers,
            text: p.text,
            unmodified_text: p.unmodified_text,
            key: p.key,
            code: p.code,
            windows_virtual_key_code: p.windows_virtual_key_code,
            auto_repeat: p.auto_repeat,
            commands: p.commands,
        }))
        .await?;
    Ok(json!({}))
}

#[derive(Debug, Deserialize)]
struct InputInsertTextParams {
    text: String,
}

async fn handle_input_insert_text(session: &SessionState, params: Value) -> CdpResult<Value> {
    let p: InputInsertTextParams = parse_cdp_params(params)?;
    session
        .tab
        .cdp_call(CdpTabCmd::InputInsertText { text: p.text })
        .await?;
    Ok(json!({}))
}

pub(crate) fn unexpected_resp(method: &str, resp: &CdpTabResponse) -> CdpErrorObj {
    CdpErrorObj::server(format!(
        "unexpected Layer 1 response for {method}: {resp:?}"
    ))
}
