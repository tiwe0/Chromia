//! Native V8 WHATWG Storage Standard `StorageManager` interface
//! (`[Exposed=(Window,Worker), SecureContext]`, exposed via `navigator.storage`).

use super::{estimated_cache_bytes, make_rejected_dom_error, make_rejected_type_error};
use crate::js_runtime::webidl::builder::{
    get_private, make_resolved_promise, set_private, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::indexeddb;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};

/// Plausible Chrome desktop storage quota (~120 GiB, matching Chrome's ~60%
/// free-disk estimate on modern desktops).
const CHROME_DESKTOP_QUOTA_BYTES: f64 = 128_849_018_880.0;
const PRIV_STORAGE_MANAGER: &str = "__bo_storage_manager__";

struct StorageManagerState;

fn require_storage_manager(scope: &v8::PinScope, this: v8::Local<v8::Value>) -> bool {
    WebIdlStore::is_instance(scope, this, InterfaceId::StorageManager)
}

pub(super) fn get_or_create_storage_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_STORAGE_MANAGER) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::StorageManager) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(scope, InterfaceId::StorageManager, StorageManagerState)?;
    set_private(scope, global, PRIV_STORAGE_MANAGER, obj.into());
    Some(obj)
}

fn sm_estimate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_storage_manager(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let idb_bytes = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        indexeddb::estimated_usage_bytes(&op_state)
    };
    let cache_bytes = estimated_cache_bytes(scope);
    let total_usage = idb_bytes.saturating_add(cache_bytes);

    let details = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "indexedDB") {
        let v = v8::Number::new(scope, idb_bytes as f64);
        let _ = details.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "caches") {
        let v = v8::Number::new(scope, cache_bytes as f64);
        let _ = details.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "serviceWorkerRegistrations") {
        let v = v8::Number::new(scope, 0.0);
        let _ = details.set(scope, k.into(), v.into());
    }

    let result = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "quota") {
        let v = v8::Number::new(scope, CHROME_DESKTOP_QUOTA_BYTES);
        let _ = result.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "usage") {
        let v = v8::Number::new(scope, total_usage as f64);
        let _ = result.set(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "usageDetails") {
        let _ = result.set(scope, k.into(), details.into());
    }

    if let Some(p) = make_resolved_promise(scope, result.into()) {
        rv.set(p.into());
    }
}

fn sm_persist<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_storage_manager(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let val = v8::Boolean::new(scope, false);
    if let Some(p) = make_resolved_promise(scope, val.into()) {
        rv.set(p.into());
    }
}

fn sm_persisted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_storage_manager(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let val = v8::Boolean::new(scope, false);
    if let Some(p) = make_resolved_promise(scope, val.into()) {
        rv.set(p.into());
    }
}

fn sm_get_directory<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_storage_manager(scope, args.this().into()) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = make_rejected_dom_error(
        scope,
        "Storage directory access is denied.",
        "SecurityError",
    ) {
        rv.set(p.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::StorageManager)
        .method_unchecked("estimate", sm_estimate, 0)
        .method_unchecked("getDirectory", sm_get_directory, 0)
        .method_unchecked("persist", sm_persist, 0)
        .method_unchecked("persisted", sm_persisted, 0)
        .finish();
}
