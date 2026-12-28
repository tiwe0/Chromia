//! Native V8 implementation of WHATWG HTML §9.5 Channel Messaging:
//! `MessageChannel` and `MessagePort`.
//!
//! Architecture & safety invariants:
//! - `MessagePort` inherits native `EventTarget` (`InterfaceId::EventTarget`).
//! - **Zero `v8::Global` roots**: paired port entanglement, queued messages,
//!   `onmessage`/`onmessageerror` handlers, and `MessageChannel`'s `port1`/`port2`
//!   all live in `v8::Private` slots on the JS wrappers so cyclic graphs
//!   (`mc.port1.onmessage = () => mc.port2`) collect cleanly under V8 GC.
//! - **Zero `RefCell` borrows held across JS**: POD flags (`started`, `closed`)
//!   are read/mutated inside tight blocks before calling `structuredClone`,
//!   `setTimeout`, `MessageEvent`, or `dispatchEvent`.
//! - **Macrotask delivery**: delivers messages via `globalThis.__bgSetTimeout`
//!   (falling back to `globalThis.setTimeout(..., 0)`), matching Chrome and
//!   allowing React 18's concurrent scheduler to yield between task slices
//!   while automatically dropping pending deliveries on warm reuse via
//!   `__cancelAllTimers`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::builder::{
    delete_private, get_private, get_prop, require_construct_call, set_private, throw_type_error,
    v8_str, InterfaceBuilder,
};
use super::events;
use super::store::{InterfaceId, WebIdlStore};

const PRIV_MC_PORT1: &str = "__bo_mc_port1__";
const PRIV_MC_PORT2: &str = "__bo_mc_port2__";
const PRIV_MP_PEER: &str = "__bo_mp_peer__";
const PRIV_MP_QUEUE: &str = "__bo_mp_queue__";
const PRIV_MP_ONMESSAGE: &str = "__bo_mp_onmessage__";
const PRIV_MP_ONMESSAGEERROR: &str = "__bo_mp_onmessageerror__";

/// Marker state stored in `WebIdlStore` for `MessageChannel` instances.
struct MessageChannelState;

/// POD state stored in `WebIdlStore` for `MessagePort` instances.
struct MessagePortState {
    started: bool,
    closed: bool,
}

fn new_message_port<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(MessagePortState {
        started: false,
        closed: false,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::MessagePort, state)
}

fn read_port_flags(scope: &v8::PinScope, port: v8::Local<v8::Object>) -> Option<(bool, bool)> {
    let rc =
        WebIdlStore::clone_rc::<MessagePortState>(scope, port.into(), InterfaceId::MessagePort)?;
    let st = rc.borrow();
    Some((st.started, st.closed))
}

fn clone_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    data: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    if let Some(sc_val) = get_prop(scope, global, "structuredClone") {
        if let Ok(sc_fn) = v8::Local::<v8::Function>::try_from(sc_val) {
            return sc_fn.call(scope, global.into(), &[data]);
        }
    }
    Some(data)
}

/// Construct a native `MessageEvent("message", { data })` and dispatch it on
/// `port` (invoking both `port.onmessage` and `addEventListener("message", ...)`).
fn deliver_now(scope: &mut v8::PinScope, port: v8::Local<v8::Object>, data: v8::Local<v8::Value>) {
    let Some((_, closed)) = read_port_flags(scope, port) else {
        return;
    };
    if closed {
        return;
    }

    let Some(me_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent) else {
        return;
    };
    let Some(ev_type) = v8_str(scope, "message") else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "data") {
        let _ = init.set(scope, k.into(), data);
    }
    let Some(ev_obj) = me_ctor.new_instance(scope, &[ev_type.into(), init.into()]) else {
        return;
    };
    let _ = events::dispatch_event_on(scope, port, ev_obj);
}

fn deliver_port_message_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(port_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(port) = v8::Local::<v8::Object>::try_from(port_val) else {
        return;
    };
    let data = payload
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::undefined(scope).into());
    deliver_now(scope, port, data);
}

/// Schedule macrotask delivery of `data` on `port` via `__bgSetTimeout` /
/// `setTimeout(..., 0)` so React 18's scheduler yields cleanly between turns.
fn schedule_port_delivery(
    scope: &mut v8::PinScope,
    port: v8::Local<v8::Object>,
    data: v8::Local<v8::Value>,
) {
    let payload = v8::Array::new_with_elements(scope, &[port.into(), data]);
    let Some(cb) = v8::Function::builder(deliver_port_message_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };

    let global = scope.get_current_context().global(scope);
    let sched = get_prop(scope, global, "__bgSetTimeout")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .or_else(|| {
            get_prop(scope, global, "setTimeout")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        });

    if let Some(sched_fn) = sched {
        let zero = v8::Integer::new(scope, 0);
        let _ = sched_fn.call(scope, global.into(), &[cb.into(), zero.into()]);
    } else {
        // Fallback only for bare V8 isolate unit tests without timer_bootstrap.js.
        deliver_now(scope, port, data);
    }
}

/// Enable message dispatch on `port` and schedule delivery for any messages
/// queued prior to `start()` / `onmessage` assignment.
fn enable_and_flush_port(scope: &mut v8::PinScope, port: v8::Local<v8::Object>) {
    let should_flush = {
        let Some(rc) =
            WebIdlStore::clone_rc::<MessagePortState>(scope, port.into(), InterfaceId::MessagePort)
        else {
            return;
        };
        let mut st = rc.borrow_mut();
        if st.closed || st.started {
            false
        } else {
            st.started = true;
            true
        }
    };
    if !should_flush {
        return;
    }

    let queued_arr = get_private(scope, port, PRIV_MP_QUEUE)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok());
    delete_private(scope, port, PRIV_MP_QUEUE);

    if let Some(arr) = queued_arr {
        let len = arr.length();
        for i in 0..len {
            if let Some(msg) = arr.get_index(scope, i) {
                schedule_port_delivery(scope, port, msg);
            }
        }
    }
}

// ============================================================================
// MessagePort callbacks
// ============================================================================

fn message_port_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'MessagePort': Illegal constructor",
    );
}

fn mp_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'MessagePort': 1 argument required, but only 0 present.",
        );
        return;
    }

    let this = args.this();
    let Some((_, this_closed)) = read_port_flags(scope, this) else {
        return;
    };
    // Clone payload even when detached/closed? Per HTML §9.5.3, cloning still
    // validates cloneability (e.g. Symbols/functions throw DataCloneError).
    let Some(cloned) = clone_message(scope, args.get(0)) else {
        return;
    };
    if this_closed {
        return;
    }

    let Some(peer_val) = get_private(scope, this, PRIV_MP_PEER) else {
        return;
    };
    let Ok(peer) = v8::Local::<v8::Object>::try_from(peer_val) else {
        return;
    };
    let Some((peer_started, peer_closed)) = read_port_flags(scope, peer) else {
        return;
    };
    if peer_closed {
        return;
    }

    if peer_started {
        schedule_port_delivery(scope, peer, cloned);
    } else {
        let queue = get_private(scope, peer, PRIV_MP_QUEUE)
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
            .unwrap_or_else(|| {
                let fresh = v8::Array::new(scope, 0);
                set_private(scope, peer, PRIV_MP_QUEUE, fresh.into());
                fresh
            });
        let idx = queue.length();
        let _ = queue.set_index(scope, idx, cloned);
    }
}

fn mp_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    enable_and_flush_port(scope, args.this());
}

fn mp_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    {
        let Some(rc) =
            WebIdlStore::clone_rc::<MessagePortState>(scope, this.into(), InterfaceId::MessagePort)
        else {
            return;
        };
        rc.borrow_mut().closed = true;
    }

    let peer = get_private(scope, this, PRIV_MP_PEER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    delete_private(scope, this, PRIV_MP_PEER);
    delete_private(scope, this, PRIV_MP_QUEUE);
    if let Some(peer_obj) = peer {
        delete_private(scope, peer_obj, PRIV_MP_PEER);
    }
}

fn mp_get_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_MP_ONMESSAGE) {
        Some(v) if v.is_object() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn mp_set_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let val = args.get(0);
    if val.is_object() {
        set_private(scope, this, PRIV_MP_ONMESSAGE, val);
    } else {
        delete_private(scope, this, PRIV_MP_ONMESSAGE);
    }
    // Per HTML §9.5.3, setting `onmessage` (even to `null`) implicitly
    // enables the port's message queue (equivalent to calling `start()`).
    enable_and_flush_port(scope, this);
}

fn mp_get_onmessageerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_MP_ONMESSAGEERROR) {
        Some(v) if v.is_object() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn mp_set_onmessageerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let val = args.get(0);
    if val.is_object() {
        set_private(scope, this, PRIV_MP_ONMESSAGEERROR, val);
    } else {
        delete_private(scope, this, PRIV_MP_ONMESSAGEERROR);
    }
}

// ============================================================================
// MessageChannel callbacks
// ============================================================================

fn message_channel_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MessageChannel") {
        return;
    }
    let Some(p1) = new_message_port(scope) else {
        return;
    };
    let Some(p2) = new_message_port(scope) else {
        return;
    };
    set_private(scope, p1, PRIV_MP_PEER, p2.into());
    set_private(scope, p2, PRIV_MP_PEER, p1.into());

    let this = args.this();
    set_private(scope, this, PRIV_MC_PORT1, p1.into());
    set_private(scope, this, PRIV_MC_PORT2, p2.into());
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::MessageChannel,
        MessageChannelState,
    );
}

fn mc_get_port1<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MC_PORT1) {
        rv.set(v);
    }
}

fn mc_get_port2<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MC_PORT2) {
        rv.set(v);
    }
}

/// Install `MessagePort` and `MessageChannel` (`[Exposed=(Window,Worker)]`)
/// into the current context.
pub fn install(scope: &mut v8::PinScope, _is_worker: bool) {
    InterfaceBuilder::new(scope, InterfaceId::MessagePort, message_port_ctor, 0)
        .inherit(InterfaceId::EventTarget)
        .method("postMessage", mp_post_message, 1)
        .method("start", mp_start, 0)
        .method("close", mp_close, 0)
        .getter_setter("onmessage", mp_get_onmessage, mp_set_onmessage)
        .getter_setter(
            "onmessageerror",
            mp_get_onmessageerror,
            mp_set_onmessageerror,
        )
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::MessageChannel, message_channel_ctor, 0)
        .getter("port1", mc_get_port1)
        .getter("port2", mc_get_port2)
        .finish();
}
