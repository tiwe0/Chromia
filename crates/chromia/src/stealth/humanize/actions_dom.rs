//! Low-level V8 DOM event construction, editable value manipulation, and
//! default click/form activation helpers for [`super::actions`].
//!
//! Pure-Rust V8 helpers (zero JS `eval`, zero `unsafe`, zero `#[allow(`, zero
//! `v8::Global`).

use super::actions::ScrollMetrics;
use super::events::{
    construct_event, dispatch_trusted, set_bool, set_f64, set_i32, set_str, set_val, viewport_size,
};
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::events::new_event;
use deno_core::v8;

/// Parameter bundle for [`build_pointer_or_mouse_event`].
pub(super) struct PointerMouseSpec<'a> {
    pub(super) ctor: &'a str,
    pub(super) ev_type: &'a str,
    pub(super) cx: i32,
    pub(super) cy: i32,
    pub(super) button: i32,
    pub(super) buttons: i32,
    pub(super) detail: i32,
    pub(super) bubbles: bool,
    pub(super) cancelable: bool,
}

pub(super) fn dispatch_pm_related<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
    spec: &PointerMouseSpec<'_>,
    related_target: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let Some(ev) = build_pointer_or_mouse_event(scope, global, spec, related_target) else {
        return false;
    };
    dispatch_trusted(scope, target, ev);
    is_default_prevented(scope, ev)
}

pub(super) fn dispatch_pm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    target: v8::Local<'s, v8::Object>,
    spec: &PointerMouseSpec<'_>,
) -> bool {
    dispatch_pm_related(scope, global, target, spec, None)
}

fn build_pointer_or_mouse_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    global: v8::Local<'s, v8::Object>,
    spec: &PointerMouseSpec<'_>,
    related_target: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let init = v8::Object::new(scope);
    set_bool(scope, init, "bubbles", spec.bubbles);
    set_bool(scope, init, "cancelable", spec.cancelable);
    set_val(scope, init, "view", global.into());
    if let Some(rt) = related_target {
        set_val(scope, init, "relatedTarget", rt.into());
    }
    set_i32(scope, init, "clientX", spec.cx);
    set_i32(scope, init, "clientY", spec.cy);
    set_i32(scope, init, "screenX", spec.cx);
    set_i32(scope, init, "screenY", spec.cy.saturating_add(90));
    set_i32(scope, init, "button", spec.button);
    set_i32(scope, init, "buttons", spec.buttons);
    set_i32(scope, init, "detail", spec.detail);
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
    construct_event(scope, spec.ctor, spec.ev_type, init)
}

/// Active modifier bitflags & repeat state for [`dispatch_keyboard_event_ex`].
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct KeyModFlags {
    pub(super) ctrl: bool,
    pub(super) shift: bool,
    pub(super) alt: bool,
    pub(super) meta: bool,
    pub(super) repeat: bool,
}

pub(super) fn dispatch_keyboard_event_ex(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    key: &str,
    code: &str,
    key_code: i32,
    mods: KeyModFlags,
) -> bool {
    let init = v8::Object::new(scope);
    set_str(scope, init, "key", key);
    set_str(scope, init, "code", code);
    set_i32(scope, init, "keyCode", key_code);
    set_i32(scope, init, "which", key_code);
    if ev_type == "keypress" {
        set_i32(scope, init, "charCode", key_code);
    }
    set_bool(scope, init, "ctrlKey", mods.ctrl);
    set_bool(scope, init, "shiftKey", mods.shift);
    set_bool(scope, init, "altKey", mods.alt);
    set_bool(scope, init, "metaKey", mods.meta);
    set_bool(scope, init, "repeat", mods.repeat);
    set_bool(scope, init, "bubbles", true);
    set_bool(scope, init, "cancelable", true);
    if let Some(ev) = construct_event(scope, "KeyboardEvent", ev_type, init) {
        dispatch_trusted(scope, target, ev);
        return is_default_prevented(scope, ev);
    }
    false
}

pub(super) fn dispatch_keyboard_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    key: &str,
    code: &str,
    key_code: i32,
) -> bool {
    dispatch_keyboard_event_ex(
        scope,
        target,
        ev_type,
        key,
        code,
        key_code,
        KeyModFlags::default(),
    )
}

pub(super) fn dispatch_input_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
    input_type: &str,
    data: Option<&str>,
    cancelable: bool,
) -> bool {
    let init = v8::Object::new(scope);
    set_bool(scope, init, "bubbles", true);
    set_bool(scope, init, "cancelable", cancelable);
    set_str(scope, init, "inputType", input_type);
    if let Some(d) = data {
        set_str(scope, init, "data", d);
    }
    let ev = construct_event(scope, "InputEvent", ev_type, init)
        .or_else(|| new_event(scope, ev_type, true, cancelable));
    if let Some(ev) = ev {
        dispatch_trusted(scope, target, ev);
        return is_default_prevented(scope, ev);
    }
    false
}

pub(super) fn is_default_prevented(scope: &mut v8::PinScope, ev: v8::Local<v8::Object>) -> bool {
    get_prop(scope, ev, "defaultPrevented").is_some_and(|v| v.boolean_value(scope))
}

pub(super) fn is_active_element(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    let global = scope.get_current_context().global(scope);
    get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|doc| get_prop(scope, doc, "activeElement"))
        .is_some_and(|ae| ae.strict_equals(el.into()))
}

pub(super) fn read_bounding_rect(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
) -> (f64, f64, f64, f64) {
    let Some(fn_val) = get_prop(scope, el, "getBoundingClientRect")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return (0.0, 0.0, 40.0, 20.0);
    };
    v8::tc_scope!(let tc, scope);
    let Some(rect) = fn_val
        .call(tc, el.into(), &[])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return (0.0, 0.0, 40.0, 20.0);
    };
    let x = num_prop(tc, rect, "left").unwrap_or(0.0);
    let y = num_prop(tc, rect, "top").unwrap_or(0.0);
    let w = num_prop(tc, rect, "width").unwrap_or(0.0);
    let h = num_prop(tc, rect, "height").unwrap_or(0.0);
    (x, y, w, h)
}

pub(super) fn num_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
) -> Option<f64> {
    get_prop(scope, obj, name)
        .and_then(|v| v.number_value(scope))
        .filter(|v| v.is_finite())
}

pub(super) fn set_num_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    val: f64,
) {
    if let Some(k) = v8_str(scope, name) {
        let nv = v8::Number::new(scope, val);
        v8::tc_scope!(let tc, scope);
        let _ = obj.set(tc, k.into(), nv.into());
    }
}

pub(super) fn call_method_noargs(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, name: &str) {
    if let Some(f) =
        get_prop(scope, obj, name).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let _ = f.call(tc, obj.into(), &[]);
    }
}

pub(super) fn focus_if_focusable(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    tag_name: &str,
) {
    let focusable_tag = matches!(
        tag_name.to_ascii_uppercase().as_str(),
        "INPUT" | "TEXTAREA" | "SELECT" | "BUTTON" | "A"
    );
    let has_tabindex = get_prop(scope, el, "hasAttribute")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|f| {
            let k = v8_str(scope, "tabindex")?;
            v8::tc_scope!(let tc, scope);
            f.call(tc, el.into(), &[k.into()])
                .map(|v| v.boolean_value(tc))
        })
        .unwrap_or(false);
    let content_editable = is_content_editable(scope, el);
    if focusable_tag || has_tabindex || content_editable {
        call_method_noargs(scope, el, "focus");
    }
}

fn is_fieldset_disableable_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_uppercase().as_str(),
        "BUTTON" | "INPUT" | "SELECT" | "TEXTAREA" | "FIELDSET" | "OPTGROUP" | "OPTION"
    )
}

fn has_disabled_state(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_prop(scope, el, "disabled").is_some_and(|v| v.boolean_value(scope))
        || get_attr_string(scope, el, "disabled").is_some()
}

fn is_first_legend_child(
    scope: &mut v8::PinScope,
    fieldset: v8::Local<v8::Object>,
    child: v8::Local<v8::Object>,
) -> bool {
    let mut cur = get_prop(scope, fieldset, "firstElementChild")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    for _ in 0..10_000 {
        let Some(sib) = cur else { break };
        let tag = get_prop(scope, sib, "tagName")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        if tag.eq_ignore_ascii_case("LEGEND") {
            return sib.strict_equals(child.into());
        }
        cur = get_prop(scope, sib, "nextElementSibling")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    }
    false
}

/// Return `true` iff form control `el` is disabled directly or via an enclosing
/// `<fieldset disabled>` ancestor (respecting HTML5's first-`<legend>` child
/// exemption).
pub(super) fn is_control_disabled(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    if get_prop(scope, el, "disabled").is_some_and(|v| v.boolean_value(scope)) {
        return true;
    }
    let tag = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if !is_fieldset_disableable_tag(&tag) {
        return false;
    }
    if get_attr_string(scope, el, "disabled").is_some() {
        return true;
    }
    let mut child = el;
    for _ in 0..10_000 {
        let Some(parent) = get_prop(scope, child, "parentElement")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            break;
        };
        let parent_tag = get_prop(scope, parent, "tagName")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        if parent_tag.eq_ignore_ascii_case("FIELDSET")
            && has_disabled_state(scope, parent)
            && !is_first_legend_child(scope, parent, child)
        {
            return true;
        }
        child = parent;
    }
    false
}

pub(super) fn is_control_readonly(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_prop(scope, el, "readOnly").is_some_and(|v| v.boolean_value(scope))
}

fn is_labelable_tag(tag_name: &str) -> bool {
    matches!(
        tag_name.to_ascii_uppercase().as_str(),
        "INPUT" | "TEXTAREA" | "SELECT" | "BUTTON" | "METER" | "OUTPUT" | "PROGRESS"
    )
}

pub(super) fn perform_default_click_activation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    tag_name: &str,
) {
    perform_default_click_activation_inner(scope, el, tag_name, true);
}

fn perform_default_click_activation_inner<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    tag_name: &str,
    allow_label_redirect: bool,
) {
    let upper = tag_name.to_ascii_uppercase();
    if upper == "INPUT" {
        if is_control_disabled(scope, el) {
            return;
        }
        let input_type = get_prop(scope, el, "type")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default()
            .to_ascii_lowercase();
        match input_type.as_str() {
            "checkbox" => {
                let checked =
                    get_prop(scope, el, "checked").is_some_and(|v| v.boolean_value(scope));
                if let Some(k) = v8_str(scope, "checked") {
                    let next = v8::Boolean::new(scope, !checked);
                    let _ = el.set(scope, k.into(), next.into());
                }
                fire_input_and_change(scope, el);
                return;
            }
            "radio" => {
                let was_checked =
                    get_prop(scope, el, "checked").is_some_and(|v| v.boolean_value(scope));
                if !was_checked {
                    if let Some(k) = v8_str(scope, "checked") {
                        let yes = v8::Boolean::new(scope, true);
                        let _ = el.set(scope, k.into(), yes.into());
                    }
                    fire_input_and_change(scope, el);
                }
                return;
            }
            "submit" | "image" => {
                let _ = submit_enclosing_form(scope, el, Some(el));
                return;
            }
            _ => {}
        }
    } else if upper == "BUTTON" {
        if is_control_disabled(scope, el) {
            return;
        }
        let btn_type = get_prop(scope, el, "type")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_else(|| "submit".to_string())
            .to_ascii_lowercase();
        if btn_type.is_empty() || btn_type == "submit" {
            let _ = submit_enclosing_form(scope, el, Some(el));
            return;
        }
    } else if upper == "LABEL"
        && allow_label_redirect
        && let Some(target) = resolve_label_control(scope, el)
    {
        if !is_control_disabled(scope, target) {
            let target_tag = get_prop(scope, target, "tagName")
                .and_then(|v| to_rust_string(scope, v))
                .unwrap_or_default();
            call_method_noargs(scope, target, "focus");
            perform_default_click_activation_inner(scope, target, &target_tag, false);
        }
        return;
    }

    // Anchor activation (direct <a> or ancestor <a href="..."> via el.closest).
    if let Some(anchor) = find_closest(scope, el, "a:any-link")
        && let Some(href) = get_attr_string(scope, anchor, "href")
            .or_else(|| get_attr_string(scope, anchor, "xlink:href"))
    {
        let trimmed = href.trim();
        if !trimmed.is_empty() && !trimmed.to_ascii_lowercase().starts_with("javascript:") {
            if let Some(dl_attr) = get_attr_string(scope, anchor, "download") {
                crate::page_files::trigger_anchor_download(scope, trimmed, &dl_attr);
                return;
            }
            let global = scope.get_current_context().global(scope);
            if let Some(loc) = get_prop(scope, global, "location")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            {
                if trimmed.starts_with('#') {
                    if let (Some(k), Some(v)) = (v8_str(scope, "hash"), v8_str(scope, trimmed)) {
                        v8::tc_scope!(let tc, scope);
                        let _ = loc.set(tc, k.into(), v.into());
                    }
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
}

pub(super) fn fire_input_and_change(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) {
    if let Some(ev) = new_event(scope, "input", true, false) {
        dispatch_trusted(scope, el, ev);
    }
    if let Some(ev) = new_event(scope, "change", true, false) {
        dispatch_trusted(scope, el, ev);
    }
}

fn resolve_label_control<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    label: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(for_id) = get_attr_string(scope, label, "for").filter(|s| !s.is_empty()) {
        let global = scope.get_current_context().global(scope);
        let doc = get_prop(scope, global, "document")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
        let by_id = get_prop(scope, doc, "getElementById")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
        let id_v8 = v8_str(scope, &for_id)?;
        v8::tc_scope!(let tc, scope);
        let target = by_id
            .call(tc, doc.into(), &[id_v8.into()])
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
        let tag = get_prop(tc, target, "tagName")
            .and_then(|v| to_rust_string(tc, v))
            .unwrap_or_default();
        return is_labelable_tag(&tag).then_some(target);
    }
    let qs = get_prop(scope, label, "querySelector")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let sel = v8_str(scope, "input, textarea, select, button")?;
    v8::tc_scope!(let tc, scope);
    qs.call(tc, label.into(), &[sel.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn find_closest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    selector: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let closest =
        get_prop(scope, el, "closest").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let sel = v8_str(scope, selector)?;
    v8::tc_scope!(let tc, scope);
    closest
        .call(tc, el.into(), &[sel.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn get_attr_string(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    name: &str,
) -> Option<String> {
    let get_attr = get_prop(scope, el, "getAttribute")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let k = v8_str(scope, name)?;
    v8::tc_scope!(let tc, scope);
    let val = get_attr.call(tc, el.into(), &[k.into()])?;
    if val.is_null_or_undefined() {
        return None;
    }
    to_rust_string(tc, val)
}

pub(super) fn submit_enclosing_form<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    submitter: Option<v8::Local<'s, v8::Object>>,
) -> bool {
    let form = get_prop(scope, el, "form")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .or_else(|| find_closest(scope, el, "form"));
    let Some(form) = form else {
        return false;
    };
    if let Some(req_submit) = get_prop(scope, form, "requestSubmit")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let ok = match submitter {
            Some(sub) => req_submit.call(tc, form.into(), &[sub.into()]).is_some(),
            None => req_submit.call(tc, form.into(), &[]).is_some(),
        };
        if ok && !tc.has_caught() {
            return true;
        }
    }
    if let Some(submit_fn) =
        get_prop(scope, form, "submit").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let _ = submit_fn.call(tc, form.into(), &[]);
        return !tc.has_caught();
    }
    false
}

pub(super) fn is_content_editable(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> bool {
    get_prop(scope, el, "isContentEditable").is_some_and(|v| v.boolean_value(scope))
}

pub(super) fn read_editable_value(scope: &mut v8::PinScope, el: v8::Local<v8::Object>) -> String {
    let tag = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    if tag.eq_ignore_ascii_case("input") || tag.eq_ignore_ascii_case("textarea") {
        return get_prop(scope, el, "value")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
    }
    if is_content_editable(scope, el) {
        return get_prop(scope, el, "textContent")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
    }
    get_prop(scope, el, "value")
        .filter(|v| !v.is_undefined())
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default()
}

/// Update an editable element's value via the prototype `value` descriptor
/// setter (so React's `inputValueTracking` detects the mutation on the
/// subsequent trusted `InputEvent('input')`), or `textContent` for
/// `[contenteditable]`.
pub(super) fn set_editable_value(scope: &mut v8::PinScope, el: v8::Local<v8::Object>, next: &str) {
    let tag = get_prop(scope, el, "tagName")
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let proto_ctor = if tag.eq_ignore_ascii_case("input") {
        Some("HTMLInputElement")
    } else if tag.eq_ignore_ascii_case("textarea") {
        Some("HTMLTextAreaElement")
    } else {
        None
    };

    if let Some(ctor_name) = proto_ctor {
        if invoke_proto_value_setter(scope, el, ctor_name, next) {
            return;
        }
        if let (Some(k), Some(v)) = (v8_str(scope, "value"), v8_str(scope, next)) {
            v8::tc_scope!(let tc, scope);
            let _ = el.set(tc, k.into(), v.into());
        }
        return;
    }

    if is_content_editable(scope, el) {
        if let (Some(k), Some(v)) = (v8_str(scope, "textContent"), v8_str(scope, next)) {
            v8::tc_scope!(let tc, scope);
            let _ = el.set(tc, k.into(), v.into());
        }
    } else if let (Some(k), Some(v)) = (v8_str(scope, "value"), v8_str(scope, next)) {
        v8::tc_scope!(let tc, scope);
        let _ = el.set(tc, k.into(), v.into());
    }
}

pub(super) fn invoke_proto_value_setter(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    ctor_name: &str,
    next: &str,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(obj_ctor) =
        get_prop(scope, global, "Object").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(get_desc) = get_prop(scope, obj_ctor, "getOwnPropertyDescriptor")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return false;
    };
    let Some(proto) = get_prop(scope, global, ctor_name)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(val_k) = v8_str(scope, "value") else {
        return false;
    };
    let Some(next_v8) = v8_str(scope, next) else {
        return false;
    };
    v8::tc_scope!(let tc, scope);
    let Some(desc) = get_desc
        .call(tc, obj_ctor.into(), &[proto.into(), val_k.into()])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return false;
    };
    let Some(setter) =
        get_prop(tc, desc, "set").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return false;
    };
    setter.call(tc, el.into(), &[next_v8.into()]).is_some() && !tc.has_caught()
}

pub(super) fn read_scroll_metrics_for(
    scope: &mut v8::PinScope,
    target: Option<v8::Local<v8::Object>>,
) -> ScrollMetrics {
    if let Some(el) = target {
        let scroll_x = num_prop(scope, el, "scrollLeft").unwrap_or(0.0);
        let scroll_y = num_prop(scope, el, "scrollTop").unwrap_or(0.0);
        let scroll_h = num_prop(scope, el, "scrollHeight").unwrap_or(0.0);
        let client_h = num_prop(scope, el, "clientHeight").unwrap_or(0.0);
        return ScrollMetrics {
            scroll_x,
            scroll_y,
            max_scroll_y: (scroll_h - client_h).max(0.0),
        };
    }
    let global = scope.get_current_context().global(scope);
    let (_, vh) = viewport_size(scope);
    let scroll_x = num_prop(scope, global, "scrollX").unwrap_or(0.0);
    let scroll_y = num_prop(scope, global, "scrollY").unwrap_or(0.0);
    let doc_h = get_prop(scope, global, "document")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .map(|doc| {
            let de_h = get_prop(scope, doc, "documentElement")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .and_then(|de| num_prop(scope, de, "scrollHeight"))
                .unwrap_or(0.0);
            let body_h = get_prop(scope, doc, "body")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .and_then(|b| num_prop(scope, b, "scrollHeight"))
                .unwrap_or(0.0);
            de_h.max(body_h)
        })
        .unwrap_or(0.0);
    ScrollMetrics {
        scroll_x,
        scroll_y,
        max_scroll_y: (doc_h - vh).max(0.0),
    }
}

pub(super) fn char_to_keycode(c: char) -> i32 {
    match c {
        '\n' | '\r' => 13,
        '\t' => 9,
        ' ' => 32,
        'a'..='z' => c.to_ascii_uppercase() as i32,
        'A'..='Z' | '0'..='9' => c as i32,
        _ => c as i32,
    }
}
