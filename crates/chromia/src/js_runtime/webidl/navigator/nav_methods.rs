//! Core `Navigator.prototype` method implementations: real `sendBeacon`
//! (`fetch` keepalive), OS-coherent `requestMediaKeySystemAccess` (EME),
//! `getBattery`, `getGamepads`, `javaEnabled`, `vibrate`,
//! `getInstalledRelatedApps`, `requestMIDIAccess`, `registerProtocolHandler`,
//! `unregisterProtocolHandler`, `getUserMedia`/`webkitGetUserMedia`,
//! `clearAppBadge`/`setAppBadge`, and `canShare`/`share`.

use super::clipboard_battery_net_eme::new_media_key_system_access;
use super::shared::{
    reject_dom_error, reject_type_error, resolve_undef, resolve_val, with_profile,
};
use crate::js_runtime::webidl::builder::{
    get_prop, make_rejected_promise, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Resolve a beacon URL relative to `globalThis.location.href` (treating `""`
/// as the current document URL, matching real Chrome).
fn resolve_beacon_url(scope: &mut v8::PinScope, raw_url: &str) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    let base_href = get_prop(scope, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|loc| get_prop(scope, loc, "href"))
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_else(|| "about:blank".to_string());
    if raw_url.is_empty() {
        return url::Url::parse(&base_href).ok().map(|u| u.to_string());
    }
    if let Ok(abs) = url::Url::parse(raw_url) {
        return Some(abs.to_string());
    }
    url::Url::parse(&base_href)
        .ok()
        .and_then(|base| base.join(raw_url).ok())
        .map(|u| u.to_string())
}

fn noop_catch_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn beacon_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(url_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Some(init_val) = payload.get_index(scope, 1) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let Some(fetch_fn) =
        get_prop(scope, global, "fetch").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    if let Some(res) = fetch_fn.call(tc, global.into(), &[url_val, init_val]) {
        if let Ok(promise) = v8::Local::<v8::Promise>::try_from(res) {
            if let Some(noop) = v8::Function::builder(noop_catch_cb)
                .length(0)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(tc)
            {
                let _ = promise.catch(tc, noop);
            }
        }
    }
}

pub(super) fn nav_send_beacon<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'sendBeacon' on 'Navigator': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(abs_url) = resolve_beacon_url(scope, &raw_url) else {
        rv.set_bool(false);
        return;
    };
    let init = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8_str(scope, "method"), v8_str(scope, "POST")) {
        let _ = init.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "keepalive") {
        let t = v8::Boolean::new(scope, true);
        let _ = init.set(scope, k.into(), t.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "credentials"), v8_str(scope, "include")) {
        let _ = init.set(scope, k.into(), v.into());
    }
    let data = args.get(1);
    if !data.is_null_or_undefined() {
        let headers = v8::Object::new(scope);
        let mut set_ct: Option<String> = None;
        let body_val: v8::Local<v8::Value> = if data.is_string() {
            set_ct = Some("text/plain;charset=UTF-8".to_string());
            data
        } else if WebIdlStore::is_instance(scope, data, InterfaceId::Blob) {
            if let Ok(obj) = v8::Local::<v8::Object>::try_from(data) {
                if let Some(ct) = get_prop(scope, obj, "type")
                    .and_then(|v| to_rust_string(scope, v))
                    .filter(|s| !s.is_empty())
                {
                    set_ct = Some(ct);
                }
            }
            data
        } else if data.is_array_buffer() || data.is_array_buffer_view() {
            set_ct = Some("application/octet-stream".to_string());
            data
        } else if WebIdlStore::is_instance(scope, data, InterfaceId::FormData) {
            data
        } else if WebIdlStore::is_instance(scope, data, InterfaceId::UrlSearchParams) {
            set_ct = Some("application/x-www-form-urlencoded;charset=UTF-8".to_string());
            match to_rust_string(scope, data).and_then(|s| v8_str(scope, &s)) {
                Some(s) => s.into(),
                None => return,
            }
        } else {
            set_ct = Some("text/plain;charset=UTF-8".to_string());
            match to_rust_string(scope, data).and_then(|s| v8_str(scope, &s)) {
                Some(s) => s.into(),
                None => return,
            }
        };
        if let Some(k) = v8_str(scope, "body") {
            let _ = init.set(scope, k.into(), body_val);
        }
        if let Some(ct) = set_ct {
            if let (Some(k), Some(v), Some(hk)) = (
                v8_str(scope, "content-type"),
                v8_str(scope, &ct),
                v8_str(scope, "headers"),
            ) {
                let _ = headers.set(scope, k.into(), v.into());
                let _ = init.set(scope, hk.into(), headers.into());
            }
        }
    }

    if let (Some(url_v), Some(resolver)) =
        (v8_str(scope, &abs_url), v8::PromiseResolver::new(scope))
    {
        let payload = v8::Array::new(scope, 2);
        payload.set_index(scope, 0, url_v.into());
        payload.set_index(scope, 1, init.into());
        if let Some(cb) = v8::Function::builder(beacon_microtask_cb)
            .length(0)
            .data(payload.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            let u = v8::undefined(scope);
            let _ = resolver.resolve(scope, u.into());
            let _ = resolver.get_promise(scope).then(scope, cb);
        }
    }
    rv.set_bool(true);
}

pub(super) fn nav_request_media_key_system_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Navigator) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 2 {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': 2 arguments required.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let key_system = {
        v8::tc_scope!(let tc, scope);
        let s = to_rust_string(tc, args.get(0));
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        s.unwrap_or_default()
    };
    if key_system.is_empty() {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': The keySystem parameter is empty.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let first_cfg = if let Ok(arr) = v8::Local::<v8::Array>::try_from(args.get(1)) {
        v8::tc_scope!(let tc, scope);
        let item = arr.get_index(tc, 0);
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        item.and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    } else {
        None
    };

    let os_name = with_profile(scope, |opt| {
        opt.map(|p| p.os_name.clone())
            .unwrap_or_else(|| "Windows".to_string())
    });
    let is_win = os_name == "Windows";
    let is_mac = os_name == "macOS";
    let supported = key_system == "org.w3.clearkey"
        || (key_system == "com.widevine.alpha" && (is_win || is_mac))
        || (key_system == "com.microsoft.playready" && is_win);

    if !supported {
        if let Some(p) = reject_dom_error(
            scope,
            "Failed to execute 'requestMediaKeySystemAccess' on 'Navigator': Requested configuration is not supported.",
            "NotSupportedError",
        ) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(access) = new_media_key_system_access(scope, key_system, first_cfg) {
        if let Some(p) = resolve_val(scope, access.into()) {
            rv.set(p.into());
        }
    }
}

pub(super) fn nav_java_enabled<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

pub(super) fn nav_vibrate<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

pub(super) fn nav_get_gamepads<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = v8::Array::new(scope, 4);
    let n = v8::null(scope);
    for i in 0..4 {
        arr.set_index(scope, i, n.into());
    }
    rv.set(arr.into());
}

pub(super) fn nav_get_installed_related_apps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Navigator) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let arr = v8::Array::new(scope, 0);
    if let Some(p) = resolve_val(scope, arr.into()) {
        rv.set(p.into());
    }
}

pub(super) fn nav_request_midi_access<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Navigator) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = reject_dom_error(scope, "Permission denied", "SecurityError") {
        rv.set(p.into());
    }
}

pub(super) fn nav_get_user_media<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() >= 3 {
        if let Ok(err_cb) = v8::Local::<v8::Function>::try_from(args.get(2)) {
            let err_val: v8::Local<v8::Value> =
                new_dom_exception(scope, "Permission denied", "NotAllowedError")
                    .map(Into::into)
                    .or_else(|| {
                        v8_str(scope, "Permission denied").map(|s| v8::Exception::error(scope, s))
                    })
                    .unwrap_or_else(|| v8::undefined(scope).into());
            let global = scope.get_current_context().global(scope);
            let _ = err_cb.call(scope, global.into(), &[err_val]);
        }
    }
}

pub(super) fn nav_protocol_handler_noop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute protocol handler operation on 'Navigator': 2 arguments required.",
        );
    }
}

pub(super) fn nav_resolve_undef<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Navigator) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

pub(super) fn nav_can_share<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

pub(super) fn nav_share<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Navigator) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = reject_dom_error(scope, "Permission denied", "NotAllowedError") {
        rv.set(p.into());
    }
}
