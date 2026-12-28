//! Native V8 WebIDL Wave 6 Storage/Cache/Cookie interfaces:
//! - `Cache` & `CacheStorage` (`globalThis.caches`, `[Exposed=(Window,Worker), SecureContext]`)
//! - `StorageManager` (`navigator.storage`, `[Exposed=(Window,Worker), SecureContext]`)
//! - `CookieStore` (`globalThis.cookieStore`) & `CookieChangeEvent` (`[Exposed=Window, SecureContext]`)
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC-cycle roots.
//! - All per-realm singletons (`caches`, `cookieStore`, `StorageManager`) and
//!   event-handler / frozen-array fields live in `v8::Private` slots traced by V8 GC.
//! - Cache entries live in a bounded pure-POD `CacheStoreState` in `WebIdlStore`
//!   (64 MiB / 10,000-entry DoS cap) cleared cleanly on `reset_for_reuse`.

mod cache;
mod cache_add;
mod cache_storage_iface;
mod cache_store;
mod cookie_event;
mod cookie_store;
mod storage_manager;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    define_on_global, get_private, install_template_on_global, install_transient_hook, set_private,
    v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};

pub(crate) use cache_store::{estimated_cache_bytes, CacheStoreState};

const PRIV_WIN_CACHES: &str = "__bo_win_caches__";
const PRIV_WIN_COOKIE_STORE: &str = "__bo_win_cookie_store__";
const HOOK_GET_STORAGE_MANAGER: &str = "__bo_get_storage_manager";
const BINDER_GET_STORAGE_MANAGER: &str = "__bo_bind_storage_manager";
const HOOK_STORAGE_SET_SECURE: &str = "__bo_storage_set_secure";

pub(super) fn read_is_secure_context(scope: &v8::PinScope) -> bool {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .map(|s| s.is_secure_context)
        .unwrap_or(true)
}

pub(super) fn is_worker_realm(scope: &v8::PinScope) -> bool {
    WebIdlStore::get_template(scope, InterfaceId::CookieStore).is_none()
}

pub(super) fn make_rejected_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.reject(scope, err);
    Some(resolver.get_promise(scope))
}

pub(super) fn make_rejected_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let s = v8_str(scope, msg)?;
    let err = v8::Exception::type_error(scope, s);
    make_rejected_with(scope, err)
}

pub(super) fn make_rejected_dom_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let err: v8::Local<v8::Value> = if let Some(ex) =
        crate::js_runtime::webidl::dom_exception::new_dom_exception(scope, msg, name)
    {
        ex.into()
    } else {
        let s = v8_str(scope, &format!("{name}: {msg}"))?;
        v8::Exception::error(scope, s)
    };
    make_rejected_with(scope, err)
}

fn install_global_getter(
    scope: &mut v8::PinScope,
    prop_name: &str,
    getter_name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter) = v8::Function::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, getter_name) {
        getter.set_name(gname);
    }
    let Some(key) = v8_str(scope, prop_name) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
}

fn global_get_caches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_CACHES) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::CacheStorage) {
            rv.set(existing);
            return;
        }
    }
    if let Some(cs) = cache_storage_iface::new_cache_storage(scope) {
        set_private(scope, global, PRIV_WIN_CACHES, cs.into());
        rv.set(cs.into());
    }
}

fn global_get_cookie_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_COOKIE_STORE) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::CookieStore) {
            rv.set(existing);
            return;
        }
    }
    if let Some(cs) = cookie_store::new_cookie_store(scope) {
        set_private(scope, global, PRIV_WIN_COOKIE_STORE, cs.into());
        rv.set(cs.into());
    }
}

fn hook_get_storage_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !read_is_secure_context(scope) {
        rv.set(v8::undefined(scope).into());
        return;
    }
    if let Some(sm) = storage_manager::get_or_create_storage_manager(scope) {
        rv.set(sm.into());
    }
}

fn hook_storage_set_secure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let is_secure = args.length() >= 1 && args.get(0).boolean_value(scope);
    apply_secure_context(scope, is_secure);
    let global = scope.get_current_context().global(scope);
    if let Some(k) = v8_str(scope, HOOK_STORAGE_SET_SECURE) {
        let _ = global.delete(scope, k.into());
    }
}

/// Apply Chrome-148-accurate `[SecureContext]` gating for Wave 6 secure-only
/// Storage/Cache/Cookie interfaces and globals.
pub fn apply_secure_context(scope: &mut v8::PinScope<'_, '_>, is_secure: bool) {
    let global = scope.get_current_context().global(scope);
    let is_worker = is_worker_realm(scope);
    if is_secure {
        let _ = install_template_on_global(scope, InterfaceId::Cache);
        let _ = install_template_on_global(scope, InterfaceId::CacheStorage);
        let _ = install_template_on_global(scope, InterfaceId::StorageManager);
        install_global_getter(scope, "caches", "get caches", global_get_caches);
        if !is_worker {
            let _ = install_template_on_global(scope, InterfaceId::CookieStore);
            let _ = install_template_on_global(scope, InterfaceId::CookieChangeEvent);
            install_global_getter(
                scope,
                "cookieStore",
                "get cookieStore",
                global_get_cookie_store,
            );
        }
    } else {
        for name in [
            "Cache",
            "CacheStorage",
            "caches",
            "StorageManager",
            "CookieStore",
            "CookieChangeEvent",
            "cookieStore",
        ] {
            if let Some(k) = v8_str(scope, name) {
                let _ = global.delete(scope, k.into());
            }
        }
    }
}

fn cache_storage_context_hook(scope: &mut v8::PinScope) {
    let is_secure = read_is_secure_context(scope);
    apply_secure_context(scope, is_secure);
}

/// Install Wave 6 `Cache`, `CacheStorage`, `StorageManager`, `CookieStore`,
/// and `CookieChangeEvent` interfaces into the current Window or Worker realm.
pub fn install(scope: &mut v8::PinScope<'_, '_>, is_worker: bool) {
    let _ = WebIdlStore::clone_module_rc(scope, CacheStoreState::default);
    cache::install(scope);
    cache_storage_iface::install(scope);
    storage_manager::install(scope);
    if !is_worker {
        cookie_event::install(scope);
        cookie_store::install(scope);
    }

    WebIdlStore::register_context_hook(scope, cache_storage_context_hook);
    cache_storage_context_hook(scope);

    if let Some(sm_hook) = v8::Function::builder(hook_get_storage_manager)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        install_transient_hook(
            scope,
            HOOK_GET_STORAGE_MANAGER,
            BINDER_GET_STORAGE_MANAGER,
            sm_hook,
        );
    }

    if !is_worker {
        if let Some(sec_hook) = v8::Function::builder(hook_storage_set_secure)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            define_on_global(scope, HOOK_STORAGE_SET_SECURE, sec_hook.into());
        }
    }
}

/// Clear per-page cached responses & `cookieStore.onchange`, and re-sync
/// `[SecureContext]` exposure on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope<'_, '_>) {
    cache_store::reset_store(scope);
    cookie_store::reset_cookie_store_handler(scope, PRIV_WIN_COOKIE_STORE);
    let is_secure = read_is_secure_context(scope);
    apply_secure_context(scope, is_secure);
}
