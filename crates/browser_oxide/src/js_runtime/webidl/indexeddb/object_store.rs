//! Native V8 `IDBObjectStore` (`InterfaceId::IdbObjectStore`) core state,
//! write engine (`write_record_into_store`), metadata accessors, and `put`/`add`.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::key::{
    extract_index_keys_from_v8, extract_key_from_v8, idb_key_to_v8, inject_key_into_v8,
    v8_to_idb_key, IdbKey, KeyPath,
};
use super::request::{new_request, schedule_request_error, schedule_request_success};
use super::state::{with_idb, with_idb_mut, MAX_RECORDS_PER_STORE, MAX_TOTAL_IDB_BYTES};
use super::store_mutations::{
    store_clear, store_create_index, store_delete, store_delete_index, store_index,
    store_open_cursor, store_open_key_cursor,
};
use super::store_reads::{
    store_count, store_get, store_get_all, store_get_all_keys, store_get_all_records, store_get_key,
};
use super::transaction::{ensure_tx_active, ensure_tx_writable, IdbTxState, TxMode};
use super::value_codec::{encode_v8_value, ensure_store_hydrated, make_dom_string_list};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::clone_encoding::structured_clone_value;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_STORE_TX: &str = "__bo_idb_store_tx__";

pub(crate) struct IdbObjectStoreState {
    pub(crate) db_name: String,
    pub(crate) store_name: String,
}

/// Construct a native `IDBObjectStore` wrapper bound to `tx_obj`.
pub(crate) fn new_object_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    db_name: String,
    store_name: String,
    tx_obj: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(IdbObjectStoreState {
        db_name,
        store_name,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::IdbObjectStore, state)?;
    set_private(scope, obj, PRIV_STORE_TX, tx_obj.into());
    Some(obj)
}

pub(crate) fn store_tx<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    store_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, store_obj, PRIV_STORE_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

/// Core write implementation shared by `IDBObjectStore.put`, `add`, and
/// `IDBCursor.update`.
pub(crate) fn write_record_into_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source_obj: v8::Local<'s, v8::Object>,
    tx_obj: v8::Local<'s, v8::Object>,
    db_name: &str,
    store_name: &str,
    value_arg: v8::Local<'s, v8::Value>,
    explicit_key_opt: Option<v8::Local<'s, v8::Value>>,
    no_overwrite: bool,
    fixed_primary_key: Option<IdbKey>,
    ctx: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    ensure_store_hydrated(scope, db_name, store_name);

    let meta = with_idb(scope, |idb| {
        let st = idb.databases.get(db_name)?.stores.get(store_name)?;
        let idx_defs: Vec<(String, Option<KeyPath>, bool, bool)> = st
            .indexes
            .values()
            .map(|i| (i.name.clone(), i.key_path.clone(), i.unique, i.multi_entry))
            .collect();
        Some((
            st.key_path.clone(),
            st.auto_increment,
            st.next_key,
            idx_defs,
        ))
    })
    .flatten();
    let Some((key_path, auto_inc, cur_next_key, idx_defs)) = meta else {
        throw_dom_exception(
            scope,
            &format!("{ctx}: Object store not found."),
            "InvalidStateError",
        );
        return None;
    };

    // Clone value first so caller objects are never mutated when injecting autoIncrement keys.
    let cloned_val = structured_clone_value(scope, value_arg, None)?;

    let mut generated_key = false;
    let resolved_key = if let Some(pk) = fixed_primary_key {
        if let Some(ref kp) = key_path {
            match extract_key_from_v8(scope, cloned_val, kp, true) {
                Ok(Some(extracted)) if extracted == pk => pk,
                Ok(_) => {
                    throw_dom_exception(
                        scope,
                        &format!("{ctx}: Evaluating the object store's key path did not yield a value matching the cursor's effective key."),
                        "DataError",
                    );
                    return None;
                }
                Err(e) => {
                    e.throw_on(scope, ctx);
                    return None;
                }
            }
        } else {
            pk
        }
    } else if let Some(ref kp) = key_path {
        if explicit_key_opt.is_some() {
            throw_dom_exception(
                scope,
                &format!(
                    "{ctx}: The object store uses in-line keys and the key parameter was provided."
                ),
                "DataError",
            );
            return None;
        }
        match extract_key_from_v8(scope, cloned_val, kp, true) {
            Ok(Some(k)) => k,
            Ok(None) => {
                if auto_inc {
                    generated_key = true;
                    IdbKey::Number(cur_next_key as f64)
                } else {
                    throw_dom_exception(
                        scope,
                        &format!(
                            "{ctx}: Evaluating the object store's key path did not yield a value."
                        ),
                        "DataError",
                    );
                    return None;
                }
            }
            Err(e) => {
                e.throw_on(scope, ctx);
                return None;
            }
        }
    } else if let Some(ek) = explicit_key_opt {
        match v8_to_idb_key(scope, ek) {
            Ok(k) => k,
            Err(e) => {
                e.throw_on(scope, ctx);
                return None;
            }
        }
    } else if auto_inc {
        generated_key = true;
        IdbKey::Number(cur_next_key as f64)
    } else {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The object store uses out-of-line keys and has no key generator and the key parameter was not provided."),
            "DataError",
        );
        return None;
    };

    if generated_key {
        if let Some(ref kp) = key_path {
            if !inject_key_into_v8(scope, cloned_val, kp, &resolved_key) {
                throw_dom_exception(
                    scope,
                    &format!("{ctx}: Unable to inject generated key into value along keyPath."),
                    "DataError",
                );
                return None;
            }
        }
    }

    let stored = encode_v8_value(scope, cloned_val)?;

    // Extract index keys from cloned_val before borrowing OpState.
    let mut new_idx_keys: Vec<(String, Vec<IdbKey>)> = Vec::with_capacity(idx_defs.len());
    for (iname, ikp_opt, _, multi) in &idx_defs {
        if let Some(ref ikp) = ikp_opt {
            match extract_index_keys_from_v8(scope, cloned_val, ikp, *multi) {
                Ok(keys) => new_idx_keys.push((iname.clone(), keys)),
                Err(super::key::KeyConvErr::JsException) => return None,
                Err(_) => {}
            }
        }
    }

    let req = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(source_obj.into()),
        Some(tx_obj),
    )?;

    let write_res = with_idb_mut(scope, |idb| {
        let total_now = idb.total_bytes();
        let Some(st) = idb
            .databases
            .get_mut(db_name)
            .and_then(|db| db.stores.get_mut(store_name))
        else {
            return Err(("InvalidStateError", "Object store not found."));
        };
        let exists = st.records.contains_key(&resolved_key);
        if no_overwrite && exists {
            return Err(("ConstraintError", "Key already exists in the object store."));
        }
        if !exists && st.records.len() >= MAX_RECORDS_PER_STORE {
            return Err(("QuotaExceededError", "Object store record cap exceeded."));
        }
        let old_bytes = st
            .records
            .get(&resolved_key)
            .map_or(0, |v| resolved_key.byte_len().saturating_add(v.byte_len()));
        let new_bytes = resolved_key.byte_len().saturating_add(stored.byte_len());
        if total_now
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes)
            > MAX_TOTAL_IDB_BYTES
        {
            return Err((
                "QuotaExceededError",
                "IndexedDB total storage quota exceeded.",
            ));
        }
        // Validate unique constraints across all indexes before mutating.
        for (iname, iks) in &new_idx_keys {
            if let Some(idx) = st.indexes.get(iname) {
                if !idx.check_unique(iks, &resolved_key) {
                    return Err((
                        "ConstraintError",
                        "Unable to add key to index: uniqueness requirement failed.",
                    ));
                }
            }
        }
        // Remove previous index entries if overwriting an existing primary key.
        if exists {
            for idx in st.indexes.values_mut() {
                idx.remove_primary(&resolved_key);
            }
        }
        st.records.insert(resolved_key.clone(), stored);
        st.bump_auto_increment(&resolved_key);
        for (iname, iks) in &new_idx_keys {
            if let Some(idx) = st.indexes.get_mut(iname) {
                idx.insert_keys(iks, &resolved_key);
            }
        }
        Ok(())
    });

    match write_res {
        Ok(()) => {
            let key_v8 =
                idb_key_to_v8(scope, &resolved_key).unwrap_or_else(|| v8::undefined(scope).into());
            schedule_request_success(scope, req, key_v8);
        }
        Err((ename, emsg)) => {
            schedule_request_error(scope, req, ename, emsg.to_string());
        }
    }
    Some(req)
}

// ============================================================================
// IDBObjectStore callbacks
// ============================================================================

fn store_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let name = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        args.this().into(),
        InterfaceId::IdbObjectStore,
    )
    .map(|rc| rc.borrow().store_name.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn store_set_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
        return;
    };
    let Some((db_name, mode)) = ensure_tx_active(
        scope,
        tx_obj,
        "Failed to set the 'name' property on 'IDBObjectStore'",
    ) else {
        return;
    };
    if mode != TxMode::VersionChange {
        throw_dom_exception(
            scope,
            "Failed to set the 'name' property on 'IDBObjectStore': Can only rename an object store during a versionchange transaction.",
            "InvalidStateError",
        );
        return;
    }
    let Some(new_name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let old_name = rc.borrow().store_name.clone();
    if old_name == new_name {
        return;
    }
    let res = with_idb_mut(scope, |idb| {
        let Some(db) = idb.databases.get_mut(&db_name) else {
            return Err(("InvalidStateError", "Database not found."));
        };
        db.rename_store(&old_name, new_name.clone())
    });
    match res {
        Ok(()) => {
            rc.borrow_mut().store_name = new_name.clone();
            if let Some(tx_rc) = WebIdlStore::clone_rc::<IdbTxState>(
                scope,
                tx_obj.into(),
                InterfaceId::IdbTransaction,
            ) {
                let mut tst = tx_rc.borrow_mut();
                for slot in &mut tst.store_names {
                    if *slot == old_name {
                        *slot = new_name.clone();
                    }
                }
            }
        }
        Err((en, em)) => throw_dom_exception(scope, em, en),
    }
}

fn store_get_key_path<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        args.this().into(),
        InterfaceId::IdbObjectStore,
    ) else {
        rv.set_null();
        return;
    };
    let (db_name, store_name) = {
        let s = rc.borrow();
        (s.db_name.clone(), s.store_name.clone())
    };
    let kp = with_idb(scope, |idb| {
        idb.databases
            .get(&db_name)
            .and_then(|db| db.stores.get(&store_name))
            .and_then(|st| st.key_path.clone())
    })
    .flatten();
    match kp.and_then(|k| k.to_v8(scope)) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn store_get_index_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        args.this().into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let (db_name, store_name) = {
        let s = rc.borrow();
        (s.db_name.clone(), s.store_name.clone())
    };
    let names = with_idb(scope, |idb| {
        idb.databases
            .get(&db_name)
            .and_then(|db| db.stores.get(&store_name))
            .map(|st| st.indexes.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    })
    .unwrap_or_default();
    if let Some(list) = make_dom_string_list(scope, &names) {
        rv.set(list.into());
    }
}

fn store_get_transaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(tx) = store_tx(scope, args.this()) {
        rv.set(tx.into());
    } else {
        rv.set_null();
    }
}

fn store_get_auto_increment<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        args.this().into(),
        InterfaceId::IdbObjectStore,
    ) else {
        rv.set_bool(false);
        return;
    };
    let (db_name, store_name) = {
        let s = rc.borrow();
        (s.db_name.clone(), s.store_name.clone())
    };
    let ai = with_idb(scope, |idb| {
        idb.databases
            .get(&db_name)
            .and_then(|db| db.stores.get(&store_name))
            .is_some_and(|st| st.auto_increment)
    })
    .unwrap_or(false);
    rv.set_bool(ai);
}

fn store_put_or_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    no_overwrite: bool,
) {
    let fn_name = if no_overwrite { "add" } else { "put" };
    let ctx = format!("Failed to execute '{fn_name}' on 'IDBObjectStore'");
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("{ctx}: 1 argument required, but only 0 present."),
        );
        return;
    }
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
        return;
    };
    let Some(db_name) = ensure_tx_writable(scope, tx_obj, &ctx) else {
        return;
    };
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let store_name = rc.borrow().store_name.clone();
    let explicit_key = if args.length() >= 2 && !args.get(1).is_undefined() {
        Some(args.get(1))
    } else {
        None
    };
    if let Some(req) = write_record_into_store(
        scope,
        this,
        tx_obj,
        &db_name,
        &store_name,
        args.get(0),
        explicit_key,
        no_overwrite,
        None,
        &ctx,
    ) {
        rv.set(req.into());
    }
}

fn store_put<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    store_put_or_add(scope, args, rv, false);
}

fn store_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    store_put_or_add(scope, args, rv, true);
}

/// Register native `IDBObjectStore` interface.
pub(super) fn install_object_store(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbObjectStore)
        .getter_setter("name", store_get_name, store_set_name)
        .getter("keyPath", store_get_key_path)
        .getter("indexNames", store_get_index_names)
        .getter("transaction", store_get_transaction)
        .getter("autoIncrement", store_get_auto_increment)
        .method("put", store_put, 1)
        .method("add", store_add, 1)
        .method("get", store_get, 1)
        .method("getKey", store_get_key, 1)
        .method("getAll", store_get_all, 0)
        .method("getAllKeys", store_get_all_keys, 0)
        .method("getAllRecords", store_get_all_records, 0)
        .method("delete", store_delete, 1)
        .method("clear", store_clear, 0)
        .method("count", store_count, 0)
        .method("createIndex", store_create_index, 2)
        .method("deleteIndex", store_delete_index, 1)
        .method("index", store_index, 1)
        .method("openCursor", store_open_cursor, 0)
        .method("openKeyCursor", store_open_key_cursor, 0)
        .finish();
}
