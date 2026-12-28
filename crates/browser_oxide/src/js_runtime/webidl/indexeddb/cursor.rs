//! Native V8 `IDBCursor` (`InterfaceId::IdbCursor`) and `IDBCursorWithValue`
//! (`InterfaceId::IdbCursorWithValue`) supporting `next`, `nextunique`, `prev`,
//! `prevunique`, `advance`, `continue`, `continuePrimaryKey`, `update`, and
//! `delete` over both object stores and indexes.
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Source, request, transaction, key, primaryKey, and value live in
//!   `v8::Private` slots on the cursor wrapper.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;

use deno_core::v8;

use super::index::IdbIndexState;
use super::key::{idb_key_to_v8, IdbKey};
use super::key_range::{resolve_query_to_range, KeyRangeSpec};
use super::object_store::{store_tx, IdbObjectStoreState};
use super::request::{new_request, schedule_request_success};
use super::state::{with_idb, StoredValue};
use super::transaction::ensure_tx_active;
use super::value_codec::{decode_stored_value, ensure_store_hydrated};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, throw_type_error, to_rust_string,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const PRIV_CUR_SOURCE: &str = "__bo_idb_cur_source__";
pub(super) const PRIV_CUR_REQ: &str = "__bo_idb_cur_req__";
pub(super) const PRIV_CUR_TX: &str = "__bo_idb_cur_tx__";
pub(super) const PRIV_CUR_KEY: &str = "__bo_idb_cur_key__";
pub(super) const PRIV_CUR_PRIMARY: &str = "__bo_idb_cur_pk__";
pub(super) const PRIV_CUR_VALUE: &str = "__bo_idb_cur_val__";
const PRIV_INDEX_STORE_REF: &str = "__bo_idb_index_store__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorDirection {
    Next,
    NextUnique,
    Prev,
    PrevUnique,
}

impl CursorDirection {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::NextUnique => "nextunique",
            Self::Prev => "prev",
            Self::PrevUnique => "prevunique",
        }
    }

    pub(crate) const fn is_reverse(self) -> bool {
        matches!(self, Self::Prev | Self::PrevUnique)
    }

    pub(crate) const fn is_unique(self) -> bool {
        matches!(self, Self::NextUnique | Self::PrevUnique)
    }
}

pub(crate) fn parse_cursor_direction(s: &str) -> Option<CursorDirection> {
    match s {
        "next" => Some(CursorDirection::Next),
        "nextunique" => Some(CursorDirection::NextUnique),
        "prev" => Some(CursorDirection::Prev),
        "prevunique" => Some(CursorDirection::PrevUnique),
        _ => None,
    }
}

pub(super) struct IdbCursorState {
    pub(super) db_name: String,
    pub(super) store_name: String,
    pub(super) index_name: Option<String>,
    pub(super) range: Option<KeyRangeSpec>,
    pub(super) direction: CursorDirection,
    pub(super) key_only: bool,
    pub(super) got_value: bool,
    pub(super) position_key: Option<IdbKey>,
    pub(super) position_primary: Option<IdbKey>,
}

/// Snapshot ordered `(key, primary_key, value)` entries for a store or index
/// respecting range & direction (`next`, `nextunique`, `prev`, `prevunique`).
fn collect_cursor_entries(
    scope: &mut v8::PinScope,
    db_name: &str,
    store_name: &str,
    index_name: Option<&str>,
    range: Option<&KeyRangeSpec>,
    dir: CursorDirection,
) -> Vec<(IdbKey, IdbKey, StoredValue)> {
    ensure_store_hydrated(scope, db_name, store_name);
    with_idb(scope, |idb| {
        let Some(st) = idb
            .databases
            .get(db_name)
            .and_then(|db| db.stores.get(store_name))
        else {
            return Vec::new();
        };
        let mut out: Vec<(IdbKey, IdbKey, StoredValue)> = Vec::new();
        if let Some(iname) = index_name {
            let Some(idx) = st.indexes.get(iname) else {
                return Vec::new();
            };
            if dir.is_reverse() {
                for (ik, pks) in idx.entries.iter().rev() {
                    if range.is_some_and(|r| !r.includes(ik)) {
                        continue;
                    }
                    if dir.is_unique() {
                        // W3C IDB: prevunique picks the smallest primaryKey for each index key.
                        if let Some(pk) = pks.iter().next() {
                            if let Some(v) = st.records.get(pk) {
                                out.push((ik.clone(), pk.clone(), v.clone()));
                            }
                        }
                    } else {
                        for pk in pks.iter().rev() {
                            if let Some(v) = st.records.get(pk) {
                                out.push((ik.clone(), pk.clone(), v.clone()));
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
                            if let Some(v) = st.records.get(pk) {
                                out.push((ik.clone(), pk.clone(), v.clone()));
                            }
                        }
                    } else {
                        for pk in pks {
                            if let Some(v) = st.records.get(pk) {
                                out.push((ik.clone(), pk.clone(), v.clone()));
                            }
                        }
                    }
                }
            }
        } else if dir.is_reverse() {
            for (k, v) in st.records.iter().rev() {
                if range.is_none_or(|r| r.includes(k)) {
                    out.push((k.clone(), k.clone(), v.clone()));
                }
            }
        } else {
            for (k, v) in &st.records {
                if range.is_none_or(|r| r.includes(k)) {
                    out.push((k.clone(), k.clone(), v.clone()));
                }
            }
        }
        out
    })
    .unwrap_or_default()
}

/// Advance cursor to the next matching record and queue its request `"success"`.
pub(super) fn step_cursor_and_schedule(
    scope: &mut v8::PinScope,
    cursor_obj: v8::Local<v8::Object>,
    req_obj: v8::Local<v8::Object>,
    skip_count: u32,
    target_key: Option<IdbKey>,
    target_primary: Option<IdbKey>,
) {
    let Some(rc) =
        WebIdlStore::clone_rc::<IdbCursorState>(scope, cursor_obj.into(), InterfaceId::IdbCursor)
    else {
        return;
    };
    let (db_name, store_name, index_name, range, dir, key_only, pos_key, pos_pk) = {
        let st = rc.borrow();
        (
            st.db_name.clone(),
            st.store_name.clone(),
            st.index_name.clone(),
            st.range.clone(),
            st.direction,
            st.key_only,
            st.position_key.clone(),
            st.position_primary.clone(),
        )
    };

    let entries = collect_cursor_entries(
        scope,
        &db_name,
        &store_name,
        index_name.as_deref(),
        range.as_ref(),
        dir,
    );

    let mut matched: Option<(IdbKey, IdbKey, StoredValue)> = None;
    let mut remaining = skip_count.max(1);

    for (k, pk, val) in entries {
        // Check strictly past current position (if already positioned).
        if let (Some(ref cur_k), Some(ref cur_pk)) = (&pos_key, &pos_pk) {
            let k_ord = k.cmp(cur_k);
            let past = if dir.is_reverse() {
                if dir.is_unique() {
                    k_ord == Ordering::Less
                } else {
                    k_ord == Ordering::Less
                        || (k_ord == Ordering::Equal && pk.cmp(cur_pk) == Ordering::Less)
                }
            } else if dir.is_unique() {
                k_ord == Ordering::Greater
            } else {
                k_ord == Ordering::Greater
                    || (k_ord == Ordering::Equal && pk.cmp(cur_pk) == Ordering::Greater)
            };
            if !past {
                continue;
            }
        }
        // Check explicit target key / primaryKey bounds.
        if let Some(ref tk) = target_key {
            let k_ord = k.cmp(tk);
            if dir.is_reverse() {
                if k_ord == Ordering::Greater {
                    continue;
                }
                if k_ord == Ordering::Equal {
                    if let Some(ref tpk) = target_primary {
                        if pk.cmp(tpk) == Ordering::Greater {
                            continue;
                        }
                    }
                }
            } else {
                if k_ord == Ordering::Less {
                    continue;
                }
                if k_ord == Ordering::Equal {
                    if let Some(ref tpk) = target_primary {
                        if pk.cmp(tpk) == Ordering::Less {
                            continue;
                        }
                    }
                }
            }
        }
        remaining -= 1;
        if remaining == 0 {
            matched = Some((k, pk, val));
            break;
        }
    }

    match matched {
        Some((k, pk, val)) => {
            if let Some(kv) = idb_key_to_v8(scope, &k) {
                set_private(scope, cursor_obj, PRIV_CUR_KEY, kv);
            }
            if let Some(pkv) = idb_key_to_v8(scope, &pk) {
                set_private(scope, cursor_obj, PRIV_CUR_PRIMARY, pkv);
            }
            if !key_only {
                let vv =
                    decode_stored_value(scope, &val).unwrap_or_else(|| v8::undefined(scope).into());
                set_private(scope, cursor_obj, PRIV_CUR_VALUE, vv);
            }
            {
                let mut st = rc.borrow_mut();
                st.position_key = Some(k);
                st.position_primary = Some(pk);
                st.got_value = true;
            }
            schedule_request_success(scope, req_obj, cursor_obj.into());
        }
        None => {
            delete_private(scope, cursor_obj, PRIV_CUR_KEY);
            delete_private(scope, cursor_obj, PRIV_CUR_PRIMARY);
            delete_private(scope, cursor_obj, PRIV_CUR_VALUE);
            {
                let mut st = rc.borrow_mut();
                st.got_value = false;
            }
            let null_val = v8::null(scope);
            schedule_request_success(scope, req_obj, null_val.into());
        }
    }
}

fn open_cursor_common<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source_obj: v8::Local<'s, v8::Object>,
    tx_obj: v8::Local<'s, v8::Object>,
    db_name: String,
    store_name: String,
    index_name: Option<String>,
    args: &v8::FunctionCallbackArguments<'s>,
    key_only: bool,
    ctx: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let range = if args.length() >= 1 {
        match resolve_query_to_range(scope, args.get(0)) {
            Ok(r) => r,
            Err(e) => {
                e.throw_on(scope, ctx);
                return None;
            }
        }
    } else {
        None
    };
    let dir = if args.length() >= 2 && !args.get(1).is_undefined() {
        let s = to_rust_string(scope, args.get(1))?;
        let Some(d) = parse_cursor_direction(&s) else {
            throw_type_error(
                scope,
                &format!(
                    "{ctx}: The provided value '{s}' is not a valid enum value of type IDBCursorDirection."
                ),
            );
            return None;
        };
        d
    } else {
        CursorDirection::Next
    };

    let req_obj = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(source_obj.into()),
        Some(tx_obj),
    )?;
    let cur_iface = if key_only {
        InterfaceId::IdbCursor
    } else {
        InterfaceId::IdbCursorWithValue
    };
    let cur_state = Rc::new(RefCell::new(IdbCursorState {
        db_name,
        store_name,
        index_name,
        range,
        direction: dir,
        key_only,
        got_value: false,
        position_key: None,
        position_primary: None,
    }));
    let cursor_obj = WebIdlStore::new_instance(scope, cur_iface, cur_state)?;
    set_private(scope, cursor_obj, PRIV_CUR_SOURCE, source_obj.into());
    set_private(scope, cursor_obj, PRIV_CUR_REQ, req_obj.into());
    set_private(scope, cursor_obj, PRIV_CUR_TX, tx_obj.into());

    step_cursor_and_schedule(scope, cursor_obj, req_obj, 1, None, None);
    Some(req_obj)
}

/// Entry point called by `IDBObjectStore.openCursor` / `openKeyCursor`.
pub(crate) fn open_store_cursor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    store_obj: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    key_only: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctx = if key_only {
        "Failed to execute 'openKeyCursor' on 'IDBObjectStore'"
    } else {
        "Failed to execute 'openCursor' on 'IDBObjectStore'"
    };
    let tx_obj = store_tx(scope, store_obj)?;
    let (db_name, _) = ensure_tx_active(scope, tx_obj, ctx)?;
    let rc = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        store_obj.into(),
        InterfaceId::IdbObjectStore,
    )?;
    let store_name = rc.borrow().store_name.clone();
    open_cursor_common(
        scope, store_obj, tx_obj, db_name, store_name, None, args, key_only, ctx,
    )
}

/// Entry point called by `IDBIndex.openCursor` / `openKeyCursor`.
pub(crate) fn open_index_cursor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    idx_obj: v8::Local<'s, v8::Object>,
    args: &v8::FunctionCallbackArguments<'s>,
    key_only: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctx = if key_only {
        "Failed to execute 'openKeyCursor' on 'IDBIndex'"
    } else {
        "Failed to execute 'openCursor' on 'IDBIndex'"
    };
    let store_obj = get_private(scope, idx_obj, PRIV_INDEX_STORE_REF)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let tx_obj = store_tx(scope, store_obj)?;
    let (db_name, _) = ensure_tx_active(scope, tx_obj, ctx)?;
    let st_rc = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        store_obj.into(),
        InterfaceId::IdbObjectStore,
    )?;
    let store_name = st_rc.borrow().store_name.clone();
    let rc = WebIdlStore::clone_rc::<IdbIndexState>(scope, idx_obj.into(), InterfaceId::IdbIndex)?;
    let idx_name = rc.borrow().index_name.clone();
    open_cursor_common(
        scope,
        idx_obj,
        tx_obj,
        db_name,
        store_name,
        Some(idx_name),
        args,
        key_only,
        ctx,
    )
}
