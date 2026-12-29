//! Native V8 `[Exposed=Window]`-only platform APIs (`435..=436`, `442`, `446`):
//! `DocumentPictureInPicture`, `InputDeviceCapabilities`, `EventCounts`,
//! and `ViewTransition`.

use super::{
    define_global_getter, get_handler_slot, make_rejected_dom_error, make_resolved,
    set_handler_slot,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, require_construct_call, set_private, throw_type_error,
    to_rust_string, try_get_opt_bool, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_WIN_DOC_PIP: &str = "__chromia_win_doc_pip__";
const PRIV_EC_MAP: &str = "__chromia_ec_map__";
const PRIV_VT_DONE: &str = "__chromia_vt_done__";
const PRIV_VT_READY: &str = "__chromia_vt_ready__";
const PRIV_VT_FINISHED: &str = "__chromia_vt_finished__";
const PRIV_VT_TYPES: &str = "__chromia_vt_types__";
const PRIV_ON_ENTER: &str = "__chromia_on_enter__";

struct EmptyState;
struct InputDevCapState {
    fires_touch_events: bool,
}

fn noop_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn null_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn doc_pip_request_window_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = make_rejected_dom_error(
        scope,
        "Document PiP requires a user gesture",
        "NotAllowedError",
    ) {
        rv.set(p.into());
    }
}

fn doc_pip_onenter_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_handler_slot(s, a.this(), PRIV_ON_ENTER));
}

fn doc_pip_onenter_set<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_handler_slot(s, a.this(), PRIV_ON_ENTER, a.get(0));
}

fn global_doc_pip_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_DOC_PIP) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::DocumentPictureInPicture) {
            rv.set(existing);
            return;
        }
    }
    if let Some(obj) =
        WebIdlStore::new_instance(scope, InterfaceId::DocumentPictureInPicture, EmptyState)
    {
        set_private(scope, global, PRIV_WIN_DOC_PIP, obj.into());
        rv.set(obj.into());
    }
}

fn input_dev_cap_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "InputDeviceCapabilities") {
        return;
    }
    let fires = if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(o) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to construct 'InputDeviceCapabilities': parameter 1 is not of type 'InputDeviceCapabilitiesInit'.",
            );
            return;
        };
        match try_get_opt_bool(scope, o, "firesTouchEvents") {
            Ok(b) => b.unwrap_or(false),
            Err(()) => return,
        }
    } else {
        false
    };
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::InputDeviceCapabilities,
        InputDevCapState {
            fires_touch_events: fires,
        },
    );
}

fn input_dev_cap_fires_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let f = WebIdlStore::with_state::<InputDevCapState, _>(
        scope,
        args.this().into(),
        InterfaceId::InputDeviceCapabilities,
        |st| st.fires_touch_events,
    )
    .unwrap_or(false);
    rv.set_bool(f);
}

fn ec_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Map> {
    if let Some(v) = get_private(scope, this, PRIV_EC_MAP) {
        if let Ok(m) = v8::Local::<v8::Map>::try_from(v) {
            return m;
        }
    }
    let m = v8::Map::new(scope);
    set_private(scope, this, PRIV_EC_MAP, m.into());
    m
}

fn ec_size_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(ec_map(scope, args.this()).size() as u32);
}

fn ec_get_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(k) = to_rust_string(scope, args.get(0)).and_then(|s| v8_str(scope, &s)) else {
        return;
    };
    if let Some(v) = ec_map(scope, args.this()).get(scope, k.into()) {
        rv.set(v);
    }
}

fn ec_has_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(k) = to_rust_string(scope, args.get(0)).and_then(|s| v8_str(scope, &s)) else {
        return;
    };
    rv.set_bool(
        ec_map(scope, args.this())
            .has(scope, k.into())
            .unwrap_or(false),
    );
}

fn forward_map_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    method: &str,
) {
    let m = ec_map(scope, args.this());
    let Some(f) =
        get_prop(scope, m.into(), method).and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let mut call_args = Vec::with_capacity(args.length().max(0) as usize);
    for i in 0..args.length() {
        call_args.push(args.get(i));
    }
    if let Some(res) = f.call(scope, m.into(), &call_args) {
        rv.set(res);
    }
}

fn ec_entries_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    forward_map_method(s, &a, rv, "entries");
}
fn ec_keys_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    forward_map_method(s, &a, rv, "keys");
}
fn ec_values_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    forward_map_method(s, &a, rv, "values");
}
fn ec_for_each_cb<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    forward_map_method(s, &a, rv, "forEach");
}

/// Construct a native `EventCounts` instance pre-populated with zeroed entries.
pub fn new_event_counts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    keys: &[&str],
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::EventCounts, EmptyState)?;
    let map = v8::Map::new(scope);
    let zero = v8::Integer::new(scope, 0);
    for &k in keys {
        if let Some(ks) = v8_str(scope, k) {
            let _ = map.set(scope, ks.into(), zero.into());
        }
    }
    set_private(scope, obj, PRIV_EC_MAP, map.into());
    Some(obj)
}

fn vt_slot_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    slot: &str,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, this, slot) {
        rv.set(v);
    }
}

fn vt_done_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    vt_slot_get(s, a.this(), PRIV_VT_DONE, rv);
}
fn vt_ready_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    vt_slot_get(s, a.this(), PRIV_VT_READY, rv);
}
fn vt_finished_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    vt_slot_get(s, a.this(), PRIV_VT_FINISHED, rv);
}
fn vt_types_get<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    vt_slot_get(s, a.this(), PRIV_VT_TYPES, rv);
}

fn vt_void_then_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_undefined();
}

pub(super) fn new_view_transition<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    update_cb: Option<v8::Local<'s, v8::Value>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let vt = WebIdlStore::new_instance(scope, InterfaceId::ViewTransition, EmptyState)?;
    let done_promise =
        if let Some(cb) = update_cb.and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()) {
            let undef = v8::undefined(scope);
            v8::tc_scope!(let tc, scope);
            match cb.call(tc, undef.into(), &[]) {
                Some(res) if !tc.has_caught() => make_resolved(tc, res)?,
                _ => {
                    let resolver = v8::PromiseResolver::new(tc)?;
                    let ex = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
                    let _ = resolver.reject(tc, ex);
                    resolver.get_promise(tc)
                }
            }
        } else {
            let u = v8::undefined(scope);
            make_resolved(scope, u.into())?
        };
    let void_fn = v8::Function::builder(vt_void_then_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    let ready = done_promise.then(scope, void_fn)?;
    let finished = done_promise.then(scope, void_fn)?;
    let types = v8::Set::new(scope);
    set_private(scope, vt, PRIV_VT_DONE, done_promise.into());
    set_private(scope, vt, PRIV_VT_READY, ready.into());
    set_private(scope, vt, PRIV_VT_FINISHED, finished.into());
    set_private(scope, vt, PRIV_VT_TYPES, types.into());
    Some(vt)
}

pub(super) fn install_templates(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DocumentPictureInPicture)
        .inherit(InterfaceId::EventTarget)
        .getter("window", null_cb)
        .getter_setter("onenter", doc_pip_onenter_get, doc_pip_onenter_set)
        .method("requestWindow", doc_pip_request_window_cb, 0)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::InputDeviceCapabilities,
        input_dev_cap_ctor,
        0,
    )
    .getter("firesTouchEvents", input_dev_cap_fires_get)
    .finish();

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::EventCounts)
        .getter("size", ec_size_get)
        .method("get", ec_get_cb, 1)
        .method("has", ec_has_cb, 1)
        .method("entries", ec_entries_cb, 0)
        .method("keys", ec_keys_cb, 0)
        .method("values", ec_values_cb, 0)
        .method("forEach", ec_for_each_cb, 1)
        .symbol_method(sym_iter, "entries", ec_entries_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ViewTransition)
        .getter("updateCallbackDone", vt_done_get)
        .getter("ready", vt_ready_get)
        .getter("finished", vt_finished_get)
        .getter("types", vt_types_get)
        .getter("transitionRoot", null_cb)
        .method("skipTransition", noop_cb, 0)
        .method("waitUntil", noop_cb, 1)
        .finish();
}

pub(super) fn install_doc_pip_singleton(scope: &mut v8::PinScope) {
    define_global_getter(scope, "documentPictureInPicture", global_doc_pip_get, true);
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(pip) = get_private(scope, global, PRIV_WIN_DOC_PIP)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        delete_private(scope, pip, PRIV_ON_ENTER);
    }
}
