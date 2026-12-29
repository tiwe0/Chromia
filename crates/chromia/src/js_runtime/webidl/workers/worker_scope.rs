//! Native V8 Worker-side global scopes (`WorkerGlobalScope` `503`,
//! `DedicatedWorkerGlobalScope` `504`, `SharedWorkerGlobalScope` `505`).
//!
//! Replaces `worker_bootstrap.js` and ALL inline JS in `worker_ext.rs`
//! (`SHARED_WORKER_PROMOTE_JS`, `set_name`, `dispatch_connect`) natively in Rust:
//! - Genuine `v8::FunctionTemplate` prototype getters/methods with explicit
//!   `strict_equals(global)` brand checks (`Illegal invocation` on foreign `this`).
//! - Zero `v8::Global` cycles (`location`, `connect` port, and `on*` handlers
//!   live in `v8::Private` slots on `globalThis`).
//! - Zero ref'ed timers at `install()` time; `install_worker_realm()` starts
//!   the 5ms `op_worker_self_recv` pump and `self.close()` clears it cleanly.

use deno_core::{v8, JsRuntime};

use super::worker_location::{
    add_constant_u32, add_getter, add_getter_setter, add_method, ensure_worker_location,
    install_worker_location, new_scope_template, WorkerLocationState,
};
use super::{
    deserialize_wire_json, get_handler_slot, resolve_worker_script, serialize_wire_json,
    set_handler_slot, validate_transfer_arg, OP_WORKER_SELF_POST, OP_WORKER_SELF_RECV,
};
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, install_template_on_global, set_private,
    throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{events, navigator};

const PRIV_SWGS_CONNECT_PORT: &str = "__chromia_swgs_connect_port__";
const PRIV_SWGS_BRIDGE_PORT: &str = "__chromia_swgs_bridge_port__";
const PRIV_WGS_ONERROR: &str = "__chromia_wgs_onerror__";
const PRIV_WGS_ONLANG: &str = "__chromia_wgs_onlang__";
const PRIV_WGS_ONOFFLINE: &str = "__chromia_wgs_onoffline__";
const PRIV_WGS_ONONLINE: &str = "__chromia_wgs_ononline__";
const PRIV_WGS_ONREJ: &str = "__chromia_wgs_onrej__";
const PRIV_WGS_ONUNHANDLED: &str = "__chromia_wgs_onunhandled__";
const PRIV_DWGS_ONMESSAGE: &str = "__chromia_dwgs_onmessage__";
const PRIV_DWGS_ONMESSAGEERROR: &str = "__chromia_dwgs_onmessageerror__";
const PRIV_SWGS_ONCONNECT: &str = "__chromia_swgs_onconnect__";

/// Pure-POD per-worker-isolate metadata (zero `v8::Global`).
#[derive(Default)]
struct WorkerScopeState {
    name: String,
    is_shared: bool,
    pump_interval_id: i32,
}

fn require_worker_global(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> bool {
    let global = scope.get_current_context().global(scope);
    if this.strict_equals(global.into()) {
        true
    } else {
        throw_type_error(scope, "Illegal invocation");
        false
    }
}

fn send_worker_to_parent<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: v8::Local<'s, v8::Value>,
) -> bool {
    let Some(payload) = serialize_wire_json(scope, msg) else {
        return false;
    };
    if let (Some(post_op), Some(pv)) = (
        WebIdlStore::get_captured_fn(scope, OP_WORKER_SELF_POST),
        v8_str(scope, &payload),
    ) {
        let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
        v8::tc_scope!(let tc, scope);
        let _ = post_op.call(tc, recv, &[pv.into()]);
    }
    true
}

// ---------------------------------------------------------------------------
// `WorkerGlobalScope` (`503`) callbacks
// ---------------------------------------------------------------------------

fn wgs_get_self<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    rv.set(scope.get_current_context().global(scope).into());
}

fn wgs_get_location<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    match ensure_worker_location(scope) {
        Some(loc) => rv.set(loc.into()),
        None => rv.set_undefined(),
    }
}

fn wgs_get_navigator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    if let Some(nav) = navigator::get_or_create_navigator(scope, true) {
        rv.set(nav.into());
    }
}

fn wgs_get_origin<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    let origin = ensure_worker_location(scope)
        .and_then(|loc| {
            WebIdlStore::with_state::<WorkerLocationState, _>(
                scope,
                loc.into(),
                InterfaceId::WorkerLocation,
                |st| st.origin.clone(),
            )
        })
        .unwrap_or_else(|| "null".to_string());
    if let Some(s) = v8_str(scope, &origin) {
        rv.set(s.into());
    }
}

fn wgs_get_is_secure_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    let is_sec = {
        let rc = JsRuntime::op_state_from(scope);
        let st = rc.borrow();
        st.try_borrow::<StealthState>()
            .map(|s| s.is_secure_context)
            .unwrap_or(true)
    };
    rv.set_bool(is_sec);
}

fn wgs_get_cross_origin_isolated<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    let coi = {
        let rc = JsRuntime::op_state_from(scope);
        let st = rc.borrow();
        st.try_borrow::<StealthState>()
            .map(|s| s.cross_origin_isolated)
            .unwrap_or(false)
    };
    rv.set_bool(coi);
}

fn wgs_import_scripts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    let base_href = ensure_worker_location(scope)
        .and_then(|loc| {
            WebIdlStore::with_state::<WorkerLocationState, _>(
                scope,
                loc.into(),
                InterfaceId::WorkerLocation,
                |st| st.href.clone(),
            )
        })
        .unwrap_or_default();

    for i in 0..args.length() {
        let Some(raw) = to_rust_string(scope, args.get(i)) else {
            return;
        };
        let resolved = if raw.starts_with("blob:") || raw.starts_with("data:") {
            raw
        } else if let Ok(base) = url::Url::parse(&base_href) {
            base.join(&raw).map(String::from).unwrap_or(raw)
        } else {
            url::Url::parse(&raw).map(String::from).unwrap_or(raw)
        };
        if !(resolved.starts_with("blob:")
            || resolved.starts_with("data:")
            || resolved.starts_with("http://")
            || resolved.starts_with("https://"))
        {
            if let Some(msg) = v8_str(
                scope,
                &format!("importScripts: unsupported URL scheme: {resolved}"),
            ) {
                let err = v8::Exception::error(scope, msg);
                scope.throw_exception(err);
            }
            return;
        }
        let code = resolve_worker_script(scope, &resolved);
        if code.is_empty() && !resolved.starts_with("data:") {
            if let Some(msg) = v8_str(scope, &format!("importScripts failed to load {resolved}")) {
                let err = v8::Exception::error(scope, msg);
                scope.throw_exception(err);
            }
            return;
        }
        let Some(src) = v8_str(scope, &code) else {
            return;
        };
        let Some(script) = v8::Script::compile(scope, src, None) else {
            return;
        };
        if script.run(scope).is_none() {
            return;
        }
    }
}

fn wgs_report_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'reportError' on 'WorkerGlobalScope': 1 argument required, but only 0 present.",
        );
    }
}

macro_rules! wgs_handler_pair {
    ($get_fn:ident, $set_fn:ident, $priv_key:expr) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            rv: v8::ReturnValue,
        ) {
            if !require_worker_global(scope, args.this()) {
                return;
            }
            get_handler_slot(scope, args.this(), $priv_key, rv);
        }
        fn $set_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            if !require_worker_global(scope, args.this()) {
                return;
            }
            set_handler_slot(scope, args.this(), $priv_key, args.get(0));
        }
    };
}

wgs_handler_pair!(wgs_get_onerror, wgs_set_onerror, PRIV_WGS_ONERROR);
wgs_handler_pair!(wgs_get_onlang, wgs_set_onlang, PRIV_WGS_ONLANG);
wgs_handler_pair!(wgs_get_onoffline, wgs_set_onoffline, PRIV_WGS_ONOFFLINE);
wgs_handler_pair!(wgs_get_ononline, wgs_set_ononline, PRIV_WGS_ONONLINE);
wgs_handler_pair!(wgs_get_onrej, wgs_set_onrej, PRIV_WGS_ONREJ);
wgs_handler_pair!(
    wgs_get_onunhandled,
    wgs_set_onunhandled,
    PRIV_WGS_ONUNHANDLED
);
wgs_handler_pair!(dwgs_get_onmessage, dwgs_set_onmessage, PRIV_DWGS_ONMESSAGE);
wgs_handler_pair!(
    dwgs_get_onmessageerror,
    dwgs_set_onmessageerror,
    PRIV_DWGS_ONMESSAGEERROR
);
wgs_handler_pair!(swgs_get_onconnect, swgs_set_onconnect, PRIV_SWGS_ONCONNECT);

// ---------------------------------------------------------------------------
// `DedicatedWorkerGlobalScope` (`504`) & `SharedWorkerGlobalScope` (`505`)
// ---------------------------------------------------------------------------

fn worker_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    let name = WebIdlStore::try_clone_module_rc::<WorkerScopeState>(scope)
        .map(|rc| rc.borrow().name.clone())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn dwgs_post_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': 1 argument required, but only 0 present.",
        );
        return;
    }
    if args.length() >= 2 && !validate_transfer_arg(scope, args.get(1)) {
        return;
    }
    let _ = send_worker_to_parent(scope, args.get(0));
}

fn worker_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_worker_global(scope, args.this()) {
        return;
    }
    let pump_id = WebIdlStore::try_clone_module_rc::<WorkerScopeState>(scope)
        .map(|rc| {
            let mut st = rc.borrow_mut();
            let old = st.pump_interval_id;
            st.pump_interval_id = 0;
            old
        })
        .unwrap_or(0);
    if pump_id > 0 {
        let global = scope.get_current_context().global(scope);
        if let Some(ci) = get_prop(scope, global, "clearInterval")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let id_v = v8::Integer::new(scope, pump_id);
            v8::tc_scope!(let tc, scope);
            let _ = ci.call(tc, global.into(), &[id_v.into()]);
        }
    }
}

fn drain_worker_messages_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(recv_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_SELF_RECV) else {
        return;
    };
    let is_shared = WebIdlStore::try_clone_module_rc::<WorkerScopeState>(scope)
        .is_some_and(|rc| rc.borrow().is_shared);
    let global = scope.get_current_context().global(scope);
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();

    for _ in 0..256 {
        let raw_opt = {
            v8::tc_scope!(let tc, scope);
            recv_op
                .call(tc, recv, &[])
                .filter(|v| v.is_string())
                .map(|v| v.to_rust_string_lossy(tc))
                .filter(|s| !s.is_empty())
        };
        let Some(raw) = raw_opt else {
            break;
        };
        let Some(data) = deserialize_wire_json(scope, &raw) else {
            continue;
        };
        if is_shared {
            if let Some(bridge) = get_private(scope, global, PRIV_SWGS_BRIDGE_PORT)
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            {
                if let Some(post_fn) = get_prop(scope, bridge, "postMessage")
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                {
                    v8::tc_scope!(let tc, scope);
                    let _ = post_fn.call(tc, bridge.into(), &[data]);
                }
            }
            continue;
        }
        let Some(me_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent) else {
            continue;
        };
        let Some(ev_type) = v8_str(scope, "message") else {
            continue;
        };
        let init = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "data") {
            let _ = init.set(scope, k.into(), data);
        }
        v8::tc_scope!(let tc, scope);
        if let Some(ev) = me_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
            let _ = events::dispatch_event_on(tc, global, ev);
        }
    }
}

fn swgs_bridge_onmessage_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let data = v8::Local::<v8::Object>::try_from(args.get(0))
        .ok()
        .and_then(|ev| get_prop(scope, ev, "data"))
        .unwrap_or_else(|| v8::undefined(scope).into());
    v8::tc_scope!(let tc, scope);
    let _ = send_worker_to_parent(tc, data);
}

// ---------------------------------------------------------------------------
// Public entry points for worker isolates
// ---------------------------------------------------------------------------

pub(super) fn install(scope: &mut v8::PinScope) {
    let _ = WebIdlStore::clone_module_rc(scope, WorkerScopeState::default);
    install_worker_location(scope);

    // 1. `WorkerGlobalScope` (`503`, parent `EventTarget`)
    let wgs = new_scope_template(
        scope,
        InterfaceId::WorkerGlobalScope,
        InterfaceId::EventTarget,
    );
    add_getter(scope, wgs, "self", wgs_get_self);
    add_getter(scope, wgs, "location", wgs_get_location);
    add_getter(scope, wgs, "navigator", wgs_get_navigator);
    add_getter(scope, wgs, "origin", wgs_get_origin);
    add_getter(scope, wgs, "isSecureContext", wgs_get_is_secure_context);
    add_getter(
        scope,
        wgs,
        "crossOriginIsolated",
        wgs_get_cross_origin_isolated,
    );
    add_getter_setter(scope, wgs, "onerror", wgs_get_onerror, wgs_set_onerror);
    add_getter_setter(
        scope,
        wgs,
        "onlanguagechange",
        wgs_get_onlang,
        wgs_set_onlang,
    );
    add_getter_setter(
        scope,
        wgs,
        "onoffline",
        wgs_get_onoffline,
        wgs_set_onoffline,
    );
    add_getter_setter(scope, wgs, "ononline", wgs_get_ononline, wgs_set_ononline);
    add_getter_setter(
        scope,
        wgs,
        "onrejectionhandled",
        wgs_get_onrej,
        wgs_set_onrej,
    );
    add_getter_setter(
        scope,
        wgs,
        "onunhandledrejection",
        wgs_get_onunhandled,
        wgs_set_onunhandled,
    );
    add_method(scope, wgs, "importScripts", 0, wgs_import_scripts);
    add_method(scope, wgs, "reportError", 1, wgs_report_error);
    WebIdlStore::register_template(scope, InterfaceId::WorkerGlobalScope, wgs);
    let _ = install_template_on_global(scope, InterfaceId::WorkerGlobalScope);

    // 2. `DedicatedWorkerGlobalScope` (`504`, parent `WorkerGlobalScope`)
    let dwgs = new_scope_template(
        scope,
        InterfaceId::DedicatedWorkerGlobalScope,
        InterfaceId::WorkerGlobalScope,
    );
    add_constant_u32(scope, dwgs, "TEMPORARY", 0);
    add_constant_u32(scope, dwgs, "PERSISTENT", 1);
    add_getter(scope, dwgs, "name", worker_get_name);
    add_getter_setter(
        scope,
        dwgs,
        "onmessage",
        dwgs_get_onmessage,
        dwgs_set_onmessage,
    );
    add_getter_setter(
        scope,
        dwgs,
        "onmessageerror",
        dwgs_get_onmessageerror,
        dwgs_set_onmessageerror,
    );
    add_method(scope, dwgs, "postMessage", 1, dwgs_post_message);
    add_method(scope, dwgs, "close", 0, worker_close);
    WebIdlStore::register_template(scope, InterfaceId::DedicatedWorkerGlobalScope, dwgs);
    let _ = install_template_on_global(scope, InterfaceId::DedicatedWorkerGlobalScope);

    // 3. `SharedWorkerGlobalScope` (`505`, parent `WorkerGlobalScope`) —
    // registered in `WebIdlStore` ONLY; installed onto `globalThis` only when
    // `install_worker_realm(_, _, true)` promotes a SharedWorker.
    let swgs = new_scope_template(
        scope,
        InterfaceId::SharedWorkerGlobalScope,
        InterfaceId::WorkerGlobalScope,
    );
    add_getter(scope, swgs, "name", worker_get_name);
    add_getter_setter(
        scope,
        swgs,
        "onconnect",
        swgs_get_onconnect,
        swgs_set_onconnect,
    );
    add_method(scope, swgs, "close", 0, worker_close);
    WebIdlStore::register_template(scope, InterfaceId::SharedWorkerGlobalScope, swgs);

    let global = scope.get_current_context().global(scope);
    if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::DedicatedWorkerGlobalScope)
    {
        global.set_prototype(scope, proto.into());
    }
    WebIdlStore::mark_host_event_target(scope, global);
    let _ = ensure_worker_location(scope);
}

pub(super) fn install_worker_realm(scope: &mut v8::PinScope, worker_name: &str, is_shared: bool) {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, WorkerScopeState::default) {
        let mut st = rc.borrow_mut();
        st.name = worker_name.to_string();
        st.is_shared = is_shared;
    }

    let global = scope.get_current_context().global(scope);
    let _ = ensure_worker_location(scope);

    if is_shared {
        if let Some(k) = v8_str(scope, "DedicatedWorkerGlobalScope") {
            let _ = global.delete(scope, k.into());
        }
        let _ = install_template_on_global(scope, InterfaceId::SharedWorkerGlobalScope);
        if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::SharedWorkerGlobalScope)
        {
            global.set_prototype(scope, proto.into());
        }

        if let Some(mc_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageChannel) {
            if let Some(ch) = mc_ctor.new_instance(scope, &[]) {
                if let (Some(port), Some(bridge)) = (
                    get_prop(scope, ch, "port1")
                        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
                    get_prop(scope, ch, "port2")
                        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
                ) {
                    set_private(scope, global, PRIV_SWGS_CONNECT_PORT, port.into());
                    set_private(scope, global, PRIV_SWGS_BRIDGE_PORT, bridge.into());
                    if let (Some(k), Some(on_msg)) = (
                        v8_str(scope, "onmessage"),
                        v8::Function::builder(swgs_bridge_onmessage_cb)
                            .length(1)
                            .constructor_behavior(v8::ConstructorBehavior::Throw)
                            .build(scope),
                    ) {
                        let _ = bridge.set(scope, k.into(), on_msg.into());
                    }
                }
            }
        }
    }

    // Start 5ms parent->worker message drain pump (cleared by `self.close()`).
    if let (Some(si), Some(drain_cb)) = (
        get_prop(scope, global, "setInterval")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()),
        v8::Function::builder(drain_worker_messages_cb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let interval = v8::Integer::new(scope, 5);
        let pump_id = {
            v8::tc_scope!(let tc, scope);
            si.call(tc, global.into(), &[drain_cb.into(), interval.into()])
                .and_then(|v| v.int32_value(tc))
                .unwrap_or(0)
        };
        if let Some(rc) = WebIdlStore::try_clone_module_rc::<WorkerScopeState>(scope) {
            rc.borrow_mut().pump_interval_id = pump_id;
        }
    }
}

pub(super) fn dispatch_shared_worker_connect(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(port) = get_private(scope, global, PRIV_SWGS_CONNECT_PORT).filter(|v| v.is_object())
    else {
        return;
    };
    delete_private(scope, global, PRIV_SWGS_CONNECT_PORT);

    let Some(me_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent) else {
        return;
    };
    let Some(ev_type) = v8_str(scope, "connect") else {
        return;
    };
    let ports = v8::Array::new_with_elements(scope, &[port]);
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "ports") {
        let _ = init.set(scope, k.into(), ports.into());
    }
    if let Some(k) = v8_str(scope, "source") {
        let _ = init.set(scope, k.into(), port);
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev) = me_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, global, ev);
    }
}
