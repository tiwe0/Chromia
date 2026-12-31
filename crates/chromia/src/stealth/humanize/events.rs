//! Native V8 event synthesis, behavioral tap recording
//! (`globalThis.__bo_input_events`), and unref'd background timer scheduling
//! helpers for [`super`].

use super::HumanizeState;
use crate::js_runtime::webidl::builder::{get_private, get_prop, set_private, v8_str};
use crate::js_runtime::webidl::events::{dispatch_event_on, mark_event_trusted, new_event};
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

pub(super) const PRIV_INPUT_EVENTS_TAP: &str = "__chromia_input_events_tap__";

pub(super) fn current_now_ms(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    if let Some(perf) = get_prop(scope, global, "performance")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && let Some(now_fn) =
            get_prop(scope, perf, "now").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        if let Some(n) = now_fn
            .call(tc, perf.into(), &[])
            .and_then(|v| v.number_value(tc))
            .filter(|v| v.is_finite())
        {
            return n;
        }
    }
    if let Some(date_ctor) =
        get_prop(scope, global, "Date").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && let Some(now_fn) = get_prop(scope, date_ctor, "now")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        if let Some(n) = now_fn
            .call(tc, date_ctor.into(), &[])
            .and_then(|v| v.number_value(tc))
            .filter(|v| v.is_finite())
        {
            return n;
        }
    }
    0.0
}

pub(super) fn elapsed_rel_ms(scope: &mut v8::PinScope) -> i32 {
    let now = current_now_ms(scope);
    let t0 = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope)
        .map(|rc| rc.borrow().t0_ms)
        .unwrap_or(0.0);
    (now - t0).round() as i32
}

pub(super) fn set_i32(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: i32) {
    if let Some(ks) = v8_str(scope, k) {
        let nv = v8::Integer::new(scope, v);
        let _ = obj.create_data_property(scope, ks.into(), nv.into());
    }
}

pub(super) fn set_f64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: f64) {
    if let Some(ks) = v8_str(scope, k) {
        let nv = v8::Number::new(scope, v);
        let _ = obj.create_data_property(scope, ks.into(), nv.into());
    }
}

pub(super) fn set_bool(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: bool) {
    if let Some(ks) = v8_str(scope, k) {
        let bv = v8::Boolean::new(scope, v);
        let _ = obj.create_data_property(scope, ks.into(), bv.into());
    }
}

pub(super) fn set_str(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, k: &str, v: &str) {
    if let (Some(ks), Some(vs)) = (v8_str(scope, k), v8_str(scope, v)) {
        let _ = obj.create_data_property(scope, ks.into(), vs.into());
    }
}

pub(super) fn set_val(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    k: &str,
    v: v8::Local<v8::Value>,
) {
    if let Some(ks) = v8_str(scope, k) {
        let _ = obj.create_data_property(scope, ks.into(), v);
    }
}

pub(super) fn get_doc_and_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let global = scope.get_current_context().global(scope);
    let doc_val = get_prop(scope, global, "document")?;
    let doc = v8::Local::<v8::Object>::try_from(doc_val).ok()?;
    let body_val = get_prop(scope, doc, "body")
        .filter(|v| v.is_object())
        .or_else(|| get_prop(scope, doc, "documentElement"))?;
    let body = v8::Local::<v8::Object>::try_from(body_val).ok()?;
    Some((doc, body))
}

pub(super) fn viewport_size(scope: &mut v8::PinScope) -> (f64, f64) {
    let global = scope.get_current_context().global(scope);
    let vw = get_prop(scope, global, "innerWidth")
        .and_then(|v| v.number_value(scope))
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1920.0);
    let vh = get_prop(scope, global, "innerHeight")
        .and_then(|v| v.number_value(scope))
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1080.0);
    (vw.max(200.0), vh.max(200.0))
}

pub(super) fn get_or_create_tap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_INPUT_EVENTS_TAP)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let tap = v8::Object::new(scope);
    for arr_k in ["mouse", "key", "touch", "scroll"] {
        let arr = v8::Array::new(scope, 0);
        set_val(scope, tap, arr_k, arr.into());
    }
    let counters = v8::Object::new(scope);
    for ck in ["key", "mouse", "touch", "scroll", "accel"] {
        set_i32(scope, counters, ck, 0);
    }
    set_val(scope, tap, "counters", counters.into());
    set_private(scope, global, PRIV_INPUT_EVENTS_TAP, tap.into());
    Some(tap)
}

fn bump_counter(scope: &mut v8::PinScope, tap: v8::Local<v8::Object>, name: &str) {
    let Some(counters) =
        get_prop(scope, tap, "counters").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let cur = get_prop(scope, counters, name)
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    if let Some(k) = v8_str(scope, name) {
        let next = v8::Integer::new(scope, cur.saturating_add(1));
        let _ = counters.set(scope, k.into(), next.into());
    }
}

fn push_capped(
    scope: &mut v8::PinScope,
    tap: v8::Local<v8::Object>,
    bucket: &str,
    cap: u32,
    entry: v8::Local<v8::Object>,
) {
    let Some(arr) =
        get_prop(scope, tap, bucket).and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    else {
        return;
    };
    let len = arr.length();
    if len < cap {
        let _ = arr.set_index(scope, len, entry.into());
    }
}

pub(super) fn record_mouse_entry(
    scope: &mut v8::PinScope,
    x: i32,
    y: i32,
    t_ms: i32,
    kind: i32,
    button: i32,
) {
    let Some(tap) = get_or_create_tap(scope) else {
        return;
    };
    let entry = v8::Object::new(scope);
    set_i32(scope, entry, "x", x);
    set_i32(scope, entry, "y", y);
    set_i32(scope, entry, "t", t_ms);
    set_i32(scope, entry, "kind", kind);
    set_i32(scope, entry, "button", button);
    push_capped(scope, tap, "mouse", 200, entry);
    bump_counter(scope, tap, "mouse");
}

pub(super) fn record_key_entry(scope: &mut v8::PinScope, code: &str, kind: i32) {
    let Some(tap) = get_or_create_tap(scope) else {
        return;
    };
    let t_ms = elapsed_rel_ms(scope);
    let entry = v8::Object::new(scope);
    set_str(scope, entry, "code", code);
    set_i32(scope, entry, "t", t_ms);
    set_i32(scope, entry, "kind", kind);
    push_capped(scope, tap, "key", 200, entry);
    bump_counter(scope, tap, "key");
}

pub(super) fn record_scroll_entry(scope: &mut v8::PinScope, dy: i32) {
    let Some(tap) = get_or_create_tap(scope) else {
        return;
    };
    let t_ms = elapsed_rel_ms(scope);
    let entry = v8::Object::new(scope);
    set_i32(scope, entry, "dy", dy);
    set_i32(scope, entry, "t", t_ms);
    push_capped(scope, tap, "scroll", 100, entry);
    bump_counter(scope, tap, "scroll");
}

pub(super) fn sync_last_pos(scope: &mut v8::PinScope, x: f64, y: f64) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<HumanizeState>(scope) {
        rc.borrow_mut().last_pos = Some((x, y));
    }
    if let Some(tap) = get_or_create_tap(scope) {
        let pos = v8::Array::new(scope, 2);
        let vx = v8::Number::new(scope, x);
        let vy = v8::Number::new(scope, y);
        let _ = pos.set_index(scope, 0, vx.into());
        let _ = pos.set_index(scope, 1, vy.into());
        if let Some(k) = v8_str(scope, "_lastPos") {
            let _ = tap.set(scope, k.into(), pos.into());
        }
    }
}

fn is_user_activation_event_type(ev_type: &str) -> bool {
    matches!(
        ev_type,
        "click"
            | "pointerdown"
            | "pointerup"
            | "mousedown"
            | "mouseup"
            | "keydown"
            | "keyup"
            | "touchstart"
            | "touchend"
    )
}

pub(crate) fn dispatch_trusted(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev: v8::Local<v8::Object>,
) {
    let _ = mark_event_trusted(scope, ev.into());
    if let Some(ev_type) = get_prop(scope, ev, "type")
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        && is_user_activation_event_type(&ev_type)
    {
        crate::js_runtime::internal_state::record_user_activation(scope);
    }
    v8::tc_scope!(let tc, scope);
    let _ = dispatch_event_on(tc, target, ev);
}

pub(super) fn construct_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor_name: &str,
    ev_type: &str,
    init: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor_val = get_prop(scope, global, ctor_name)?;
    let ctor = v8::Local::<v8::Function>::try_from(ctor_val).ok()?;
    let ev_type_v8 = v8_str(scope, ev_type)?;
    v8::tc_scope!(let tc, scope);
    let inst = ctor.new_instance(tc, &[ev_type_v8.into(), init.into()])?;
    if tc.has_caught() {
        return None;
    }
    Some(inst)
}

pub(super) fn fire_move_pair(
    scope: &mut v8::PinScope,
    x: f64,
    y: f64,
    mx: i32,
    my: i32,
    record_tap: bool,
) {
    let Some((_doc, body)) = get_doc_and_body(scope) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let cx = x.round() as i32;
    let cy = y.round() as i32;

    let mouse_init = v8::Object::new(scope);
    set_bool(scope, mouse_init, "bubbles", true);
    set_bool(scope, mouse_init, "cancelable", true);
    set_val(scope, mouse_init, "view", global.into());
    set_i32(scope, mouse_init, "clientX", cx);
    set_i32(scope, mouse_init, "clientY", cy);
    set_i32(scope, mouse_init, "screenX", cx);
    set_i32(scope, mouse_init, "screenY", cy.saturating_add(90));
    set_i32(scope, mouse_init, "movementX", mx);
    set_i32(scope, mouse_init, "movementY", my);
    set_i32(scope, mouse_init, "button", 0);
    set_i32(scope, mouse_init, "buttons", 0);

    // `body` already bubbles `body -> html -> document` in `dispatch_event_on`;
    // dispatch once on `body` and once on `window` (`global`) so `document`
    // listeners fire exactly once per move step instead of twice.
    if let Some(mev) = construct_event(scope, "MouseEvent", "mousemove", mouse_init) {
        dispatch_trusted(scope, body, mev);
        dispatch_trusted(scope, global, mev);
    }

    let ptr_init = v8::Object::new(scope);
    set_bool(scope, ptr_init, "bubbles", true);
    set_bool(scope, ptr_init, "cancelable", true);
    set_val(scope, ptr_init, "view", global.into());
    set_i32(scope, ptr_init, "clientX", cx);
    set_i32(scope, ptr_init, "clientY", cy);
    set_i32(scope, ptr_init, "screenX", cx);
    set_i32(scope, ptr_init, "screenY", cy.saturating_add(90));
    set_i32(scope, ptr_init, "movementX", mx);
    set_i32(scope, ptr_init, "movementY", my);
    set_i32(scope, ptr_init, "button", -1);
    set_i32(scope, ptr_init, "buttons", 0);
    set_str(scope, ptr_init, "pointerType", "mouse");
    set_i32(scope, ptr_init, "pointerId", 1);
    set_bool(scope, ptr_init, "isPrimary", true);
    set_f64(scope, ptr_init, "pressure", 0.0);
    set_i32(scope, ptr_init, "width", 1);
    set_i32(scope, ptr_init, "height", 1);

    if let Some(pev) = construct_event(scope, "PointerEvent", "pointermove", ptr_init) {
        dispatch_trusted(scope, body, pev);
        dispatch_trusted(scope, global, pev);
    }

    if record_tap {
        let t_ms = elapsed_rel_ms(scope);
        record_mouse_entry(scope, x as i32, y as i32, t_ms, 0, 0);
    }
}

pub(super) fn fire_scroll_step(scope: &mut v8::PinScope, delta_y: f64) {
    fire_scroll_step_xy(scope, 0.0, delta_y);
}

pub(super) fn fire_scroll_step_xy(scope: &mut v8::PinScope, delta_x: f64, delta_y: f64) {
    let Some((doc, _body)) = get_doc_and_body(scope) else {
        return;
    };
    let global = scope.get_current_context().global(scope);

    let wheel_init = v8::Object::new(scope);
    set_bool(scope, wheel_init, "bubbles", true);
    set_bool(scope, wheel_init, "cancelable", true);
    set_val(scope, wheel_init, "view", global.into());
    set_f64(scope, wheel_init, "deltaX", delta_x);
    set_f64(scope, wheel_init, "deltaY", delta_y);
    set_i32(scope, wheel_init, "deltaMode", 0);

    if let Some(wev) = construct_event(scope, "WheelEvent", "wheel", wheel_init) {
        dispatch_trusted(scope, doc, wev);
        dispatch_trusted(scope, global, wev);
    }

    if let Some(scroll_by) = get_prop(scope, global, "scrollBy")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let opts = v8::Object::new(scope);
        set_f64(scope, opts, "left", delta_x);
        set_f64(scope, opts, "top", delta_y);
        set_str(scope, opts, "behavior", "instant");
        v8::tc_scope!(let tc, scope);
        let _ = scroll_by.call(tc, global.into(), &[opts.into()]);
    }

    if let Some(doc_scroll) = new_event(scope, "scroll", true, false) {
        dispatch_trusted(scope, doc, doc_scroll);
    }
    if let Some(win_scroll) = new_event(scope, "scroll", false, false) {
        dispatch_trusted(scope, global, win_scroll);
    }
    record_scroll_entry(scope, delta_y.round() as i32);
}

pub(super) fn schedule_bg_timeout(
    scope: &mut v8::PinScope,
    cb: v8::Local<v8::Function>,
    delay_ms: f64,
) {
    let delay = delay_ms.max(0.0).min(i32::MAX as f64) as i32;
    let _ = crate::js_runtime::webidl::timers::schedule_bg_timeout(scope, cb, delay);
}

pub(super) fn char_to_code(c: char) -> String {
    match c {
        'a'..='z' | 'A'..='Z' => format!("Key{}", c.to_ascii_uppercase()),
        '0'..='9' => format!("Digit{c}"),
        ' ' => "Space".to_string(),
        '\n' => "Enter".to_string(),
        '\t' => "Tab".to_string(),
        _ => "Unidentified".to_string(),
    }
}
