//! Native V8 `IDBDatabase` (`InterfaceId::IdbDatabase`) connection handle.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use deno_core::v8;

use super::key::{parse_key_path, KeyPath};
use super::object_store::new_object_store;
use super::state::{with_idb, with_idb_mut, StoreData, MAX_STORES_PER_DB};
use super::transaction::{
    ensure_tx_active, schedule_tx_auto_complete, IdbTxState, TxLifecycle, TxMode, TxRollback,
    PRIV_TX_DB,
};
use super::value_codec::{get_event_handler, make_dom_string_list, set_event_handler};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_DB_ONABORT: &str = "__bo_idb_db_onabort__";
const PRIV_DB_ONCLOSE: &str = "__bo_idb_db_onclose__";
const PRIV_DB_ONERROR: &str = "__bo_idb_db_onerror__";
const PRIV_DB_ONVERSIONCHANGE: &str = "__bo_idb_db_onversionchange__";
pub(crate) const PRIV_DB_VC_TX: &str = "__bo_idb_db_vc_tx__";

/// Pure-Rust backing state for an `IDBDatabase` handle.
pub(crate) struct IdbDatabaseState {
    pub(crate) name: String,
    pub(crate) version: u64,
    pub(crate) closed: bool,
    pub(crate) active_versionchange_tx_id: Option<u64>,
}

/// Construct a native `IDBDatabase` wrapper in the current realm.
pub(crate) fn new_database<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
    version: u64,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(IdbDatabaseState {
        name,
        version,
        closed: false,
        active_versionchange_tx_id: None,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::IdbDatabase, state)
}

/// Clear the active `versionchange` transaction link on `db_obj`.
pub(crate) fn clear_versionchange_link(scope: &mut v8::PinScope, db_obj: v8::Local<v8::Object>) {
    delete_private(scope, db_obj, PRIV_DB_VC_TX);
    if let Some(db_rc) =
        WebIdlStore::clone_rc::<IdbDatabaseState>(scope, db_obj.into(), InterfaceId::IdbDatabase)
    {
        db_rc.borrow_mut().active_versionchange_tx_id = None;
    }
}

// ============================================================================
// IDBDatabase callbacks
// ============================================================================

fn db_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let name = WebIdlStore::clone_rc::<IdbDatabaseState>(
        scope,
        args.this().into(),
        InterfaceId::IdbDatabase,
    )
    .map(|rc| rc.borrow().name.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn db_get_version<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let version = WebIdlStore::clone_rc::<IdbDatabaseState>(
        scope,
        args.this().into(),
        InterfaceId::IdbDatabase,
    )
    .map(|rc| rc.borrow().version)
    .unwrap_or(0);
    rv.set_double(version as f64);
}

fn db_get_object_store_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let db_name = WebIdlStore::clone_rc::<IdbDatabaseState>(
        scope,
        args.this().into(),
        InterfaceId::IdbDatabase,
    )
    .map(|rc| rc.borrow().name.clone())
    .unwrap_or_default();
    let names = with_idb(scope, |idb| {
        idb.databases
            .get(&db_name)
            .map(|db| db.stores.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    })
    .unwrap_or_default();
    if let Some(list) = make_dom_string_list(scope, &names) {
        rv.set(list.into());
    }
}

fn db_create_object_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createObjectStore' on 'IDBDatabase': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(db_rc) =
        WebIdlStore::clone_rc::<IdbDatabaseState>(scope, this.into(), InterfaceId::IdbDatabase)
    else {
        return;
    };
    let (db_name, vc_tx_id) = {
        let st = db_rc.borrow();
        (st.name.clone(), st.active_versionchange_tx_id)
    };
    let Some(vc_tx_val) = get_private(scope, this, PRIV_DB_VC_TX) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'createObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
            "InvalidStateError",
        );
        return;
    };
    let Ok(vc_tx) = v8::Local::<v8::Object>::try_from(vc_tx_val) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'createObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
            "InvalidStateError",
        );
        return;
    };
    let vc_matches = vc_tx_id.is_some_and(|expected_id| {
        WebIdlStore::clone_rc::<IdbTxState>(scope, vc_tx.into(), InterfaceId::IdbTransaction)
            .is_some_and(|tx_rc| tx_rc.borrow().tx_id == expected_id)
    });
    if !vc_matches {
        throw_dom_exception(
            scope,
            "Failed to execute 'createObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
            "InvalidStateError",
        );
        return;
    }
    if ensure_tx_active(
        scope,
        vc_tx,
        "Failed to execute 'createObjectStore' on 'IDBDatabase'",
    )
    .is_none()
    {
        return;
    }

    let Some(store_name) = to_rust_string(scope, args.get(0)) else {
        return;
    };

    let mut key_path: Option<KeyPath> = None;
    let mut auto_inc = false;
    let opts_val = args.get(1);
    if !opts_val.is_undefined() && !opts_val.is_null() {
        let Ok(opts_obj) = v8::Local::<v8::Object>::try_from(opts_val) else {
            throw_type_error(
                scope,
                "Failed to execute 'createObjectStore' on 'IDBDatabase': The provided value is not of type 'IDBObjectStoreParameters'.",
            );
            return;
        };
        let Ok(kp_raw) = try_get_prop(scope, opts_obj, "keyPath") else {
            return;
        };
        let Ok(parsed_kp) =
            parse_key_path(scope, kp_raw, true, "createObjectStore' on 'IDBDatabase")
        else {
            return;
        };
        key_path = parsed_kp;
        let Ok(ai_opt) = try_get_opt_bool(scope, opts_obj, "autoIncrement") else {
            return;
        };
        auto_inc = ai_opt.unwrap_or(false);
    }

    if auto_inc {
        let invalid_ai = matches!(&key_path, Some(KeyPath::Multi(_)))
            || matches!(&key_path, Some(KeyPath::Single(s)) if s.is_empty());
        if invalid_ai {
            throw_dom_exception(
                scope,
                "Failed to execute 'createObjectStore' on 'IDBDatabase': The autoIncrement option was set but the keyPath option was empty or an array.",
                "InvalidAccessError",
            );
            return;
        }
    }

    let insert_res = with_idb_mut(scope, |idb| {
        let Some(db) = idb.databases.get_mut(&db_name) else {
            return Err(("InvalidStateError", "Database not found."));
        };
        if db.stores.contains_key(&store_name) {
            return Err((
                "ConstraintError",
                "An object store with the specified name already exists.",
            ));
        }
        if db.stores.len() >= MAX_STORES_PER_DB {
            return Err((
                "QuotaExceededError",
                "Maximum number of object stores per database exceeded.",
            ));
        }
        db.insert_store(StoreData::new(store_name.clone(), key_path, auto_inc));
        Ok(())
    });
    if let Err((ename, emsg)) = insert_res {
        throw_dom_exception(
            scope,
            &format!("Failed to execute 'createObjectStore' on 'IDBDatabase': {emsg}"),
            ename,
        );
        return;
    }

    if let Some(tx_rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, vc_tx.into(), InterfaceId::IdbTransaction)
    {
        let mut tst = tx_rc.borrow_mut();
        if !tst.store_names.contains(&store_name) {
            tst.store_names.push(store_name.clone());
        }
    }
    if let Some(store_obj) = new_object_store(scope, db_name, store_name, vc_tx) {
        rv.set(store_obj.into());
    }
}

fn db_delete_object_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteObjectStore' on 'IDBDatabase': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(db_rc) =
        WebIdlStore::clone_rc::<IdbDatabaseState>(scope, this.into(), InterfaceId::IdbDatabase)
    else {
        return;
    };
    let (db_name, has_vc) = {
        let st = db_rc.borrow();
        (st.name.clone(), st.active_versionchange_tx_id.is_some())
    };
    let Some(vc_tx_val) = get_private(scope, this, PRIV_DB_VC_TX) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
            "InvalidStateError",
        );
        return;
    };
    let Ok(vc_tx) = v8::Local::<v8::Object>::try_from(vc_tx_val) else {
        throw_dom_exception(
            scope,
            "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The database is not running a version change transaction.",
            "InvalidStateError",
        );
        return;
    };
    if !has_vc
        || ensure_tx_active(
            scope,
            vc_tx,
            "Failed to execute 'deleteObjectStore' on 'IDBDatabase'",
        )
        .is_none()
    {
        return;
    }
    let Some(store_name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let removed = with_idb_mut(scope, |idb| {
        idb.databases
            .get_mut(&db_name)
            .and_then(|db| db.remove_store(&store_name))
            .is_some()
    });
    if !removed {
        throw_dom_exception(
            scope,
            "Failed to execute 'deleteObjectStore' on 'IDBDatabase': The specified object store was not found.",
            "NotFoundError",
        );
        return;
    }
    if let Some(tx_rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, vc_tx.into(), InterfaceId::IdbTransaction)
    {
        tx_rc.borrow_mut().store_names.retain(|n| n != &store_name);
    }
}

fn parse_store_names(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<Vec<String>> {
    if val.is_string() {
        return Some(vec![val.to_rust_string_lossy(scope)]);
    }
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        let len = (arr.length() as usize).min(MAX_STORES_PER_DB);
        let mut out = Vec::with_capacity(len);
        for i in 0..len {
            let elem = arr.get_index(scope, i as u32)?;
            let s = to_rust_string(scope, elem)?;
            if !out.contains(&s) {
                out.push(s);
            }
        }
        return Some(out);
    }
    if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let sym_iter = v8::Symbol::get_iterator(scope);
        let iter_val = obj.get(scope, sym_iter.into())?;
        if let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_val) {
            let iter_res = iter_fn.call(scope, obj.into(), &[])?;
            if let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_res) {
                let next_k = v8_str(scope, "next")?;
                let next_val = iter_obj.get(scope, next_k.into())?;
                if let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) {
                    let mut out = Vec::new();
                    for _ in 0..MAX_STORES_PER_DB {
                        let step = next_fn.call(scope, iter_obj.into(), &[])?;
                        let step_obj = v8::Local::<v8::Object>::try_from(step).ok()?;
                        let done = try_get_opt_bool(scope, step_obj, "done")
                            .ok()?
                            .unwrap_or(false);
                        if done {
                            break;
                        }
                        let v = try_get_prop(scope, step_obj, "value").ok()?;
                        let s = to_rust_string(scope, v)?;
                        if !out.contains(&s) {
                            out.push(s);
                        }
                    }
                    return Some(out);
                }
            }
        }
    }
    let s = to_rust_string(scope, val)?;
    Some(vec![s])
}

fn db_transaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'transaction' on 'IDBDatabase': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(db_rc) =
        WebIdlStore::clone_rc::<IdbDatabaseState>(scope, this.into(), InterfaceId::IdbDatabase)
    else {
        return;
    };
    let (db_name, closed, has_vc) = {
        let st = db_rc.borrow();
        (
            st.name.clone(),
            st.closed,
            st.active_versionchange_tx_id.is_some(),
        )
    };
    if closed || has_vc {
        throw_dom_exception(
            scope,
            "Failed to execute 'transaction' on 'IDBDatabase': The database connection is closing or running a versionchange transaction.",
            "InvalidStateError",
        );
        return;
    }
    let Some(store_names) = parse_store_names(scope, args.get(0)) else {
        return;
    };
    if store_names.is_empty() {
        throw_dom_exception(
            scope,
            "Failed to execute 'transaction' on 'IDBDatabase': The storeNames parameter was empty.",
            "InvalidAccessError",
        );
        return;
    }
    let mode = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(m) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        match m.as_str() {
            "readonly" => TxMode::ReadOnly,
            "readwrite" => TxMode::ReadWrite,
            other => {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute 'transaction' on 'IDBDatabase': The provided value '{other}' is not a valid enum value of type IDBTransactionMode."
                    ),
                );
                return;
            }
        }
    } else {
        TxMode::ReadOnly
    };

    let mut durability: &'static str = "default";
    if args.length() >= 3 && !args.get(2).is_undefined() && !args.get(2).is_null() {
        let Ok(opts_obj) = v8::Local::<v8::Object>::try_from(args.get(2)) else {
            throw_type_error(
                scope,
                "Failed to execute 'transaction' on 'IDBDatabase': The provided value is not of type 'IDBTransactionOptions'.",
            );
            return;
        };
        let Ok(dur_opt) = try_get_opt_string(scope, opts_obj, "durability") else {
            return;
        };
        if let Some(d) = dur_opt {
            durability = match d.as_str() {
                "default" => "default",
                "strict" => "strict",
                "relaxed" => "relaxed",
                other => {
                    throw_type_error(
                        scope,
                        &format!(
                            "Failed to execute 'transaction' on 'IDBDatabase': The provided value '{other}' is not a valid enum value of type IDBTransactionDurability."
                        ),
                    );
                    return;
                }
            };
        }
    }

    let (tx_id, rollback) = match with_idb_mut(scope, |idb| {
        let Some(db) = idb.databases.get(&db_name) else {
            return Err("Database not found.");
        };
        for name in &store_names {
            if !db.stores.contains_key(name) {
                return Err("One of the specified object stores was not found.");
            }
        }
        let rb = if mode == TxMode::ReadWrite {
            let mut snap = BTreeMap::new();
            for name in &store_names {
                if let Some(st) = db.stores.get(name) {
                    snap.insert(name.clone(), st.clone());
                }
            }
            Some(TxRollback::ReadWrite { stores: snap })
        } else {
            None
        };
        let tid = idb.alloc_tx_id();
        Ok((tid, rb))
    }) {
        Ok(pair) => pair,
        Err(msg) => {
            throw_dom_exception(
                scope,
                &format!("Failed to execute 'transaction' on 'IDBDatabase': {msg}"),
                "NotFoundError",
            );
            return;
        }
    };

    let state = Rc::new(RefCell::new(IdbTxState {
        tx_id,
        db_name,
        store_names,
        mode,
        durability,
        lifecycle: TxLifecycle::Active,
        aborted: false,
        pending_requests: 0,
        rollback,
    }));
    let Some(tx_obj) = WebIdlStore::new_instance(scope, InterfaceId::IdbTransaction, state) else {
        return;
    };
    set_private(scope, tx_obj, PRIV_TX_DB, this.into());
    schedule_tx_auto_complete(scope, tx_obj);
    rv.set(tx_obj.into());
}

fn db_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<IdbDatabaseState>(
        scope,
        args.this().into(),
        InterfaceId::IdbDatabase,
    ) {
        rc.borrow_mut().closed = true;
    }
}

fn db_get_onabort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_DB_ONABORT));
}
fn db_set_onabort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_DB_ONABORT, args.get(0));
}
fn db_get_onclose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_DB_ONCLOSE));
}
fn db_set_onclose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_DB_ONCLOSE, args.get(0));
}
fn db_get_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_DB_ONERROR));
}
fn db_set_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_DB_ONERROR, args.get(0));
}
fn db_get_onversionchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(
        scope,
        args.this(),
        PRIV_DB_ONVERSIONCHANGE,
    ));
}
fn db_set_onversionchange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_DB_ONVERSIONCHANGE, args.get(0));
}

/// Register native `IDBDatabase` interface.
pub(super) fn install_database(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbDatabase)
        .inherit(InterfaceId::EventTarget)
        .getter("name", db_get_name)
        .getter("version", db_get_version)
        .getter("objectStoreNames", db_get_object_store_names)
        .getter_setter("onabort", db_get_onabort, db_set_onabort)
        .getter_setter("onclose", db_get_onclose, db_set_onclose)
        .getter_setter("onerror", db_get_onerror, db_set_onerror)
        .getter_setter(
            "onversionchange",
            db_get_onversionchange,
            db_set_onversionchange,
        )
        .method("close", db_close, 0)
        .method("createObjectStore", db_create_object_store, 1)
        .method("deleteObjectStore", db_delete_object_store, 1)
        .method("transaction", db_transaction, 1)
        .finish();
}
