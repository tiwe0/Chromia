//! Asynchronous `load` event scheduling for dynamically appended / `srcdoc`-
//! mutated same-origin inline `<iframe>` elements (`srcdoc`, `about:blank`,
//! empty `src`).
//!
//! Preserves strict cycle-free GC and LIFO `OwnedIsolate` safety:
//! - Same-origin `srcdoc` / `about:blank` iframes live in a child `v8::Context`
//!   within the same isolate (zero nested `OwnedIsolate`).
//! - Uses GC-collectable `v8::Function::builder` data arrays + per-element
//!   `PRIV_IFRAME_LOAD_GEN` deduplication (zero `v8::Global` strong roots).

use super::frame_bridge::{self, FrameSrcClass};
use super::{get_iframe_content_window, is_iframe_connected};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_dom_exception, v8_str,
};
use crate::js_runtime::webidl::dom::try_node_id;
use crate::js_runtime::webidl::navigation;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{events, timers};
use deno_core::v8;

// ---------------------------------------------------------------------------
// Cross-origin `SecurityError` `v8::Proxy` (HTML §7.2.3.4)
// ---------------------------------------------------------------------------

fn xo_get_or_desc_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.get(1).is_symbol() {
        rv.set_undefined();
        return;
    }
    let msg = args.data().to_rust_string_lossy(scope);
    throw_dom_exception(scope, &msg, "SecurityError");
}

fn xo_throw_security_error_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let msg = args.data().to_rust_string_lossy(scope);
    throw_dom_exception(scope, &msg, "SecurityError");
}

fn xo_has_trap<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn xo_own_keys_trap<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

fn xo_get_proto_trap<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn xo_is_extensible_trap<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

fn set_proxy_trap(
    scope: &mut v8::PinScope,
    handler: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    data: Option<v8::Local<v8::Value>>,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(k) = v8_str(scope, name) else {
        return;
    };
    let mut b = v8::Function::builder(cb)
        .length(len)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    if let Some(d) = data {
        b = b.data(d);
    }
    if let Some(f) = b.build(scope) {
        let _ = handler.set(scope, k.into(), f.into());
    }
}

pub(super) fn make_cross_origin_proxy<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_win: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let origin = navigation::in_window(scope, parent_win, navigation::origin)?;
    let msg = format!(
        "Blocked a frame with origin \"{}\" from accessing a cross-origin frame.",
        origin.ascii_serialization()
    );
    let msg_v: v8::Local<v8::Value> = v8_str(scope, &msg)?.into();
    let target = v8::Object::new(scope);
    let handler = v8::Object::new(scope);

    for &(name, len) in &[("get", 2), ("getOwnPropertyDescriptor", 2)] {
        set_proxy_trap(scope, handler, name, len, Some(msg_v), xo_get_or_desc_trap);
    }
    for &(name, len) in &[
        ("set", 3),
        ("defineProperty", 3),
        ("deleteProperty", 2),
        ("setPrototypeOf", 2),
        ("preventExtensions", 1),
    ] {
        set_proxy_trap(
            scope,
            handler,
            name,
            len,
            Some(msg_v),
            xo_throw_security_error_trap,
        );
    }
    set_proxy_trap(scope, handler, "has", 2, None, xo_has_trap);
    set_proxy_trap(scope, handler, "ownKeys", 1, None, xo_own_keys_trap);
    set_proxy_trap(scope, handler, "getPrototypeOf", 1, None, xo_get_proto_trap);
    set_proxy_trap(
        scope,
        handler,
        "isExtensible",
        1,
        None,
        xo_is_extensible_trap,
    );
    v8::Proxy::new(scope, target, handler).map(Into::into)
}

pub(super) const PRIV_IFRAME_LOAD_GEN: &str = "__bo_iframe_load_gen__";

fn next_load_gen(scope: &mut v8::PinScope, iframe_el: v8::Local<v8::Object>) -> u32 {
    let prev = get_private(scope, iframe_el, PRIV_IFRAME_LOAD_GEN)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let next = prev.wrapping_add(1).max(1);
    let next_v = v8::Integer::new_from_unsigned(scope, next);
    set_private(scope, iframe_el, PRIV_IFRAME_LOAD_GEN, next_v.into());
    next
}

/// Whether the frame has no address to load.
fn is_inline(scope: &mut v8::PinScope, iframe_el: v8::Local<v8::Object>) -> bool {
    let class = try_node_id(scope, iframe_el.into())
        .and_then(|id| frame_bridge::classify_iframe_node(scope, id));
    matches!(class, Some(FrameSrcClass::SameOriginInline { .. }))
}

fn dispatch_iframe_load_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(parent_win) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(iframe_el) = arr
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(expected_gen) = arr.get_index(scope, 2).and_then(|v| v.uint32_value(scope)) else {
        return;
    };

    let Some(parent_ctx) = parent_win.get_creation_context(scope) else {
        return;
    };
    let cs = &mut v8::ContextScope::new(scope, parent_ctx);

    if !is_iframe_connected(cs, iframe_el) {
        return;
    }
    let current_gen = get_private(cs, iframe_el, PRIV_IFRAME_LOAD_GEN)
        .filter(|v| v.is_number())
        .and_then(|v| v.uint32_value(cs))
        .unwrap_or(0);
    if current_gen != expected_gen {
        return;
    }
    if !is_inline(cs, iframe_el) {
        return;
    }

    // Materialize the child realm (and evaluate inline `srcdoc` scripts)
    // before dispatching the `load` event on `iframe_el`.
    let _ = get_iframe_content_window(cs, iframe_el);

    let ev_ctor = WebIdlStore::get_constructor(cs, InterfaceId::Event).or_else(|| {
        let global = parent_ctx.global(cs);
        get_prop(cs, global, "Event").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    });
    let Some(ev_ctor) = ev_ctor else {
        return;
    };
    let Some(ev_type) = v8_str(cs, "load") else {
        return;
    };
    let init = v8::Object::new(cs);
    if let Some(k) = v8_str(cs, "bubbles") {
        let f = v8::Boolean::new(cs, false);
        let _ = init.set(cs, k.into(), f.into());
    }
    if let Some(k) = v8_str(cs, "cancelable") {
        let f = v8::Boolean::new(cs, false);
        let _ = init.set(cs, k.into(), f.into());
    }
    v8::tc_scope!(let tc, cs);
    if let Some(ev) = ev_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, iframe_el, ev);
    }
}

/// Queue an asynchronous `load` event for a connected inline/blank `<iframe>`
/// (`srcdoc`, empty `src`, `about:blank`, `about:srcdoc`).
pub(super) fn schedule_iframe_load(
    scope: &mut v8::PinScope,
    parent_win: v8::Local<v8::Object>,
    iframe_el: v8::Local<v8::Object>,
) {
    if !is_iframe_connected(scope, iframe_el) {
        return;
    }
    if !is_inline(scope, iframe_el) {
        return;
    }

    let gen_id = next_load_gen(scope, iframe_el);
    let gen_v = v8::Integer::new_from_unsigned(scope, gen_id);
    let payload =
        v8::Array::new_with_elements(scope, &[parent_win.into(), iframe_el.into(), gen_v.into()]);
    if let Some(task) = v8::Function::builder(dispatch_iframe_load_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && !timers::schedule_macrotask(scope, task)
    {
        scope.enqueue_microtask(task);
    }
}
