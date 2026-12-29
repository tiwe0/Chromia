//! Native V8 implementation of WHATWG HTML §9.2 `EventSource` (Server-Sent
//! Events, `[Exposed=(Window,Worker)]`, inherits `EventTarget`).
//!
//! Backed directly by existing Rust `sse_ext` ops (`op_sse_connect`,
//! `op_sse_recv`, `op_sse_close`), with grace-window unref so idle unclosed
//! SSE streams never pin `run_until_idle`, and full teardown on `close()` and
//! `reset_for_reuse()`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{
    arm_grace_unref, current_generation, fire_message_event, fire_simple_event, get_event_handler,
    get_net_op, mark_grace_settled, resolve_url_against_location, set_event_handler,
    url_origin_string, NetApisRegistry, MAX_FRAME_BYTES, PRIV_OP_SSE_CLOSE, PRIV_OP_SSE_CONNECT,
    PRIV_OP_SSE_RECV,
};
use crate::js_runtime::webidl::builder::{
    get_prop, require_construct_call, throw_dom_exception, throw_type_error, to_rust_string,
    try_get_opt_bool, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const ES_CONNECTING: u16 = 0;
const ES_OPEN: u16 = 1;
const ES_CLOSED: u16 = 2;

const PRIV_ES_ONOPEN: &str = "__bo_es_onopen__";
const PRIV_ES_ONMESSAGE: &str = "__bo_es_onmessage__";
const PRIV_ES_ONERROR: &str = "__bo_es_onerror__";

struct EventSourceState {
    url: String,
    origin: String,
    with_credentials: bool,
    ready_state: u16,
    sse_id: i32,
    generation: u64,
}

fn close_sse_id(scope: &mut v8::PinScope, sse_id: i32) {
    if sse_id < 0 {
        return;
    }
    if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        reg_rc.borrow_mut().active_sse_ids.remove(&sse_id);
    }
    if let Some(close_fn) = get_net_op(scope, PRIV_OP_SSE_CLOSE) {
        let global = scope.get_current_context().global(scope);
        let id_v = v8::Integer::new(scope, sse_id);
        v8::tc_scope!(let tc, scope);
        let _ = close_fn.call(tc, global.into(), &[id_v.into()]);
    }
}

fn schedule_sse_recv(scope: &mut v8::PinScope, es_obj: v8::Local<v8::Object>, sse_id: i32) {
    let Some(recv_fn) = get_net_op(scope, PRIV_OP_SSE_RECV) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let id_v = v8::Integer::new(scope, sse_id);
    let Some(raw_p) = recv_fn.call(scope, global.into(), &[id_v.into()]) else {
        return;
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(raw_p) else {
        return;
    };
    let grace_state = arm_grace_unref(scope, raw_p);
    let cb_data = v8::Array::new_with_elements(scope, &[es_obj.into(), grace_state.into()]);
    let Some(on_ok) = v8::Function::builder(sse_recv_ok_cb)
        .length(1)
        .data(cb_data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(on_err) = v8::Function::builder(sse_recv_err_cb)
        .length(1)
        .data(cb_data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let _ = promise.then2(scope, on_ok, on_err);
}

fn sse_connect_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        mark_grace_settled(scope, gs);
    }
    let Some(es_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<EventSourceState>(scope, es_obj.into(), InterfaceId::EventSource)
    else {
        return;
    };

    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let ok = get_prop(scope, res_obj, "ok").is_some_and(|v| v.boolean_value(scope));
    let id = get_prop(scope, res_obj, "id")
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(-1);

    let (stale, was_closed) = {
        let st = rc.borrow();
        (
            st.generation != current_generation(scope),
            st.ready_state == ES_CLOSED,
        )
    };
    if stale || was_closed {
        if ok && id >= 0 {
            close_sse_id(scope, id);
        }
        return;
    }

    if ok && id >= 0 {
        {
            let mut st = rc.borrow_mut();
            st.sse_id = id;
            st.ready_state = ES_OPEN;
        }
        if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
            reg_rc.borrow_mut().active_sse_ids.insert(id);
        }
        fire_simple_event(scope, es_obj, "open");
        let still_open = rc.borrow().ready_state == ES_OPEN;
        if still_open {
            schedule_sse_recv(scope, es_obj, id);
        }
    } else {
        rc.borrow_mut().ready_state = ES_CLOSED;
        fire_simple_event(scope, es_obj, "error");
    }
}

fn sse_connect_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        mark_grace_settled(scope, gs);
    }
    let Some(es_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<EventSourceState>(scope, es_obj.into(), InterfaceId::EventSource)
    else {
        return;
    };
    let should_fire = {
        let mut st = rc.borrow_mut();
        if st.generation != current_generation(scope) || st.ready_state == ES_CLOSED {
            false
        } else {
            st.ready_state = ES_CLOSED;
            true
        }
    };
    if should_fire {
        fire_simple_event(scope, es_obj, "error");
    }
}

fn sse_recv_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        mark_grace_settled(scope, gs);
    }
    let Some(es_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<EventSourceState>(scope, es_obj.into(), InterfaceId::EventSource)
    else {
        return;
    };
    let (sse_id, origin, active) = {
        let st = rc.borrow();
        (
            st.sse_id,
            st.origin.clone(),
            st.generation == current_generation(scope) && st.ready_state == ES_OPEN,
        )
    };
    if !active {
        return;
    }

    let Ok(ev_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let status = get_prop(scope, ev_obj, "status")
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    if status == "closed" {
        {
            let mut st = rc.borrow_mut();
            st.ready_state = ES_CLOSED;
            st.sse_id = -1;
        }
        close_sse_id(scope, sse_id);
        return;
    }

    if status == "error" {
        fire_simple_event(scope, es_obj, "error");
    } else {
        let event_name = get_prop(scope, ev_obj, "event")
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "message".to_string());
        let data_str = get_prop(scope, ev_obj, "data")
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let last_id = get_prop(scope, ev_obj, "id")
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        if data_str.len() <= MAX_FRAME_BYTES {
            if let Some(dv) = v8_str(scope, &data_str) {
                fire_message_event(scope, es_obj, &event_name, dv.into(), &origin, &last_id);
            }
        }
    }

    let still_open = {
        let st = rc.borrow();
        st.generation == current_generation(scope) && st.ready_state == ES_OPEN && st.sse_id >= 0
    };
    if still_open {
        schedule_sse_recv(scope, es_obj, sse_id);
    }
}

fn sse_recv_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        mark_grace_settled(scope, gs);
    }
    let Some(es_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<EventSourceState>(scope, es_obj.into(), InterfaceId::EventSource)
    else {
        return;
    };
    let sse_id = {
        let mut st = rc.borrow_mut();
        if st.generation != current_generation(scope) || st.ready_state == ES_CLOSED {
            return;
        }
        st.ready_state = ES_CLOSED;
        let id = st.sse_id;
        st.sse_id = -1;
        id
    };
    close_sse_id(scope, sse_id);
    fire_simple_event(scope, es_obj, "error");
}

fn es_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "EventSource") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'EventSource': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut with_credentials = false;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'EventSource': The provided value is not of type 'EventSourceInit'.",
            );
            return;
        };
        let Ok(wc) = try_get_opt_bool(scope, dict, "withCredentials") else {
            return;
        };
        with_credentials = wc.unwrap_or(false);
    }

    let resolved_url = match resolve_url_against_location(scope, &raw_url) {
        Ok(u) => u,
        Err(_) => {
            throw_dom_exception(
                scope,
                &format!("Failed to construct 'EventSource': Cannot open an EventSource to '{raw_url}'. The URL is invalid."),
                "SyntaxError",
            );
            return;
        }
    };
    let origin = url_origin_string(&resolved_url);
    let generation = current_generation(scope);
    let this = args.this();

    let state = Rc::new(RefCell::new(EventSourceState {
        url: resolved_url.clone(),
        origin,
        with_credentials,
        ready_state: ES_CONNECTING,
        sse_id: -1,
        generation,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::EventSource, state);

    // Kick off SSE connection asynchronously via captured op_sse_connect.
    if let Some(conn_fn) = get_net_op(scope, PRIV_OP_SSE_CONNECT) {
        if let Some(url_v) = v8_str(scope, &resolved_url) {
            let global = scope.get_current_context().global(scope);
            v8::tc_scope!(let tc, scope);
            if let Some(raw_p) = conn_fn.call(tc, global.into(), &[url_v.into()]) {
                if let Ok(promise) = v8::Local::<v8::Promise>::try_from(raw_p) {
                    let grace_state = arm_grace_unref(tc, raw_p);
                    let cb_data =
                        v8::Array::new_with_elements(tc, &[this.into(), grace_state.into()]);
                    if let (Some(on_ok), Some(on_err)) = (
                        v8::Function::builder(sse_connect_ok_cb)
                            .length(1)
                            .data(cb_data.into())
                            .constructor_behavior(v8::ConstructorBehavior::Throw)
                            .build(tc),
                        v8::Function::builder(sse_connect_err_cb)
                            .length(1)
                            .data(cb_data.into())
                            .constructor_behavior(v8::ConstructorBehavior::Throw)
                            .build(tc),
                    ) {
                        let _ = promise.then2(tc, on_ok, on_err);
                    }
                }
            }
        }
    }
}

fn es_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        let u = rc.borrow().url.clone();
        if let Some(s) = v8_str(scope, &u) {
            rv.set(s.into());
        }
    }
}

fn es_get_with_credentials<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        rv.set_bool(rc.borrow().with_credentials);
    }
}

fn es_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) {
        rv.set_uint32(u32::from(rc.borrow().ready_state));
    }
}

fn es_get_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ES_ONOPEN, rv);
}

fn es_set_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ES_ONOPEN, args.get(0));
}

fn es_get_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ES_ONMESSAGE, rv);
}

fn es_set_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ES_ONMESSAGE, args.get(0));
}

fn es_get_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_ES_ONERROR, rv);
}

fn es_set_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_ES_ONERROR, args.get(0));
}

fn es_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<EventSourceState>(
        scope,
        args.this().into(),
        InterfaceId::EventSource,
    ) else {
        return;
    };
    let sse_id = {
        let mut st = rc.borrow_mut();
        st.ready_state = ES_CLOSED;
        let id = st.sse_id;
        st.sse_id = -1;
        id
    };
    close_sse_id(scope, sse_id);
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let ids: Vec<i32> = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope)
        .map(|rc| rc.borrow_mut().active_sse_ids.drain().collect())
        .unwrap_or_default();
    for id in ids {
        close_sse_id(scope, id);
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::EventSource, es_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter("url", es_get_url)
        .getter("withCredentials", es_get_with_credentials)
        .getter("readyState", es_get_ready_state)
        .getter_setter("onopen", es_get_onopen, es_set_onopen)
        .getter_setter("onmessage", es_get_onmessage, es_set_onmessage)
        .getter_setter("onerror", es_get_onerror, es_set_onerror)
        .constant_u32("CONNECTING", u32::from(ES_CONNECTING))
        .constant_u32("OPEN", u32::from(ES_OPEN))
        .constant_u32("CLOSED", u32::from(ES_CLOSED))
        .method("close", es_close, 0)
        .finish();
}
