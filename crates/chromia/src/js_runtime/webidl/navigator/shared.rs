//! Shared helpers for Wave 9 Slice B native Navigator interfaces (`454..=500`):
//! direct `StealthState` queries, Promise rejection/resolution helpers, strict
//! WebIDL `sequence<DOMString>` extraction, cycle-free `v8::Private` event
//! handlers, and isolate-cached `v8::FunctionTemplate` gating storage.

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise, set_private,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::{DeviceClass, StealthProfile};
use deno_core::{v8, JsRuntime};
use std::collections::HashMap;

/// Maximum elements accepted when converting a JS iterable to a WebIDL sequence.
const MAX_SEQUENCE_LEN: usize = 10_000;

/// Default Chrome 160 Windows User-Agent used when no stealth profile is loaded.
pub(super) const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
     (KHTML, like Gecko) Chrome/160.0.0.0 Safari/537.36";

/// Execute `f` with an immutable reference to the active [`StealthProfile`]
/// (or `None` during snapshot build / raw unit runtimes without a profile).
pub(super) fn with_profile<R>(
    scope: &v8::PinScope,
    f: impl FnOnce(Option<&StealthProfile>) -> R,
) -> R {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    let profile = borrowed
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref());
    f(profile)
}

/// Read `StealthState.is_secure_context` directly from `OpState` (default `true`
/// when `StealthState` is absent, matching Chrome localhost / raw unit runtimes).
pub(super) fn read_is_secure_context(scope: &v8::PinScope) -> bool {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .is_none_or(|s| s.is_secure_context)
}

/// Returns `true` iff the active profile models a Firefox/Gecko browser.
pub(super) fn is_firefox(scope: &v8::PinScope) -> bool {
    with_profile(scope, |p| {
        p.is_some_and(|pr| {
            pr.user_agent.contains("Firefox/") || pr.user_agent.contains("Gecko/20100101")
        })
    })
}

/// Returns `true` iff the active profile models Mobile Safari on iOS.
pub(super) fn is_mobile_ios(scope: &v8::PinScope) -> bool {
    with_profile(scope, |p| {
        p.is_some_and(|pr| matches!(pr.device_class, DeviceClass::MobileIOS))
    })
}

/// Returns `true` iff the active profile models Chrome on Android.
pub(super) fn is_mobile_android(scope: &v8::PinScope) -> bool {
    with_profile(scope, |p| {
        p.is_some_and(|pr| matches!(pr.device_class, DeviceClass::MobileAndroid))
    })
}

/// Returns `true` when the current isolate is a Worker realm.
pub(super) fn is_worker_realm(scope: &v8::PinScope) -> bool {
    WebIdlStore::get_template(scope, InterfaceId::WorkerNavigator).is_some()
        && WebIdlStore::get_template(scope, InterfaceId::Navigator).is_none()
}

/// Derive Firefox's `navigator.oscpu` from its User-Agent parenthetical:
/// strip `; rv:NNN` and leading `Macintosh; `.
pub(super) fn derive_firefox_oscpu(ua: &str) -> String {
    let Some(open) = ua.find('(') else {
        return String::new();
    };
    let rest = &ua[open + 1..];
    let Some(close) = rest.find(')') else {
        return String::new();
    };
    let inner = &rest[..close];
    let without_rv = if let Some(idx) = inner.find("rv:") {
        let mut prefix = inner[..idx].trim_end();
        if let Some(stripped) = prefix.strip_suffix(';') {
            prefix = stripped.trim_end();
        }
        prefix
    } else {
        inner
    };
    without_rv
        .strip_prefix("Macintosh;")
        .unwrap_or(without_rv)
        .trim()
        .to_string()
}

/// Create a rejected `Promise` carrying a V8 `TypeError(msg)`.
pub(super) fn reject_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let s = v8_str(scope, msg)?;
    let err = v8::Exception::type_error(scope, s);
    make_rejected_promise(scope, err)
}

/// Create a rejected `Promise` carrying a native `DOMException(msg, name)`.
pub(super) fn reject_dom_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reason: v8::Local<v8::Value> = new_dom_exception(scope, msg, name)
        .map(Into::into)
        .or_else(|| v8_str(scope, msg).map(|s| v8::Exception::error(scope, s)))?;
    make_rejected_promise(scope, reason)
}

/// Create a resolved `Promise` carrying `undefined`.
pub(super) fn resolve_undef<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let u = v8::undefined(scope);
    make_resolved_promise(scope, u.into())
}

/// Create a resolved `Promise` carrying `val`.
pub(super) fn resolve_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    make_resolved_promise(scope, val)
}

/// Convert a JS value to a WebIDL `sequence<DOMString>` (WebIDL §3.2.23).
///
/// Rejects non-object primitives (including JS strings, numbers, null,
/// undefined), iterates strictly via `[Symbol.iterator]` + `.next()` (bounded
/// to [`MAX_SEQUENCE_LEN`]), and returns `Err(exception)` on any JS error so
/// Promise-returning callers can reject cleanly without throwing synchronously.
pub(super) fn collect_string_sequence<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    method: &str,
    iface: &str,
) -> Result<Vec<String>, v8::Local<'s, v8::Value>> {
    let make_te = |scope: &mut v8::PinScope<'s, '_>, detail: &str| -> v8::Local<'s, v8::Value> {
        let msg = format!("Failed to execute '{method}' on '{iface}': {detail}");
        v8_str(scope, &msg)
            .map(|s| v8::Exception::type_error(scope, s))
            .unwrap_or_else(|| v8::undefined(scope).into())
    };
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        return Err(make_te(
            scope,
            "The provided value cannot be converted to a sequence.",
        ));
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_method = {
        v8::tc_scope!(let tc, scope);
        let res = obj.get(tc, sym_iter.into());
        if tc.has_caught() {
            return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
        }
        res
    };
    let Some(iter_fn) = iter_method.and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return Err(make_te(
            scope,
            "The object must have a callable @@iterator property.",
        ));
    };
    let iter_val = {
        v8::tc_scope!(let tc, scope);
        let res = iter_fn.call(tc, obj.into(), &[]);
        if tc.has_caught() {
            return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
        }
        res
    };
    let Some(iter_obj) = iter_val.and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()) else {
        return Err(make_te(
            scope,
            "Result of the Symbol.iterator method is not an object.",
        ));
    };
    let Some(next_key) = v8_str(scope, "next") else {
        return Err(make_te(scope, "Internal error."));
    };
    let Some(done_key) = v8_str(scope, "done") else {
        return Err(make_te(scope, "Internal error."));
    };
    let Some(value_key) = v8_str(scope, "value") else {
        return Err(make_te(scope, "Internal error."));
    };
    let mut out = Vec::new();
    for _ in 0..MAX_SEQUENCE_LEN {
        let next_fn = {
            v8::tc_scope!(let tc, scope);
            let v = iter_obj.get(tc, next_key.into());
            if tc.has_caught() {
                return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
            }
            v.and_then(|f| v8::Local::<v8::Function>::try_from(f).ok())
        };
        let Some(next_fn) = next_fn else {
            return Err(make_te(scope, "Iterator 'next' property is not callable."));
        };
        let step_val = {
            v8::tc_scope!(let tc, scope);
            let r = next_fn.call(tc, iter_obj.into(), &[]);
            if tc.has_caught() {
                return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
            }
            r
        };
        let Some(step_obj) = step_val.and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        else {
            return Err(make_te(scope, "Iterator result is not an object."));
        };
        let done = {
            v8::tc_scope!(let tc, scope);
            let d = step_obj.get(tc, done_key.into());
            if tc.has_caught() {
                return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
            }
            d.is_some_and(|v| v.boolean_value(tc))
        };
        if done {
            return Ok(out);
        }
        let item_str = {
            v8::tc_scope!(let tc, scope);
            let v = step_obj.get(tc, value_key.into());
            if tc.has_caught() {
                return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
            }
            let s = v.and_then(|val| to_rust_string(tc, val));
            if tc.has_caught() {
                return Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()));
            }
            s.unwrap_or_default()
        };
        out.push(item_str);
    }
    Ok(out)
}

/// Read an IDL `EventHandler` from a `v8::Private` slot on `this` (`null` if unset).
pub(super) fn get_event_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    priv_key: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(v) = get_private(scope, this, priv_key) {
        if v.is_function() {
            return v;
        }
    }
    v8::null(scope).into()
}

/// Write an IDL `EventHandler` into a `v8::Private` slot on `this`.
pub(super) fn set_event_handler(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    priv_key: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_function() {
        set_private(scope, this, priv_key, val);
    } else {
        delete_private(scope, this, priv_key);
    }
}

/// Define a getter/setter callback pair backed by a `v8::Private` event-handler slot.
macro_rules! event_handler_cbs {
    ($get_fn:ident, $set_fn:ident, $priv_key:expr) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let v = crate::js_runtime::webidl::navigator::shared::get_event_handler(
                scope,
                args.this(),
                $priv_key,
            );
            rv.set(v);
        }
        fn $set_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            crate::js_runtime::webidl::navigator::shared::set_event_handler(
                scope,
                args.this(),
                $priv_key,
                args.get(0),
            );
        }
    };
}
pub(super) use event_handler_cbs;

/// Stored per-isolate `v8::FunctionTemplate` descriptor for a dynamically gated
/// `Navigator.prototype` or `WorkerNavigator.prototype` property.
///
/// Holds ONLY isolate-lifetime `v8::FunctionTemplate`s (zero JS objects, zero GC
/// cycles) so `apply_secure_context` can cleanly hide and restore properties
/// across warm page reuses while preserving genuine `v8::Signature` brand checks.
pub(super) enum NavPropTemplate {
    Getter(v8::Global<v8::FunctionTemplate>),
    Method(v8::Global<v8::FunctionTemplate>),
}

/// Isolate-scoped registry of dynamically gated `Navigator` / `WorkerNavigator`
/// prototype property templates stored inside [`WebIdlStore`].
#[derive(Default)]
pub(super) struct NavigatorGatingStore {
    pub(super) win_props: HashMap<&'static str, NavPropTemplate>,
    pub(super) wrk_props: HashMap<&'static str, NavPropTemplate>,
}

/// Define or delete a dynamically gated property on `proto` using the isolate's
/// cached [`NavPropTemplate`] (immune to JS `Object.defineProperty` tampering).
pub(super) fn sync_gated_proto_prop(
    scope: &mut v8::PinScope,
    proto: v8::Local<v8::Object>,
    is_worker: bool,
    prop_name: &'static str,
    expose: bool,
) {
    let Some(key) = v8_str(scope, prop_name) else {
        return;
    };
    if !expose {
        let _ = proto.delete(scope, key.into());
        return;
    }
    if proto.has_own_property(scope, key.into()) == Some(true) {
        return;
    }
    let Some(store_rc) = WebIdlStore::try_clone_module_rc::<NavigatorGatingStore>(scope) else {
        return;
    };
    let tmpl_entry = {
        let borrowed = store_rc.borrow();
        let map = if is_worker {
            &borrowed.wrk_props
        } else {
            &borrowed.win_props
        };
        map.get(prop_name).map(|e| match e {
            NavPropTemplate::Getter(g) => (true, g.clone()),
            NavPropTemplate::Method(m) => (false, m.clone()),
        })
    };
    let Some((is_getter, global_tmpl)) = tmpl_entry else {
        return;
    };
    let tmpl = v8::Local::new(scope, &global_tmpl);
    let Some(func) = tmpl.get_function(scope) else {
        return;
    };
    if is_getter {
        if let Some(gname) = v8_str(scope, &format!("get {prop_name}")) {
            func.set_name(gname);
        }
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(func.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = proto.define_property(scope, key.into(), &desc);
    } else {
        if let Some(mname) = v8_str(scope, prop_name) {
            func.set_name(mname);
        }
        let _ =
            proto.define_own_property(scope, key.into(), func.into(), v8::PropertyAttribute::NONE);
    }
}
