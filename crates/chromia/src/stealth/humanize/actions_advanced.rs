//! Advanced native Rust/V8 Σ-Λ hover and `<select>` option drivers for Wave I.
//!
//! Pure-Rust V8 execution (zero `eval`, zero `unsafe`, zero `#[allow(`, zero
//! `v8::Global`, zero JS-visible globals). Every synthetic event is minted with
//! `isTrusted === true`.

use super::actions::{ActionError, query_selector};
use super::actions_dom::{
    PointerMouseSpec, dispatch_pm, dispatch_pm_related, fire_input_and_change,
    invoke_proto_value_setter, is_control_disabled,
};
use super::ensure_humanize_state;
use super::events::{elapsed_rel_ms, record_mouse_entry, sync_last_pos};
use crate::dom::NodeId;
use crate::dom::element::set_hovered_element;
use crate::dom::node::NodeData;
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::dom::arena_ops::{mark_layout_dirty, with_dom, with_dom_mut};
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::page_interact_advanced::{SelectOptionOptions, SelectOptionResult};
use deno_core::v8;

pub(crate) use super::actions_keys::{
    dispatch_modifiers_down, dispatch_modifiers_up, dispatch_press_step, parse_key_chord,
    prepare_press_target, sync_caret_to_end,
};

/// Return `true` iff `node_id` is a live `Element` currently connected to the
/// `Document` root (walking through `ShadowRoot.host` flat-tree boundaries).
fn is_connected_element(scope: &v8::PinScope, node_id: u32) -> bool {
    with_dom(scope, |dom| {
        let start = NodeId::from_raw(node_id);
        if !dom.get(start).is_some_and(|n| n.is_element()) {
            return false;
        }
        let mut cur = Some(start);
        for _ in 0..10_000 {
            let Some(nid) = cur else { return false };
            let Some(node) = dom.get(nid) else {
                return false;
            };
            if matches!(node.data, NodeData::Document) {
                return true;
            }
            cur = match &node.data {
                NodeData::ShadowRoot { host, .. } => Some(*host),
                _ => node.parent,
            };
        }
        false
    })
    .unwrap_or(false)
}

/// Return `true` iff `node_id` is a live `Element` currently flagged `:hover`.
fn is_element_hovered(scope: &v8::PinScope, node_id: u32) -> bool {
    with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(node_id))
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.hovered)
    })
    .unwrap_or(false)
}

/// Collect flat-tree element ancestor IDs from `start` up to (not including) Document.
fn ancestor_element_ids(scope: &v8::PinScope, start: u32) -> Vec<u32> {
    with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut cur = Some(NodeId::from_raw(start));
        for _ in 0..10_000 {
            let Some(nid) = cur else { break };
            let Some(node) = dom.get(nid) else { break };
            if node.is_element() {
                out.push(nid.to_raw());
            }
            cur = match &node.data {
                NodeData::ShadowRoot { host, .. } => Some(*host),
                _ => node.parent,
            };
        }
        out
    })
    .unwrap_or_default()
}

/// Transition hover state from previously hovered element to `el`, updating
/// DOM `:hover` pseudo-class state and firing trusted `pointerout`/`mouseout`/
/// `pointerleave`/`mouseleave` and `pointerover`/`mouseover`/`pointerenter`/
/// `mouseenter` (and optional `pointermove`/`mousemove` when `fire_move` is true).
pub(super) fn apply_hover_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    el: v8::Local<'s, v8::Object>,
    cx: i32,
    cy: i32,
    fire_move: bool,
) {
    let (prev_id, prev_chain) = ensure_humanize_state(scope)
        .map(|rc| {
            let st = rc.borrow();
            (st.hovered_node_id, st.hovered_chain.clone())
        })
        .unwrap_or((None, Vec::new()));
    let new_id = try_node_id(scope, el.into());
    let new_already_hovered = new_id.is_some_and(|id| is_element_hovered(scope, id));

    if prev_id != new_id || !new_already_hovered {
        let prev_active = prev_id != new_id
            && prev_id
                .is_some_and(|id| is_connected_element(scope, id) && is_element_hovered(scope, id));
        let prev_anc = if prev_active {
            prev_id
                .map(|id| ancestor_element_ids(scope, id))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let new_anc = new_id
            .map(|id| ancestor_element_ids(scope, id))
            .unwrap_or_default();
        let prev_el = if prev_active {
            prev_id.and_then(|id| wrap_node(scope, id))
        } else {
            None
        };

        if let Some(old_obj) = prev_el {
            for (ctor, ev_type) in [("PointerEvent", "pointerout"), ("MouseEvent", "mouseout")] {
                let spec = PointerMouseSpec {
                    ctor,
                    ev_type,
                    cx,
                    cy,
                    button: 0,
                    buttons: 0,
                    detail: 0,
                    bubbles: true,
                    cancelable: true,
                };
                let _ = dispatch_pm_related(scope, global, old_obj, &spec, Some(el));
            }
            for &anc_id in &prev_anc {
                if new_anc.contains(&anc_id) || !is_connected_element(scope, anc_id) {
                    continue;
                }
                if let Some(anc_obj) = wrap_node(scope, anc_id) {
                    for (ctor, ev_type) in [
                        ("PointerEvent", "pointerleave"),
                        ("MouseEvent", "mouseleave"),
                    ] {
                        let spec = PointerMouseSpec {
                            ctor,
                            ev_type,
                            cx,
                            cy,
                            button: 0,
                            buttons: 0,
                            detail: 0,
                            bubbles: false,
                            cancelable: false,
                        };
                        let _ = dispatch_pm_related(scope, global, anc_obj, &spec, Some(el));
                    }
                }
            }
        }

        let prev_chain_ids: Vec<NodeId> = prev_chain.into_iter().map(NodeId::from_raw).collect();
        let _ = with_dom_mut(scope, |dom| {
            set_hovered_element(
                dom,
                &prev_chain_ids,
                prev_id.map(NodeId::from_raw),
                new_id.map(NodeId::from_raw),
            );
        });
        mark_layout_dirty(scope);
        if let Some(rc) = ensure_humanize_state(scope) {
            let mut st = rc.borrow_mut();
            st.hovered_node_id = new_id;
            st.hovered_chain = new_anc.clone();
        }

        for (ctor, ev_type) in [("PointerEvent", "pointerover"), ("MouseEvent", "mouseover")] {
            let spec = PointerMouseSpec {
                ctor,
                ev_type,
                cx,
                cy,
                button: 0,
                buttons: 0,
                detail: 0,
                bubbles: true,
                cancelable: true,
            };
            let _ = dispatch_pm_related(scope, global, el, &spec, prev_el);
        }
        // `pointerenter`/`mouseenter` fire outer-to-inner on newly entered ancestors.
        for &anc_id in new_anc.iter().rev() {
            if prev_anc.contains(&anc_id) || !is_connected_element(scope, anc_id) {
                continue;
            }
            if let Some(anc_obj) = wrap_node(scope, anc_id) {
                for (ctor, ev_type) in [
                    ("PointerEvent", "pointerenter"),
                    ("MouseEvent", "mouseenter"),
                ] {
                    let spec = PointerMouseSpec {
                        ctor,
                        ev_type,
                        cx,
                        cy,
                        button: 0,
                        buttons: 0,
                        detail: 0,
                        bubbles: false,
                        cancelable: false,
                    };
                    let _ = dispatch_pm_related(scope, global, anc_obj, &spec, prev_el);
                }
            }
        }
    }

    if fire_move {
        for (ctor, ev_type, button) in [
            ("PointerEvent", "pointermove", -1),
            ("MouseEvent", "mousemove", 0),
        ] {
            let spec = PointerMouseSpec {
                ctor,
                ev_type,
                cx,
                cy,
                button,
                buttons: 0,
                detail: 0,
                bubbles: true,
                cancelable: true,
            };
            let _ = dispatch_pm(scope, global, el, &spec);
        }
    }
}

/// Complete hover dispatch on an already-resolved `el` after any humanized
/// trajectory completes.
pub(crate) fn dispatch_hover_sequence_on_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    x: f64,
    y: f64,
) -> String {
    let tag_name = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let global = scope.get_current_context().global(scope);
    let (cx, cy) = (x.round() as i32, y.round() as i32);

    apply_hover_transition(scope, global, el, cx, cy, true);
    let t_now = elapsed_rel_ms(scope);
    record_mouse_entry(scope, cx, cy, t_now, 0, 0);
    sync_last_pos(scope, x, y);
    tag_name
}

/// Complete hover dispatch on `selector` after any humanized trajectory completes.
pub(crate) fn dispatch_hover_sequence(
    scope: &mut v8::PinScope,
    selector: &str,
    x: f64,
    y: f64,
) -> Result<String, ActionError> {
    let el = query_selector(scope, selector)?;
    Ok(dispatch_hover_sequence_on_element(scope, el, x, y))
}

/// Focus an already-resolved element for a keyboard shortcut press, returning
/// its `tagName`.
pub(crate) fn prepare_press_target_on_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> String {
    let yes = v8::Boolean::new(scope, true);
    crate::js_runtime::webidl::builder::set_private(
        scope,
        el,
        super::PRIV_ELEMENT_TYPED,
        yes.into(),
    );
    super::actions_dom::call_method_noargs(scope, el, "focus");
    get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default()
}

/// Execute closure `f` with `el` temporarily pinned as `active_element` when
/// `el` is not natively focusable (so `actions_keys` dispatches directly on `el`
/// without mutating focus on focusable controls or clobbering `Tab` transitions).
pub(crate) fn with_press_target_active<R>(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    preserve_new_active: bool,
    f: impl FnOnce(&mut v8::PinScope) -> R,
) -> R {
    let already_active = super::actions_dom::is_active_element(scope, el);
    let el_id = try_node_id(scope, el.into());
    if already_active || el_id.is_none() {
        return f(scope);
    }
    let prev = scope
        .get_slot_mut::<crate::js_runtime::webidl::dom::DomWrapperCache>()
        .map(|c| {
            let old = c.active_element;
            c.active_element = el_id;
            old
        });
    let res = f(scope);
    if !preserve_new_active
        && let Some(old) = prev
        && let Some(c) = scope.get_slot_mut::<crate::js_runtime::webidl::dom::DomWrapperCache>()
    {
        c.active_element = old;
    }
    res
}

fn is_option_effectively_disabled(scope: &mut v8::PinScope, opt: v8::Local<v8::Object>) -> bool {
    if is_control_disabled(scope, opt) {
        return true;
    }
    if let Some(parent) = get_prop(scope, opt, "parentElement")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let ptag = get_prop(scope, parent, "tagName")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        if ptag.eq_ignore_ascii_case("OPTGROUP") && is_control_disabled(scope, parent) {
            return true;
        }
    }
    false
}

/// Select one or more `<option>` elements inside an already-resolved `<select>`
/// `el`, updating native `.selected` / `.selectedIndex` / `.value` and firing
/// trusted `input` + `change` events.
pub(crate) fn dispatch_select_option_on_element(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    selector_label: &str,
    opts: &SelectOptionOptions,
) -> Result<SelectOptionResult, ActionError> {
    let tag = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if !tag.eq_ignore_ascii_case("SELECT") {
        return Err(ActionError::InvalidSelector(format!(
            "element matching '{selector_label}' is <{}>, expected <select>",
            tag.to_ascii_lowercase()
        )));
    }
    if is_control_disabled(scope, el) {
        return Err(ActionError::InvalidSelector(format!(
            "target <select> '{selector_label}' is disabled"
        )));
    }

    let options_col = get_prop(scope, el, "options")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .ok_or_else(|| ActionError::Engine("select.options unavailable".to_string()))?;
    let opt_len = get_prop(scope, options_col, "length")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0) as usize;
    let is_multiple = get_prop(scope, el, "multiple").is_some_and(|v| v.boolean_value(scope));

    let mut option_objs = Vec::with_capacity(opt_len);
    let mut option_meta: Vec<(String, String)> = Vec::with_capacity(opt_len);
    let mut matched_enabled = Vec::new();
    let mut matched_disabled = false;

    for idx in 0..opt_len {
        let Some(opt) = options_col
            .get_index(scope, idx as u32)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            continue;
        };
        let val = get_prop(scope, opt, "value")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        let label = get_prop(scope, opt, "label")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        let text = get_prop(scope, opt, "text")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        let trimmed_label = label.trim().to_string();
        let trimmed_text = text.trim().to_string();

        let matches_req = opts.values.iter().any(|v| v == &val)
            || opts
                .labels
                .iter()
                .any(|l| l == &label || l == &trimmed_label || l == &text || l == &trimmed_text)
            || opts.indices.contains(&idx);

        if matches_req {
            if is_option_effectively_disabled(scope, opt) {
                matched_disabled = true;
            } else {
                matched_enabled.push(option_objs.len());
            }
        }
        let display_label = if !trimmed_label.is_empty() {
            trimmed_label
        } else {
            trimmed_text
        };
        option_objs.push(opt);
        option_meta.push((val, display_label));
    }

    if matched_enabled.is_empty() {
        if matched_disabled {
            return Err(ActionError::InvalidSelector(format!(
                "matched <option> in '{selector_label}' is disabled"
            )));
        }
        return Err(ActionError::NotFound(format!(
            "no matching <option> found in '{selector_label}'"
        )));
    }

    let chosen: Vec<usize> = if is_multiple {
        matched_enabled
    } else {
        vec![matched_enabled[0]]
    };

    if is_multiple {
        for (i, opt) in option_objs.iter().enumerate() {
            if let Some(k) = v8_str(scope, "selected") {
                let b = v8::Boolean::new(scope, chosen.contains(&i));
                let _ = opt.set(scope, k.into(), b.into());
            }
        }
    } else {
        let idx = chosen[0];
        let val = &option_meta[idx].0;
        if let Some(k) = v8_str(scope, "selectedIndex") {
            let iv = v8::Integer::new(scope, idx as i32);
            let _ = el.set(scope, k.into(), iv.into());
        }
        let unique_val = option_meta.iter().filter(|(v, _)| v == val).count() == 1;
        if unique_val {
            let _ = invoke_proto_value_setter(scope, el, "HTMLSelectElement", val);
        }
    }

    fire_input_and_change(scope, el);

    let mut selected_values = Vec::new();
    let mut selected_labels = Vec::new();
    let mut selected_indices = Vec::new();
    for (i, opt) in option_objs.iter().enumerate() {
        if get_prop(scope, *opt, "selected").is_some_and(|v| v.boolean_value(scope)) {
            selected_indices.push(i);
            selected_values.push(option_meta[i].0.clone());
            selected_labels.push(option_meta[i].1.clone());
        }
    }

    Ok(SelectOptionResult {
        selector: selector_label.to_string(),
        selected_values,
        selected_labels,
        selected_indices,
    })
}

/// Select one or more `<option>` elements inside a `<select>` matching `opts`,
/// updating native `.selected` / `.selectedIndex` / `.value` (React controlled
/// `<select>` compatible) and firing trusted `input` + `change` events.
pub(crate) fn dispatch_select_option(
    scope: &mut v8::PinScope,
    selector: &str,
    opts: &SelectOptionOptions,
) -> Result<SelectOptionResult, ActionError> {
    let el = query_selector(scope, selector)?;
    dispatch_select_option_on_element(scope, el, selector, opts)
}
