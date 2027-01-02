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

/// Whether the function that was called under `scope` has been ended because it
/// ran for too long.
///
/// V8 ends only the innermost script, and the one that called us would go on. It
/// is ended here too, and with it all that would still be called in between.
pub(crate) fn was_ended(
    scope: &v8::PinnedRef<'_, v8::TryCatch<'_, '_, v8::HandleScope<'_>>>,
) -> bool {
    let ended = scope.has_terminated();
    if ended {
        scope.terminate_execution();
    }
    ended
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

/// Expose the constructor of `target` non-enumerably on `globalThis` in the
/// current context, under `alias_name` (e.g. `WebKitCSSMatrix === DOMMatrix`,
/// `WebKitMutationObserver === MutationObserver`, `webkitAudioContext === AudioContext`).
pub fn define_alias_on_global(
    scope: &mut v8::PinScope,
    alias_name: &'static str,
    target: InterfaceId,
) -> bool {
    WebIdlStore::register_alias(scope, alias_name, target);
    define_interface_on_global(scope, alias_name, target)
}

/// Expose the constructor of `id` as `name`, lazily.
pub(crate) fn define_interface_on_global(
    scope: &mut v8::PinScope,
    name: &str,
    id: InterfaceId,
) -> bool {
    if !WebIdlStore::is_registered(scope, id) {
        return false;
    }
    let data = v8::Integer::new(scope, id as i32);
    define_lazy_on_global(scope, name, interface_object_getter, data.into())
}

fn interface_object_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _name: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) {
    let Some(id) = args
        .data()
        .int32_value(scope)
        .and_then(InterfaceId::from_i32)
    else {
        return;
    };
    let Some(realm) = args.holder().get_creation_context(scope) else {
        return;
    };
    let scope = &mut v8::ContextScope::new(scope, realm);
    if let Some(ctor) = WebIdlStore::get_constructor(scope, id) {
        rv.set(ctor.into());
    }
}

/// Define `name` non-enumerably on `globalThis` in the current context, with a
/// value that `getter` creates when something first reads it.
///
/// Creating a constructor creates its prototype object and a function for each
/// of its methods. There are about 900 interfaces and a page uses a few dozen
/// of them. Creating all of them doubled the memory of an empty page.
/// To a script it is the plain data property that it turns into. Chrome installs
/// its interfaces the same way.
///
/// V8 calls `getter` in the context of the reader, which may be another realm,
/// as in `frame.contentWindow.Event`. A getter therefore has to enter the
/// creation context of `args.holder()`.
pub fn define_lazy_on_global(
    scope: &mut v8::PinScope,
    name: &str,
    getter: impl v8::MapFnTo<v8::AccessorNameGetterCallback>,
    data: v8::Local<v8::Value>,
) -> bool {
    let Some(key) = v8::String::new(scope, name) else {
        return false;
    };
    let global = scope.get_current_context().global(scope);
    global
        .set_lazy_data_property_with_data(
            scope,
            key.into(),
            getter,
            data,
            v8::PropertyAttribute::DONT_ENUM,
            v8::SideEffectType::HasNoSideEffect,
            v8::SideEffectType::HasSideEffect,
        )
        .unwrap_or(false)
}

/// The value of a property that [`define_lazy_on_global`] defines: a constructor
/// with a `name` of its own that makes instances of the interface `id`, as
/// `Image` does for `HTMLImageElement`.
pub(crate) fn named_constructor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::PropertyCallbackArguments<'s>,
    name: &str,
    id: InterfaceId,
    callback: impl v8::MapFnTo<v8::FunctionCallback>,
) -> Option<v8::Local<'s, v8::Function>> {
    let realm = args.holder().get_creation_context(scope)?;
    let scope = &mut v8::ContextScope::new(scope, realm);
    let prototype = WebIdlStore::get_prototype(scope, id)?;
    let constructor = v8::Function::builder(callback).length(0).build(scope)?;
    constructor.set_name(v8_str(scope, name)?);
    let key = v8_str(scope, "prototype")?.into();
    let attributes = v8::PropertyAttribute::READ_ONLY
        | v8::PropertyAttribute::DONT_ENUM
        | v8::PropertyAttribute::DONT_DELETE;
    constructor.define_own_property(scope, key, prototype.into(), attributes)?;
    Some(constructor)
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
    let global = scope.get_current_context().global(scope);
    let Some(key) = v8::String::new(scope, name) else {
        return false;
    };
    global
        .define_own_property(scope, key.into(), value, v8::PropertyAttribute::DONT_ENUM)
        .unwrap_or(false)
}

/// Expose a previously registered [`InterfaceId`] non-enumerably on
/// `globalThis` in the current context.
pub fn install_template_on_global(scope: &mut v8::PinScope, id: InterfaceId) -> bool {
    !id.is_no_interface_object() && define_interface_on_global(scope, id.name(), id)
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

/// Consume a JS iterable into a `Vec<v8::Local<v8::Value>>`, returning `None`
/// if a JS exception was thrown during iteration.
pub(crate) fn collect_iterable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<'s, v8::Object>,
    iter_fn: v8::Local<'s, v8::Function>,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    let iter_val = iter_fn.call(scope, obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            "Result of the Symbol.iterator method is not an object",
        );
        return None;
    };
    let next_val = get_prop(scope, iter_obj, "next")?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(scope, "Iterator next property is not callable");
        return None;
    };

    let mut out = Vec::new();
    loop {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(scope, "Iterator result is not an object");
            return None;
        };
        let done = get_prop(scope, step_obj, "done")
            .map(|v| v.boolean_value(scope))
            .unwrap_or(false);
        if done {
            break;
        }
        let value =
            get_prop(scope, step_obj, "value").unwrap_or_else(|| v8::undefined(scope).into());
        out.push(value);
    }
    Some(out)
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
