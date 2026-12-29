//! Mutation, index-management, and cursor-opening methods for native
//! `IDBObjectStore` (`delete`, `clear`, `createIndex`, `deleteIndex`, `index`,
//! `openCursor`, `openKeyCursor`).

use deno_core::v8;

use super::cursor::open_store_cursor;
use super::index::new_index;
use super::key::{IdbKey, KeyPath, extract_index_keys_from_v8, parse_key_path};
use super::key_range::resolve_query_to_range;
use super::object_store::{IdbObjectStoreState, store_tx};
use super::request::{new_request, schedule_request_success};
use super::state::{IndexData, MAX_INDEXES_PER_STORE, StoredValue, with_idb, with_idb_mut};
use super::transaction::{TxMode, abort_transaction, ensure_tx_active, ensure_tx_writable};
use super::value_codec::{decode_stored_value, ensure_store_hydrated};
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, throw_type_error, to_rust_string, try_get_opt_bool,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) fn store_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'delete' on 'IDBObjectStore'";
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
    let Some(db_name) = ensure_tx_writable(scope, tx_obj, ctx) else {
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
            e.throw_on(scope, ctx);
            return;
        }
    };
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let store_name = rc.borrow().store_name.clone();
    ensure_store_hydrated(scope, &db_name, &store_name);

    with_idb_mut(scope, |idb| {
        if let Some(st) = idb
            .databases
            .get_mut(&db_name)
            .and_then(|db| db.stores.get_mut(&store_name))
        {
            let to_remove: Vec<IdbKey> = st
                .records
                .keys()
                .filter(|k| range.includes(k))
                .cloned()
                .collect();
            for k in to_remove {
                st.records.remove(&k);
                for idx in st.indexes.values_mut() {
                    idx.remove_primary(&k);
                }
            }
        }
    });
    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let undef = v8::undefined(scope);
    schedule_request_success(scope, req, undef.into());
    rv.set(req.into());
}

pub(super) fn store_clear<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'clear' on 'IDBObjectStore'";
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
        return;
    };
    let Some(db_name) = ensure_tx_writable(scope, tx_obj, ctx) else {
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
    with_idb_mut(scope, |idb| {
        if let Some(st) = idb
            .databases
            .get_mut(&db_name)
            .and_then(|db| db.stores.get_mut(&store_name))
        {
            st.records.clear();
            st.pending_v8_records.clear();
            for idx in st.indexes.values_mut() {
                idx.entries.clear();
                idx.dirty = false;
            }
        }
    });
    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let undef = v8::undefined(scope);
    schedule_request_success(scope, req, undef.into());
    rv.set(req.into());
}

pub(super) fn store_create_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'createIndex' on 'IDBObjectStore'";
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "{ctx}: 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
        return;
    };
    let Some((db_name, mode)) = ensure_tx_active(scope, tx_obj, ctx) else {
        return;
    };
    if mode != TxMode::VersionChange {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The database is not running a version change transaction."),
            "InvalidStateError",
        );
        return;
    }
    let Some(idx_name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Ok(Some(key_path)) =
        parse_key_path(scope, args.get(1), false, "createIndex' on 'IDBObjectStore")
    else {
        return;
    };
    let mut unique = false;
    let mut multi_entry = false;
    let opts_val = args.get(2);
    if !opts_val.is_undefined() && !opts_val.is_null() {
        let Ok(opts_obj) = v8::Local::<v8::Object>::try_from(opts_val) else {
            throw_type_error(
                scope,
                &format!("{ctx}: The provided value is not of type 'IDBIndexParameters'."),
            );
            return;
        };
        let Ok(u) = try_get_opt_bool(scope, opts_obj, "unique") else {
            return;
        };
        let Ok(m) = try_get_opt_bool(scope, opts_obj, "multiEntry") else {
            return;
        };
        unique = u.unwrap_or(false);
        multi_entry = m.unwrap_or(false);
    }
    if multi_entry && matches!(key_path, KeyPath::Multi(_)) {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The keyPath argument was an array and the multiEntry option is true."),
            "InvalidAccessError",
        );
        return;
    }
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let store_name = rc.borrow().store_name.clone();
    ensure_store_hydrated(scope, &db_name, &store_name);

    let existing_records: Result<Vec<(IdbKey, StoredValue)>, (&'static str, &'static str)> =
        with_idb(scope, |idb| {
            let Some(st) = idb
                .databases
                .get(&db_name)
                .and_then(|db| db.stores.get(&store_name))
            else {
                return Err(("InvalidStateError", "Object store not found."));
            };
            if st.indexes.contains_key(&idx_name) {
                return Err((
                    "ConstraintError",
                    "An index with the specified name already exists.",
                ));
            }
            if st.indexes.len() >= MAX_INDEXES_PER_STORE {
                return Err(("QuotaExceededError", "Maximum indexes per store exceeded."));
            }
            Ok(st
                .records
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect())
        })
        .unwrap_or(Err(("InvalidStateError", "Database not found.")));

    let records = match existing_records {
        Ok(r) => r,
        Err((en, em)) => {
            throw_dom_exception(scope, &format!("{ctx}: {em}"), en);
            return;
        }
    };

    let mut idx_data = IndexData::new(
        idx_name.clone(),
        Some(key_path.clone()),
        unique,
        multi_entry,
    );
    let mut unique_failed = false;
    for (pk, stored) in &records {
        v8::tc_scope!(let tc, scope);
        let Some(v8_val) = decode_stored_value(tc, stored) else {
            continue;
        };
        if tc.has_caught() {
            continue;
        }
        if let Ok(iks) = extract_index_keys_from_v8(tc, v8_val, &key_path, multi_entry) {
            if !idx_data.check_unique(&iks, pk) {
                unique_failed = true;
                break;
            }
            idx_data.insert_keys(&iks, pk);
        }
    }
    if unique_failed {
        if let Some(idx_obj) = new_index(
            scope,
            db_name,
            idx_name,
            Some(key_path),
            unique,
            multi_entry,
            this,
        ) {
            rv.set(idx_obj.into());
        }
        abort_transaction(
            scope,
            tx_obj,
            Some("ConstraintError"),
            Some("Index creation failed uniqueness constraint."),
        );
        return;
    }

    with_idb_mut(scope, |idb| {
        if let Some(st) = idb
            .databases
            .get_mut(&db_name)
            .and_then(|db| db.stores.get_mut(&store_name))
        {
            st.indexes.insert(idx_name.clone(), idx_data);
        }
    });
    if let Some(idx_obj) = new_index(
        scope,
        db_name,
        idx_name,
        Some(key_path),
        unique,
        multi_entry,
        this,
    ) {
        rv.set(idx_obj.into());
    }
}

pub(super) fn store_delete_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'deleteIndex' on 'IDBObjectStore'";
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
    let Some((db_name, mode)) = ensure_tx_active(scope, tx_obj, ctx) else {
        return;
    };
    if mode != TxMode::VersionChange {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The database is not running a version change transaction."),
            "InvalidStateError",
        );
        return;
    }
    let Some(idx_name) = to_rust_string(scope, args.get(0)) else {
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
    let removed = with_idb_mut(scope, |idb| {
        idb.databases
            .get_mut(&db_name)
            .and_then(|db| db.stores.get_mut(&store_name))
            .and_then(|st| st.indexes.remove(&idx_name))
            .is_some()
    });
    if !removed {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The specified index was not found."),
            "NotFoundError",
        );
    }
}

pub(super) fn store_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'index' on 'IDBObjectStore'";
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
    let Some((db_name, _)) = ensure_tx_active(scope, tx_obj, ctx) else {
        return;
    };
    let Some(idx_name) = to_rust_string(scope, args.get(0)) else {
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
    let idx_meta = with_idb(scope, |idb| {
        let idx = idb
            .databases
            .get(&db_name)?
            .stores
            .get(&store_name)?
            .indexes
            .get(&idx_name)?;
        Some((idx.key_path.clone(), idx.unique, idx.multi_entry))
    })
    .flatten();
    let Some((kp, unique, multi_entry)) = idx_meta else {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The specified index was not found."),
            "NotFoundError",
        );
        return;
    };
    if let Some(idx_obj) = new_index(scope, db_name, idx_name, kp, unique, multi_entry, this) {
        rv.set(idx_obj.into());
    }
}

pub(super) fn store_open_cursor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(req) = open_store_cursor(scope, args.this(), &args, false) {
        rv.set(req.into());
    }
}

pub(super) fn store_open_key_cursor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(req) = open_store_cursor(scope, args.this(), &args, true) {
        rv.set(req.into());
    }
}
