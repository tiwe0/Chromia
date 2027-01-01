//! Taffy layout geometry, scroll offsets, and visual helpers for native
//! `Element` (`getBoundingClientRect`, `getClientRects`, `clientWidth`/`Height`,
//! `clientTop`/`Left`, `scrollWidth`/`Height`/`Top`/`Left`, `scrollTo`/`By`,
//! `scrollIntoView`, `checkVisibility`, `animate`, `getAnimations`), plus
//! shared layout metrics exported for `HTMLElement` & `SVGElement`.

use deno_core::{JsRuntime, v8};

use super::arena_ops::{with_dom, with_dom_state_mut};
use super::element_layout_svg::resolve_svg_layout_metrics;
use super::wrapper::{get_scroll, set_scroll, try_node_id};
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::{DomState, root_document_id};
use crate::js_runtime::webidl::builder::{
    get_prop, make_resolved_promise, to_rust_string, try_get_opt_f64, v8_str,
};
use crate::js_runtime::webidl::cssom::media_query::MediaEnv;
use crate::js_runtime::webidl::geometry::new_dom_rect;
use crate::js_runtime::webidl::range::new_dom_rect_list;
use crate::js_runtime::webidl::window_env::{get_scroll_xy, set_scroll_xy};
use crate::layout::Viewport;

/// Computed layout metrics snapshot for an element (borrowed and dropped
/// cleanly before any V8 allocation).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ElementLayoutMetrics {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub client_width: i32,
    pub client_height: i32,
    pub in_fixed_subtree: bool,
    pub is_main_doc: bool,
}

fn active_profile_viewport(scope: &v8::PinScope) -> Option<Viewport> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    if let Some(vp) = borrowed
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .and_then(|p| {
            (p.inner_width > 0 && p.inner_height > 0).then_some(Viewport {
                width: p.inner_width as f32,
                height: p.inner_height as f32,
                device_pixel_ratio: p.device_pixel_ratio as f32,
            })
        })
    {
        return Some(vp);
    }
    borrowed
        .try_borrow::<DomState>()
        .and_then(|d| d.stealth_profile.as_ref())
        .and_then(|p| {
            (p.inner_width > 0 && p.inner_height > 0).then_some(Viewport {
                width: p.inner_width as f32,
                height: p.inner_height as f32,
                device_pixel_ratio: p.device_pixel_ratio as f32,
            })
        })
}

/// Ensure Taffy layout is computed for `node_id`'s owning `NodeData::Document`
/// (`NodeId::DOCUMENT` or an iframe/secondary document) with that document's
/// scoped CSS rules (including dynamic `<style>` and `@media`), then invoke `f`
/// with both the `Dom` and `LayoutEngine` (zero redundant `DomState` borrows).
///
/// Per CSSOM View, disconnected/detached elements have no owning document
/// layout box and return `None` immediately without triggering `ensure_doc_rules`
/// or document layout computation.
fn with_computed_layout_and_dom<T>(
    scope: &v8::PinScope,
    node_id: u32,
    f: impl FnOnce(&crate::dom::Dom, NodeId, &crate::layout::LayoutEngine) -> T,
) -> Option<T> {
    let nid = NodeId::from_raw(node_id);
    // O(depth) detached fast-path before borrowing MediaEnv/StealthState.
    let connected = with_dom(scope, |dom| root_document_id(dom, nid).is_some()).unwrap_or(false);
    if !connected {
        return None;
    }
    let vp = active_profile_viewport(scope);
    let media_env = {
        let op_state = JsRuntime::op_state_from(scope);
        let borrowed = op_state.borrow();
        MediaEnv::from_op_state(&borrowed)
    };
    with_dom_state_mut(scope, |ds| {
        let root_doc = root_document_id(&ds.dom, nid)?;
        if let Some(v) = vp {
            ds.layout_engine.set_viewport(v);
        }
        ds.ensure_doc_rules(root_doc, &media_env);
        if let Some((rules_version, compiled_index)) = ds.layout_index_for(root_doc)
            && ds
                .layout_engine
                .needs_layout_for_index(root_doc, rules_version)
        {
            ds.layout_engine.compute_for_root_with_index(
                &ds.dom,
                root_doc,
                &compiled_index,
                rules_version,
            );
        }
        Some(f(&ds.dom, root_doc, &ds.layout_engine))
    })
    .flatten()
}

/// Ensure Taffy layout is computed for `node_id`'s owning `NodeData::Document`
/// (`NodeId::DOCUMENT` or an iframe/secondary document) with that document's
/// scoped CSS rules (including dynamic `<style>` and `@media`), then invoke `f`.
pub(crate) fn with_computed_layout_for_node<T>(
    scope: &v8::PinScope,
    node_id: u32,
    f: impl FnOnce(&crate::layout::LayoutEngine) -> T,
) -> Option<T> {
    with_computed_layout_and_dom(scope, node_id, |_dom, _root_doc, eng| f(eng))
}

/// O(1) Rust check for whether `nid` or any flat-tree ancestor (crossing
/// `ShadowRoot.host`) has computed `position: fixed`, backed by
/// [`crate::layout::LayoutEngine::is_in_fixed_subtree`].
fn is_in_fixed_subtree_dom(
    dom: &crate::dom::Dom,
    eng: &crate::layout::LayoutEngine,
    nid: NodeId,
) -> bool {
    if eng.is_in_fixed_subtree(nid) {
        return true;
    }
    if !eng.has_layout_node(nid) {
        let mut cur = dom.get(nid).and_then(|n| n.parent);
        for _ in 0..256 {
            let Some(p) = cur else { break };
            let Some(node) = dom.get(p) else { break };
            if let NodeData::ShadowRoot { host, .. } = &node.data {
                if eng.is_in_fixed_subtree(*host) {
                    return true;
                }
                cur = dom.get(*host).and_then(|h| h.parent);
            } else {
                cur = node.parent;
            }
        }
    }
    false
}

/// Compute Taffy bounding box and CSSOM View metrics for `node_id` rooted at
/// its owning `NodeData::Document`, alongside whether `node_id` has an active
/// CSS layout box (`false` for detached, `display: none`, or non-rendered tags).
fn compute_element_rect_with_layout_flag(
    scope: &v8::PinScope,
    node_id: u32,
) -> (ElementLayoutMetrics, bool) {
    let nid = NodeId::from_raw(node_id);
    let (base, has_layout) = with_computed_layout_and_dom(scope, node_id, |dom, root_doc, eng| {
        let rect = eng.computed_bounding_rect(nid);
        (
            ElementLayoutMetrics {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
                client_width: eng.computed_client_width(nid).round() as i32,
                client_height: eng.computed_client_height(nid).round() as i32,
                in_fixed_subtree: is_in_fixed_subtree_dom(dom, eng, nid),
                is_main_doc: root_doc == NodeId::DOCUMENT,
            },
            eng.has_layout_node(nid),
        )
    })
    .unwrap_or_default();

    if !has_layout {
        return (base, false);
    }

    (
        resolve_svg_layout_metrics(scope, node_id, base).unwrap_or(base),
        true,
    )
}

/// Compute Taffy bounding box and CSSOM View metrics for `node_id` rooted at
/// its owning `NodeData::Document` (`NodeId::DOCUMENT` or an iframe document).
/// Delegates rendered SVG nodes to [`resolve_svg_layout_metrics`].
/// Exported for `HTMLElement` (`offset*`) and `SVGElement` (`getBBox`).
pub(crate) fn compute_element_rect_and_offsets(
    scope: &v8::PinScope,
    node_id: u32,
) -> ElementLayoutMetrics {
    compute_element_rect_with_layout_flag(scope, node_id).0
}

fn doc_scroll_max(scope: &v8::PinScope, vw: f64, vh: f64, m: ElementLayoutMetrics) -> (f64, f64) {
    let (doc_w, doc_h) =
        with_computed_layout_and_dom(scope, NodeId::DOCUMENT.to_raw(), |dom, _root_doc, eng| {
            let html_id = dom.child_elements(NodeId::DOCUMENT).into_iter().next();
            let body_id = html_id.and_then(|h| {
                dom.child_elements(h).into_iter().find(|&c| {
                    dom.get(c)
                        .and_then(|n| n.as_element())
                        .is_some_and(|e| e.name.local.eq_ignore_ascii_case("body"))
                })
            });
            let (mut w, mut h) = eng.computed_scroll_size(NodeId::DOCUMENT);
            w = w.max(vw);
            h = h.max(vh);
            for id in [html_id, body_id].into_iter().flatten() {
                let (sw, sh) = eng.computed_scroll_size(id);
                w = w.max(sw);
                h = h.max(sh);
            }
            (w.max(m.x + m.width), h.max(m.y + m.height))
        })
        .unwrap_or((vw.max(m.x + m.width), vh.max(m.y + m.height)));
    ((doc_w - vw).max(0.0), (doc_h - vh).max(0.0))
}

fn adjust_metrics_for_viewport(
    scope: &mut v8::PinScope,
    m: ElementLayoutMetrics,
) -> (f64, f64, f64, f64) {
    if m.width <= 0.0 && m.height <= 0.0 {
        return (m.x, m.y, m.width, m.height);
    }
    let (sx, sy) = get_scroll_xy(scope);
    if (sx != 0.0 || sy != 0.0) && !m.in_fixed_subtree && m.is_main_doc {
        return (m.x - sx, m.y - sy, m.width, m.height);
    }
    (m.x, m.y, m.width, m.height)
}

fn viewport_adjusted_rect(scope: &mut v8::PinScope, node_id: u32) -> (f64, f64, f64, f64) {
    let m = compute_element_rect_and_offsets(scope, node_id);
    adjust_metrics_for_viewport(scope, m)
}

fn is_document_element(scope: &v8::PinScope, node_id: u32) -> bool {
    with_dom(scope, |dom| {
        let nid = NodeId::from_raw(node_id);
        let Some(parent) = dom.get(nid).and_then(|n| n.parent) else {
            return false;
        };
        matches!(dom.get(parent).map(|n| &n.data), Some(NodeData::Document))
            && dom.child_elements(parent).first() == Some(&nid)
    })
    .unwrap_or(false)
}

fn window_inner_dim(scope: &mut v8::PinScope, key: &str, fallback: i32) -> i32 {
    let global = scope.get_current_context().global(scope);
    get_prop(scope, global, key)
        .and_then(|v| v.int32_value(scope))
        .filter(|&n| n > 0)
        .unwrap_or(fallback)
}

// ============================================================================
// Element CSSOM View / Layout callbacks
// ============================================================================

pub(super) fn el_get_bounding_client_rect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let (x, y, w, h) = try_node_id(scope, args.this().into())
        .map(|nid| viewport_adjusted_rect(scope, nid))
        .unwrap_or((0.0, 0.0, 0.0, 0.0));
    if let Some(rect) = new_dom_rect(scope, x, y, w, h) {
        rv.set(rect.into());
    }
}

pub(super) fn el_get_client_rects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mut rects = Vec::new();
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        let (m, has_layout) = compute_element_rect_with_layout_flag(scope, nid);
        if has_layout {
            let (x, y, w, h) = adjust_metrics_for_viewport(scope, m);
            if let Some(r) = new_dom_rect(scope, x, y, w, h) {
                rects.push(r);
            }
        }
    }
    if let Some(list) = new_dom_rect_list(scope, &rects) {
        rv.set(list.into());
    }
}

pub(super) fn el_get_client_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        rv.set_int32(0);
        return;
    };
    if is_document_element(scope, nid) {
        rv.set_int32(window_inner_dim(scope, "innerWidth", 1440));
        return;
    }
    rv.set_int32(compute_element_rect_and_offsets(scope, nid).client_width);
}

pub(super) fn el_get_client_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        rv.set_int32(0);
        return;
    };
    if is_document_element(scope, nid) {
        rv.set_int32(window_inner_dim(scope, "innerHeight", 789));
        return;
    }
    rv.set_int32(compute_element_rect_and_offsets(scope, nid).client_height);
}

pub(super) fn el_get_zero_i32<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}

fn compute_element_scroll_dims(scope: &v8::PinScope, node_id: u32) -> (i32, i32) {
    let nid = NodeId::from_raw(node_id);
    with_computed_layout_and_dom(scope, node_id, |dom, root_doc, eng| {
        let (mut sw, mut sh) = eng.computed_scroll_size(nid);
        // For the root `documentElement` (`<html>`), also include any
        // ICB-attached `position: absolute` descendants under `root_doc`.
        let is_doc_el = dom
            .get(nid)
            .and_then(|n| n.parent)
            .is_some_and(|p| p == root_doc && dom.child_elements(p).first() == Some(&nid));
        if is_doc_el {
            let (rw, rh) = eng.computed_scroll_size(root_doc);
            sw = sw.max(rw);
            sh = sh.max(rh);
        }
        (sw.round() as i32, sh.round() as i32)
    })
    .unwrap_or((0, 0))
}

pub(super) fn el_get_scroll_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let w = try_node_id(scope, args.this().into())
        .map(|nid| compute_element_scroll_dims(scope, nid).0)
        .unwrap_or(0);
    rv.set_int32(w);
}

pub(super) fn el_get_scroll_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let h = try_node_id(scope, args.this().into())
        .map(|nid| compute_element_scroll_dims(scope, nid).1)
        .unwrap_or(0);
    rv.set_int32(h);
}

pub(super) fn el_get_scroll_top<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let top = try_node_id(scope, args.this().into())
        .map(|nid| get_scroll(scope, nid).0)
        .unwrap_or(0.0);
    rv.set_double(top);
}

pub(super) fn el_set_scroll_top<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    let top = if v.is_finite() { v } else { 0.0 };
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        let (_, left) = get_scroll(scope, nid);
        set_scroll(scope, nid, top, left);
    }
}

pub(super) fn el_get_scroll_left<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let left = try_node_id(scope, args.this().into())
        .map(|nid| get_scroll(scope, nid).1)
        .unwrap_or(0.0);
    rv.set_double(left);
}

pub(super) fn el_set_scroll_left<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    let left = if v.is_finite() { v } else { 0.0 };
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        let (top, _) = get_scroll(scope, nid);
        set_scroll(scope, nid, top, left);
    }
}

fn parse_scroll_args(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
) -> Option<(Option<f64>, Option<f64>)> {
    if args.length() == 0 {
        return Some((None, None));
    }
    let first = args.get(0);
    if first.is_object() && !first.is_null() {
        let obj = v8::Local::<v8::Object>::try_from(first).ok()?;
        let left = try_get_opt_f64(scope, obj, "left")
            .ok()?
            .map(|n| if n.is_finite() { n } else { 0.0 });
        let top = try_get_opt_f64(scope, obj, "top")
            .ok()?
            .map(|n| if n.is_finite() { n } else { 0.0 });
        return Some((left, top));
    }
    let x = first.number_value(scope)?;
    let y = if args.length() >= 2 {
        args.get(1).number_value(scope)?
    } else {
        0.0
    };
    Some((
        Some(if x.is_finite() { x } else { 0.0 }),
        Some(if y.is_finite() { y } else { 0.0 }),
    ))
}

pub(super) fn el_scroll_to<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((left_opt, top_opt)) = parse_scroll_args(scope, &args) else {
        return;
    };
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        let (cur_top, cur_left) = get_scroll(scope, nid);
        set_scroll(
            scope,
            nid,
            top_opt.unwrap_or(cur_top),
            left_opt.unwrap_or(cur_left),
        );
    }
}

pub(super) fn el_scroll_by<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((dx_opt, dy_opt)) = parse_scroll_args(scope, &args) else {
        return;
    };
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        let (cur_top, cur_left) = get_scroll(scope, nid);
        set_scroll(
            scope,
            nid,
            cur_top + dy_opt.unwrap_or(0.0),
            cur_left + dx_opt.unwrap_or(0.0),
        );
    }
}

pub(super) fn el_scroll_into_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let m = compute_element_rect_and_offsets(scope, nid);
    // Same-origin iframes share the outer V8 context; never scroll the outer
    // window on behalf of an element belonging to a child document or fixed subtree.
    if !m.is_main_doc || m.in_fixed_subtree || (m.width <= 0.0 && m.height <= 0.0) {
        return;
    }
    let vw = window_inner_dim(scope, "innerWidth", 1440) as f64;
    let vh = window_inner_dim(scope, "innerHeight", 789) as f64;
    let (max_x, max_y) = doc_scroll_max(scope, vw, vh, m);
    let (sx, sy) = get_scroll_xy(scope);

    // Parse optional `alignToTop: boolean` or `{ block: "start"|"center"|"end"|"nearest" }`.
    let mut block = "start".to_string();
    if args.length() >= 1 {
        let arg = args.get(0);
        if arg.is_boolean() {
            if !arg.boolean_value(scope) {
                block = "end".to_string();
            }
        } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(arg)
            && let Some(b) = get_prop(scope, obj, "block").and_then(|v| to_rust_string(scope, v))
        {
            block = b.to_ascii_lowercase();
        }
    }

    let raw_next_y = if m.y < sy || m.y + m.height > sy + vh {
        match block.as_str() {
            "center" => m.y + m.height * 0.5 - vh * 0.5,
            "end" => m.y + m.height - vh,
            "nearest" => {
                if m.y < sy {
                    m.y
                } else {
                    m.y + m.height - vh
                }
            }
            _ => m.y,
        }
    } else {
        sy
    };
    let raw_next_x = if m.x < sx || m.x + m.width > sx + vw {
        m.x
    } else {
        sx
    };
    let next_x = raw_next_x.clamp(0.0, max_x);
    let next_y = raw_next_y.clamp(0.0, max_y);
    if (next_x - sx).abs() > 0.01 || (next_y - sy).abs() > 0.01 {
        set_scroll_xy(scope, next_x, next_y);
    }
}

pub(super) fn el_check_visibility<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn anim_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

pub(super) fn el_animate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let obj = v8::Object::new(scope);
    if let Some(p) = make_resolved_promise(scope, obj.into())
        && let Some(k) = v8_str(scope, "finished")
    {
        let _ = obj.set(scope, k.into(), p.into());
    }
    for name in ["cancel", "play", "pause", "finish"] {
        if let (Some(k), Some(f)) = (
            v8_str(scope, name),
            v8::Function::builder(anim_noop)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        ) {
            f.set_name(k);
            let _ = obj.set(scope, k.into(), f.into());
        }
    }
    rv.set(obj.into());
}

pub(super) fn el_get_animations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}
