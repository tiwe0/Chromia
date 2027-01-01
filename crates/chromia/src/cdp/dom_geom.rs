//! Native CDP DOM inspection, geometry (`DOM.getContentQuads`, `DOM.getBoxModel`,
//! `Page.getLayoutMetrics`, `DOM.scrollIntoViewIfNeeded`), frame tree/owner,
//! file input injection (`DOM.setFileInputFiles`), and layout-backed point
//! hit-testing (`hit_test_element_at_point`).
//!
//! All CDP `nodeId` and `backendNodeId` values are strictly **1-based**
//! (`cdp_id = raw_node_id + 1`, so `NodeId::DOCUMENT (0)` maps to `1`).

use deno_core::v8;

pub use crate::cdp::dom_geom_extra::{get_frame_tree, get_layout_metrics, set_file_input_files};
pub(crate) use crate::cdp::dom_geom_extra::{
    hit_test_element_at_point, hit_test_elements_at_point_in_doc,
};
use crate::cdp::runtime_state::{lookup_handle, serialize_remote_object, with_cdp_state};
use crate::cdp::types::{BoxModel, NodeDesc, RemoteObject};
use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{get_prop, set_private, to_rust_string};
use crate::js_runtime::webidl::dom::arena_ops::{
    attrs_of, is_connected, node_type, query_selector_in_root, with_dom,
};
use crate::js_runtime::webidl::dom::element_layout::{
    compute_element_rect_and_offsets, with_computed_layout_for_node,
};
use crate::js_runtime::webidl::dom::names::node_name;
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::window_env::get_scroll_xy;
use crate::layout::LayoutEngine;
use crate::page::Page;
use crate::page_frames_tree::make_frame_id;
use crate::page_locator::resolve::try_read_quantized_bounding_rect;
use crate::stealth::humanize::actions::scroll_element_into_view_if_needed;

const MAX_DESCRIBE_NODES: usize = 20_000;
const MAX_DESCRIBE_DEPTH: usize = 64;

/// Convert arena `raw_node_id` (`0`-based) to CDP 1-based `nodeId`.
#[inline]
pub(crate) fn raw_to_cdp_id(raw: u32) -> i64 {
    i64::from(raw) + 1
}

/// Convert CDP 1-based `nodeId` to arena `raw_node_id` (`0`-based).
#[inline]
pub(crate) fn cdp_to_raw_id(cdp_id: i64) -> Option<u32> {
    if cdp_id <= 0 {
        return None;
    }
    u32::try_from(cdp_id - 1).ok()
}

/// Resolve an arena `raw_node_id` from CDP's `{ nodeId, backendNodeId, objectId }`.
pub(crate) fn resolve_raw_node_id(
    scope: &mut v8::PinScope,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<u32, HostError> {
    if let Some(oid) = object_id {
        let (val, _) = lookup_handle(scope, oid).ok_or_else(|| {
            HostError::ElementNotFound(format!("Could not find object with given id '{oid}'"))
        })?;
        return try_node_id(scope, val).ok_or_else(|| {
            HostError::ElementNotFound(format!("Object '{oid}' is not a DOM node"))
        });
    }
    let cdp_id = node_id.or(backend_node_id).ok_or_else(|| {
        HostError::InvalidConfig(
            "Either nodeId, backendNodeId, or objectId must be specified".into(),
        )
    })?;
    let raw = cdp_to_raw_id(cdp_id)
        .ok_or_else(|| HostError::ElementNotFound(format!("Could not find node {cdp_id}")))?;
    let exists = with_dom(scope, |dom| dom.get(NodeId::from_raw(raw)).is_some()).unwrap_or(false);
    if !exists {
        return Err(HostError::ElementNotFound(format!(
            "Could not find node {cdp_id}"
        )));
    }
    Ok(raw)
}

/// Names and values of the attributes of `raw` in turn, as CDP lists them.
fn flat_attributes(dom: &Dom, raw: u32) -> Vec<String> {
    attrs_of(dom, raw)
        .iter()
        .flat_map(|attr| [attr.name.qualified().into_owned(), attr.value.clone()])
        .collect()
}

fn describe_node_recursive(
    scope: &v8::PinScope,
    dom: &Dom,
    nid: NodeId,
    url: &str,
    depth_rem: i64,
    pierce: bool,
    budget: &mut usize,
) -> Option<NodeDesc> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;

    let node = dom.get(nid)?;
    let raw = nid.to_raw();
    let cdp_id = raw_to_cdp_id(raw);
    let ntype = i64::from(node_type(dom, raw));
    let nname = node_name(scope, raw)?;

    let (local_name, node_value, attributes, frame_id) = match &node.data {
        NodeData::Element(el) => {
            let fid = if el.name.local.eq_ignore_ascii_case("iframe") {
                Some(make_frame_id(None, raw))
            } else if node.parent == Some(NodeId::DOCUMENT) {
                Some("main".to_string())
            } else {
                None
            };
            let attributes = flat_attributes(dom, raw);
            (
                el.name.local.to_string(),
                String::new(),
                Some(attributes),
                fid,
            )
        }
        NodeData::Text(t) | NodeData::Comment(t) => (String::new(), t.clone(), None, None),
        NodeData::ProcessingInstruction { data, .. } => (String::new(), data.clone(), None, None),
        NodeData::Document => (String::new(), String::new(), None, Some("main".to_string())),
        _ => (String::new(), String::new(), None, None),
    };

    // A client always hears that there is a shadow root or the content of a
    // template. Only `pierce` goes on into a shadow root, which counts as on the
    // level of its host.
    let inside_d = if pierce { depth_rem } else { 0 };
    let shadow_root = dom
        .shadow_root_of(nid)
        .and_then(|root| describe_node_recursive(scope, dom, root, url, inside_d, pierce, budget));
    let shadow_root_type = match &node.data {
        NodeData::ShadowRoot { mode, .. } => Some(mode.as_str().to_string()),
        _ => None,
    };
    let template_content = dom
        .template_content(nid)
        .and_then(|content| describe_node_recursive(scope, dom, content, url, 0, pierce, budget))
        .map(Box::new);

    let children_ids = dom.children(nid);
    let child_node_count = match &node.data {
        NodeData::Document
        | NodeData::Element(_)
        | NodeData::DocumentFragment
        | NodeData::ShadowRoot { .. } => Some(children_ids.len() as i64),
        _ => None,
    };

    let children = if depth_rem != 0 && child_node_count.is_some() {
        let next_d = if depth_rem < 0 { -1 } else { depth_rem - 1 };
        let mut out = Vec::with_capacity(children_ids.len());
        for cid in children_ids {
            let child = describe_node_recursive(scope, dom, cid, url, next_d, pierce, budget);
            out.extend(child);
        }
        Some(out)
    } else {
        None
    };

    let (document_url, base_url) = if matches!(node.data, NodeData::Document) {
        (Some(url.to_string()), Some(url.to_string()))
    } else {
        (None, None)
    };

    Some(NodeDesc {
        node_id: cdp_id,
        backend_node_id: cdp_id,
        node_type: ntype,
        node_name: nname,
        local_name,
        node_value,
        child_node_count,
        children,
        attributes,
        document_url,
        base_url,
        frame_id,
        content_document: None,
        shadow_roots: shadow_root.map(|root| vec![root]),
        shadow_root_type,
        template_content,
    })
}

/// `DOM.getDocument`
pub fn get_document(
    page: &mut Page,
    depth: Option<i64>,
    pierce: bool,
) -> Result<NodeDesc, HostError> {
    let url = page.url();
    let eff_depth = match depth {
        Some(d) if d < 0 => -1,
        Some(d) => d.min(MAX_DESCRIBE_DEPTH as i64),
        None => 1,
    };
    page.event_loop
        .runtime_mut()
        .with_scope(|scope| {
            with_dom(scope, |dom| {
                let mut budget = MAX_DESCRIBE_NODES;
                let page = NodeId::DOCUMENT;
                describe_node_recursive(scope, dom, page, &url, eff_depth, pierce, &mut budget)
            })
            .flatten()
        })
        .ok_or_else(|| HostError::Engine("document unavailable".into()))
}

/// `DOM.describeNode`
pub fn describe_node(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
    depth: Option<i64>,
    pierce: bool,
) -> Result<NodeDesc, HostError> {
    let url = page.url();
    let eff_depth = match depth {
        Some(d) if d < 0 => -1,
        Some(d) => d.min(MAX_DESCRIBE_DEPTH as i64),
        None => 0,
    };
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, object_id)?;
        with_dom(scope, |dom| {
            let mut budget = MAX_DESCRIBE_NODES;
            describe_node_recursive(
                scope,
                dom,
                NodeId::from_raw(raw),
                &url,
                eff_depth,
                pierce,
                &mut budget,
            )
        })
        .flatten()
        .ok_or_else(|| {
            HostError::ElementNotFound(format!("Could not describe node {}", raw_to_cdp_id(raw)))
        })
    })
}

/// `DOM.resolveNode`
pub fn resolve_node(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_group: Option<&str>,
    execution_context_id: Option<i64>,
) -> Result<RemoteObject, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, None)?;
        let obj = wrap_node(scope, raw).ok_or_else(|| {
            HostError::ElementNotFound(format!("Could not wrap DOM node {}", raw_to_cdp_id(raw)))
        })?;
        let ctx_id = execution_context_id
            .unwrap_or_else(|| with_cdp_state(scope, |st| st.default_context_id));
        serialize_remote_object(scope, obj.into(), false, object_group, ctx_id)
    })
}

/// `DOM.requestNode`
pub fn request_node(page: &mut Page, object_id: &str) -> Result<i64, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, None, None, Some(object_id))?;
        Ok(raw_to_cdp_id(raw))
    })
}

/// `DOM.querySelector`
pub fn query_selector(page: &mut Page, node_id: i64, selector: &str) -> Result<i64, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw_root = resolve_raw_node_id(scope, Some(node_id), None, None)?;
        let found = query_selector_in_root(scope, raw_root, selector, true)
            .ok_or_else(|| HostError::Engine("DOM unavailable".into()))?
            .map_err(HostError::InvalidConfig)?;
        Ok(found.first().copied().map(raw_to_cdp_id).unwrap_or(0))
    })
}

/// `DOM.querySelectorAll`
pub fn query_selector_all(
    page: &mut Page,
    node_id: i64,
    selector: &str,
) -> Result<Vec<i64>, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw_root = resolve_raw_node_id(scope, Some(node_id), None, None)?;
        let found = query_selector_in_root(scope, raw_root, selector, false)
            .ok_or_else(|| HostError::Engine("DOM unavailable".into()))?
            .map_err(HostError::InvalidConfig)?;
        Ok(found.into_iter().map(raw_to_cdp_id).collect())
    })
}

/// `DOM.getOuterHTML`
pub fn get_outer_html(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<String, HostError> {
    let raw = if node_id.is_none() && backend_node_id.is_none() && object_id.is_none() {
        NodeId::DOCUMENT.to_raw()
    } else {
        page.event_loop
            .runtime_mut()
            .with_scope(|scope| resolve_raw_node_id(scope, node_id, backend_node_id, object_id))?
    };
    if raw == NodeId::DOCUMENT.to_raw() {
        return Ok(page.content());
    }
    page.event_loop.runtime_mut().with_scope(|scope| {
        let obj = wrap_node(scope, raw)
            .ok_or_else(|| HostError::ElementNotFound("node unavailable".into()))?;
        let html = get_prop(scope, obj, "outerHTML")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        Ok(html)
    })
}

/// `DOM.getAttributes`
pub fn get_attributes(page: &mut Page, node_id: i64) -> Result<Vec<String>, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, Some(node_id), None, None)?;
        Ok(with_dom(scope, |dom| flat_attributes(dom, raw)).unwrap_or_default())
    })
}

/// `DOM.focus`
pub fn focus_node(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<(), HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, object_id)?;
        let obj = wrap_node(scope, raw)
            .ok_or_else(|| HostError::ElementNotFound("focus target unavailable".into()))?;
        // Suppress passive humanizer demo burst on focusin.
        let yes = v8::Boolean::new(scope, true);
        set_private(scope, obj, "__chromia_humanize_typed__", yes.into());
        if let Some(focus_fn) =
            get_prop(scope, obj, "focus").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            v8::tc_scope!(let tc, scope);
            let _ = focus_fn.call(tc, obj.into(), &[]);
        }
        Ok(())
    })
}

/// `DOM.getFrameOwner`
pub fn get_frame_owner(page: &mut Page, frame_id: &str) -> Result<(i64, Option<i64>), HostError> {
    let frames = page.discover_frames_sync();
    for f in frames {
        if f.info.frame_id == frame_id
            && let Some(&nid) = f.iframe_chain.last()
        {
            let cdp_id = raw_to_cdp_id(nid);
            return Ok((cdp_id, Some(cdp_id)));
        }
    }
    Err(HostError::FrameNotFound(format!(
        "Frame with the given id '{frame_id}' was not found"
    )))
}

fn rect_to_quad(x: f64, y: f64, w: f64, h: f64) -> [f64; 8] {
    [x, y, x + w, y, x + w, y + h, x, y + h]
}

fn resolve_geom_target_raw(scope: &v8::PinScope, raw: u32) -> Option<u32> {
    with_dom(scope, |dom| {
        let nid = NodeId::from_raw(raw);
        let node = dom.get(nid)?;
        match &node.data {
            NodeData::Element(_) => Some(raw),
            NodeData::Text(_) => node.parent.map(NodeId::to_raw),
            _ => None,
        }
    })
    .flatten()
}

/// `DOM.getContentQuads` — viewport-coordinate quads backed by Taffy layout.
pub fn get_content_quads(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<Vec<[f64; 8]>, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, object_id)?;
        let target_raw = resolve_geom_target_raw(scope, raw)
            .ok_or_else(|| HostError::ElementNotFound("Could not compute content quads.".into()))?;
        let connected = with_dom(scope, |dom| is_connected(dom, target_raw)).unwrap_or(false);
        if !connected {
            return Err(HostError::ElementNotFound(
                "Could not compute content quads.".into(),
            ));
        }
        let el = wrap_node(scope, target_raw)
            .ok_or_else(|| HostError::ElementNotFound("Could not compute content quads.".into()))?;
        let (x, y, w, h) = try_read_quantized_bounding_rect(scope, el)
            .ok_or_else(|| HostError::ElementNotFound("Could not compute content quads.".into()))?;
        if w <= 0.0 || h <= 0.0 {
            return Err(HostError::ElementNotFound(
                "Could not compute content quads.".into(),
            ));
        }
        Ok(vec![rect_to_quad(x, y, w, h)])
    })
}

/// `DOM.getBoxModel` — content/padding/border/margin quads from Taffy layout.
pub fn get_box_model(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<BoxModel, HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, object_id)?;
        let target_raw = resolve_geom_target_raw(scope, raw)
            .ok_or_else(|| HostError::ElementNotFound("Could not compute box model.".into()))?;
        let (sx, sy) = get_scroll_xy(scope);
        let metrics = compute_element_rect_and_offsets(scope, target_raw);
        if metrics.width <= 0.0 && metrics.height <= 0.0 {
            return Err(HostError::ElementNotFound(
                "Could not compute box model.".into(),
            ));
        }
        let bx = if metrics.in_fixed_subtree || !metrics.is_main_doc {
            metrics.x
        } else {
            metrics.x - sx
        };
        let by = if metrics.in_fixed_subtree || !metrics.is_main_doc {
            metrics.y
        } else {
            metrics.y - sy
        };
        let bw = metrics.width;
        let bh = metrics.height;

        let (border_insets, pad_insets, margin_outsets) =
            with_computed_layout_for_node(scope, target_raw, |eng: &LayoutEngine| {
                let layout = eng
                    .dom_to_taffy
                    .get(target_raw as usize)
                    .copied()
                    .flatten()
                    .and_then(|tid| eng.tree.layout(tid))
                    .copied();
                match layout {
                    Some(l) => (
                        (
                            f64::from(l.border.left),
                            f64::from(l.border.top),
                            f64::from(l.border.right),
                            f64::from(l.border.bottom),
                        ),
                        (
                            f64::from(l.padding.left),
                            f64::from(l.padding.top),
                            f64::from(l.padding.right),
                            f64::from(l.padding.bottom),
                        ),
                        (
                            f64::from(l.margin.left),
                            f64::from(l.margin.top),
                            f64::from(l.margin.right),
                            f64::from(l.margin.bottom),
                        ),
                    ),
                    None => (
                        (0.0, 0.0, 0.0, 0.0),
                        (0.0, 0.0, 0.0, 0.0),
                        (0.0, 0.0, 0.0, 0.0),
                    ),
                }
            })
            .unwrap_or((
                (0.0, 0.0, 0.0, 0.0),
                (0.0, 0.0, 0.0, 0.0),
                (0.0, 0.0, 0.0, 0.0),
            ));

        let border = rect_to_quad(bx, by, bw, bh);
        let px = bx + border_insets.0;
        let py = by + border_insets.1;
        let pw = (bw - border_insets.0 - border_insets.2).max(0.0);
        let ph = (bh - border_insets.1 - border_insets.3).max(0.0);
        let padding = rect_to_quad(px, py, pw, ph);

        let cx = px + pad_insets.0;
        let cy = py + pad_insets.1;
        let cw = (pw - pad_insets.0 - pad_insets.2).max(0.0);
        let ch = (ph - pad_insets.1 - pad_insets.3).max(0.0);
        let content = rect_to_quad(cx, cy, cw, ch);

        let mx = bx - margin_outsets.0;
        let my = by - margin_outsets.1;
        let mw = (bw + margin_outsets.0 + margin_outsets.2).max(0.0);
        let mh = (bh + margin_outsets.1 + margin_outsets.3).max(0.0);
        let margin = rect_to_quad(mx, my, mw, mh);

        Ok(BoxModel {
            content,
            padding,
            border,
            margin,
            width: bw.round() as i64,
            height: bh.round() as i64,
        })
    })
}

/// `DOM.scrollIntoViewIfNeeded`
pub fn scroll_into_view_if_needed(
    page: &mut Page,
    node_id: Option<i64>,
    backend_node_id: Option<i64>,
    object_id: Option<&str>,
) -> Result<(), HostError> {
    page.event_loop.runtime_mut().with_scope(|scope| {
        let raw = resolve_raw_node_id(scope, node_id, backend_node_id, object_id)?;
        let target_raw = resolve_geom_target_raw(scope, raw)
            .ok_or_else(|| HostError::ElementNotFound("Node is not an element".into()))?;
        let el = wrap_node(scope, target_raw)
            .ok_or_else(|| HostError::ElementNotFound("Element wrapper unavailable".into()))?;
        let _ = scroll_element_into_view_if_needed(scope, el);
        Ok(())
    })
}
