//! Read and query methods for native `IDBObjectStore` (`get`, `getKey`,
//! `getAll`, `getAllKeys`, `getAllRecords`, `count`).

use deno_core::v8;

use super::cursor::{parse_cursor_direction, CursorDirection};
use super::key::{idb_key_to_v8, IdbKey};
use super::key_range::{resolve_query_to_range, KeyRangeSpec};
use super::object_store::{store_tx, IdbObjectStoreState};
use super::request::{new_request, schedule_request_success};
use super::state::{with_idb, StoredValue};
use super::transaction::ensure_tx_active;
use super::value_codec::{decode_stored_value, ensure_store_hydrated};
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, throw_type_error, try_get_opt_string, try_get_opt_u32, try_get_prop,
    v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(crate) fn parse_get_all_records_opts(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    ctx: &str,
) -> Result<(Option<KeyRangeSpec>, Option<u32>, CursorDirection), ()> {
    if val.is_undefined() || val.is_null() {
        return Ok((None, None, CursorDirection::Next));
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{ctx}: The provided value is not of type 'IDBGetAllOptions'."),
        );
        return Err(());
    };
    let q_val = try_get_prop(scope, obj, "query")?;
    let range = match resolve_query_to_range(scope, q_val) {
        Ok(r) => r,
        Err(e) => {
            e.throw_on(scope, ctx);
            return Err(());
        }
    };
    let count = try_get_opt_u32(scope, obj, "count")?.filter(|&c| c > 0);
    let dir_str = try_get_opt_string(scope, obj, "direction")?;
    let dir = match dir_str.as_deref() {
        None => CursorDirection::Next,
        Some(s) => match parse_cursor_direction(s) {
            Some(d) => d,
            None => {
                throw_type_error(scope, &format!("{ctx}: Invalid cursor direction '{s}'."));
                return Err(());
            }
        },
    };
    Ok((range, count, dir))
}

fn store_get_or_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    key_only: bool,
) {
    let fn_name = if key_only { "getKey" } else { "get" };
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
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let store_name = rc.borrow().store_name.clone();
    ensure_store_hydrated(scope, &db_name, &store_name);

    let found = with_idb(scope, |idb| {
        let st = idb.databases.get(&db_name)?.stores.get(&store_name)?;
        st.records
            .iter()
            .find(|(k, _)| range.includes(k))
            .map(|(k, v)| (k.clone(), v.clone()))
    })
    .flatten();

    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let res_val = match found {
        Some((k, v)) => if key_only {
            idb_key_to_v8(scope, &k)
        } else {
            decode_stored_value(scope, &v)
        }
        .unwrap_or_else(|| v8::undefined(scope).into()),
        None => v8::undefined(scope).into(),
    };
    schedule_request_success(scope, req, res_val);
    rv.set(req.into());
}

pub(super) fn store_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    store_get_or_key(scope, args, rv, false);
}

pub(super) fn store_get_key<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    store_get_or_key(scope, args, rv, true);
}

fn store_get_all_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    keys_only: bool,
) {
    let fn_name = if keys_only { "getAllKeys" } else { "getAll" };
    let ctx = format!("Failed to execute '{fn_name}' on 'IDBObjectStore'");
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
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
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let store_name = rc.borrow().store_name.clone();
    ensure_store_hydrated(scope, &db_name, &store_name);

    let items: Vec<(IdbKey, StoredValue)> = with_idb(scope, |idb| {
        let Some(st) = idb
            .databases
            .get(&db_name)
            .and_then(|db| db.stores.get(&store_name))
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (k, v) in &st.records {
            if limit.is_some_and(|l| out.len() >= l) {
                break;
            }
            if range.as_ref().is_none_or(|r| r.includes(k)) {
                out.push((k.clone(), v.clone()));
            }
        }
        out
    })
    .unwrap_or_default();

    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let arr = v8::Array::new(scope, items.len() as i32);
    for (i, (k, v)) in items.iter().enumerate() {
        let val = if keys_only {
            idb_key_to_v8(scope, k)
        } else {
            decode_stored_value(scope, v)
        }
        .unwrap_or_else(|| v8::undefined(scope).into());
        arr.set_index(scope, i as u32, val);
    }
    schedule_request_success(scope, req, arr.into());
    rv.set(req.into());
}

pub(super) fn store_get_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    store_get_all_impl(scope, args, rv, false);
}

pub(super) fn store_get_all_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    store_get_all_impl(scope, args, rv, true);
}

pub(super) fn store_get_all_records<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'getAllRecords' on 'IDBObjectStore'";
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
        return;
    };
    let Some((db_name, _)) = ensure_tx_active(scope, tx_obj, ctx) else {
        return;
    };
    let Ok((range, limit, dir)) = parse_get_all_records_opts(scope, args.get(0), ctx) else {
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
    ensure_store_hydrated(scope, &db_name, &store_name);

    let mut items: Vec<(IdbKey, StoredValue)> = with_idb(scope, |idb| {
        let Some(st) = idb
            .databases
            .get(&db_name)
            .and_then(|db| db.stores.get(&store_name))
        else {
            return Vec::new();
        };
        st.records
            .iter()
            .filter(|(k, _)| range.as_ref().is_none_or(|r| r.includes(k)))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    })
    .unwrap_or_default();
    if dir.is_reverse() {
        items.reverse();
    }
    if let Some(l) = limit {
        items.truncate(l as usize);
    }

    let Some(req) = new_request(
        scope,
        InterfaceId::IdbRequest,
        Some(this.into()),
        Some(tx_obj),
    ) else {
        return;
    };
    let arr = v8::Array::new(scope, items.len() as i32);
    for (i, (k, v)) in items.iter().enumerate() {
        let rec = v8::Object::new(scope);
        let kv = idb_key_to_v8(scope, k).unwrap_or_else(|| v8::undefined(scope).into());
        let vv = decode_stored_value(scope, v).unwrap_or_else(|| v8::undefined(scope).into());
        if let Some(kk) = v8_str(scope, "key") {
            let _ = rec.create_data_property(scope, kk.into(), kv);
        }
        if let Some(pk) = v8_str(scope, "primaryKey") {
            let _ = rec.create_data_property(scope, pk.into(), kv);
        }
        if let Some(vk) = v8_str(scope, "value") {
            let _ = rec.create_data_property(scope, vk.into(), vv);
        }
        arr.set_index(scope, i as u32, rec.into());
    }
    schedule_request_success(scope, req, arr.into());
    rv.set(req.into());
}

pub(super) fn store_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctx = "Failed to execute 'count' on 'IDBObjectStore'";
    let this = args.this();
    let Some(tx_obj) = store_tx(scope, this) else {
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
    let Some(rc) = WebIdlStore::clone_rc::<IdbObjectStoreState>(
        scope,
        this.into(),
        InterfaceId::IdbObjectStore,
    ) else {
        return;
    };
    let store_name = rc.borrow().store_name.clone();
    ensure_store_hydrated(scope, &db_name, &store_name);
    let count = with_idb(scope, |idb| {
        let Some(st) = idb
            .databases
            .get(&db_name)
            .and_then(|db| db.stores.get(&store_name))
        else {
            return 0u32;
        };
        match &range {
            None => st.records.len() as u32,
            Some(r) => st.records.keys().filter(|k| r.includes(k)).count() as u32,
        }
    })
    .unwrap_or(0);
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
