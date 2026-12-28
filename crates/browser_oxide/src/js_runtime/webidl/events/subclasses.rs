//! Native V8 subclasses of `Event`: `CustomEvent`, `ErrorEvent`,
//! `MessageEvent`, and `PromiseRejectionEvent`.
//!
//! All JS-valued subclass fields (`detail`, `error`, `data`, `source`, `ports`,
//! `promise`, `reason`) are stored in `v8::Private` slots on the JS wrapper
//! object so cyclic references (`ev.detail.self = ev`) are collected cleanly
//! by V8 GC without leaking Rust state.

use super::{current_timestamp, parse_event_init, EventExtra, EventState};
use crate::js_runtime::webidl::builder::{
    get_opt_f64, get_opt_string, get_private, get_prop, require_construct_call, set_private,
    throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_EV_DETAIL: &str = "__bo_ev_detail__";
const PRIV_EV_ERROR: &str = "__bo_ev_error__";
const PRIV_EV_DATA: &str = "__bo_ev_data__";
const PRIV_EV_SOURCE: &str = "__bo_ev_source__";
const PRIV_EV_PORTS: &str = "__bo_ev_ports__";
const PRIV_EV_PROMISE: &str = "__bo_ev_promise__";
const PRIV_EV_REASON: &str = "__bo_ev_reason__";

fn custom_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "CustomEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'CustomEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, dict)) = parse_event_init(scope, args.get(1)) else {
        return;
    };
    let detail_local: v8::Local<v8::Value> = dict
        .and_then(|d| get_prop(scope, d, "detail"))
        .filter(|v: &v8::Local<v8::Value>| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Custom,
    )));
    let this = args.this();
    set_private(scope, this, PRIV_EV_DETAIL, detail_local);
    WebIdlStore::wrap(scope, this, InterfaceId::CustomEvent, state);
}

fn error_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ErrorEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'ErrorEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, dict)) = parse_event_init(scope, args.get(1)) else {
        return;
    };
    let (message, filename, lineno, colno, error_local) = if let Some(d) = dict {
        let message = get_opt_string(scope, d, "message").unwrap_or_default();
        let filename = get_opt_string(scope, d, "filename").unwrap_or_default();
        let lineno = get_opt_f64(scope, d, "lineno")
            .map(|n| n as u32)
            .unwrap_or(0);
        let colno = get_opt_f64(scope, d, "colno")
            .map(|n| n as u32)
            .unwrap_or(0);
        let err_val = get_prop(scope, d, "error")
            .filter(|v: &v8::Local<v8::Value>| !v.is_undefined())
            .unwrap_or_else(|| v8::null(scope).into());
        (message, filename, lineno, colno, err_val)
    } else {
        (String::new(), String::new(), 0, 0, v8::null(scope).into())
    };
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Error {
            message,
            filename,
            lineno,
            colno,
        },
    )));
    let this = args.this();
    set_private(scope, this, PRIV_EV_ERROR, error_local);
    WebIdlStore::wrap(scope, this, InterfaceId::ErrorEvent, state);
}

fn message_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MessageEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'MessageEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, dict)) = parse_event_init(scope, args.get(1)) else {
        return;
    };
    let (data_val, origin, last_event_id, source_val, ports_arr) = if let Some(d) = dict {
        let data_val = get_prop(scope, d, "data")
            .filter(|v: &v8::Local<v8::Value>| !v.is_undefined())
            .unwrap_or_else(|| v8::null(scope).into());
        let origin = get_opt_string(scope, d, "origin").unwrap_or_default();
        let last_event_id = get_opt_string(scope, d, "lastEventId").unwrap_or_default();
        let source_val = get_prop(scope, d, "source")
            .filter(|v: &v8::Local<v8::Value>| !v.is_undefined())
            .unwrap_or_else(|| v8::null(scope).into());
        let ports_arr = get_prop(scope, d, "ports")
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
            .map(|src_arr| {
                let len = src_arr.length();
                let copy = v8::Array::new(scope, len as i32);
                for i in 0..len {
                    if let Some(el) = src_arr.get_index(scope, i) {
                        copy.set_index(scope, i, el);
                    }
                }
                copy
            })
            .unwrap_or_else(|| v8::Array::new(scope, 0));
        (data_val, origin, last_event_id, source_val, ports_arr)
    } else {
        (
            v8::null(scope).into(),
            String::new(),
            String::new(),
            v8::null(scope).into(),
            v8::Array::new(scope, 0),
        )
    };
    let _ = ports_arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Message {
            origin,
            last_event_id,
        },
    )));
    let this = args.this();
    set_private(scope, this, PRIV_EV_DATA, data_val);
    set_private(scope, this, PRIV_EV_SOURCE, source_val);
    set_private(scope, this, PRIV_EV_PORTS, ports_arr.into());
    WebIdlStore::wrap(scope, this, InterfaceId::MessageEvent, state);
}

fn promise_rejection_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PromiseRejectionEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'PromiseRejectionEvent': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, Some(dict))) = parse_event_init(scope, args.get(1))
    else {
        throw_type_error(
            scope,
            "Failed to construct 'PromiseRejectionEvent': Failed to read the 'promise' property from 'PromiseRejectionEventInit': Required member is undefined.",
        );
        return;
    };
    let Some(promise_val) =
        get_prop(scope, dict, "promise").filter(|v: &v8::Local<v8::Value>| !v.is_undefined())
    else {
        throw_type_error(
            scope,
            "Failed to construct 'PromiseRejectionEvent': Failed to read the 'promise' property from 'PromiseRejectionEventInit': Required member is undefined.",
        );
        return;
    };
    let reason_val = get_prop(scope, dict, "reason").unwrap_or_else(|| v8::undefined(scope).into());
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::PromiseRejection,
    )));
    let this = args.this();
    set_private(scope, this, PRIV_EV_PROMISE, promise_val);
    set_private(scope, this, PRIV_EV_REASON, reason_val);
    WebIdlStore::wrap(scope, this, InterfaceId::PromiseRejectionEvent, state);
}

fn ce_get_detail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_EV_DETAIL)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn ce_init_custom_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initCustomEvent' on 'CustomEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let bubbles = args.length() >= 2 && args.get(1).boolean_value(scope);
    let cancelable = args.length() >= 3 && args.get(2).boolean_value(scope);
    let detail_local: v8::Local<v8::Value> = if args.length() >= 4 && !args.get(3).is_undefined() {
        args.get(3)
    } else {
        v8::null(scope).into()
    };
    let mut updated = false;
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::CustomEvent)
    {
        let mut s = rc.borrow_mut();
        if !s.dispatching {
            s.event_type = ev_type;
            s.bubbles = bubbles;
            s.cancelable = cancelable;
            s.default_prevented = false;
            s.stop_propagation = false;
            s.stop_immediate_propagation = false;
            updated = true;
        }
    }
    if updated {
        set_private(scope, args.this(), PRIV_EV_DETAIL, detail_local);
    }
}

fn ee_get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::ErrorEvent)
    {
        if let EventExtra::Error { message, .. } = &rc.borrow().extra {
            if let Some(s) = v8_str(scope, message) {
                rv.set(s.into());
            }
        }
    }
}

fn ee_get_filename<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::ErrorEvent)
    {
        if let EventExtra::Error { filename, .. } = &rc.borrow().extra {
            if let Some(s) = v8_str(scope, filename) {
                rv.set(s.into());
            }
        }
    }
}

fn ee_get_lineno<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::ErrorEvent)
    {
        if let EventExtra::Error { lineno, .. } = &rc.borrow().extra {
            rv.set_uint32(*lineno);
        }
    }
}

fn ee_get_colno<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::ErrorEvent)
    {
        if let EventExtra::Error { colno, .. } = &rc.borrow().extra {
            rv.set_uint32(*colno);
        }
    }
}

fn ee_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_EV_ERROR)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn me_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_EV_DATA)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn me_get_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::MessageEvent)
    {
        if let EventExtra::Message { origin, .. } = &rc.borrow().extra {
            if let Some(s) = v8_str(scope, origin) {
                rv.set(s.into());
            }
        }
    }
}

fn me_get_last_event_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::MessageEvent)
    {
        if let EventExtra::Message { last_event_id, .. } = &rc.borrow().extra {
            if let Some(s) = v8_str(scope, last_event_id) {
                rv.set(s.into());
            }
        }
    }
}

fn me_get_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_EV_SOURCE)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn me_get_ports<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_EV_PORTS) {
        if !val.is_undefined() {
            rv.set(val);
            return;
        }
    }
    let arr = v8::Array::new(scope, 0);
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    rv.set(arr.into());
}

fn pre_get_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_EV_PROMISE) {
        rv.set(val);
    }
}

fn pre_get_reason<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_EV_REASON) {
        rv.set(val);
    } else {
        rv.set_undefined();
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::CustomEvent, custom_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("detail", ce_get_detail)
        .method("initCustomEvent", ce_init_custom_event, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::ErrorEvent, error_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("message", ee_get_message)
        .getter("filename", ee_get_filename)
        .getter("lineno", ee_get_lineno)
        .getter("colno", ee_get_colno)
        .getter("error", ee_get_error)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::MessageEvent, message_event_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("data", me_get_data)
        .getter("origin", me_get_origin)
        .getter("lastEventId", me_get_last_event_id)
        .getter("source", me_get_source)
        .getter("ports", me_get_ports)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::PromiseRejectionEvent,
        promise_rejection_event_ctor,
        2,
    )
    .inherit(InterfaceId::Event)
    .getter("promise", pre_get_promise)
    .getter("reason", pre_get_reason)
    .finish();
}
