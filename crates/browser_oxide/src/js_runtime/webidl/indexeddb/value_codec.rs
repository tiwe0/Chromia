//! V8 ↔ `StoredValue` & `serde_json::Value` codec, `DOMStringList` builder,
//! cycle-free `on<event>` private-slot accessors, microtask scheduling, and
//! lazy V8 hydration helpers for imported `IdbState` records/indexes.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::key::{extract_index_keys_from_v8, v8_to_idb_key};
use super::state::{with_idb_mut, StoredValue, MAX_VALUE_BYTES};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, make_array_iterator, set_private, throw_dom_exception,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::clone_encoding::{deserialize_from_bytes, serialize_to_bytes};
use crate::js_runtime::webidl::events::{
    current_timestamp, dispatch_event_on, EventExtra, EventState,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_JSON_DEPTH: usize = 128;

/// Serialize a JS value via native V8 structured clone into [`StoredValue::V8Bytes`].
/// Enforces [`MAX_VALUE_BYTES`] to prevent OOM DoS.
pub(crate) fn encode_v8_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<StoredValue> {
    let bytes = serialize_to_bytes(scope, val)?;
    if bytes.len() > MAX_VALUE_BYTES {
        throw_dom_exception(
            scope,
            "Failed to store IndexedDB value: value exceeds maximum allowed byte size.",
            "QuotaExceededError",
        );
        return None;
    }
    Some(StoredValue::V8Bytes(bytes))
}

/// Materialize a [`StoredValue`] back into a fresh JS value in the current realm.
pub(crate) fn decode_stored_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stored: &StoredValue,
) -> Option<v8::Local<'s, v8::Value>> {
    match stored {
        StoredValue::V8Bytes(bytes) => deserialize_from_bytes(scope, bytes),
        StoredValue::Json(jv) => json_to_v8(scope, jv, 0),
    }
}

/// Pure-Rust recursive `serde_json::Value` -> `v8::Value` converter (immune to
/// tampered `globalThis.JSON.parse`).
pub(crate) fn json_to_v8<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: &serde_json::Value,
    depth: usize,
) -> Option<v8::Local<'s, v8::Value>> {
    if depth > MAX_JSON_DEPTH {
        return Some(v8::undefined(scope).into());
    }
    match val {
        serde_json::Value::Null => Some(v8::null(scope).into()),
        serde_json::Value::Bool(b) => Some(v8::Boolean::new(scope, *b).into()),
        serde_json::Value::Number(n) => {
            Some(v8::Number::new(scope, n.as_f64().unwrap_or(0.0)).into())
        }
        serde_json::Value::String(s) => v8_str(scope, s).map(Into::into),
        serde_json::Value::Array(arr) => {
            let out = v8::Array::new(scope, arr.len() as i32);
            for (i, item) in arr.iter().enumerate() {
                if let Some(elem) = json_to_v8(scope, item, depth + 1) {
                    out.set_index(scope, i as u32, elem);
                }
            }
            Some(out.into())
        }
        serde_json::Value::Object(map) => {
            let out = v8::Object::new(scope);
            for (k, v) in map {
                if let (Some(ks), Some(vv)) = (v8_str(scope, k), json_to_v8(scope, v, depth + 1)) {
                    let _ = out.create_data_property(scope, ks.into(), vv);
                }
            }
            Some(out.into())
        }
    }
}

/// Lazily decode any legacy wire-encoded keys (`pending_v8_records`) and
/// populate any `dirty` indexes on `(db_name, store_name)` using V8
/// deserialization (borrows `OpState` only while reading/writing snapshots,
/// NEVER across JS execution).
pub(crate) fn ensure_store_hydrated(scope: &mut v8::PinScope, db_name: &str, store_name: &str) {
    let pending = with_idb_mut(scope, |idb| {
        idb.databases
            .get_mut(db_name)
            .and_then(|db| db.stores.get_mut(store_name))
            .map(|st| std::mem::take(&mut st.pending_v8_records))
            .unwrap_or_default()
    });
    if !pending.is_empty() {
        let mut decoded = Vec::with_capacity(pending.len());
        for (raw_key_bytes, val) in pending {
            v8::tc_scope!(let tc, scope);
            if let Some(kv) = deserialize_from_bytes(tc, &raw_key_bytes) {
                if !tc.has_caught() {
                    if let Ok(key) = v8_to_idb_key(tc, kv) {
                        decoded.push((key, val));
                    }
                }
            }
        }
        with_idb_mut(scope, |idb| {
            if let Some(st) = idb
                .databases
                .get_mut(db_name)
                .and_then(|db| db.stores.get_mut(store_name))
            {
                for (k, v) in decoded {
                    st.bump_auto_increment(&k);
                    st.records.insert(k, v);
                }
                for idx in st.indexes.values_mut() {
                    idx.dirty = true;
                }
            }
        });
    }

    let dirty_meta = with_idb_mut(scope, |idb| {
        let st = idb
            .databases
            .get(db_name)
            .and_then(|db| db.stores.get(store_name))?;
        let dirty_indexes: Vec<(String, Option<super::key::KeyPath>, bool)> = st
            .indexes
            .values()
            .filter(|i| i.dirty)
            .map(|i| (i.name.clone(), i.key_path.clone(), i.multi_entry))
            .collect();
        if dirty_indexes.is_empty() {
            return None;
        }
        let records: Vec<(super::key::IdbKey, StoredValue)> = st
            .records
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Some((dirty_indexes, records))
    });

    let Some((dirty_indexes, records)) = dirty_meta else {
        return;
    };

    type RebuiltIndexEntries = Vec<(String, Vec<(Vec<super::key::IdbKey>, super::key::IdbKey)>)>;
    let mut rebuilt: RebuiltIndexEntries = dirty_indexes
        .iter()
        .map(|(n, _, _)| (n.clone(), Vec::new()))
        .collect();

    for (pk, stored) in &records {
        v8::tc_scope!(let tc, scope);
        let Some(v8_val) = decode_stored_value(tc, stored) else {
            continue;
        };
        if tc.has_caught() {
            continue;
        }
        for (slot, (_, kp_opt, multi)) in rebuilt.iter_mut().zip(dirty_indexes.iter()) {
            if let Some(ref kp) = kp_opt {
                if let Ok(iks) = extract_index_keys_from_v8(tc, v8_val, kp, *multi) {
                    if !iks.is_empty() {
                        slot.1.push((iks, pk.clone()));
                    }
                }
            }
        }
    }

    with_idb_mut(scope, |idb| {
        if let Some(st) = idb
            .databases
            .get_mut(db_name)
            .and_then(|db| db.stores.get_mut(store_name))
        {
            for (idx_name, entries) in rebuilt {
                if let Some(idx) = st.indexes.get_mut(&idx_name) {
                    idx.entries.clear();
                    for (iks, pk) in entries {
                        idx.insert_keys(&iks, &pk);
                    }
                    idx.dirty = false;
                }
            }
        }
    });
}

// ============================================================================
// DOMStringList builder (sorted, iterable, item/contains/length)
// ============================================================================

fn dsl_item_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        rv.set_null();
        return;
    };
    let idx = args.get(0).uint32_value(scope).unwrap_or(u32::MAX);
    if idx < arr.length() {
        if let Some(val) = arr.get_index(scope, idx) {
            rv.set(val);
            return;
        }
    }
    rv.set_null();
}

fn dsl_contains_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        rv.set_bool(false);
        return;
    };
    let Some(needle) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            if el.to_rust_string_lossy(scope) == needle {
                rv.set_bool(true);
                return;
            }
        }
    }
    rv.set_bool(false);
}

fn dsl_iter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        if let Some(iter) = make_array_iterator(scope, &[]) {
            rv.set(iter);
        }
        return;
    };
    let mut elems = Vec::with_capacity(arr.length() as usize);
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            elems.push(el);
        }
    }
    if let Some(iter) = make_array_iterator(scope, &elems) {
        rv.set(iter);
    }
}

/// Build a `DOMStringList`-compatible sorted iterable list for
/// `IDBDatabase.objectStoreNames`, `IDBTransaction.objectStoreNames`, and
/// `IDBObjectStore.indexNames`.
pub(crate) fn make_dom_string_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    names: &[String],
) -> Option<v8::Local<'s, v8::Object>> {
    let mut sorted = names.to_vec();
    sorted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let backing = v8::Array::new(scope, sorted.len() as i32);
    let obj = v8::Object::new(scope);
    let global = scope.get_current_context().global(scope);
    if let Some(dsl_proto) = get_prop(scope, global, "DOMStringList")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
    {
        if dsl_proto.is_object() {
            let _ = obj.set_prototype(scope, dsl_proto);
        }
    }

    for (i, name) in sorted.iter().enumerate() {
        if let Some(s) = v8_str(scope, name) {
            backing.set_index(scope, i as u32, s.into());
            if let Some(idx_key) = v8_str(scope, &i.to_string()) {
                let _ = obj.define_own_property(
                    scope,
                    idx_key.into(),
                    s.into(),
                    v8::PropertyAttribute::READ_ONLY,
                );
            }
        }
    }
    if let Some(lk) = v8_str(scope, "length") {
        let len_val = v8::Integer::new_from_unsigned(scope, sorted.len() as u32);
        let _ = obj.define_own_property(
            scope,
            lk.into(),
            len_val.into(),
            v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
        );
    }
    if let (Some(ik), Some(ifn)) = (
        v8_str(scope, "item"),
        v8::Function::builder(dsl_item_cb)
            .length(1)
            .data(backing.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        ifn.set_name(ik);
        let _ = obj.define_own_property(
            scope,
            ik.into(),
            ifn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    if let (Some(ck), Some(cfn)) = (
        v8_str(scope, "contains"),
        v8::Function::builder(dsl_contains_cb)
            .length(1)
            .data(backing.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        cfn.set_name(ck);
        let _ = obj.define_own_property(
            scope,
            ck.into(),
            cfn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    if let Some(iter_fn) = v8::Function::builder(dsl_iter_cb)
        .length(0)
        .data(backing.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let sym_iter = v8::Symbol::get_iterator(scope);
        let _ = obj.define_own_property(
            scope,
            sym_iter.into(),
            iter_fn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
    Some(obj)
}

// ============================================================================
// Event handler private-slot helpers, microtask & trusted event dispatch
// ============================================================================

/// Read an IDL `EventHandler` stored in `v8::Private` on `this` (`null` when unset).
pub(crate) fn get_event_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    priv_key: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(val) = get_private(scope, this, priv_key) {
        if val.is_function() {
            return val;
        }
    }
    v8::null(scope).into()
}

/// Set an IDL `EventHandler` in `v8::Private` on `this` (non-functions clear to `null`).
pub(crate) fn set_event_handler(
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

/// Schedule a lightweight native V8 microtask with GC-traced `data` (zero
/// `FunctionTemplate`, zero `v8::Global`, immune to Promise monkey-patching).
pub(crate) fn schedule_microtask(
    scope: &mut v8::PinScope,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<v8::Value>,
) {
    if let Some(func) = v8::Function::builder(cb)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(func);
    }
}

/// Construct a trusted native `Event` and dispatch it on `target`.
/// Returns `true` if `defaultPrevented` was NOT set.
pub(crate) fn dispatch_trusted_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_type: &str,
    bubbles: bool,
    cancelable: bool,
) -> bool {
    let ts = current_timestamp(scope);
    let mut ev_state = EventState::new(
        event_type.to_string(),
        bubbles,
        cancelable,
        false,
        ts,
        EventExtra::Base,
    );
    ev_state.is_trusted = true;
    let Some(ev_obj) =
        WebIdlStore::new_instance(scope, InterfaceId::Event, Rc::new(RefCell::new(ev_state)))
    else {
        return true;
    };
    dispatch_event_on(scope, target, ev_obj).unwrap_or(true)
}
