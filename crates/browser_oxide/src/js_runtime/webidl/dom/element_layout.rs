//! Taffy layout geometry, scroll offsets, and visual helpers for native
//! `Element` (`getBoundingClientRect`, `getClientRects`, `clientWidth`/`Height`,
//! `clientTop`/`Left`, `scrollWidth`/`Height`/`Top`/`Left`, `scrollTo`/`By`,
//! `scrollIntoView`, `checkVisibility`, `animate`, `getAnimations`), plus
//! shared layout metrics exported for `HTMLElement` & `SVGElement`.

use deno_core::{v8, JsRuntime};

use super::arena_ops::{with_dom, with_dom_state_mut};
use super::wrapper::{get_scroll, set_scroll, try_node_id};
use crate::dom::node::NodeData;
use crate::dom::NodeId;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::{root_document_id, DomState};
use crate::js_runtime::webidl::builder::{
    get_prop, make_resolved_promise, try_get_opt_f64, v8_str,
};
use crate::js_runtime::webidl::cssom::media_query::MediaEnv;
use crate::js_runtime::webidl::geometry::new_dom_rect;
use crate::js_runtime::webidl::range::new_dom_rect_list;
use crate::layout::{LayoutRule, Viewport};

/// Computed layout metrics snapshot for an element (borrowed and dropped
/// cleanly before any V8 allocation).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ElementLayoutMetrics {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub offset_width: i32,
    pub offset_height: i32,
    pub client_width: i32,
    pub client_height: i32,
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
/// scoped CSS rules (including dynamic `<style>` and `@media`), then invoke `f`.
pub(crate) fn with_computed_layout_for_node<T>(
    scope: &v8::PinScope,
    node_id: u32,
    f: impl FnOnce(&crate::layout::LayoutEngine) -> T,
) -> Option<T> {
    let vp = active_profile_viewport(scope);
    let media_env = {
        let op_state = JsRuntime::op_state_from(scope);
        let borrowed = op_state.borrow();
        MediaEnv::from_op_state(&borrowed)
    };
    let nid = NodeId::from_raw(node_id);
    with_dom_state_mut(scope, |ds| {
        if let Some(v) = vp {
            ds.layout_engine.set_viewport(v);
        }
        let root_doc = root_document_id(&ds.dom, nid).unwrap_or(NodeId::DOCUMENT);
        ds.ensure_doc_rules(root_doc, &media_env);
        let rules_slice = ds
            .doc_rules_cache
            .get(&root_doc.to_raw())
            .map(|e| e.2.as_slice())
            .unwrap_or(&[]);
        if ds
            .layout_engine
            .needs_layout_for(root_doc, rules_slice.len())
        {
            let rules: Vec<LayoutRule<'_>> = rules_slice
                .iter()
                .map(|r| LayoutRule {
                    selectors: &r.selectors,
                    declarations: &r.declarations,
                })
                .collect();
            ds.layout_engine
                .compute_for_root_with_rules(&ds.dom, root_doc, &rules);
        }
        f(&ds.layout_engine)
    })
}

/// Compute Taffy bounding box and CSSOM View metrics for `node_id` rooted at
/// its owning `NodeData::Document` (`NodeId::DOCUMENT` or an iframe document).
/// Exported for `HTMLElement` (`offset*`) and `SVGElement` (`getBBox`).
pub(crate) fn compute_element_rect_and_offsets(
    scope: &v8::PinScope,
    node_id: u32,
) -> ElementLayoutMetrics {
    let nid = NodeId::from_raw(node_id);
    with_computed_layout_for_node(scope, node_id, |eng| {
        let rect = eng.computed_bounding_rect(nid);
        ElementLayoutMetrics {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
            offset_width: eng.computed_offset_width(nid).round() as i32,
            offset_height: eng.computed_offset_height(nid).round() as i32,
            client_width: eng.computed_client_width(nid).round() as i32,
            client_height: eng.computed_client_height(nid).round() as i32,
        }
    })
    .unwrap_or_default()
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
    let m = try_node_id(scope, args.this().into())
        .map(|nid| compute_element_rect_and_offsets(scope, nid))
        .unwrap_or_default();
    if let Some(rect) = new_dom_rect(scope, m.x, m.y, m.width, m.height) {
        rv.set(rect.into());
    }
}

pub(super) fn el_get_client_rects<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let m = try_node_id(scope, args.this().into())
        .map(|nid| compute_element_rect_and_offsets(scope, nid))
        .unwrap_or_default();
    let mut rects = Vec::new();
    if let Some(r) = new_dom_rect(scope, m.x, m.y, m.width, m.height) {
        rects.push(r);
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

pub(super) fn el_get_scroll_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let w = try_node_id(scope, args.this().into())
        .map(|nid| compute_element_rect_and_offsets(scope, nid).offset_width)
        .unwrap_or(0);
    rv.set_int32(w);
}

pub(super) fn el_get_scroll_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let h = try_node_id(scope, args.this().into())
        .map(|nid| compute_element_rect_and_offsets(scope, nid).offset_height)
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
        let left =
            try_get_opt_f64(scope, obj, "left")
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
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Spec no-op when there is no scrollable viewport ancestor.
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
    if let Some(p) = make_resolved_promise(scope, obj.into()) {
        if let Some(k) = v8_str(scope, "finished") {
            let _ = obj.set(scope, k.into(), p.into());
        }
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
