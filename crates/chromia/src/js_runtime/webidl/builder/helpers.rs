//! Shared V8 conversion, dictionary, private-slot, iterator, exception, and
//! transient bootstrap handshake helpers for native WebIDL interfaces.

use crate::js_runtime::webidl::dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Convenience wrapper for allocating a `v8::String`.
#[inline]
pub fn v8_str<'s>(scope: &mut v8::PinScope<'s, '_>, s: &str) -> Option<v8::Local<'s, v8::String>> {
    v8::String::new(scope, s)
}

/// Throw a V8 `TypeError` with `msg`.
pub fn throw_type_error(scope: &mut v8::PinScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::type_error(scope, s);
        scope.throw_exception(err);
    }
}

/// Throw a V8 `RangeError` with `msg`.
pub fn throw_range_error(scope: &mut v8::PinScope, msg: &str) {
    if let Some(s) = v8::String::new(scope, msg) {
        let err = v8::Exception::range_error(scope, s);
        scope.throw_exception(err);
    }
}

/// Construct and throw a native `DOMException(msg, name)` (falling back to a
/// generic V8 `Error` only if `DOMException` is not yet registered).
pub fn throw_dom_exception(scope: &mut v8::PinScope, msg: &str, name: &str) {
    if let Some(ex) = dom_exception::new_dom_exception(scope, msg, name) {
        scope.throw_exception(ex.into());
    } else if let Some(s) = v8::String::new(scope, &format!("{name}: {msg}")) {
        let err = v8::Exception::error(scope, s);
        scope.throw_exception(err);
    }
}

/// Guard for WebIDL constructors: verifies `args.is_construct_call()` and
/// throws Chrome's standard `TypeError` if invoked without `new`.
pub fn require_construct_call(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    iface_name: &str,
) -> bool {
    if args.is_construct_call() {
        true
    } else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': Please use the 'new' operator, \
                 this DOM object constructor cannot be called as a function."
            ),
        );
        false
    }
}

/// Read property `key` from `obj`.
pub fn get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let k = v8::String::new(scope, key)?;
    obj.get(scope, k.into())
}

/// Read property `key` from `obj`, distinguishing a thrown JS exception (`Err(())`)
/// from a normal return value (`Ok(val)` — which may be `undefined`).
pub(crate) fn try_get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    let k = v8::String::new(scope, key).ok_or(())?;
    obj.get(scope, k.into()).ok_or(())
}

/// Read an optional string property from a JS dictionary object while
/// propagating thrown getters or `ToString` exceptions (`Err(())`) cleanly.
pub(crate) fn try_get_opt_string(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<String>, ()> {
    let val = try_get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Ok(None);
    }
    let s = val.to_string(scope).ok_or(())?;
    Ok(Some(s.to_rust_string_lossy(scope)))
}

/// Read an optional boolean property from a JS dictionary object while
/// propagating thrown getters (`Err(())`) cleanly.
pub(crate) fn try_get_opt_bool(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<bool>, ()> {
    let val = try_get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Ok(None);
    }
    Ok(Some(val.boolean_value(scope)))
}

/// Read an optional `f64` property from a JS dictionary object while
/// propagating thrown getters or `ToNumber` exceptions (`Err(())`) cleanly.
pub(crate) fn try_get_opt_f64(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<f64>, ()> {
    let val = try_get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Ok(None);
    }
    val.number_value(scope).map(Some).ok_or(())
}

/// Read an optional `u32` property from a JS dictionary object while
/// propagating thrown getters or `ToUint32` exceptions (`Err(())`) cleanly.
pub(crate) fn try_get_opt_u32(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<u32>, ()> {
    let val = try_get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Ok(None);
    }
    val.uint32_value(scope).map(Some).ok_or(())
}

/// Read an optional `i32` property from a JS dictionary object while
/// propagating thrown getters or `ToInt32` exceptions (`Err(())`) cleanly.
pub(crate) fn try_get_opt_i32(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<i32>, ()> {
    let val = try_get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return Ok(None);
    }
    val.int32_value(scope).map(Some).ok_or(())
}

/// Read an API-private property (`v8::Private::for_api`) from `obj`.
///
/// Private slots live on the V8 JS object itself (unreachable from JS) so V8's
/// GC traces cycles naturally without creating uncollectable Rust `v8::Global`
/// strong roots.
pub fn get_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    name: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let key_str = v8::String::new(scope, name)?;
    let key = v8::Private::for_api(scope, Some(key_str));
    obj.get_private(scope, key)
}

/// Set an API-private property (`v8::Private::for_api`) on `obj`.
pub fn set_private(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    value: v8::Local<v8::Value>,
) -> bool {
    let Some(key_str) = v8::String::new(scope, name) else {
        return false;
    };
    let key = v8::Private::for_api(scope, Some(key_str));
    obj.set_private(scope, key, value).unwrap_or(false)
}

/// Delete an API-private property (`v8::Private::for_api`) from `obj`.
pub fn delete_private(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, name: &str) -> bool {
    let Some(key_str) = v8::String::new(scope, name) else {
        return false;
    };
    let key = v8::Private::for_api(scope, Some(key_str));
    obj.delete_private(scope, key).unwrap_or(false)
}

/// Get or lazily create a per-context `v8::Map` stored in a `v8::Private` slot
/// on `context.global(scope)`.
///
/// Storing JS callbacks, targets, or state values inside a private `v8::Map`
/// (keyed by integer IDs or JS objects) avoids holding `v8::Global` handles in
/// Rust structs, letting V8's GC trace and collect cyclic JS graphs cleanly.
pub fn get_or_create_global_private_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
) -> Option<v8::Local<'s, v8::Map>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key)
        && let Ok(map) = v8::Local::<v8::Map>::try_from(existing)
    {
        return Some(map);
    }
    let map = v8::Map::new(scope);
    set_private(scope, global, priv_key, map.into());
    Some(map)
}

/// Clear a per-context `v8::Map` stored via [`get_or_create_global_private_map`]
/// (no-op if never created). Useful in `reset_for_reuse` hooks.
pub fn clear_global_private_map(scope: &mut v8::PinScope, priv_key: &str) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key)
        && let Ok(map) = v8::Local::<v8::Map>::try_from(existing)
    {
        map.clear();
    }
}

/// Expose a legacy Window alias (e.g. `WebKitCSSMatrix === DOMMatrix`,
/// `WebKitMutationObserver === MutationObserver`, `webkitAudioContext === AudioContext`)
/// non-enumerably on `globalThis` in the current context.
pub fn define_alias_on_global(
    scope: &mut v8::PinScope,
    alias_name: &str,
    target: InterfaceId,
) -> bool {
    let Some(ctor) = WebIdlStore::get_constructor(scope, target) else {
        return false;
    };
    define_on_global(scope, alias_name, ctor.into())
}

/// Install a transient bootstrap factory/notify hook supporting BOTH
/// non-snapshot startup AND snapshot-restore mode with zero global leaks:
/// - If a one-shot binder `globalThis[binder_name]` already exists (snapshot
///   restore where JS bootstrap already ran), invoke it with `hook_fn` and
///   delete `globalThis[binder_name]` immediately.
/// - Otherwise (normal pre-bootstrap install), define `globalThis[hook_name]`
///   non-enumerably & configurably so JS bootstrap captures and deletes it
///   (and `cleanup_bootstrap.js` also deletes both as defense-in-depth).
pub fn install_transient_hook(
    scope: &mut v8::PinScope,
    hook_name: &str,
    binder_name: &str,
    hook_fn: v8::Local<v8::Function>,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(binder_val) = get_prop(scope, global, binder_name)
        && let Ok(binder_fn) = v8::Local::<v8::Function>::try_from(binder_val)
    {
        v8::tc_scope!(let tc, scope);
        let _ = binder_fn.call(tc, global.into(), &[hook_fn.into()]);
        if let Some(bk) = v8_str(tc, binder_name) {
            let _ = global.delete(tc, bk.into());
        }
        return;
    }
    define_on_global(scope, hook_name, hook_fn.into());
}

/// Read an optional string property from a JS dictionary object.
/// Returns `None` when the property is absent or `undefined`.
pub fn get_opt_string(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<String> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return None;
    }
    Some(val.to_string(scope)?.to_rust_string_lossy(scope))
}

/// Read an optional boolean property from a JS dictionary object.
/// Returns `None` when the property is absent or `undefined`.
pub fn get_opt_bool(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<bool> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return None;
    }
    Some(val.boolean_value(scope))
}

/// Read an optional numeric property from a JS dictionary object.
/// Returns `None` when the property is absent or `undefined`.
pub fn get_opt_f64(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str) -> Option<f64> {
    let val = get_prop(scope, obj, key)?;
    if val.is_undefined() {
        return None;
    }
    val.number_value(scope)
}

/// Convert any JS value to a Rust `String` using JS `ToString` semantics,
/// returning `None` if `ToString` throws (e.g. a `Symbol`).
pub fn to_rust_string(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    val.to_string(scope).map(|s| s.to_rust_string_lossy(scope))
}

/// Define a property on the current context's `globalThis` with standard
/// WebIDL constructor attributes (`{ writable: true, enumerable: false, configurable: true }`).
pub fn define_on_global(scope: &mut v8::PinScope, name: &str, value: v8::Local<v8::Value>) -> bool {
    if WebIdlStore::is_suppressing_global_define(scope) {
        return false;
    }
    let global = scope.get_current_context().global(scope);
    let Some(key) = v8::String::new(scope, name) else {
        return false;
    };
    global
        .define_own_property(scope, key.into(), value, v8::PropertyAttribute::DONT_ENUM)
        .unwrap_or(false)
}

/// Instantiate a registered [`InterfaceId`]'s `FunctionTemplate` in the current
/// context and wire its full WebIDL constructor prototype chain
/// (`Object.getPrototypeOf(SubCtor) === SuperCtor`) WITHOUT defining it on
/// `globalThis`. Used by lazy data property getters so sibling properties on
/// `globalThis` are never clobbered.
pub fn instantiate_interface_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
) -> Option<v8::Local<'s, v8::Function>> {
    // Wire parent chain from root parent down to `id` so
    // `Object.getPrototypeOf(SubCtor) === SuperCtor` holds even when a
    // subclass is materialized before its superclass.
    let parent_ctor = id
        .parent()
        .and_then(|parent_id| instantiate_interface_ctor(scope, parent_id));
    let func = WebIdlStore::get_constructor(scope, id)?;
    if let Some(name) = v8::String::new(scope, id.name()) {
        func.set_name(name);
    }
    if let Some(pctor) = parent_ctor {
        func.set_prototype(scope, pctor.into());
    }
    Some(func)
}

/// Instantiate a previously registered [`InterfaceId`]'s `FunctionTemplate` in
/// the current context and expose it non-enumerably on `globalThis`.
pub fn install_template_on_global<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: InterfaceId,
) -> Option<v8::Local<'s, v8::Function>> {
    if WebIdlStore::is_suppressing_global_define(scope) {
        return None;
    }
    let func = instantiate_interface_ctor(scope, id)?;
    if !id.is_no_interface_object() {
        define_on_global(scope, id.name(), func.into());
    }
    Some(func)
}

/// Alias `Ctor.prototype[Symbol.iterator] = Ctor.prototype[method_name]` in the
/// current context (`{ writable: true, enumerable: false, configurable: true }`).
pub fn set_symbol_iterator_alias(
    scope: &mut v8::PinScope,
    id: InterfaceId,
    method_name: &str,
) -> bool {
    let Some(proto) = WebIdlStore::get_prototype(scope, id) else {
        return false;
    };
    let Some(method) = get_prop(scope, proto, method_name) else {
        return false;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    proto
        .define_own_property(
            scope,
            sym_iter.into(),
            method,
            v8::PropertyAttribute::DONT_ENUM,
        )
        .unwrap_or(false)
}

/// Create a genuine native V8 iterator (`%ArrayIterator%`, inheriting from
/// `%IteratorPrototype%` with native `next()`) yielding the elements of `items`.
///
/// Ideal for `URLSearchParams`, `Headers`, `FormData`, `DOMTokenList`,
/// `NodeList`, `HTMLCollection`, `DOMRectList`, `StyleSheetList`, `CSSRuleList`.
pub fn make_array_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let arr = v8::Array::new_with_elements(scope, items);
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_fn_val = arr.get(scope, sym_iter.into())?;
    let iter_fn = v8::Local::<v8::Function>::try_from(iter_fn_val).ok()?;
    iter_fn.call(scope, arr.into(), &[])
}

/// Create a native `Promise` resolved with `val`.
pub fn make_resolved_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    resolver.resolve(scope, val);
    Some(resolver.get_promise(scope))
}

/// Create a native `Promise` rejected with `reason`.
pub fn make_rejected_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    resolver.reject(scope, reason);
    Some(resolver.get_promise(scope))
}
