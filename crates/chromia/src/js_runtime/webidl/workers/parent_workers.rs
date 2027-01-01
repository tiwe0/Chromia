//! Native V8 `Worker` (`501`, `[Exposed=(Window,Worker)]`) and `SharedWorker`
//! (`502`, `[Exposed=Window]`), both inheriting native `EventTarget`.
//!
//! Zero own internal properties (`_id`/`_url`/`port`/`onerror`) on instances:
//! POD worker state lives in `WebIdlStore`, and `MessagePort`/handler slots
//! live in `v8::Private` slots (zero `v8::Global` GC cycles).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::parent_pump::{
    call_post_op, call_terminate_op, clear_worker_id, enqueue_error_event, read_worker_id,
    spawn_worker_thread, start_parent_pump,
};
use super::{
    get_handler_slot, resolve_worker_script, serialize_wire_json, set_handler_slot,
    validate_transfer_arg,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, get_prop, require_construct_call, set_private,
    throw_dom_exception, throw_type_error, to_rust_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::navigation::resolve_url;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_W_ONMESSAGE: &str = "__chromia_w_onmessage__";
const PRIV_W_ONERROR: &str = "__chromia_w_onerror__";

const PRIV_SW_PORT: &str = "__chromia_sw_port__";
pub(super) const PRIV_SW_BRIDGE: &str = "__chromia_sw_bridge__";
const PRIV_SW_ONERROR: &str = "__chromia_sw_onerror__";

pub(super) struct WorkerState {
    pub(super) id: i32,
}

pub(super) struct SharedWorkerState {
    pub(super) id: i32,
}

fn parse_worker_options_dict(
    scope: &mut v8::PinScope,
    opts: v8::Local<v8::Object>,
    ctor_name: &str,
) -> Option<(String, bool)> {
    let Ok(name_v) = try_get_prop(scope, opts, "name") else {
        return None;
    };
    let name = if name_v.is_undefined() {
        String::new()
    } else {
        to_rust_string(scope, name_v)?
    };
    let Ok(type_v) = try_get_prop(scope, opts, "type") else {
        return None;
    };
    let is_module = if type_v.is_undefined() {
        false
    } else {
        let s = to_rust_string(scope, type_v)?;
        match s.as_str() {
            "classic" => false,
            "module" => true,
            other => {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to construct '{ctor_name}': The provided value '{other}' is not a valid enum value of type WorkerType."
                    ),
                );
                return None;
            }
        }
    };
    Some((name, is_module))
}

/// The address of the script of a new worker, or an exception.
fn worker_url(scope: &mut v8::PinScope, written: &str, interface: &str) -> Option<String> {
    let url = resolve_url(scope, written);
    if url.is_none() {
        let message = format!("Failed to construct '{interface}': '{written}' is not a valid URL.");
        throw_dom_exception(scope, &message, "SyntaxError");
    }
    url.map(Into::into)
}

// ---------------------------------------------------------------------------
// `Worker` (`501`)
// ---------------------------------------------------------------------------

fn worker_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Worker") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'Worker': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };

    let (name, is_module) = if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'Worker': The provided value is not of type 'WorkerOptions'.",
            );
            return;
        };
        let Some(parsed) = parse_worker_options_dict(scope, opts, "Worker") else {
            return;
        };
        parsed
    } else {
        (String::new(), false)
    };

    let Some(resolved_url) = worker_url(scope, &raw_url, "Worker") else {
        return;
    };
    let state = Rc::new(RefCell::new(WorkerState { id: 0 }));
    let this = args.this();
    WebIdlStore::wrap(scope, this, InterfaceId::Worker, Rc::clone(&state));

    let script = resolve_worker_script(scope, &resolved_url);
    if script.is_empty() {
        enqueue_error_event(
            scope,
            this,
            &format!("Worker script could not be resolved: {resolved_url}"),
            &resolved_url,
        );
        return;
    }

    let wid = spawn_worker_thread(scope, &script, &name, is_module, &resolved_url, false);
    if wid <= 0 {
        enqueue_error_event(
            scope,
            this,
            &format!("Worker failed to spawn: {resolved_url}"),
            &resolved_url,
        );
        return;
    }
    state.borrow_mut().id = wid;
    start_parent_pump(scope, this, false);
}

fn worker_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'Worker': 1 argument required, but only 0 present.",
        );
        return;
    }
    let wid = read_worker_id(scope, args.this(), false);
    if wid <= 0 {
        return;
    }
    if args.length() >= 2 && !validate_transfer_arg(scope, args.get(1)) {
        return;
    }
    let Some(payload) = serialize_wire_json(scope, args.get(0)) else {
        return;
    };
    call_post_op(scope, wid, &payload);
}

fn worker_terminate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let wid = clear_worker_id(scope, args.this(), false);
    call_terminate_op(scope, wid);
}

fn worker_get_onmessage<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_W_ONMESSAGE, rv);
}

fn worker_set_onmessage<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_W_ONMESSAGE, a.get(0));
}

fn worker_get_onerror<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_W_ONERROR, rv);
}

fn worker_set_onerror<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_W_ONERROR, a.get(0));
}

// ---------------------------------------------------------------------------
// `SharedWorker` (`502`)
// ---------------------------------------------------------------------------

fn sw_port_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let (Some(orig_close), Some(user_port)) = (
        arr.get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()),
        arr.get_index(scope, 1),
    ) {
        v8::tc_scope!(let tc, scope);
        let _ = orig_close.call(tc, user_port, &[]);
    }
    if let Some(sw) = arr
        .get_index(scope, 2)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let wid = clear_worker_id(scope, sw, true);
        call_terminate_op(scope, wid);
    }
    if let Some(bridge_port) = arr
        .get_index(scope, 3)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        && let Some(close_fn) = get_prop(scope, bridge_port, "close")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let _ = close_fn.call(tc, bridge_port.into(), &[]);
    }
}

fn sw_bridge_onmessage_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(sw) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let wid = read_worker_id(scope, sw, true);
    if wid <= 0 {
        return;
    }
    let raw_data = v8::Local::<v8::Object>::try_from(args.get(0))
        .ok()
        .and_then(|ev| get_prop(scope, ev, "data"))
        .unwrap_or_else(|| v8::undefined(scope).into());
    let payload = {
        v8::tc_scope!(let tc, scope);
        serialize_wire_json(tc, raw_data)
    };
    if let Some(p) = payload {
        call_post_op(scope, wid, &p);
    }
}

fn shared_worker_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "SharedWorker") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'SharedWorker': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let opts = args.get(1);
    let (name, is_module) = if args.length() < 2 || opts.is_null_or_undefined() {
        (String::new(), false)
    } else if opts.is_string() {
        (opts.to_rust_string_lossy(scope), false)
    } else if let Ok(o) = v8::Local::<v8::Object>::try_from(opts) {
        let Some(parsed) = parse_worker_options_dict(scope, o, "SharedWorker") else {
            return;
        };
        parsed
    } else {
        let Some(s) = to_rust_string(scope, opts) else {
            return;
        };
        (s, false)
    };

    let Some(resolved_url) = worker_url(scope, &raw_url, "SharedWorker") else {
        return;
    };
    let Some(mc_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageChannel) else {
        return;
    };
    let Some(ch) = mc_ctor.new_instance(scope, &[]) else {
        return;
    };
    let (Some(user_port), Some(bridge_port)) = (
        get_prop(scope, ch, "port1").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
        get_prop(scope, ch, "port2").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
    ) else {
        return;
    };

    let this = args.this();
    let state = Rc::new(RefCell::new(SharedWorkerState { id: 0 }));
    WebIdlStore::wrap(scope, this, InterfaceId::SharedWorker, Rc::clone(&state));
    set_private(scope, this, PRIV_SW_PORT, user_port.into());
    set_private(scope, this, PRIV_SW_BRIDGE, bridge_port.into());

    let script = resolve_worker_script(scope, &resolved_url);
    if script.is_empty() {
        enqueue_error_event(
            scope,
            this,
            &format!("SharedWorker script could not be resolved: {resolved_url}"),
            &resolved_url,
        );
        return;
    }

    let wid = spawn_worker_thread(scope, &script, &name, is_module, &resolved_url, true);
    if wid <= 0 {
        enqueue_error_event(
            scope,
            this,
            &format!("SharedWorker failed to spawn: {resolved_url}"),
            &resolved_url,
        );
        return;
    }
    state.borrow_mut().id = wid;

    if let Some(orig_close) = get_prop(scope, user_port, "close") {
        let close_data = v8::Array::new_with_elements(
            scope,
            &[
                orig_close,
                user_port.into(),
                this.into(),
                bridge_port.into(),
            ],
        );
        if let (Some(k), Some(cf)) = (
            v8_str(scope, "close"),
            v8::Function::builder(sw_port_close_cb)
                .length(0)
                .data(close_data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        ) {
            cf.set_name(k);
            let _ = user_port.define_own_property(
                scope,
                k.into(),
                cf.into(),
                v8::PropertyAttribute::DONT_ENUM,
            );
        }
    }

    if let (Some(k), Some(on_msg)) = (
        v8_str(scope, "onmessage"),
        v8::Function::builder(sw_bridge_onmessage_cb)
            .length(1)
            .data(this.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = bridge_port.set(scope, k.into(), on_msg.into());
    }

    start_parent_pump(scope, this, true);
}

fn sw_get_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_SW_PORT).filter(|v| v.is_object()) {
        Some(p) => rv.set(p),
        None => rv.set_null(),
    }
}

fn sw_get_onerror<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SW_ONERROR, rv);
}

fn sw_set_onerror<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SW_ONERROR, a.get(0));
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::new(scope, InterfaceId::Worker, worker_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onmessage", worker_get_onmessage, worker_set_onmessage)
        .getter_setter("onerror", worker_get_onerror, worker_set_onerror)
        .method("postMessage", worker_post_message, 1)
        .method("terminate", worker_terminate, 0)
        .finish();

    if !is_worker {
        InterfaceBuilder::new(scope, InterfaceId::SharedWorker, shared_worker_ctor, 1)
            .inherit(InterfaceId::EventTarget)
            .getter("port", sw_get_port)
            .getter_setter("onerror", sw_get_onerror, sw_set_onerror)
            .finish();
    }
}
