//! Native V8 `IDBCursor` and `IDBCursorWithValue` prototype accessors and
//! iteration/mutation methods (`advance`, `continue`, `continuePrimaryKey`,
//! `update`, `delete`).

use std::cmp::Ordering;

use deno_core::v8;

use super::cursor::{
    step_cursor_and_schedule, IdbCursorState, PRIV_CUR_KEY, PRIV_CUR_PRIMARY, PRIV_CUR_REQ,
    PRIV_CUR_SOURCE, PRIV_CUR_TX, PRIV_CUR_VALUE,
};
use super::key::v8_to_idb_key;
use super::object_store::write_record_into_store;
use super::request::{new_request, reset_request_pending, schedule_request_success};
use super::state::with_idb_mut;
use super::transaction::{ensure_tx_active, ensure_tx_writable};
use super::value_codec::ensure_store_hydrated;
use crate::js_runtime::webidl::builder::{
    get_private, throw_dom_exception, throw_type_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

// ============================================================================
// IDBCursor & IDBCursorWithValue callbacks
// ============================================================================

fn cur_get_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CUR_SOURCE) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

fn cur_get_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let dir =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, args.this().into(), InterfaceId::IdbCursor)
            .map(|rc| rc.borrow().direction.as_str())
            .unwrap_or("next");
    if let Some(s) = v8_str(scope, dir) {
        rv.set(s.into());
    }
}

fn cur_get_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CUR_KEY) {
        rv.set(v);
    } else {
        rv.set_undefined();
    }
}

fn cur_get_primary_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CUR_PRIMARY) {
        rv.set(v);
    } else {
        rv.set_undefined();
    }
}

fn cur_get_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CUR_REQ) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

fn cur_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CUR_VALUE) {
        rv.set(v);
    } else {
        rv.set_undefined();
    }
}

fn cur_advance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'advance' on 'IDBCursor'";
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("{ctx}: 1 argument required, but only 0 present."),
        );
        return;
    }
    let Some(count) = args.get(0).uint32_value(scope) else {
        return;
    };
    if count == 0 {
        throw_type_error(
            scope,
            &format!("{ctx}: A count argument with value 0 was supplied, must be greater than 0."),
        );
        return;
    }
    let this = args.this();
    let Some(tx_obj) = get_private(scope, this, PRIV_CUR_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(req_obj) = get_private(scope, this, PRIV_CUR_REQ)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if ensure_tx_active(scope, tx_obj, ctx).is_none() {
        return;
    }
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, this.into(), InterfaceId::IdbCursor)
    else {
        return;
    };
    {
        let mut st = rc.borrow_mut();
        if !st.got_value {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor is currently iterating or has iterated past its end."),
                "InvalidStateError",
            );
            return;
        }
        st.got_value = false;
    }
    reset_request_pending(scope, req_obj, tx_obj);
    step_cursor_and_schedule(scope, this, req_obj, count, None, None);
}

fn cur_continue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'continue' on 'IDBCursor'";
    let this = args.this();
    let Some(tx_obj) = get_private(scope, this, PRIV_CUR_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(req_obj) = get_private(scope, this, PRIV_CUR_REQ)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if ensure_tx_active(scope, tx_obj, ctx).is_none() {
        return;
    }
    let target_key = if args.length() >= 1 && !args.get(0).is_undefined() {
        match v8_to_idb_key(scope, args.get(0)) {
            Ok(k) => Some(k),
            Err(e) => {
                e.throw_on(scope, ctx);
                return;
            }
        }
    } else {
        None
    };

    let Some(rc) =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, this.into(), InterfaceId::IdbCursor)
    else {
        return;
    };
    {
        let mut st = rc.borrow_mut();
        if !st.got_value {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor is currently iterating or has iterated past its end."),
                "InvalidStateError",
            );
            return;
        }
        if let (Some(ref tk), Some(ref cur_k)) = (&target_key, &st.position_key) {
            let bad = if st.direction.is_reverse() {
                tk.cmp(cur_k) != Ordering::Less
            } else {
                tk.cmp(cur_k) != Ordering::Greater
            };
            if bad {
                drop(st);
                throw_dom_exception(
                    scope,
                    &format!(
                        "{ctx}: The parameter is less than or equal to this cursor's position."
                    ),
                    "DataError",
                );
                return;
            }
        }
        st.got_value = false;
    }
    reset_request_pending(scope, req_obj, tx_obj);
    step_cursor_and_schedule(scope, this, req_obj, 1, target_key, None);
}

fn cur_continue_primary_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'continuePrimaryKey' on 'IDBCursor'";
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
    let Some(tx_obj) = get_private(scope, this, PRIV_CUR_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(req_obj) = get_private(scope, this, PRIV_CUR_REQ)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if ensure_tx_active(scope, tx_obj, ctx).is_none() {
        return;
    }
    let target_key = match v8_to_idb_key(scope, args.get(0)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, ctx);
            return;
        }
    };
    let target_pk = match v8_to_idb_key(scope, args.get(1)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, ctx);
            return;
        }
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, this.into(), InterfaceId::IdbCursor)
    else {
        return;
    };
    {
        let mut st = rc.borrow_mut();
        if st.index_name.is_none() || st.direction.is_unique() {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor's source is not an index or direction is unique."),
                "InvalidAccessError",
            );
            return;
        }
        if !st.got_value {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor is currently iterating or has iterated past its end."),
                "InvalidStateError",
            );
            return;
        }
        if let (Some(ref cur_k), Some(ref cur_pk)) = (&st.position_key, &st.position_primary) {
            let k_ord = target_key.cmp(cur_k);
            let bad = if st.direction.is_reverse() {
                k_ord == Ordering::Greater
                    || (k_ord == Ordering::Equal && target_pk.cmp(cur_pk) != Ordering::Less)
            } else {
                k_ord == Ordering::Less
                    || (k_ord == Ordering::Equal && target_pk.cmp(cur_pk) != Ordering::Greater)
            };
            if bad {
                drop(st);
                throw_dom_exception(
                    scope,
                    &format!(
                        "{ctx}: Target key/primaryKey is not past the cursor's current position."
                    ),
                    "DataError",
                );
                return;
            }
        }
        st.got_value = false;
    }
    reset_request_pending(scope, req_obj, tx_obj);
    step_cursor_and_schedule(scope, this, req_obj, 1, Some(target_key), Some(target_pk));
}

fn cur_update<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'update' on 'IDBCursor'";
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("{ctx}: 1 argument required, but only 0 present."),
        );
        return;
    }
    let this = args.this();
    let Some(tx_obj) = get_private(scope, this, PRIV_CUR_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(db_name) = ensure_tx_writable(scope, tx_obj, ctx) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, this.into(), InterfaceId::IdbCursor)
    else {
        return;
    };
    let (store_name, pk) = {
        let st = rc.borrow();
        if st.key_only {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor is a key cursor."),
                "InvalidStateError",
            );
            return;
        }
        if !st.got_value {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor has no current value."),
                "InvalidStateError",
            );
            return;
        }
        let Some(ref pk) = st.position_primary else {
            return;
        };
        (st.store_name.clone(), pk.clone())
    };
    if let Some(req) = write_record_into_store(
        scope,
        this,
        tx_obj,
        &db_name,
        &store_name,
        args.get(0),
        None,
        false,
        Some(pk),
        ctx,
    ) {
        rv.set(req.into());
    }
}

fn cur_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'delete' on 'IDBCursor'";
    let this = args.this();
    let Some(tx_obj) = get_private(scope, this, PRIV_CUR_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(db_name) = ensure_tx_writable(scope, tx_obj, ctx) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, this.into(), InterfaceId::IdbCursor)
    else {
        return;
    };
    let (store_name, pk) = {
        let st = rc.borrow();
        if st.key_only {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor is a key cursor."),
                "InvalidStateError",
            );
            return;
        }
        if !st.got_value {
            drop(st);
            throw_dom_exception(
                scope,
                &format!("{ctx}: The cursor has no current value."),
                "InvalidStateError",
            );
            return;
        }
        let Some(ref pk) = st.position_primary else {
            return;
        };
        (st.store_name.clone(), pk.clone())
    };
    ensure_store_hydrated(scope, &db_name, &store_name);
    with_idb_mut(scope, |idb| {
        if let Some(st) = idb
            .databases
            .get_mut(&db_name)
            .and_then(|db| db.stores.get_mut(&store_name))
        {
            st.records.remove(&pk);
            for idx in st.indexes.values_mut() {
                idx.remove_primary(&pk);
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

/// Register native `IDBCursor` and `IDBCursorWithValue` interfaces.
pub(super) fn install_cursors(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbCursor)
        .getter("source", cur_get_source)
        .getter("direction", cur_get_direction)
        .getter("key", cur_get_key)
        .getter("primaryKey", cur_get_primary_key)
        .getter("request", cur_get_request)
        .method("advance", cur_advance, 1)
        .method("continue", cur_continue, 0)
        .method("continuePrimaryKey", cur_continue_primary_key, 2)
        .method("delete", cur_delete, 0)
        .method("update", cur_update, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbCursorWithValue)
        .inherit(InterfaceId::IdbCursor)
        .getter("value", cur_get_value)
        .finish();
}
