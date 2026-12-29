//! Native V8 `ServiceWorker` (`507`, `[SecureContext, Exposed=Window]`),
//! `ServiceWorkerContainer` (`508`, `[SecureContext, Exposed=Window]`), and
//! `ServiceWorkerRegistration` (`509`, `[SecureContext, Exposed=(Window,Worker)]`).
//!
//! All three inherit native `EventTarget` with genuine `v8::Signature` brand
//! checks, zero own internal properties, and zero `v8::Global` GC cycles.

use deno_core::v8;

use super::worker_location::{add_getter, add_method, new_scope_template};
use super::{get_handler_slot, set_handler_slot};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, install_template_on_global, make_rejected_promise,
    make_resolved_promise, set_private, to_rust_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_NAV_SW_CONTAINER: &str = "__chromia_nav_sw_container__";
const PRIV_SWC_READY: &str = "__chromia_swc_ready__";
const PRIV_SWC_ONCTRL: &str = "__chromia_swc_onctrl__";
const PRIV_SWC_ONMSG: &str = "__chromia_swc_onmsg__";
const PRIV_SWC_ONMSGERR: &str = "__chromia_swc_onmsgerr__";

const PRIV_SW_ONSTATE: &str = "__chromia_sw_onstate__";
const PRIV_SW_ONERR: &str = "__chromia_sw_onerr__";

const PRIV_SWR_ACTIVE: &str = "__chromia_swr_active__";
const PRIV_SWR_ONUPDATE: &str = "__chromia_swr_onupdate__";

struct ServiceWorkerState {
    script_url: String,
    state: String,
}

struct ServiceWorkerContainerState;

struct ServiceWorkerRegistrationState {
    scope: String,
    update_via_cache: String,
}

fn reject_type_error<'s>(scope: &mut v8::PinScope<'s, '_>, msg: &str, mut rv: v8::ReturnValue) {
    if let Some(m) = v8_str(scope, msg) {
        let err = v8::Exception::type_error(scope, m);
        if let Some(p) = make_rejected_promise(scope, err) {
            rv.set(p.into());
        }
    }
}

fn require_brand_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    id: InterfaceId,
    rv: &mut v8::ReturnValue,
) -> bool {
    if WebIdlStore::is_instance(scope, this.into(), id) {
        return true;
    }
    if let Some(m) = v8_str(scope, "Illegal invocation") {
        let err = v8::Exception::type_error(scope, m);
        if let Some(p) = make_rejected_promise(scope, err) {
            rv.set(p.into());
        }
    }
    false
}

/// Coerce `val` to a Rust `String` inside a `TryCatch`; on JS throw, populate
/// `rv` with a rejected Promise and return `None`.
fn coerce_str_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    rv: &mut v8::ReturnValue,
) -> Option<String> {
    v8::tc_scope!(let tc, scope);
    let parsed = to_rust_string(tc, val);
    if tc.has_caught() {
        if let Some(exc) = tc.exception() {
            if let Some(p) = make_rejected_promise(tc, exc) {
                rv.set(p.into());
            }
        }
        return None;
    }
    Some(parsed.unwrap_or_default())
}

/// Read an optional string dictionary field (`opts[key]`) inside a `TryCatch`;
/// on JS throw, populate `rv` with a rejected Promise and return `Err(())`.
fn read_opt_dict_str_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts: v8::Local<'s, v8::Object>,
    key: &str,
    rv: &mut v8::ReturnValue,
) -> Result<Option<String>, ()> {
    v8::tc_scope!(let tc, scope);
    let prop = try_get_prop(tc, opts, key);
    if tc.has_caught() {
        if let Some(exc) = tc.exception() {
            if let Some(p) = make_rejected_promise(tc, exc) {
                rv.set(p.into());
            }
        }
        return Err(());
    }
    let Ok(v) = prop else {
        return Ok(None);
    };
    if v.is_undefined() {
        return Ok(None);
    }
    let s = to_rust_string(tc, v);
    if tc.has_caught() {
        if let Some(exc) = tc.exception() {
            if let Some(p) = make_rejected_promise(tc, exc) {
                rv.set(p.into());
            }
        }
        return Err(());
    }
    Ok(s)
}

fn new_service_worker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    script_url: String,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::ServiceWorker,
        ServiceWorkerState {
            script_url,
            state: "activated".to_string(),
        },
    )
}

fn new_registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reg_scope: String,
    active_sw: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let reg = WebIdlStore::new_instance(
        scope,
        InterfaceId::ServiceWorkerRegistration,
        ServiceWorkerRegistrationState {
            scope: reg_scope,
            update_via_cache: "imports".to_string(),
        },
    )?;
    if let Some(sw) = active_sw {
        set_private(scope, reg, PRIV_SWR_ACTIVE, sw.into());
    }
    Some(reg)
}

// ---------------------------------------------------------------------------
// `ServiceWorker` (`507`)
// ---------------------------------------------------------------------------

fn sw_get_script_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let url = WebIdlStore::with_state::<ServiceWorkerState, _>(
        scope,
        args.this().into(),
        InterfaceId::ServiceWorker,
        |st| st.script_url.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &url) {
        rv.set(s.into());
    }
}

fn sw_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let st = WebIdlStore::with_state::<ServiceWorkerState, _>(
        scope,
        args.this().into(),
        InterfaceId::ServiceWorker,
        |s| s.state.clone(),
    )
    .unwrap_or_else(|| "activated".to_string());
    if let Some(s) = v8_str(scope, &st) {
        rv.set(s.into());
    }
}

fn sw_post_message<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn sw_get_onstate<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SW_ONSTATE, rv);
}

fn sw_set_onstate<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SW_ONSTATE, a.get(0));
}

fn sw_get_onerr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SW_ONERR, rv);
}

fn sw_set_onerr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SW_ONERR, a.get(0));
}

// ---------------------------------------------------------------------------
// `ServiceWorkerRegistration` (`509`)
// ---------------------------------------------------------------------------

fn swr_get_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn swr_get_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_SWR_ACTIVE).filter(|v| v.is_object()) {
        Some(sw) => rv.set(sw),
        None => rv.set_null(),
    }
}

fn swr_get_scope<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let sc = WebIdlStore::with_state::<ServiceWorkerRegistrationState, _>(
        scope,
        args.this().into(),
        InterfaceId::ServiceWorkerRegistration,
        |st| st.scope.clone(),
    )
    .unwrap_or_else(|| "/".to_string());
    if let Some(s) = v8_str(scope, &sc) {
        rv.set(s.into());
    }
}

fn swr_get_update_via_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<ServiceWorkerRegistrationState, _>(
        scope,
        args.this().into(),
        InterfaceId::ServiceWorkerRegistration,
        |st| st.update_via_cache.clone(),
    )
    .unwrap_or_else(|| "imports".to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn swr_get_empty_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Object::new(scope).into());
}

fn swr_get_onupdate<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SWR_ONUPDATE, rv);
}

fn swr_set_onupdate<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SWR_ONUPDATE, a.get(0));
}

fn swr_update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerRegistration,
        &mut rv,
    ) {
        return;
    }
    if let Some(p) = make_resolved_promise(scope, args.this().into()) {
        rv.set(p.into());
    }
}

fn swr_unregister<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerRegistration,
        &mut rv,
    ) {
        return;
    }
    let t: v8::Local<v8::Value> = v8::Boolean::new(scope, true).into();
    if let Some(p) = make_resolved_promise(scope, t) {
        rv.set(p.into());
    }
}

fn swr_get_notifications<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerRegistration,
        &mut rv,
    ) {
        return;
    }
    if args.length() >= 1 && !args.get(0).is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            reject_type_error(
                scope,
                "Failed to execute 'getNotifications' on 'ServiceWorkerRegistration': The provided value is not of type 'GetNotificationOptions'.",
                rv,
            );
            return;
        };
        if read_opt_dict_str_async(scope, opts, "tag", &mut rv).is_err() {
            return;
        }
    }
    let arr: v8::Local<v8::Value> = v8::Array::new(scope, 0).into();
    if let Some(p) = make_resolved_promise(scope, arr) {
        rv.set(p.into());
    }
}

fn swr_show_notification<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerRegistration,
        &mut rv,
    ) {
        return;
    }
    if args.length() < 1 {
        reject_type_error(
            scope,
            "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': 1 argument required, but only 0 present.",
            rv,
        );
        return;
    }
    if coerce_str_async(scope, args.get(0), &mut rv).is_none() {
        return;
    }
    if args.length() >= 2 && !args.get(1).is_null_or_undefined() && !args.get(1).is_object() {
        reject_type_error(
            scope,
            "Failed to execute 'showNotification' on 'ServiceWorkerRegistration': The provided value is not of type 'NotificationOptions'.",
            rv,
        );
        return;
    }
    let undef: v8::Local<v8::Value> = v8::undefined(scope).into();
    if let Some(p) = make_resolved_promise(scope, undef) {
        rv.set(p.into());
    }
}

// ---------------------------------------------------------------------------
// `ServiceWorkerContainer` (`508`)
// ---------------------------------------------------------------------------

fn swc_get_controller<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn swc_get_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !require_brand_async(scope, this, InterfaceId::ServiceWorkerContainer, &mut rv) {
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_SWC_READY).filter(|v| v.is_promise()) {
        rv.set(existing);
        return;
    }
    if let Some(reg) = new_registration(scope, "/".to_string(), None) {
        if let Some(p) = make_resolved_promise(scope, reg.into()) {
            set_private(scope, this, PRIV_SWC_READY, p.into());
            rv.set(p.into());
        }
    }
}

fn swc_register<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerContainer,
        &mut rv,
    ) {
        return;
    }
    if args.length() < 1 {
        reject_type_error(
            scope,
            "Failed to execute 'register' on 'ServiceWorkerContainer': 1 argument required, but only 0 present.",
            rv,
        );
        return;
    }
    let Some(script_url) = coerce_str_async(scope, args.get(0), &mut rv) else {
        return;
    };
    let mut reg_scope = "/".to_string();
    if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            reject_type_error(
                scope,
                "Failed to execute 'register' on 'ServiceWorkerContainer': The provided value is not of type 'RegistrationOptions'.",
                rv,
            );
            return;
        };
        let Ok(opt_scope) = read_opt_dict_str_async(scope, opts, "scope", &mut rv) else {
            return;
        };
        if let Some(sc) = opt_scope.filter(|sc| !sc.is_empty()) {
            reg_scope = sc;
        }
    }
    let active = new_service_worker(scope, script_url);
    if let Some(reg) = new_registration(scope, reg_scope, active) {
        if let Some(p) = make_resolved_promise(scope, reg.into()) {
            rv.set(p.into());
        }
    }
}

fn swc_get_registrations<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerContainer,
        &mut rv,
    ) {
        return;
    }
    let arr: v8::Local<v8::Value> = v8::Array::new(scope, 0).into();
    if let Some(p) = make_resolved_promise(scope, arr) {
        rv.set(p.into());
    }
}

fn swc_get_registration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_brand_async(
        scope,
        args.this(),
        InterfaceId::ServiceWorkerContainer,
        &mut rv,
    ) {
        return;
    }
    if args.length() >= 1
        && !args.get(0).is_undefined()
        && coerce_str_async(scope, args.get(0), &mut rv).is_none()
    {
        return;
    }
    let undef: v8::Local<v8::Value> = v8::undefined(scope).into();
    if let Some(p) = make_resolved_promise(scope, undef) {
        rv.set(p.into());
    }
}

fn swc_start_messages<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn swc_get_onctrl<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SWC_ONCTRL, rv);
}

fn swc_set_onctrl<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SWC_ONCTRL, a.get(0));
}

fn swc_get_onmsg<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SWC_ONMSG, rv);
}

fn swc_set_onmsg<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SWC_ONMSG, a.get(0));
}

fn swc_get_onmsgerr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_handler_slot(s, a.this(), PRIV_SWC_ONMSGERR, rv);
}

fn swc_set_onmsgerr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_SWC_ONMSGERR, a.get(0));
}

pub(super) fn get_or_create_service_worker_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_NAV_SW_CONTAINER) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let inst = WebIdlStore::new_instance(
        scope,
        InterfaceId::ServiceWorkerContainer,
        ServiceWorkerContainerState,
    )?;
    set_private(scope, global, PRIV_NAV_SW_CONTAINER, inst.into());
    Some(inst)
}

pub(super) fn clear_service_worker_container(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_NAV_SW_CONTAINER);
}

fn add_sig_getter(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    sig: v8::Local<v8::Signature>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let g = v8::FunctionTemplate::builder(get_cb)
        .length(0)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        g.set_class_name(gn);
    }
    if let Some(k) = v8_str(scope, name) {
        tmpl.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(g),
            None,
            v8::PropertyAttribute::NONE,
        );
    }
}

fn add_sig_getter_setter(
    scope: &mut v8::PinScope,
    tmpl: v8::Local<v8::FunctionTemplate>,
    sig: v8::Local<v8::Signature>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let g = v8::FunctionTemplate::builder(get_cb)
        .length(0)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        g.set_class_name(gn);
    }
    let s = v8::FunctionTemplate::builder(set_cb)
        .length(1)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(sn) = v8_str(scope, &format!("set {name}")) {
        s.set_class_name(sn);
    }
    if let Some(k) = v8_str(scope, name) {
        tmpl.prototype_template(scope).set_accessor_property(
            k.into(),
            Some(g),
            Some(s),
            v8::PropertyAttribute::NONE,
        );
    }
}

fn install_service_worker_container(scope: &mut v8::PinScope) {
    let id = InterfaceId::ServiceWorkerContainer;
    let tmpl = new_scope_template(scope, id, InterfaceId::EventTarget);
    let sig = v8::Signature::new(scope, tmpl);
    add_sig_getter(scope, tmpl, sig, "controller", swc_get_controller);
    // `ready` returns a Promise — unchecked signature so illegal invocation rejects instead of throwing synchronously.
    add_getter(scope, tmpl, "ready", swc_get_ready);
    add_sig_getter_setter(
        scope,
        tmpl,
        sig,
        "oncontrollerchange",
        swc_get_onctrl,
        swc_set_onctrl,
    );
    add_sig_getter_setter(scope, tmpl, sig, "onmessage", swc_get_onmsg, swc_set_onmsg);
    add_sig_getter_setter(
        scope,
        tmpl,
        sig,
        "onmessageerror",
        swc_get_onmsgerr,
        swc_set_onmsgerr,
    );
    add_method(scope, tmpl, "getRegistration", 0, swc_get_registration);
    add_method(scope, tmpl, "getRegistrations", 0, swc_get_registrations);
    add_method(scope, tmpl, "register", 1, swc_register);

    let start_fn = v8::FunctionTemplate::builder(swc_start_messages)
        .length(0)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(k) = v8_str(scope, "startMessages") {
        start_fn.set_class_name(k);
        tmpl.prototype_template(scope).set_with_attr(
            k.into(),
            start_fn.into(),
            v8::PropertyAttribute::NONE,
        );
    }
    WebIdlStore::register_template(scope, id, tmpl);
    install_template_on_global(scope, id);
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    let mut reg_b =
        InterfaceBuilder::illegal_constructor(scope, InterfaceId::ServiceWorkerRegistration)
            .inherit(InterfaceId::EventTarget)
            .getter("installing", swr_get_null)
            .getter("waiting", swr_get_null)
            .getter("active", swr_get_active)
            .getter("navigationPreload", swr_get_empty_obj)
            .getter("scope", swr_get_scope)
            .getter("updateViaCache", swr_get_update_via_cache)
            .getter_setter("onupdatefound", swr_get_onupdate, swr_set_onupdate)
            .method_unchecked("unregister", swr_unregister, 0)
            .method_unchecked("update", swr_update, 0)
            .getter("paymentManager", swr_get_empty_obj)
            .getter("backgroundFetch", swr_get_empty_obj)
            .getter("periodicSync", swr_get_empty_obj)
            .getter("sync", swr_get_empty_obj)
            .getter("pushManager", swr_get_empty_obj)
            .method_unchecked("getNotifications", swr_get_notifications, 0)
            .method_unchecked("showNotification", swr_show_notification, 1);
    if !is_worker {
        reg_b = reg_b.getter("cookies", swr_get_empty_obj);
    }
    reg_b.finish();

    if !is_worker {
        InterfaceBuilder::illegal_constructor(scope, InterfaceId::ServiceWorker)
            .inherit(InterfaceId::EventTarget)
            .getter("scriptURL", sw_get_script_url)
            .getter("state", sw_get_state)
            .getter_setter("onstatechange", sw_get_onstate, sw_set_onstate)
            .getter_setter("onerror", sw_get_onerr, sw_set_onerr)
            .method("postMessage", sw_post_message, 1)
            .finish();

        install_service_worker_container(scope);
    }
}
