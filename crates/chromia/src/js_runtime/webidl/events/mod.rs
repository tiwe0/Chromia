//! Native V8 implementations of the WHATWG DOM `Event` hierarchy and
//! `EventTarget` (WHATWG DOM §2).
//!
//! Decomposed into three cohesive submodules:
//! - `mod.rs`: pure-POD `EventState`, base `Event` interface, `new_event`, and
//!   trusted event minting (`__bo_mark_trusted`). All JS-referenced event fields
//!   (`target`, `currentTarget`, `composedPath`, `detail`, `error`, `data`,
//!   `source`, `ports`, `promise`, `reason`) live in `v8::Private` slots on the
//!   JS wrapper object so cyclic JS payloads never leak V8 memory.
//! - `subclasses.rs`: `CustomEvent`, `ErrorEvent`, `MessageEvent`, and
//!   `PromiseRejectionEvent`.
//! - `target.rs`: `EventTarget`, per-isolate listener tables (`EventTables`),
//!   cycle-free private-map listener storage, DOM capture/target/bubble
//!   dispatch, `AbortSignal` listener removal, and warm-reuse cleanup.

mod dispatch;
mod subclasses;
mod target;

use super::builder::{
    delete_private, get_opt_bool, get_private, get_prop, require_construct_call, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use super::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

pub use dispatch::dispatch_event_on;
pub use target::reset_for_reuse;
pub(crate) use target::{remove_listener_by_id, TargetKey};

pub(super) const PRIV_EV_TARGET: &str = "__bo_ev_target__";
pub(super) const PRIV_EV_CURRENT_TARGET: &str = "__bo_ev_current_target__";
pub(super) const PRIV_EV_PATH: &str = "__bo_ev_path__";

/// Event subclass-specific pure-POD payload stored inside [`EventState`].
/// JS values live in `v8::Private` slots on the wrapper to keep GC cycle-free.
pub(super) enum EventExtra {
    Base,
    Custom,
    Error {
        message: String,
        filename: String,
        lineno: u32,
        colno: u32,
    },
    Message {
        origin: String,
        last_event_id: String,
    },
    PromiseRejection,
}

/// Pure-POD Rust state backing `Event` and every native/JS `Event` subclass
/// (zero `v8::Global` handles -> zero GC reference cycles).
pub(super) struct EventState {
    pub event_type: String,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub default_prevented: bool,
    pub is_trusted: bool,
    pub time_stamp: f64,
    pub event_phase: u16,
    pub stop_propagation: bool,
    pub stop_immediate_propagation: bool,
    pub dispatching: bool,
    pub extra: EventExtra,
}

impl EventState {
    pub(super) fn new(
        event_type: String,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        time_stamp: f64,
        extra: EventExtra,
    ) -> Self {
        Self {
            event_type,
            bubbles,
            cancelable,
            composed,
            default_prevented: false,
            is_trusted: false,
            time_stamp,
            event_phase: 0,
            stop_propagation: false,
            stop_immediate_propagation: false,
            dispatching: false,
            extra,
        }
    }
}

/// Read `performance.now()` if available in the current context; fallback `0.0`.
pub(super) fn current_timestamp(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    let Some(perf_val) = get_prop(scope, global, "performance") else {
        return 0.0;
    };
    let Ok(perf) = v8::Local::<v8::Object>::try_from(perf_val) else {
        return 0.0;
    };
    let Some(now_val) = get_prop(scope, perf, "now") else {
        return 0.0;
    };
    let Ok(now_fn) = v8::Local::<v8::Function>::try_from(now_val) else {
        return 0.0;
    };
    v8::tc_scope!(let tc, scope);
    now_fn
        .call(tc, perf.into(), &[])
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0)
}

/// Parse common `EventInit` (`bubbles`, `cancelable`, `composed`) from `init_val`.
pub(super) fn parse_event_init<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    init_val: v8::Local<'s, v8::Value>,
) -> Option<(bool, bool, bool, Option<v8::Local<'s, v8::Object>>)> {
    if init_val.is_undefined() || init_val.is_null() {
        return Some((false, false, false, None));
    }
    let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
        throw_type_error(
            scope,
            "Failed to construct 'Event': The provided value is not of type 'EventInit'.",
        );
        return None;
    };
    let bubbles = get_opt_bool(scope, dict, "bubbles").unwrap_or(false);
    let cancelable = get_opt_bool(scope, dict, "cancelable").unwrap_or(false);
    let composed = get_opt_bool(scope, dict, "composed").unwrap_or(false);
    Some((bubbles, cancelable, composed, Some(dict)))
}

fn event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Event") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'Event': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(event_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, _)) = parse_event_init(scope, args.get(1)) else {
        return;
    };
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    WebIdlStore::wrap(scope, args.this(), InterfaceId::Event, state);
}

fn ev_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        if let Some(s) = v8_str(scope, &rc.borrow().event_type) {
            rv.set(s.into());
        }
    }
}

fn ev_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_EV_TARGET)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn ev_get_current_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_private(scope, args.this(), PRIV_EV_CURRENT_TARGET)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn ev_get_event_phase<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_uint32(u32::from(rc.borrow().event_phase));
    }
}

fn ev_get_bubbles<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(rc.borrow().bubbles);
    }
}

fn ev_get_cancelable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(rc.borrow().cancelable);
    }
}

fn ev_get_default_prevented<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(rc.borrow().default_prevented);
    }
}

fn ev_get_composed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(rc.borrow().composed);
    }
}

fn ev_get_is_trusted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(rc.borrow().is_trusted);
    }
}

fn ev_get_time_stamp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_double(rc.borrow().time_stamp);
    }
}

fn ev_get_cancel_bubble<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(rc.borrow().stop_propagation);
    }
}

fn ev_set_cancel_bubble<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.get(0).boolean_value(scope) {
        if let Some(rc) =
            WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
        {
            rc.borrow_mut().stop_propagation = true;
        }
    }
}

fn ev_get_return_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rv.set_bool(!rc.borrow().default_prevented);
    }
}

fn ev_set_return_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !args.get(0).boolean_value(scope) {
        if let Some(rc) =
            WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
        {
            let mut s = rc.borrow_mut();
            if s.cancelable {
                s.default_prevented = true;
            }
        }
    }
}

fn ev_prevent_default<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        let mut s = rc.borrow_mut();
        if s.cancelable {
            s.default_prevented = true;
        }
    }
}

fn ev_stop_propagation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        rc.borrow_mut().stop_propagation = true;
    }
}

fn ev_stop_immediate_propagation<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        let mut s = rc.borrow_mut();
        s.stop_propagation = true;
        s.stop_immediate_propagation = true;
    }
}

fn ev_composed_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(path_val) = get_private(scope, args.this(), PRIV_EV_PATH) {
        if let Ok(src) = v8::Local::<v8::Array>::try_from(path_val) {
            let len = src.length();
            let copy = v8::Array::new(scope, len as i32);
            for i in 0..len {
                if let Some(el) = src.get_index(scope, i) {
                    copy.set_index(scope, i, el);
                }
            }
            rv.set(copy.into());
            return;
        }
    }
    rv.set(v8::Array::new(scope, 0).into());
}

fn ev_init_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'initEvent' on 'Event': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let bubbles = args.length() >= 2 && args.get(1).boolean_value(scope);
    let cancelable = args.length() >= 3 && args.get(2).boolean_value(scope);
    let mut reset_target = false;
    if let Some(rc) =
        WebIdlStore::clone_rc::<EventState>(scope, args.this().into(), InterfaceId::Event)
    {
        let mut s = rc.borrow_mut();
        if !s.dispatching {
            s.event_type = ev_type;
            s.bubbles = bubbles;
            s.cancelable = cancelable;
            s.default_prevented = false;
            s.stop_propagation = false;
            s.stop_immediate_propagation = false;
            reset_target = true;
        }
    }
    if reset_target {
        delete_private(scope, args.this(), PRIV_EV_TARGET);
    }
}

/// Construct a native `Event` instance directly from Rust.
pub fn new_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let ts = current_timestamp(scope);
    let state = Rc::new(RefCell::new(EventState::new(
        event_type.to_string(),
        bubbles,
        cancelable,
        false,
        ts,
        EventExtra::Base,
    )));
    WebIdlStore::new_instance(scope, InterfaceId::Event, state)
}

/// Mark a native `Event` (or `Event` subclass) instance as `isTrusted = true`
/// directly from Rust (used by `crate::stealth::humanize` for synthesized user
/// input without exposing any JS bridge hook on `globalThis`).
pub(crate) fn mark_event_trusted(scope: &v8::PinScope, ev: v8::Local<v8::Value>) -> bool {
    if let Some(rc) = WebIdlStore::clone_rc::<EventState>(scope, ev, InterfaceId::Event) {
        rc.borrow_mut().is_trusted = true;
        true
    } else {
        false
    }
}

/// Privileged callback exposed transiently as `globalThis.__bo_mark_trusted`
/// for `humanize.js` to mint `isTrusted = true` before page scripts run.
pub(super) fn mark_trusted_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ev = args.get(0);
    let _ = mark_event_trusted(scope, ev);
    rv.set(ev);
}

/// Install native `Event`, `CustomEvent`, `ErrorEvent`, `MessageEvent`,
/// `PromiseRejectionEvent`, and `EventTarget`.
pub fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Event, event_ctor, 1)
        .getter("type", ev_get_type)
        .getter("target", ev_get_target)
        .getter("srcElement", ev_get_target)
        .getter("currentTarget", ev_get_current_target)
        .getter("eventPhase", ev_get_event_phase)
        .getter("bubbles", ev_get_bubbles)
        .getter("cancelable", ev_get_cancelable)
        .getter("defaultPrevented", ev_get_default_prevented)
        .getter("composed", ev_get_composed)
        .getter("isTrusted", ev_get_is_trusted)
        .getter("timeStamp", ev_get_time_stamp)
        .getter_setter("cancelBubble", ev_get_cancel_bubble, ev_set_cancel_bubble)
        .getter_setter("returnValue", ev_get_return_value, ev_set_return_value)
        .method("composedPath", ev_composed_path, 0)
        .method("stopPropagation", ev_stop_propagation, 0)
        .method("stopImmediatePropagation", ev_stop_immediate_propagation, 0)
        .method("preventDefault", ev_prevent_default, 0)
        .method("initEvent", ev_init_event, 1)
        .constant_u32("NONE", 0)
        .constant_u32("CAPTURING_PHASE", 1)
        .constant_u32("AT_TARGET", 2)
        .constant_u32("BUBBLING_PHASE", 3)
        .finish();

    subclasses::install(scope);
    target::install(scope);
}
