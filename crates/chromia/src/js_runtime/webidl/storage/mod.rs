//! Native V8 implementations of `Storage` and `StorageEvent` (WHATWG HTML §11.2).
//!
//! `Storage` uses V8's `NamedPropertyHandlerConfiguration` (with
//! `NON_MASKING | ONLY_INTERCEPT_STRINGS`) and
//! `IndexedPropertyHandlerConfiguration` backed directly by `DomState.storage`
//! via `JsRuntime::op_state_from(scope)`. This gives real `instanceof Storage`,
//! native `[native code]` methods, `in`/`Object.keys`/`delete`/property access,
//! and 5 MiB (`5_242_880` code units) `QuotaExceededError` enforcement without
//! a JS `Proxy` or dependency on `Deno.core.ops`.

mod event;

use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::tab_context::{normalize_origin, StorageSetOutcome, TabContextBinding};
use deno_core::{v8, JsRuntime};
use std::collections::HashMap;

/// 5 MiB per storage area in UTF-16 code units (matching Chrome and legacy JS shim).
pub const STORAGE_QUOTA_UNITS: usize = 5_242_880;

const PRIV_LOCAL_STORAGE: &str = "__bo_local_storage_inst__";
const PRIV_SESSION_STORAGE: &str = "__bo_session_storage_inst__";

/// Which `DomState.storage` bucket a `Storage` instance fronts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StorageBucket {
    Local,
    Session,
}

impl StorageBucket {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Session => "session",
        }
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Returns `true` iff `key` is a canonical V8 array index (`0..=u32::MAX - 1`).
fn parse_v8_array_index(key: &str) -> Option<u32> {
    let idx = key.parse::<u32>().ok()?;
    if idx == u32::MAX {
        return None;
    }
    if idx.to_string() == key {
        Some(idx)
    } else {
        None
    }
}

fn bucket_of(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<StorageBucket> {
    WebIdlStore::with_state::<StorageBucket, _>(scope, obj.into(), InterfaceId::Storage, |b| *b)
}

fn shared_local_binding(scope: &v8::PinScope) -> Option<(TabContextBinding, String, String)> {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let binding = borrowed.try_borrow::<TabContextBinding>()?.clone();
    let base_url = borrowed
        .try_borrow::<DomState>()
        .and_then(|d| d.base_url.as_ref().map(|u| u.as_str().to_string()));
    drop(borrowed);
    let (url, origin) = match base_url {
        Some(u) => {
            let o = normalize_origin(&u);
            (u, o)
        }
        None => binding
            .context
            .get_inbox(&binding.tab_id)
            .map(|i| (i.url(), i.origin()))
            .unwrap_or_else(|| (String::new(), "null".to_string())),
    };
    if origin.is_empty() || origin == "null" {
        return None;
    }
    Some((binding, url, origin))
}

fn with_bucket<R>(
    scope: &v8::PinScope,
    bucket: StorageBucket,
    f: impl FnOnce(&HashMap<String, String>) -> R,
) -> Option<R> {
    if bucket == StorageBucket::Local {
        if let Some((binding, _, origin)) = shared_local_binding(scope) {
            let snap = binding.context.local_storage().snapshot_origin(&origin);
            return Some(f(&snap));
        }
    }
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    let dom = borrowed.try_borrow::<DomState>()?;
    let map = dom.storage.get(bucket.as_str())?;
    Some(f(map))
}

fn with_bucket_mut<R>(
    scope: &v8::PinScope,
    bucket: StorageBucket,
    f: impl FnOnce(&mut HashMap<String, String>) -> R,
) -> Option<R> {
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    let dom = borrowed.try_borrow_mut::<DomState>()?;
    let map = dom.storage.entry(bucket.as_str().to_string()).or_default();
    Some(f(map))
}

fn storage_set_checked(
    scope: &mut v8::PinScope,
    bucket: StorageBucket,
    key: String,
    value: String,
) -> bool {
    if bucket == StorageBucket::Local {
        if let Some((binding, url, origin)) = shared_local_binding(scope) {
            match binding.context.local_storage().set_item_checked(
                &origin,
                key.clone(),
                value.clone(),
                STORAGE_QUOTA_UNITS,
            ) {
                StorageSetOutcome::Changed { old_value } => {
                    binding.context.broadcast_storage_event(
                        &binding.tab_id,
                        &origin,
                        &url,
                        Some(key),
                        old_value,
                        Some(value),
                    );
                    return true;
                }
                StorageSetOutcome::Unchanged => return true,
                StorageSetOutcome::QuotaExceeded => {
                    throw_dom_exception(
                        scope,
                        &format!(
                            "Failed to execute 'setItem' on 'Storage': Setting the value of '{key}' exceeded the quota."
                        ),
                        "QuotaExceededError",
                    );
                    return false;
                }
            }
        }
    }

    let new_size = utf16_len(&key) + utf16_len(&value);
    let exceeded = with_bucket_mut(scope, bucket, |map| {
        let current_size: usize = map.iter().map(|(k, v)| utf16_len(k) + utf16_len(v)).sum();
        let old_size = map
            .get(&key)
            .map(|v| utf16_len(&key) + utf16_len(v))
            .unwrap_or(0);
        if current_size.saturating_sub(old_size) + new_size > STORAGE_QUOTA_UNITS {
            return true;
        }
        map.insert(key.clone(), value);
        false
    })
    .unwrap_or(false);

    if exceeded {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'setItem' on 'Storage': Setting the value of '{key}' exceeded the quota."
            ),
            "QuotaExceededError",
        );
        return false;
    }
    true
}

fn storage_remove_key(scope: &v8::PinScope, bucket: StorageBucket, key: &str) -> bool {
    if bucket == StorageBucket::Local {
        if let Some((binding, url, origin)) = shared_local_binding(scope) {
            if let Some(old_val) = binding.context.local_storage().remove_item(&origin, key) {
                binding.context.broadcast_storage_event(
                    &binding.tab_id,
                    &origin,
                    &url,
                    Some(key.to_string()),
                    Some(old_val),
                    None,
                );
                return true;
            }
            return false;
        }
    }
    with_bucket_mut(scope, bucket, |m| m.remove(key).is_some()).unwrap_or(false)
}

fn storage_clear_bucket(scope: &v8::PinScope, bucket: StorageBucket) {
    if bucket == StorageBucket::Local {
        if let Some((binding, url, origin)) = shared_local_binding(scope) {
            if binding.context.local_storage().clear(&origin) {
                binding.context.broadcast_storage_event(
                    &binding.tab_id,
                    &origin,
                    &url,
                    None,
                    None,
                    None,
                );
            }
            return;
        }
    }
    with_bucket_mut(scope, bucket, |m| {
        m.clear();
    });
}

// ---------------------------------------------------------------------------
// Storage.prototype accessors & methods
// ---------------------------------------------------------------------------

fn storage_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(bucket) = bucket_of(scope, args.this()) else {
        return;
    };
    let len = with_bucket(scope, bucket, |m| m.len() as u32).unwrap_or(0);
    rv.set_uint32(len);
}

fn storage_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'key' on 'Storage': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(bucket) = bucket_of(scope, args.this()) else {
        return;
    };
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let found = with_bucket(scope, bucket, |m| m.keys().nth(idx as usize).cloned()).flatten();
    match found {
        Some(k) => {
            if let Some(s) = v8_str(scope, &k) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn storage_get_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getItem' on 'Storage': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(bucket) = bucket_of(scope, args.this()) else {
        return;
    };
    let Some(key) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let val = with_bucket(scope, bucket, |m| m.get(&key).cloned()).flatten();
    match val {
        Some(v) => {
            if let Some(s) = v8_str(scope, &v) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn storage_set_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'setItem' on 'Storage': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(bucket) = bucket_of(scope, args.this()) else {
        return;
    };
    let Some(key) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    storage_set_checked(scope, bucket, key, val);
}

fn storage_remove_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeItem' on 'Storage': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(bucket) = bucket_of(scope, args.this()) else {
        return;
    };
    let Some(key) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let _ = storage_remove_key(scope, bucket, &key);
}

fn storage_clear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(bucket) = bucket_of(scope, args.this()) else {
        return;
    };
    storage_clear_bucket(scope, bucket);
}

// ---------------------------------------------------------------------------
// V8 Named-property interceptor (`localStorage.foo`, `'foo' in localStorage`,
// `delete localStorage.foo`, `Object.keys(localStorage)`)
// ---------------------------------------------------------------------------

fn named_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let val = with_bucket(scope, bucket, |m| m.get(&key).cloned()).flatten();
    if let Some(v) = val {
        if let Some(s) = v8_str(scope, &v) {
            rv.set(s.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn named_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let exists = with_bucket(scope, bucket, |m| m.contains_key(&key)).unwrap_or(false);
    if exists {
        // PropertyAttribute::NONE (0) => writable, enumerable, configurable.
        rv.set_int32(0);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn named_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let Some(val) = to_rust_string(scope, value) else {
        return v8::Intercepted::kYes;
    };
    rv.set_bool(storage_set_checked(scope, bucket, key, val));
    v8::Intercepted::kYes
}

fn named_definer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    desc: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    if !desc.has_value() {
        return v8::Intercepted::kNo;
    }
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let Some(val) = to_rust_string(scope, desc.value()) else {
        return v8::Intercepted::kYes;
    };
    rv.set_bool(storage_set_checked(scope, bucket, key, val));
    v8::Intercepted::kYes
}

fn named_deleter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let removed = storage_remove_key(scope, bucket, &key);
    if removed {
        rv.set_bool(true);
        return v8::Intercepted::kYes;
    }
    // Decline non-storage keys so ordinary own properties (e.g. accessors
    // declined by `named_definer`) can still be deleted via `delete`.
    v8::Intercepted::kNo
}

fn named_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return;
    };
    let keys: Vec<String> = with_bucket(scope, bucket, |m| {
        m.keys()
            .filter(|k| parse_v8_array_index(k).is_none())
            .cloned()
            .collect()
    })
    .unwrap_or_default();
    let arr = v8::Array::new(scope, keys.len() as i32);
    for (i, k) in keys.iter().enumerate() {
        if let Some(s) = v8_str(scope, k) {
            arr.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(arr);
}

// ---------------------------------------------------------------------------
// V8 Indexed-property interceptor (`localStorage[0]`, `localStorage['0']`)
// ---------------------------------------------------------------------------

fn indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = index.to_string();
    let val = with_bucket(scope, bucket, |m| m.get(&key).cloned()).flatten();
    if let Some(v) = val {
        if let Some(s) = v8_str(scope, &v) {
            rv.set(s.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = index.to_string();
    let exists = with_bucket(scope, bucket, |m| m.contains_key(&key)).unwrap_or(false);
    if exists {
        rv.set_int32(0);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = index.to_string();
    let Some(val) = to_rust_string(scope, value) else {
        return v8::Intercepted::kYes;
    };
    rv.set_bool(storage_set_checked(scope, bucket, key, val));
    v8::Intercepted::kYes
}

fn indexed_definer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    desc: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    if !desc.has_value() {
        return v8::Intercepted::kNo;
    }
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = index.to_string();
    let Some(val) = to_rust_string(scope, desc.value()) else {
        return v8::Intercepted::kYes;
    };
    rv.set_bool(storage_set_checked(scope, bucket, key, val));
    v8::Intercepted::kYes
}

fn indexed_deleter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = index.to_string();
    let removed = storage_remove_key(scope, bucket, &key);
    if removed {
        rv.set_bool(true);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(bucket) = bucket_of(scope, args.holder()) else {
        return;
    };
    let mut indices: Vec<u32> = with_bucket(scope, bucket, |m| {
        m.keys().filter_map(|k| parse_v8_array_index(k)).collect()
    })
    .unwrap_or_default();
    indices.sort_unstable();
    let arr = v8::Array::new(scope, indices.len() as i32);
    for (i, idx) in indices.iter().enumerate() {
        let v = v8::Integer::new_from_unsigned(scope, *idx);
        arr.set_index(scope, i as u32, v.into());
    }
    rv.set(arr);
}

// ---------------------------------------------------------------------------
// Per-context global `localStorage` & `sessionStorage` accessors
// ---------------------------------------------------------------------------

fn get_or_create_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
    bucket: StorageBucket,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, priv_key) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let inst = WebIdlStore::new_instance(scope, InterfaceId::Storage, bucket)?;
    set_private(scope, global, priv_key, inst.into());
    Some(inst)
}

fn win_get_local_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(obj) = get_or_create_storage(scope, PRIV_LOCAL_STORAGE, StorageBucket::Local) {
        rv.set(obj.into());
    }
}

fn win_get_session_storage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(obj) = get_or_create_storage(scope, PRIV_SESSION_STORAGE, StorageBucket::Session) {
        rv.set(obj.into());
    }
}

fn define_storage_accessor(
    scope: &mut v8::PinScope,
    global: v8::Local<v8::Object>,
    prop_name: &str,
    getter_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter_fn) = v8::Function::builder(getter_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, &format!("get {prop_name}")) {
        getter_fn.set_name(gname);
    }
    let Some(key) = v8_str(scope, prop_name) else {
        return;
    };
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter_fn.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
}

fn install_storage_globals_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    define_storage_accessor(scope, global, "localStorage", win_get_local_storage);
    define_storage_accessor(scope, global, "sessionStorage", win_get_session_storage);
}

/// Deliver an incoming cross-tab `StorageEvent` to `window` if this tab's
/// active document origin matches `origin`.
pub(crate) fn deliver_cross_tab_storage(
    scope: &mut v8::PinScope,
    origin: &str,
    url: &str,
    key: Option<&str>,
    old_value: Option<&str>,
    new_value: Option<&str>,
) {
    let current_origin = shared_local_binding(scope)
        .map(|(_, _, o)| o)
        .unwrap_or_default();
    if current_origin != origin {
        return;
    }
    let area = get_or_create_storage(scope, PRIV_LOCAL_STORAGE, StorageBucket::Local);
    event::dispatch_storage_event(scope, key, old_value, new_value, url, area);
}

/// Install native `Storage`, `StorageEvent`, `localStorage`, and
/// `sessionStorage` on Window realms (skipped in Worker realms).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        return;
    }

    let named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(named_getter)
        .query(named_query)
        .setter(named_setter)
        .definer(named_definer)
        .deleter(named_deleter)
        .enumerator(named_enumerator)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );

    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(indexed_getter)
        .query(indexed_query)
        .setter(indexed_setter)
        .definer(indexed_definer)
        .deleter(indexed_deleter)
        .enumerator(indexed_enumerator);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Storage)
        .getter("length", storage_get_length)
        .method("key", storage_key, 1)
        .method("getItem", storage_get_item, 1)
        .method("setItem", storage_set_item, 2)
        .method("removeItem", storage_remove_item, 1)
        .method("clear", storage_clear, 0)
        .named_property_handler(named_cfg)
        .indexed_property_handler(indexed_cfg)
        .finish();

    event::install(scope);

    install_storage_globals_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_storage_globals_in_context);
}
