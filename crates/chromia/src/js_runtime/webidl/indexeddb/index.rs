//! Native V8 `IDBIndex` (`InterfaceId::IdbIndex`) backed by `OpState`'s
//! `IdbState` with lazy V8 index hydration and full query/cursor support.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::cursor::{open_index_cursor, CursorDirection};
use super::key::{idb_key_to_v8, IdbKey, KeyPath};
use super::key_range::{resolve_query_to_range, KeyRangeSpec};
use super::object_store::{store_tx, IdbObjectStoreState};
use super::request::{new_request, schedule_request_success};
use super::state::{with_idb, with_idb_mut, StoredValue};
use super::store_reads::parse_get_all_records_opts;
use super::transaction::{ensure_tx_active, TxMode};
use super::value_codec::{decode_stored_value, ensure_store_hydrated};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_INDEX_STORE: &str = "__bo_idb_index_store__";

pub(crate) struct IdbIndexState {
    pub(crate) db_name: String,
    pub(crate) index_name: String,
    pub(crate) key_path: Option<KeyPath>,
    pub(crate) unique: bool,
    pub(crate) multi_entry: bool,
}

pub(crate) fn new_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    db_name: String,
    index_name: String,
    key_path: Option<KeyPath>,
    unique: bool,
    multi_entry: bool,
    store_obj: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(IdbIndexState {
        db_name,
        index_name,
        key_path,
        unique,
        multi_entry,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::IdbIndex, state)?;
    set_private(scope, obj, PRIV_INDEX_STORE, store_obj.into());
    Some(obj)
}

fn index_store_and_tx<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    idx_obj: v8::Local<v8::Object>,
) -> Option<(v8::Local<'s, v8::Object>, v8::Local<'s, v8::Object>)> {
    let store_obj = get_private(scope, idx_obj, PRIV_INDEX_STORE)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let tx_obj = store_tx(scope, store_obj)?;
    Some((store_obj, tx_obj))
}

/// Resolve `(db_name, live_store_name, index_name)` reading the current store
/// name from the parent `IDBObjectStore` wrapper so parent store renames never
/// leave existing `IDBIndex` handles stale.
fn index_live_coords(
    scope: &mut v8::PinScope,
    idx_obj: v8::Local<v8::Object>,
) -> Option<(String, String, String)> {
    let rc = WebIdlStore::clone_rc::<IdbIndexState>(scope, idx_obj.into(), InterfaceId::IdbIndex)?;
    let (db_name, idx_name) = {
        let s = rc.borrow();
        (s.db_name.clone(), s.index_name.clone())
    };
    let store_obj = get_private(scope, idx_obj, PRIV_INDEX_STORE)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let st_rc = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        store_obj.into(),
        InterfaceId::IdbObjectStore,
    )?;
    let store_name = st_rc.borrow().store_name.clone();
    Some((db_name, store_name, idx_name))
}

// ============================================================================
// IDBIndex callbacks
// ============================================================================

fn idx_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let name =
        WebIdlStore::clone_rc::<IdbIndexState>(scope, args.this().into(), InterfaceId::IdbIndex)
            .map(|rc| rc.borrow().index_name.clone())
            .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn idx_set_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some((_, tx_obj)) = index_store_and_tx(scope, this) else {
        return;
    };
    let Some((db_name, mode)) = ensure_tx_active(
        scope,
        tx_obj,
        "Failed to set the 'name' property on 'IDBIndex'",
    ) else {
        return;
    };
    if mode != TxMode::VersionChange {
        throw_dom_exception(
            scope,
            "Failed to set the 'name' property on 'IDBIndex': Can only rename an index during a versionchange transaction.",
            "InvalidStateError",
        );
        return;
    }
    let Some(new_name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbIndexState>(scope, this.into(), InterfaceId::IdbIndex)
    else {
        return;
    };
    let Some((_, store_name, old_name)) = index_live_coords(scope, this) else {
        return;
    };
    if old_name == new_name {
        return;
    }
    let res = with_idb_mut(scope, |idb| {
        let Some(st) = idb
            .databases
            .get_mut(&db_name)
            .and_then(|db| db.stores.get_mut(&store_name))
        else {
            return Err(("InvalidStateError", "Object store not found."));
        };
        if st.indexes.contains_key(&new_name) {
            return Err(("ConstraintError", "An index with that name already exists."));
        }
        let Some(mut idx) = st.indexes.remove(&old_name) else {
            return Err(("InvalidStateError", "Index was deleted."));
        };
        idx.name = new_name.clone();
        st.indexes.insert(new_name.clone(), idx);
        Ok(())
    });
    match res {
        Ok(()) => rc.borrow_mut().index_name = new_name,
        Err((en, em)) => throw_dom_exception(scope, em, en),
    }
}

fn idx_get_object_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = get_private(scope, args.this(), PRIV_INDEX_STORE) {
        if !s.is_undefined() {
            rv.set(s);
            return;
        }
    }
    rv.set_null();
}

fn idx_get_key_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbIndexState>(scope, this.into(), InterfaceId::IdbIndex)
    else {
        rv.set_null();
        return;
    };
    let fallback_kp = rc.borrow().key_path.clone();
    let kp = index_live_coords(scope, this)
        .and_then(|(db_name, store_name, idx_name)| {
            with_idb(scope, |idb| {
                idb.databases
                    .get(&db_name)?
                    .stores
                    .get(&store_name)?
                    .indexes
                    .get(&idx_name)?
                    .key_path
                    .clone()
            })
            .flatten()
        })
        .or(fallback_kp);
    match kp.and_then(|k| k.to_v8(scope)) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn idx_get_multi_entry<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbIndexState>(scope, this.into(), InterfaceId::IdbIndex)
    else {
        rv.set_bool(false);
        return;
    };
    let fallback = rc.borrow().multi_entry;
    let v = index_live_coords(scope, this)
        .and_then(|(db_name, store_name, idx_name)| {
            with_idb(scope, |idb| {
                idb.databases
                    .get(&db_name)?
                    .stores
                    .get(&store_name)?
                    .indexes
                    .get(&idx_name)
                    .map(|i| i.multi_entry)
            })
            .flatten()
        })
        .unwrap_or(fallback);
    rv.set_bool(v);
}

fn idx_get_unique<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbIndexState>(scope, this.into(), InterfaceId::IdbIndex)
    else {
        rv.set_bool(false);
        return;
    };
    let fallback = rc.borrow().unique;
    let v = index_live_coords(scope, this)
        .and_then(|(db_name, store_name, idx_name)| {
            with_idb(scope, |idb| {
                idb.databases
                    .get(&db_name)?
                    .stores
                    .get(&store_name)?
                    .indexes
                    .get(&idx_name)
                    .map(|i| i.unique)
            })
            .flatten()
        })
        .unwrap_or(fallback);
    rv.set_bool(v);
}

fn collect_index_matches(
    scope: &mut v8::PinScope,
    db_name: &str,
    store_name: &str,
    idx_name: &str,
    range: Option<&KeyRangeSpec>,
    limit: Option<usize>,
    dir: CursorDirection,
) -> Vec<(IdbKey, IdbKey, StoredValue)> {
    ensure_store_hydrated(scope, db_name, store_name);
    let mut rows: Vec<(IdbKey, IdbKey, StoredValue)> = with_idb(scope, |idb| {
        let Some(st) = idb
            .databases
            .get(db_name)
            .and_then(|db| db.stores.get(store_name))
        else {
            return Vec::new();
        };
        let Some(idx) = st.indexes.get(idx_name) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if dir.is_reverse() {
            for (ik, pks) in idx.entries.iter().rev() {
                if range.is_some_and(|r| !r.includes(ik)) {
                    continue;
                }
                if dir.is_unique() {
                    if let Some(pk) = pks.iter().next() {
                        if let Some(val) = st.records.get(pk) {
                            out.push((ik.clone(), pk.clone(), val.clone()));
                        }
                    }
                } else {
                    for pk in pks.iter().rev() {
                        if let Some(val) = st.records.get(pk) {
                            out.push((ik.clone(), pk.clone(), val.clone()));
                        }
                    }
                }
            }
        } else {
            for (ik, pks) in &idx.entries {
                if range.is_some_and(|r| !r.includes(ik)) {
                    continue;
                }
                if dir.is_unique() {
                    if let Some(pk) = pks.iter().next() {
                        if let Some(val) = st.records.get(pk) {
                            out.push((ik.clone(), pk.clone(), val.clone()));
                        }
                    }
                } else {
                    for pk in pks {
                        if let Some(val) = st.records.get(pk) {
                            out.push((ik.clone(), pk.clone(), val.clone()));
                        }
                    }
                }
            }
        }
        out
    })
    .unwrap_or_default();
    if let Some(l) = limit {
        rows.truncate(l);
    }
    rows
}

fn idx_get_or_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    key_only: bool,
) {
    let fn_name = if key_only { "getKey" } else { "get" };
    let ctx = format!("Failed to execute '{fn_name}' on 'IDBIndex'");
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("{ctx}: 1 argument required, but only 0 present."),
        );
        return;
    }
    let this = args.this();
    let Some((_, tx_obj)) = index_store_and_tx(scope, this) else {
        return;
    };
    let Some((db_name, _)) = ensure_tx_active(scope, tx_obj, &ctx) else {
        return;
    };
    let range = match resolve_query_to_range(scope, args.get(0)) {
        Ok(Some(r)) => r,
        Ok(None) => {
            throw_dom_exception(
                scope,
                &format!("{ctx}: The parameter is not a valid key."),
                "DataError",
            );
            return;
        }
        Err(e) => {
            e.throw_on(scope, &ctx);
            return;
        }
    };
    let Some((_, store_name, idx_name)) = index_live_coords(scope, this) else {
        return;
    };
    let rows = collect_index_matches(
        scope,
        &db_name,
        &store_name,
        &idx_name,
        Some(&range),
        Some(1),
        CursorDirection::Next,
    );
    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let res_val = match rows.into_iter().next() {
        Some((_, pk, val)) => if key_only {
            idb_key_to_v8(scope, &pk)
        } else {
            decode_stored_value(scope, &val)
        }
        .unwrap_or_else(|| v8::undefined(scope).into()),
        None => v8::undefined(scope).into(),
    };
    schedule_request_success(scope, req, res_val);
    rv.set(req.into());
}

fn idx_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    idx_get_or_key(scope, args, rv, false);
}

fn idx_get_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    idx_get_or_key(scope, args, rv, true);
}

fn idx_get_all_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    keys_only: bool,
) {
    let fn_name = if keys_only { "getAllKeys" } else { "getAll" };
    let ctx = format!("Failed to execute '{fn_name}' on 'IDBIndex'");
    let this = args.this();
    let Some((_, tx_obj)) = index_store_and_tx(scope, this) else {
        return;
    };
    let Some((db_name, _)) = ensure_tx_active(scope, tx_obj, &ctx) else {
        return;
    };
    let range = if args.length() >= 1 {
        match resolve_query_to_range(scope, args.get(0)) {
            Ok(r) => r,
            Err(e) => {
                e.throw_on(scope, &ctx);
                return;
            }
        }
    } else {
        None
    };
    let limit = if args.length() >= 2 && !args.get(1).is_undefined() {
        args.get(1)
            .uint32_value(scope)
            .filter(|&n| n > 0)
            .map(|n| n as usize)
    } else {
        None
    };
    let Some((_, store_name, idx_name)) = index_live_coords(scope, this) else {
        return;
    };
    let rows = collect_index_matches(
        scope,
        &db_name,
        &store_name,
        &idx_name,
        range.as_ref(),
        limit,
        CursorDirection::Next,
    );
    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let arr = v8::Array::new(scope, rows.len() as i32);
    for (i, (_, pk, v)) in rows.iter().enumerate() {
        let elem = if keys_only {
            idb_key_to_v8(scope, pk)
        } else {
            decode_stored_value(scope, v)
        }
        .unwrap_or_else(|| v8::undefined(scope).into());
        arr.set_index(scope, i as u32, elem);
    }
    schedule_request_success(scope, req, arr.into());
    rv.set(req.into());
}

fn idx_get_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    idx_get_all_impl(scope, args, rv, false);
}

fn idx_get_all_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    idx_get_all_impl(scope, args, rv, true);
}

fn idx_get_all_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'getAllRecords' on 'IDBIndex'";
    let this = args.this();
    let Some((_, tx_obj)) = index_store_and_tx(scope, this) else {
        return;
    };
    let Some((db_name, _)) = ensure_tx_active(scope, tx_obj, ctx) else {
        return;
    };
    let Ok((range, limit, dir)) = parse_get_all_records_opts(scope, args.get(0), ctx) else {
        return;
    };
    let Some((_, store_name, idx_name)) = index_live_coords(scope, this) else {
        return;
    };
    let rows = collect_index_matches(
        scope,
        &db_name,
        &store_name,
        &idx_name,
        range.as_ref(),
        limit.map(|l| l as usize),
        dir,
    );
    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let arr = v8::Array::new(scope, rows.len() as i32);
    for (i, (ik, pk, v)) in rows.iter().enumerate() {
        let rec = v8::Object::new(scope);
        let ikv = idb_key_to_v8(scope, ik).unwrap_or_else(|| v8::undefined(scope).into());
        let pkv = idb_key_to_v8(scope, pk).unwrap_or_else(|| v8::undefined(scope).into());
        let vv = decode_stored_value(scope, v).unwrap_or_else(|| v8::undefined(scope).into());
        if let Some(kk) = v8_str(scope, "key") {
            let _ = rec.create_data_property(scope, kk.into(), ikv);
        }
        if let Some(pkk) = v8_str(scope, "primaryKey") {
            let _ = rec.create_data_property(scope, pkk.into(), pkv);
        }
        if let Some(vk) = v8_str(scope, "value") {
            let _ = rec.create_data_property(scope, vk.into(), vv);
        }
        arr.set_index(scope, i as u32, rec.into());
    }
    schedule_request_success(scope, req, arr.into());
    rv.set(req.into());
}

fn idx_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'count' on 'IDBIndex'";
    let this = args.this();
    let Some((_, tx_obj)) = index_store_and_tx(scope, this) else {
        return;
    };
    let Some((db_name, _)) = ensure_tx_active(scope, tx_obj, ctx) else {
        return;
    };
    let range = if args.length() >= 1 {
        match resolve_query_to_range(scope, args.get(0)) {
            Ok(r) => r,
            Err(e) => {
                e.throw_on(scope, ctx);
                return;
            }
        }
    } else {
        None
    };
    let Some((_, store_name, idx_name)) = index_live_coords(scope, this) else {
        return;
    };
    let count = collect_index_matches(
        scope,
        &db_name,
        &store_name,
        &idx_name,
        range.as_ref(),
        None,
        CursorDirection::Next,
    )
    .len() as u32;
    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let n = v8::Integer::new_from_unsigned(scope, count);
    schedule_request_success(scope, req, n.into());
    rv.set(req.into());
}

fn idx_open_cursor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(req) = open_index_cursor(scope, args.this(), &args, false) {
        rv.set(req.into());
    }
}

fn idx_open_key_cursor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(req) = open_index_cursor(scope, args.this(), &args, true) {
        rv.set(req.into());
    }
}

/// Register native `IDBIndex` interface.
pub(super) fn install_index(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbIndex)
        .getter_setter("name", idx_get_name, idx_set_name)
        .getter("objectStore", idx_get_object_store)
        .getter("keyPath", idx_get_key_path)
        .getter("multiEntry", idx_get_multi_entry)
        .getter("unique", idx_get_unique)
        .method("get", idx_get, 1)
        .method("getKey", idx_get_key, 1)
        .method("getAll", idx_get_all, 0)
        .method("getAllKeys", idx_get_all_keys, 0)
        .method("getAllRecords", idx_get_all_records, 0)
        .method("count", idx_count, 0)
        .method("openCursor", idx_open_cursor, 0)
        .method("openKeyCursor", idx_open_key_cursor, 0)
        .finish();
}
