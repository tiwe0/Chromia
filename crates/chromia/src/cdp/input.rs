//! Instant, event-faithful native CDP mouse & wheel engine
//! (`Input.dispatchMouseEvent`), plus shared input helpers for `input_keys.rs`.
//!
//! Zero artificial sleeps, zero JS `eval`, zero `v8::Global`, zero leaked
//! globals. Backed by Taffy layout hit-testing (`dom_geom::hit_test_element_at_point`)
//! and trusted (`isTrusted === true`) native WebIDL DOM events.

use deno_core::{JsRuntime, v8};

use crate::cdp::dom_geom::hit_test_element_at_point;
use crate::cdp::input_keys::{apply_wheel_scroll, dispatch_cdp_event, hydrate_inline_handlers};
pub use crate::cdp::input_keys::{dispatch_key_event, insert_text};
use crate::cdp::types::MouseEventParams;
use crate::dom::NodeId;
use crate::dom::element::set_hovered_element;
use crate::host::HostError;
use crate::js_runtime::webidl::builder::{get_prop, set_private, to_rust_string, v8_str};
use crate::js_runtime::webidl::dom::arena_ops::{mark_layout_dirty, with_dom, with_dom_mut};
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::events::new_event;
use crate::page::Page;

/// Private slot shared with Chromia's humanizer to suppress passive focusin bursts.
pub(super) const PRIV_ELEMENT_TYPED: &str = "__chromia_humanize_typed__";

struct CdpInputState {
    mouse_x: f64,
    mouse_y: f64,
    buttons: i32,
    hovered_node_id: Option<u32>,
    hovered_chain: Vec<u32>,
    pressed_node_id: Option<u32>,
    pressed_button: i32,
    dirty_input_node_id: Option<u32>,
}

impl Default for CdpInputState {
    fn default() -> Self {
        Self {
            mouse_x: 0.0,
            mouse_y: 0.0,
            buttons: 0,
            hovered_node_id: None,
            hovered_chain: Vec::new(),
            pressed_node_id: None,
            pressed_button: -1,
            dirty_input_node_id: None,
        }
    }
}

fn with_input_state<R>(scope: &v8::PinScope, f: impl FnOnce(&mut CdpInputState) -> R) -> R {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if !borrowed.has::<CdpInputState>() {
        borrowed.put(CdpInputState::default());
    }
    f(borrowed.borrow_mut::<CdpInputState>())
}

pub(super) fn mark_dirty_input(scope: &v8::PinScope, nid: u32) {
    with_input_state(scope, |st| st.dirty_input_node_id = Some(nid));
}

#[derive(Clone, Copy, Default)]
pub(super) struct ModFlags {
    pub(super) alt: bool,
    pub(super) ctrl: bool,
    pub(super) meta: bool,
    pub(super) shift: bool,
}

impl ModFlags {
    pub(super) fn from_cdp(mask: i32) -> Self {
        Self {
            alt: (mask & 1) != 0,
            ctrl: (mask & 2) != 0,
            meta: (mask & 4) != 0,
            shift: (mask & 8) != 0,
        }
    }
}

pub(super) struct MouseEvSpec<'a> {
    pub(super) ctor: &'a str,
    pub(super) ev_type: &'a str,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) button: i32,
    pub(super) buttons: i32,
    pub(super) detail: i32,
    pub(super) mods: ModFlags,
}

impl<'a> MouseEvSpec<'a> {
    pub(super) fn click_zero(mods: ModFlags) -> Self {
        Self {
            ctor: "MouseEvent",
            ev_type: "click",
            x: 0.0,
            y: 0.0,
            button: 0,
            buttons: 0,
            detail: 1,
            mods,
        }
    }
}

pub(super) fn set_bool(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: bool) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Boolean::new(scope, v);
        let _ = obj.set(scope, key.into(), val.into());
    }
}

pub(super) fn set_i32(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: i32) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Integer::new(scope, v);
        let _ = obj.set(scope, key.into(), val.into());
    }
}

fn set_f64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: f64) {
    if let Some(key) = v8_str(scope, k) {
        let val = v8::Number::new(scope, v);
        let _ = obj.set(scope, key.into(), val.into());
    }
}

pub(super) fn set_str(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: &str) {
    if let (Some(key), Some(val)) = (v8_str(scope, k), v8_str(scope, v)) {
        let _ = obj.set(scope, key.into(), val.into());
    }
}

pub(super) fn construct_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor_name: &str,
    ev_type: &str,
    init: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, ctor_name)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let ty = v8_str(scope, ev_type)?;
    v8::tc_scope!(let tc, scope);
    ctor.new_instance(tc, &[ty.into(), init.into()])
}

pub(super) fn is_default_prevented(scope: &mut v8::PinScope, ev: v8::Local<v8::Object>) -> bool {
    get_prop(scope, ev, "defaultPrevented").is_some_and(|v| v.boolean_value(scope))
}

pub(super) fn dispatch_mouse_ev(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    spec: &MouseEvSpec<'_>,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let init = v8::Object::new(scope);
    let (cx, cy) = (spec.x.round() as i32, spec.y.round() as i32);
    set_bool(scope, init, "bubbles", true);
    set_bool(scope, init, "cancelable", true);
    if let Some(k) = v8_str(scope, "view") {
        let _ = init.set(scope, k.into(), global.into());
    }
    set_i32(scope, init, "clientX", cx);
    set_i32(scope, init, "clientY", cy);
    set_i32(scope, init, "screenX", cx);
    set_i32(scope, init, "screenY", cy.saturating_add(90));
    set_i32(scope, init, "button", spec.button);
    set_i32(scope, init, "buttons", spec.buttons);
    set_i32(scope, init, "detail", spec.detail);
    set_bool(scope, init, "altKey", spec.mods.alt);
    set_bool(scope, init, "ctrlKey", spec.mods.ctrl);
    set_bool(scope, init, "metaKey", spec.mods.meta);
    set_bool(scope, init, "shiftKey", spec.mods.shift);
    if spec.ctor == "PointerEvent" {
        set_str(scope, init, "pointerType", "mouse");
        set_i32(scope, init, "pointerId", 1);
        set_bool(scope, init, "isPrimary", true);
        set_f64(
            scope,
            init,
            "pressure",
            if spec.buttons > 0 { 0.5 } else { 0.0 },
        );
        set_i32(scope, init, "width", 1);
        set_i32(scope, init, "height", 1);
    }
    let Some(ev) = construct_event(scope, spec.ctor, spec.ev_type, init) else {
        return false;
    };
    dispatch_cdp_event(scope, target, ev, spec.ev_type, true);
    is_default_prevented(scope, ev)
}

pub(super) fn call_noargs(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, method: &str) {
    if let Some(f) =
        get_prop(scope, obj, method).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let _ = f.call(tc, obj.into(), &[]);
    }
}

pub(super) fn tag_upper(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> String {
    get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default()
        .to_ascii_uppercase()
}

fn get_attr_str(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, name: &str) -> Option<String> {
    let f = get_prop(scope, el, "getAttribute")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let k = v8_str(scope, name)?;
    v8::tc_scope!(let tc, scope);
    let v = f.call(tc, el.into(), &[k.into()])?;
    if v.is_null_or_undefined() {
        return None;
    }
    to_rust_string(tc, v)
}

fn find_closest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<v8::Object>,
    selector: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let f =
        get_prop(scope, el, "closest").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let sel = v8_str(scope, selector)?;
    v8::tc_scope!(let tc, scope);
    f.call(tc, el.into(), &[sel.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

pub(super) fn is_disabled(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    crate::stealth::humanize::actions::is_element_disabled(scope, el)
}

fn fire_input_and_change(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    for ev_type in ["input", "change"] {
        if let Some(ev) = new_event(scope, ev_type, true, false) {
            dispatch_cdp_event(scope, el, ev, ev_type, true);
        }
    }
}

pub(super) fn flush_dirty_input_change(scope: &mut v8::PinScope, next_focus_id: Option<u32>) {
    let dirty_id = with_input_state(scope, |st| {
        if st.dirty_input_node_id != next_focus_id {
            st.dirty_input_node_id.take()
        } else {
            None
        }
    });
    if let Some(nid) = dirty_id
        && let Some(old_el) = wrap_node(scope, nid)
        && let Some(ev) = new_event(scope, "change", true, false)
    {
        dispatch_cdp_event(scope, old_el, ev, "change", true);
    }
}

fn ancestor_ids(scope: &v8::PinScope, start: u32) -> Vec<u32> {
    with_dom(scope, |dom| {
        let mut out = Vec::new();
        let mut cur = Some(NodeId::from_raw(start));
        for _ in 0..10_000 {
            let Some(nid) = cur else { break };
            let Some(node) = dom.get(nid) else { break };
            if node.is_element() {
                out.push(nid.to_raw());
            }
            cur = node.parent;
        }
        out
    })
    .unwrap_or_default()
}

fn lowest_common_ancestor(scope: &v8::PinScope, a: u32, b: u32) -> Option<u32> {
    if a == b {
        return Some(a);
    }
    let anc_a = ancestor_ids(scope, a);
    ancestor_ids(scope, b)
        .into_iter()
        .find(|c| anc_a.contains(c))
}

fn update_hover_target(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    x: f64,
    y: f64,
    mods: ModFlags,
) {
    let new_id = try_node_id(scope, target.into());
    let (prev_id, prev_chain) =
        with_input_state(scope, |st| (st.hovered_node_id, st.hovered_chain.clone()));
    if prev_id == new_id {
        return;
    }
    let mut spec = MouseEvSpec {
        ctor: "PointerEvent",
        ev_type: "pointerout",
        x,
        y,
        button: 0,
        buttons: 0,
        detail: 0,
        mods,
    };
    if let Some(pid) = prev_id
        && let Some(old_el) = wrap_node(scope, pid)
    {
        let _ = dispatch_mouse_ev(scope, old_el, &spec);
        spec.ctor = "MouseEvent";
        spec.ev_type = "mouseout";
        let _ = dispatch_mouse_ev(scope, old_el, &spec);
    }
    let new_chain = new_id.map(|id| ancestor_ids(scope, id)).unwrap_or_default();
    let prev_ids: Vec<NodeId> = prev_chain.into_iter().map(NodeId::from_raw).collect();
    let _ = with_dom_mut(scope, |dom| {
        set_hovered_element(
            dom,
            &prev_ids,
            prev_id.map(NodeId::from_raw),
            new_id.map(NodeId::from_raw),
        );
    });
    mark_layout_dirty(scope);
    with_input_state(scope, |st| {
        st.hovered_node_id = new_id;
        st.hovered_chain = new_chain;
    });
    spec.ctor = "PointerEvent";
    spec.ev_type = "pointerover";
    let _ = dispatch_mouse_ev(scope, target, &spec);
    spec.ctor = "MouseEvent";
    spec.ev_type = "mouseover";
    let _ = dispatch_mouse_ev(scope, target, &spec);
}

fn focus_target_or_ancestor(scope: &mut v8::PinScope, target: v8::Local<v8::Object>) {
    let focusable = find_closest(
        scope,
        target,
        "input, textarea, select, button, a[href], [tabindex], [contenteditable='true'], [contenteditable='']",
    );
    let next_id = focusable.and_then(|el| try_node_id(scope, el.into()));
    flush_dirty_input_change(scope, next_id);

    if let Some(el) = focusable {
        let yes = v8::Boolean::new(scope, true);
        set_private(scope, el, PRIV_ELEMENT_TYPED, yes.into());
        hydrate_inline_handlers(scope, el, "focus", false);
        hydrate_inline_handlers(scope, el, "focusin", true);
        call_noargs(scope, el, "focus");
    } else {
        let global = scope.get_current_context().global(scope);
        if let Some(active) = get_prop(scope, global, "document")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|d| get_prop(scope, d, "activeElement"))
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            hydrate_inline_handlers(scope, active, "blur", false);
            hydrate_inline_handlers(scope, active, "focusout", true);
            call_noargs(scope, active, "blur");
        }
    }
}

pub(super) fn submit_form(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    submitter: Option<v8::Local<v8::Object>>,
) {
    let form = get_prop(scope, el, "form")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .or_else(|| find_closest(scope, el, "form"));
    let Some(form) = form else { return };
    hydrate_inline_handlers(scope, form, "submit", true);
    if let Some(rs) = get_prop(scope, form, "requestSubmit")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let ok = match submitter {
            Some(s) => rs.call(tc, form.into(), &[s.into()]).is_some(),
            None => rs.call(tc, form.into(), &[]).is_some(),
        };
        if ok && !tc.has_caught() {
            return;
        }
    }
    call_noargs(scope, form, "submit");
}

pub(super) fn activate_default_click(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    allow_label: bool,
) {
    let tag = tag_upper(scope, el);
    if tag == "INPUT" {
        if is_disabled(scope, el) {
            return;
        }
        let ty = get_prop(scope, el, "type")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default()
            .to_ascii_lowercase();
        match ty.as_str() {
            "checkbox" => {
                let checked =
                    get_prop(scope, el, "checked").is_some_and(|v| v.boolean_value(scope));
                set_bool(scope, el, "checked", !checked);
                fire_input_and_change(scope, el);
                return;
            }
            "radio" => {
                if !get_prop(scope, el, "checked").is_some_and(|v| v.boolean_value(scope)) {
                    set_bool(scope, el, "checked", true);
                    fire_input_and_change(scope, el);
                }
                return;
            }
            "submit" | "image" => {
                submit_form(scope, el, Some(el));
                return;
            }
            _ => {}
        }
    }

    if let Some(btn) = find_closest(scope, el, "button") {
        if !is_disabled(scope, btn) {
            let bty = get_prop(scope, btn, "type")
                .and_then(|v| to_rust_string(scope, v))
                .unwrap_or_else(|| "submit".to_string())
                .to_ascii_lowercase();
            if bty.is_empty() || bty == "submit" {
                submit_form(scope, btn, Some(btn));
            }
        }
        return;
    }

    if allow_label && let Some(label) = find_closest(scope, el, "label") {
        let target_ctrl =
            if let Some(for_id) = get_attr_str(scope, label, "for").filter(|s| !s.is_empty()) {
                let global = scope.get_current_context().global(scope);
                get_prop(scope, global, "document")
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                    .and_then(|doc| {
                        let gbi = get_prop(scope, doc, "getElementById")
                            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
                        let id_v = v8_str(scope, &for_id)?;
                        v8::tc_scope!(let tc, scope);
                        gbi.call(tc, doc.into(), &[id_v.into()])
                            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                    })
            } else {
                get_prop(scope, label, "querySelector")
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                    .and_then(|qs| {
                        let sel = v8_str(scope, "input, textarea, select, button")?;
                        v8::tc_scope!(let tc, scope);
                        qs.call(tc, label.into(), &[sel.into()])
                            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                    })
            };
        if let Some(ctrl) = target_ctrl
            && !is_disabled(scope, ctrl)
        {
            let yes = v8::Boolean::new(scope, true);
            set_private(scope, ctrl, PRIV_ELEMENT_TYPED, yes.into());
            call_noargs(scope, ctrl, "focus");
            activate_default_click(scope, ctrl, false);
            return;
        }
    }

    if let Some(anchor) = find_closest(scope, el, "a[href]")
        && let Some(href) = get_attr_str(scope, anchor, "href")
    {
        let trimmed = href.trim();
        if trimmed.is_empty() || trimmed.to_ascii_lowercase().starts_with("javascript:") {
            return;
        }
        if let Some(dl) = get_attr_str(scope, anchor, "download") {
            crate::page_files::trigger_anchor_download(scope, trimmed, &dl);
            return;
        }
        let global = scope.get_current_context().global(scope);
        if let Some(loc) = get_prop(scope, global, "location")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            if trimmed.starts_with('#') {
                set_str(scope, loc, "hash", trimmed);
            } else if let Some(assign) = get_prop(scope, loc, "assign")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                && let Some(arg) = v8_str(scope, trimmed)
            {
                v8::tc_scope!(let tc, scope);
                let _ = assign.call(tc, loc.into(), &[arg.into()]);
            }
        }
    }
}

fn cdp_button_to_dom(button: Option<&str>) -> (i32, i32) {
    match button.unwrap_or("none") {
        "left" => (0, 1),
        "middle" => (1, 4),
        "right" => (2, 2),
        "back" => (3, 8),
        "forward" => (4, 16),
        _ => (-1, 0),
    }
}

/// Instant native `Input.dispatchMouseEvent` (ZERO artificial sleeps).
pub fn dispatch_mouse_event(page: &mut Page, params: &MouseEventParams) -> Result<(), HostError> {
    if !params.x.is_finite() || !params.y.is_finite() {
        return Err(HostError::InvalidConfig(
            "mouse coordinates must be finite numbers".into(),
        ));
    }
    page.pause_ambient_humanize();
    let mods = ModFlags::from_cdp(params.modifiers);
    let (dom_btn, btn_bit) = cdp_button_to_dom(params.button.as_deref());

    page.event_loop.runtime_mut().with_scope(|scope| {
        let Some(target) = hit_test_element_at_point(scope, params.x, params.y) else {
            return Ok(());
        };
        with_input_state(scope, |st| {
            st.mouse_x = params.x;
            st.mouse_y = params.y;
        });

        match params.event_type.as_str() {
            "mouseMoved" => {
                let buttons = params
                    .buttons
                    .unwrap_or_else(|| with_input_state(scope, |st| st.buttons));
                update_hover_target(scope, target, params.x, params.y, mods);
                let mut spec = MouseEvSpec {
                    ctor: "PointerEvent",
                    ev_type: "pointermove",
                    x: params.x,
                    y: params.y,
                    button: -1,
                    buttons,
                    detail: 0,
                    mods,
                };
                let _ = dispatch_mouse_ev(scope, target, &spec);
                spec.ctor = "MouseEvent";
                spec.ev_type = "mousemove";
                spec.button = 0;
                let _ = dispatch_mouse_ev(scope, target, &spec);
            }
            "mousePressed" => {
                let btn = if dom_btn >= 0 { dom_btn } else { 0 };
                let bit = if btn_bit > 0 { btn_bit } else { 1 };
                let buttons = params.buttons.unwrap_or_else(|| {
                    with_input_state(scope, |st| {
                        st.buttons |= bit;
                        st.buttons
                    })
                });
                let detail = params.click_count.unwrap_or(1).max(1);
                let tid = try_node_id(scope, target.into());
                with_input_state(scope, |st| {
                    st.buttons = buttons;
                    st.pressed_node_id = tid;
                    st.pressed_button = btn;
                });
                update_hover_target(scope, target, params.x, params.y, mods);
                let mut spec = MouseEvSpec {
                    ctor: "PointerEvent",
                    ev_type: "pointerdown",
                    x: params.x,
                    y: params.y,
                    button: btn,
                    buttons,
                    detail,
                    mods,
                };
                let _ = dispatch_mouse_ev(scope, target, &spec);
                spec.ctor = "MouseEvent";
                spec.ev_type = "mousedown";
                let prevented = dispatch_mouse_ev(scope, target, &spec);
                if btn == 0 && !prevented {
                    focus_target_or_ancestor(scope, target);
                }
            }
            "mouseReleased" => {
                let btn = if dom_btn >= 0 { dom_btn } else { 0 };
                let bit = if btn_bit > 0 { btn_bit } else { 1 };
                let (buttons, pressed_id, pressed_btn) = with_input_state(scope, |st| {
                    st.buttons &= !bit;
                    let b = params.buttons.unwrap_or(st.buttons);
                    st.buttons = b;
                    let pb = st.pressed_button;
                    st.pressed_button = -1;
                    (b, st.pressed_node_id.take(), pb)
                });
                let detail = params.click_count.unwrap_or(1).max(1);
                let mut spec = MouseEvSpec {
                    ctor: "PointerEvent",
                    ev_type: "pointerup",
                    x: params.x,
                    y: params.y,
                    button: btn,
                    buttons,
                    detail,
                    mods,
                };
                let _ = dispatch_mouse_ev(scope, target, &spec);
                spec.ctor = "MouseEvent";
                spec.ev_type = "mouseup";
                let _ = dispatch_mouse_ev(scope, target, &spec);

                if btn == 0
                    && pressed_btn == 0
                    && let Some(pid) = pressed_id
                {
                    let cur_id = try_node_id(scope, target.into());
                    let click_target = match cur_id {
                        Some(b) => lowest_common_ancestor(scope, pid, b)
                            .and_then(|id| wrap_node(scope, id))
                            .unwrap_or(target),
                        None => target,
                    };
                    spec.ev_type = "click";
                    spec.button = 0;
                    if !dispatch_mouse_ev(scope, click_target, &spec) {
                        activate_default_click(scope, click_target, true);
                    }
                    if detail == 2 {
                        spec.ev_type = "dblclick";
                        let _ = dispatch_mouse_ev(scope, click_target, &spec);
                    }
                } else if btn == 2 {
                    spec.ev_type = "contextmenu";
                    spec.button = 2;
                    let _ = dispatch_mouse_ev(scope, target, &spec);
                }
            }
            "mouseWheel" => {
                let global = scope.get_current_context().global(scope);
                let init = v8::Object::new(scope);
                set_bool(scope, init, "bubbles", true);
                set_bool(scope, init, "cancelable", true);
                if let Some(k) = v8_str(scope, "view") {
                    let _ = init.set(scope, k.into(), global.into());
                }
                set_i32(scope, init, "clientX", params.x.round() as i32);
                set_i32(scope, init, "clientY", params.y.round() as i32);
                set_f64(scope, init, "deltaX", params.delta_x);
                set_f64(scope, init, "deltaY", params.delta_y);
                set_i32(scope, init, "deltaMode", 0);
                let prevented = construct_event(scope, "WheelEvent", "wheel", init)
                    .map(|ev| {
                        dispatch_cdp_event(scope, target, ev, "wheel", true);
                        is_default_prevented(scope, ev)
                    })
                    .unwrap_or(false);
                if !prevented {
                    apply_wheel_scroll(scope, target, params.delta_x, params.delta_y);
                }
            }
            other => {
                return Err(HostError::InvalidConfig(format!(
                    "unsupported mouse event type '{other}'"
                )));
            }
        }
        Ok(())
    })
}
