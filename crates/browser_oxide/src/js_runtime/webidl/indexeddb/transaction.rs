//! Native V8 `IDBTransaction` (`InterfaceId::IdbTransaction`) with atomic abort
//! rollback snapshots and W3C auto-commit microtask lifecycle.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use deno_core::v8;

use super::database::{clear_versionchange_link, IdbDatabaseState, PRIV_DB_VC_TX};
use super::object_store::new_object_store;
use super::state::{with_idb, with_idb_mut, DatabaseData, StoreData};
use super::value_codec::{
    dispatch_trusted_event, get_event_handler, make_dom_string_list, schedule_microtask,
    set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::events::dispatch_event_on;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(crate) const PRIV_TX_DB: &str = "__bo_idb_tx_db__";
const PRIV_TX_ERROR: &str = "__bo_idb_tx_error__";
const PRIV_TX_ONABORT: &str = "__bo_idb_tx_onabort__";
const PRIV_TX_ONCOMPLETE: &str = "__bo_idb_tx_oncomplete__";
const PRIV_TX_ONERROR: &str = "__bo_idb_tx_onerror__";

/// Transaction access mode (`readonly` | `readwrite` | `versionchange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TxMode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

impl TxMode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "readonly",
            Self::ReadWrite => "readwrite",
            Self::VersionChange => "versionchange",
        }
    }
}

/// Lifecycle phase of an `IDBTransaction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TxLifecycle {
    Active,
    Finishing,
    Finished,
}

/// Pre-transaction snapshot restored into `IdbState` if the transaction aborts.
#[derive(Debug, Clone)]
pub(crate) enum TxRollback {
    ReadWrite { stores: BTreeMap<String, StoreData> },
    VersionChange { prev_db: Option<DatabaseData> },
}

/// Pure-Rust backing state for an `IDBTransaction` handle.
pub(crate) struct IdbTxState {
    pub(crate) tx_id: u64,
    pub(crate) db_name: String,
    pub(crate) store_names: Vec<String>,
    pub(crate) mode: TxMode,
    pub(crate) durability: &'static str,
    pub(crate) lifecycle: TxLifecycle,
    pub(crate) aborted: bool,
    pub(crate) pending_requests: u32,
    pub(crate) rollback: Option<TxRollback>,
}

/// Construct a `versionchange` `IDBTransaction` bound to `db_obj` with a
/// database-level rollback snapshot.
pub(crate) fn new_versionchange_tx<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    db_obj: v8::Local<'s, v8::Object>,
    db_name: String,
    prev_db: Option<DatabaseData>,
) -> Option<v8::Local<'s, v8::Object>> {
    let tx_id = with_idb_mut(scope, |idb| idb.alloc_tx_id());
    let store_names = with_idb(scope, |idb| {
        idb.databases
            .get(&db_name)
            .map(|d| d.stores.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    })
    .unwrap_or_default();
    let state = Rc::new(RefCell::new(IdbTxState {
        tx_id,
        db_name,
        store_names,
        mode: TxMode::VersionChange,
        durability: "default",
        lifecycle: TxLifecycle::Active,
        aborted: false,
        pending_requests: 0,
        rollback: Some(TxRollback::VersionChange { prev_db }),
    }));
    let tx_obj = WebIdlStore::new_instance(scope, InterfaceId::IdbTransaction, state)?;
    set_private(scope, tx_obj, PRIV_TX_DB, db_obj.into());
    set_private(scope, db_obj, PRIV_DB_VC_TX, tx_obj.into());
    if let Some(db_rc) =
        WebIdlStore::clone_rc::<IdbDatabaseState>(scope, db_obj.into(), InterfaceId::IdbDatabase)
    {
        db_rc.borrow_mut().active_versionchange_tx_id = Some(tx_id);
    }
    Some(tx_obj)
}

/// Increment `pending_requests` on `tx_obj` when a new `IDBRequest` is queued.
pub(crate) fn tx_register_pending(scope: &v8::PinScope, tx_obj: v8::Local<v8::Object>) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
    {
        let mut st = rc.borrow_mut();
        st.pending_requests = st.pending_requests.saturating_add(1);
    }
}

/// Decrement `pending_requests` after a request's event dispatch finishes;
/// schedules auto-completion when the transaction becomes idle.
pub(crate) fn tx_finish_pending(scope: &mut v8::PinScope, tx_obj: v8::Local<v8::Object>) {
    let should_check = if let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
    {
        let mut st = rc.borrow_mut();
        st.pending_requests = st.pending_requests.saturating_sub(1);
        st.pending_requests == 0
            && st.lifecycle != TxLifecycle::Finished
            && !st.aborted
            && st.mode != TxMode::VersionChange
    } else {
        false
    };
    if should_check {
        schedule_tx_auto_complete(scope, tx_obj);
    }
}

/// Schedule a multi-hop microtask auto-commit check so `Promise.all` / nested
/// `await` continuations following a request's `onsuccess` can queue follow-up
/// requests on the same transaction before it commits (matching W3C task-boundary
/// auto-commit without scheduling any ref'ed timers).
pub(crate) fn schedule_tx_auto_complete(scope: &mut v8::PinScope, tx_obj: v8::Local<v8::Object>) {
    schedule_microtask(scope, tx_auto_complete_hop1, tx_obj.into());
}

fn tx_auto_complete_hop1<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(tx_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let still_idle =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
            .is_some_and(|rc| {
                let st = rc.borrow();
                st.pending_requests == 0 && st.lifecycle != TxLifecycle::Finished && !st.aborted
            });
    if still_idle {
        schedule_microtask(scope, tx_auto_complete_hop2, tx_obj.into());
    }
}

fn tx_auto_complete_hop2<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(tx_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let still_idle =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
            .is_some_and(|rc| {
                let st = rc.borrow();
                st.pending_requests == 0 && st.lifecycle != TxLifecycle::Finished && !st.aborted
            });
    if still_idle {
        schedule_microtask(scope, tx_auto_complete_cb, tx_obj.into());
    }
}

/// Validate that `tx_obj` is currently active; throws `TransactionInactiveError`
/// if finished or finishing.
pub(crate) fn ensure_tx_active(
    scope: &mut v8::PinScope,
    tx_obj: v8::Local<v8::Object>,
    ctx: &str,
) -> Option<(String, TxMode)> {
    let rc =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)?;
    let st = rc.borrow();
    if st.lifecycle != TxLifecycle::Active || st.aborted {
        drop(st);
        throw_dom_exception(
            scope,
            &format!("{ctx}: The transaction has finished."),
            "TransactionInactiveError",
        );
        return None;
    }
    Some((st.db_name.clone(), st.mode))
}

/// Validate that `tx_obj` is active and writable (`readwrite` or `versionchange`).
pub(crate) fn ensure_tx_writable(
    scope: &mut v8::PinScope,
    tx_obj: v8::Local<v8::Object>,
    ctx: &str,
) -> Option<String> {
    let (db_name, mode) = ensure_tx_active(scope, tx_obj, ctx)?;
    if mode == TxMode::ReadOnly {
        throw_dom_exception(
            scope,
            &format!("{ctx}: The transaction is read-only."),
            "ReadOnlyError",
        );
        return None;
    }
    Some(db_name)
}

/// Returns `true` when `tx_obj` has been aborted.
pub(crate) fn is_tx_aborted(scope: &v8::PinScope, tx_obj: v8::Local<v8::Object>) -> bool {
    WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
        .is_some_and(|rc| rc.borrow().aborted)
}

/// Returns `true` when `tx_obj` has `pending_requests > 0`.
pub(crate) fn tx_has_pending(scope: &v8::PinScope, tx_obj: v8::Local<v8::Object>) -> bool {
    WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
        .is_some_and(|rc| rc.borrow().pending_requests > 0)
}

/// Complete `tx_obj` if not yet finished/aborted, dropping its rollback snapshot
/// and firing a trusted `"complete"` event.
pub(crate) fn complete_transaction_now(scope: &mut v8::PinScope, tx_obj: v8::Local<v8::Object>) {
    let should_fire = if let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
    {
        let mut st = rc.borrow_mut();
        if st.lifecycle == TxLifecycle::Finished || st.aborted {
            false
        } else {
            st.lifecycle = TxLifecycle::Finished;
            st.rollback = None;
            true
        }
    } else {
        false
    };
    if should_fire {
        if let Some(db_val) = get_private(scope, tx_obj, PRIV_TX_DB) {
            if let Ok(db_obj) = v8::Local::<v8::Object>::try_from(db_val) {
                if let Some(rc) = WebIdlStore::clone_rc::<IdbTxState>(
                    scope,
                    tx_obj.into(),
                    InterfaceId::IdbTransaction,
                ) {
                    if rc.borrow().mode == TxMode::VersionChange {
                        clear_versionchange_link(scope, db_obj);
                    }
                }
            }
        }
        let _ = dispatch_trusted_event(scope, tx_obj, "complete", false, false);
    }
}

/// Abort `tx_obj`, restoring its rollback snapshot in `IdbState` immediately and
/// queueing the trusted `"abort"` event on `tx_obj` (bubbling to `db`).
pub(crate) fn abort_transaction(
    scope: &mut v8::PinScope,
    tx_obj: v8::Local<v8::Object>,
    err_name: Option<&str>,
    err_msg: Option<&str>,
) {
    let rollback_info = if let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
    {
        let mut st = rc.borrow_mut();
        if st.lifecycle == TxLifecycle::Finished {
            return;
        }
        st.lifecycle = TxLifecycle::Finished;
        st.aborted = true;
        Some((st.db_name.clone(), st.mode, st.rollback.take()))
    } else {
        None
    };

    if let Some((db_name, mode, rollback)) = rollback_info {
        if let Some(rb) = rollback {
            with_idb_mut(scope, |idb| match rb {
                TxRollback::ReadWrite { stores } => {
                    if let Some(db) = idb.databases.get_mut(&db_name) {
                        for (sname, sdata) in stores {
                            db.stores.insert(sname, sdata);
                        }
                    }
                }
                TxRollback::VersionChange { prev_db } => match prev_db {
                    Some(prev) => {
                        idb.databases.insert(db_name.clone(), prev);
                    }
                    None => {
                        idb.databases.remove(&db_name);
                    }
                },
            });
        }
        if mode == TxMode::VersionChange {
            if let Some(db_val) = get_private(scope, tx_obj, PRIV_TX_DB) {
                if let Ok(db_obj) = v8::Local::<v8::Object>::try_from(db_val) {
                    clear_versionchange_link(scope, db_obj);
                }
            }
        }
        if let (Some(en), Some(em)) = (err_name, err_msg) {
            if let Some(ex) = new_dom_exception(scope, em, en) {
                set_private(scope, tx_obj, PRIV_TX_ERROR, ex.into());
            }
        }
        schedule_microtask(scope, tx_fire_abort_cb, tx_obj.into());
    }
}

pub(crate) fn tx_auto_complete_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(tx_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let can_complete = if let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, tx_obj.into(), InterfaceId::IdbTransaction)
    {
        let st = rc.borrow();
        st.pending_requests == 0 && st.lifecycle != TxLifecycle::Finished && !st.aborted
    } else {
        false
    };
    if can_complete {
        complete_transaction_now(scope, tx_obj);
    }
}

fn tx_fire_abort_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(tx_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let _ = dispatch_trusted_event(scope, tx_obj, "abort", true, false);
    if let Some(db_val) = get_private(scope, tx_obj, PRIV_TX_DB) {
        if let Ok(db_obj) = v8::Local::<v8::Object>::try_from(db_val) {
            let _ = dispatch_trusted_event(scope, db_obj, "abort", true, false);
        }
    }
}

/// Propagate an error event up from a request -> transaction -> database.
pub(crate) fn bubble_error_to_tx_and_db(
    scope: &mut v8::PinScope,
    tx_obj: v8::Local<v8::Object>,
    ev_obj: v8::Local<v8::Object>,
) {
    let _ = dispatch_event_on(scope, tx_obj, ev_obj);
    if let Some(db_val) = get_private(scope, tx_obj, PRIV_TX_DB) {
        if let Ok(db_obj) = v8::Local::<v8::Object>::try_from(db_val) {
            let _ = dispatch_event_on(scope, db_obj, ev_obj);
        }
    }
}

// ============================================================================
// IDBTransaction callbacks
// ============================================================================

fn tx_get_object_store_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let names =
        WebIdlStore::clone_rc::<IdbTxState>(scope, args.this().into(), InterfaceId::IdbTransaction)
            .map(|rc| rc.borrow().store_names.clone())
            .unwrap_or_default();
    if let Some(list) = make_dom_string_list(scope, &names) {
        rv.set(list.into());
    }
}

fn tx_get_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let mode =
        WebIdlStore::clone_rc::<IdbTxState>(scope, args.this().into(), InterfaceId::IdbTransaction)
            .map(|rc| rc.borrow().mode.as_str())
            .unwrap_or("readonly");
    if let Some(s) = v8_str(scope, mode) {
        rv.set(s.into());
    }
}

fn tx_get_durability<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let dur =
        WebIdlStore::clone_rc::<IdbTxState>(scope, args.this().into(), InterfaceId::IdbTransaction)
            .map(|rc| rc.borrow().durability)
            .unwrap_or("default");
    if let Some(s) = v8_str(scope, dur) {
        rv.set(s.into());
    }
}

fn tx_get_db<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(db) = get_private(scope, args.this(), PRIV_TX_DB) {
        if !db.is_undefined() {
            rv.set(db);
            return;
        }
    }
    rv.set_null();
}

fn tx_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(err) = get_private(scope, args.this(), PRIV_TX_ERROR) {
        if !err.is_undefined() {
            rv.set(err);
            return;
        }
    }
    rv.set_null();
}

fn tx_object_store<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'objectStore' on 'IDBTransaction': 1 argument required, but only 0 present.",
        );
        return;
    }
    let this = args.this();
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, this.into(), InterfaceId::IdbTransaction)
    else {
        return;
    };
    let (db_name, allowed) = {
        let st = rc.borrow();
        if st.lifecycle == TxLifecycle::Finished {
            drop(st);
            throw_dom_exception(
                scope,
                "Failed to execute 'objectStore' on 'IDBTransaction': The transaction has finished.",
                "InvalidStateError",
            );
            return;
        }
        let in_scope =
            st.mode == TxMode::VersionChange || st.store_names.iter().any(|s| s == &name);
        (st.db_name.clone(), in_scope)
    };
    let exists = allowed
        && with_idb(scope, |idb| {
            idb.databases
                .get(&db_name)
                .is_some_and(|db| db.stores.contains_key(&name))
        })
        .unwrap_or(false);
    if !exists {
        throw_dom_exception(
            scope,
            "Failed to execute 'objectStore' on 'IDBTransaction': The specified object store was not found.",
            "NotFoundError",
        );
        return;
    }
    if let Some(store_obj) = new_object_store(scope, db_name, name, this) {
        rv.set(store_obj.into());
    }
}

fn tx_commit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbTxState>(scope, this.into(), InterfaceId::IdbTransaction)
    else {
        return;
    };
    let should_schedule = {
        let mut st = rc.borrow_mut();
        if st.lifecycle != TxLifecycle::Active {
            drop(st);
            throw_dom_exception(
                scope,
                "Failed to execute 'commit' on 'IDBTransaction': The transaction is not active.",
                "InvalidStateError",
            );
            return;
        }
        st.lifecycle = TxLifecycle::Finishing;
        st.pending_requests == 0 && st.mode != TxMode::VersionChange
    };
    if should_schedule {
        schedule_microtask(scope, tx_auto_complete_cb, this.into());
    }
}

fn tx_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let is_finished =
        WebIdlStore::clone_rc::<IdbTxState>(scope, this.into(), InterfaceId::IdbTransaction)
            .is_none_or(|rc| rc.borrow().lifecycle == TxLifecycle::Finished);
    if is_finished {
        throw_dom_exception(
            scope,
            "Failed to execute 'abort' on 'IDBTransaction': The transaction has finished.",
            "InvalidStateError",
        );
        return;
    }
    abort_transaction(scope, this, None, None);
}

fn tx_get_onabort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_TX_ONABORT));
}
fn tx_set_onabort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_TX_ONABORT, args.get(0));
}
fn tx_get_oncomplete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_TX_ONCOMPLETE));
}
fn tx_set_oncomplete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_TX_ONCOMPLETE, args.get(0));
}
fn tx_get_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_TX_ONERROR));
}
fn tx_set_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_TX_ONERROR, args.get(0));
}

/// Register native `IDBTransaction` interface.
pub(super) fn install_transaction(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbTransaction)
        .inherit(InterfaceId::EventTarget)
        .getter("objectStoreNames", tx_get_object_store_names)
        .getter("mode", tx_get_mode)
        .getter("durability", tx_get_durability)
        .getter("db", tx_get_db)
        .getter("error", tx_get_error)
        .getter_setter("onabort", tx_get_onabort, tx_set_onabort)
        .getter_setter("oncomplete", tx_get_oncomplete, tx_set_oncomplete)
        .getter_setter("onerror", tx_get_onerror, tx_set_onerror)
        .method("abort", tx_abort, 0)
        .method("commit", tx_commit, 0)
        .method("objectStore", tx_object_store, 1)
        .finish();
}
