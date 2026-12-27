use crate::dom::node::NodeId;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::DomState;
use crate::layout::{LayoutRule, Viewport};
use deno_core::op2;
use deno_core::OpState;
use serde::Serialize;

#[derive(Serialize)]
pub struct DOMRectJson {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

/// Resolve the active layout viewport from `StealthState` (which survives warm
/// reuse `replace_dom`) or `DomState.stealth_profile`.
fn active_profile_viewport(state: &OpState) -> Option<Viewport> {
    let from_stealth = state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .and_then(|p| {
            (p.inner_width > 0 && p.inner_height > 0).then_some(Viewport {
                width: p.inner_width as f32,
                height: p.inner_height as f32,
                device_pixel_ratio: p.device_pixel_ratio as f32,
            })
        });
    if from_stealth.is_some() {
        return from_stealth;
    }
    state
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

/// Sync the layout engine's viewport from the active profile and ensure layout
/// is computed with the document's parsed stylesheets before reading metrics.
fn with_computed_layout<T>(
    state: &mut OpState,
    f: impl FnOnce(&crate::layout::LayoutEngine) -> T,
) -> T {
    let profile_vp = active_profile_viewport(state);
    let ds = state.borrow_mut::<DomState>();
    if let Some(vp) = profile_vp {
        ds.layout_engine.set_viewport(vp);
    }
    if ds.cached_rules.is_empty() && !ds.stylesheets.is_empty() {
        ds.update_cached_rules();
    }
    if ds.layout_engine.needs_layout(ds.cached_rules.len()) {
        let rules: Vec<LayoutRule<'_>> = ds
            .cached_rules
            .iter()
            .map(|r| LayoutRule {
                selectors: &r.selectors,
                declarations: &r.declarations,
            })
            .collect();
        ds.layout_engine.compute_with_rules(&ds.dom, &rules);
    }
    f(&ds.layout_engine)
}

/// Get bounding rect using real taffy layout computation.
#[op2]
#[serde]
pub fn op_layout_get_bounding_rect(state: &mut OpState, #[smi] node_id: i32) -> DOMRectJson {
    let nid = NodeId::from_raw(node_id as u32);
    let rect = with_computed_layout(state, |engine| engine.computed_bounding_rect(nid));
    DOMRectJson {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
        top: rect.y,
        right: rect.x + rect.width,
        bottom: rect.y + rect.height,
        left: rect.x,
    }
}

#[op2(fast)]
#[smi]
pub fn op_layout_get_offset_width(state: &mut OpState, #[smi] node_id: i32) -> i32 {
    let nid = NodeId::from_raw(node_id as u32);
    with_computed_layout(state, |engine| engine.computed_offset_width(nid)).round() as i32
}

#[op2(fast)]
#[smi]
pub fn op_layout_get_offset_height(state: &mut OpState, #[smi] node_id: i32) -> i32 {
    let nid = NodeId::from_raw(node_id as u32);
    with_computed_layout(state, |engine| engine.computed_offset_height(nid)).round() as i32
}

#[op2(fast)]
#[smi]
pub fn op_layout_get_client_width(state: &mut OpState, #[smi] node_id: i32) -> i32 {
    let nid = NodeId::from_raw(node_id as u32);
    with_computed_layout(state, |engine| engine.computed_client_width(nid)).round() as i32
}

#[op2(fast)]
#[smi]
pub fn op_layout_get_client_height(state: &mut OpState, #[smi] node_id: i32) -> i32 {
    let nid = NodeId::from_raw(node_id as u32);
    with_computed_layout(state, |engine| engine.computed_client_height(nid)).round() as i32
}

#[op2(fast)]
#[smi]
pub fn op_layout_get_offset_top(state: &mut OpState, #[smi] node_id: i32) -> i32 {
    let nid = NodeId::from_raw(node_id as u32);
    with_computed_layout(state, |engine| engine.computed_offset_top(nid)).round() as i32
}

#[op2(fast)]
#[smi]
pub fn op_layout_get_offset_left(state: &mut OpState, #[smi] node_id: i32) -> i32 {
    let nid = NodeId::from_raw(node_id as u32);
    with_computed_layout(state, |engine| engine.computed_offset_left(nid)).round() as i32
}

/// Get computed style — reads from inline style attribute first, falls back to defaults.
/// This op needs DomState but lives here for historical reasons.
/// It's actually registered in dom_ext now — see op_dom_get_computed_style.
/// Kept as fallback for the JS bridge that still calls this name.
#[op2]
#[string]
pub fn op_get_computed_style(#[smi] _node_id: i32, #[string] property: &str) -> String {
    css_default(property)
}

pub fn css_default(property: &str) -> String {
    match property {
        "display" => "block".into(),
        "visibility" => "visible".into(),
        "opacity" => "1".into(),
        "position" => "static".into(),
        "overflow" => "visible".into(),
        "width" | "height" => "auto".into(),
        "color" => "rgb(0, 0, 0)".into(),
        "background-color" => "rgba(0, 0, 0, 0)".into(),
        "font-size" => "16px".into(),
        "font-family" => "\"Times New Roman\"".into(),
        "line-height" => "normal".into(),
        "margin" | "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => "0px".into(),
        "padding" | "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
            "0px".into()
        }
        "border-width" => "0px".into(),
        "box-sizing" => "content-box".into(),
        "text-align" => "start".into(),
        "float" => "none".into(),
        "clear" => "none".into(),
        "z-index" => "auto".into(),
        "transform" => "none".into(),
        "cursor" => "auto".into(),
        "pointer-events" => "auto".into(),
        _ => "".into(),
    }
}

deno_core::extension!(
    layout_extension,
    ops = [
        op_layout_get_bounding_rect,
        op_layout_get_offset_width,
        op_layout_get_offset_height,
        op_layout_get_client_width,
        op_layout_get_client_height,
        op_layout_get_offset_top,
        op_layout_get_offset_left,
        op_get_computed_style,
    ],
);
