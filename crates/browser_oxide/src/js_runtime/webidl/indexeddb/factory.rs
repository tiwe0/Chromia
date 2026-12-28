//! Native V8 `IDBFactory` (`InterfaceId::IdbFactory`), `globalThis.indexedDB`
//! accessor, and non-enumerable `__exportIndexedDB` / `__importIndexedDB` hooks.

use deno_core::{v8, JsRuntime};

use super::database::{clear_versionchange_link, new_database};
use super::key::v8_to_idb_key;
use super::request::{
    deliver_error_now, new_request, new_version_change_event, IdbRequestState, PendingOp,
    ReadyState, PRIV_REQ_RESULT, PRIV_REQ_TX,
};
use super::state::{
    export_state, import_state, with_idb, with_idb_mut, DatabaseData, MAX_DATABASES,
};
use super::transaction::{
    complete_transaction_now, is_tx_aborted, new_versionchange_tx, tx_has_pending,
};
use super::value_codec::{dispatch_trusted_event, schedule_microtask};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, make_resolved_promise, set_private, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::dispatch_event_on;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_WIN_INDEXEDDB: &str = "__bo_win_indexeddb__";

struct IdbFactoryState;

// ============================================================================
// IDBFactory (InterfaceId::IdbFactory) + open/deleteDatabase microtasks
// ============================================================================

fn factory_open_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(req) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let op = WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
        .map(|rc| std::mem::replace(&mut rc.borrow_mut().pending_op, PendingOp::None));
    let Some(PendingOp::Open { name, version }) = op else {
        return;
    };

    enum OpenOutcome {
        VersionError(u64, u64),
        QuotaExceeded,
        Upgrade {
            old_ver: u64,
            new_ver: u64,
            prev_db: Option<DatabaseData>,
        },
        Existing {
            cur_ver: u64,
        },
    }

    let outcome = with_idb_mut(scope, |idb| {
        if let Some(existing) = idb.databases.get(&name) {
            let old_ver = existing.version;
            match version {
                Some(req_v) if req_v < old_ver => OpenOutcome::VersionError(req_v, old_ver),
                Some(req_v) if req_v > old_ver => {
                    let prev_db = Some(existing.clone());
                    if let Some(db_mut) = idb.databases.get_mut(&name) {
                        db_mut.version = req_v;
                    }
                    OpenOutcome::Upgrade {
                        old_ver,
                        new_ver: req_v,
                        prev_db,
                    }
                }
                _ => OpenOutcome::Existing { cur_ver: old_ver },
            }
        } else {
            if idb.databases.len() >= MAX_DATABASES {
                return OpenOutcome::QuotaExceeded;
            }
            let new_ver = version.unwrap_or(1);
            idb.databases
                .insert(name.clone(), DatabaseData::new(name.clone(), new_ver));
            OpenOutcome::Upgrade {
                old_ver: 0,
                new_ver,
                prev_db: None,
            }
        }
    });

    match outcome {
        OpenOutcome::VersionError(req_v, cur_v) => {
            deliver_error_now(
                scope,
                req,
                "VersionError",
                &format!(
                    "The requested version ({req_v}) is less than the existing version ({cur_v})."
                ),
            );
        }
        OpenOutcome::QuotaExceeded => {
            deliver_error_now(
                scope,
                req,
                "QuotaExceededError",
                "Maximum number of IndexedDB databases exceeded.",
            );
        }
        OpenOutcome::Existing { cur_ver } => {
            let Some(db_obj) = new_database(scope, name, cur_ver) else {
                return;
            };
            set_private(scope, req, PRIV_REQ_RESULT, db_obj.into());
            if let Some(rc) =
                WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
            {
                rc.borrow_mut().ready_state = ReadyState::Done;
            }
            let _ = dispatch_trusted_event(scope, req, "success", false, false);
        }
        OpenOutcome::Upgrade {
            old_ver,
            new_ver,
            prev_db,
        } => {
            let Some(db_obj) = new_database(scope, name.clone(), new_ver) else {
                return;
            };
            let Some(vc_tx) = new_versionchange_tx(scope, db_obj, name, prev_db) else {
                return;
            };
            set_private(scope, req, PRIV_REQ_RESULT, db_obj.into());
            set_private(scope, req, PRIV_REQ_TX, vc_tx.into());
            if let Some(rc) =
                WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
            {
                let mut st = rc.borrow_mut();
                st.ready_state = ReadyState::Done;
                st.pending_op = PendingOp::UpgradeFinish;
            }
            if let Some(ev) =
                new_version_change_event(scope, "upgradeneeded", old_ver, Some(new_ver))
            {
                let _ = dispatch_event_on(scope, req, ev);
            }
            schedule_microtask(scope, upgrade_finish_microtask_cb, req.into());
        }
    }
}

fn upgrade_finish_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(req) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let tx_opt = get_private(scope, req, PRIV_REQ_TX)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    if let Some(tx_obj) = tx_opt {
        if !is_tx_aborted(scope, tx_obj) && tx_has_pending(scope, tx_obj) {
            schedule_microtask(scope, upgrade_finish_microtask_cb, req.into());
            return;
        }
        let aborted = is_tx_aborted(scope, tx_obj);
        if let Some(db_val) = get_private(scope, req, PRIV_REQ_RESULT) {
            if let Ok(db_obj) = v8::Local::<v8::Object>::try_from(db_val) {
                clear_versionchange_link(scope, db_obj);
            }
        }
        delete_private(scope, req, PRIV_REQ_TX);
        if aborted {
            deliver_error_now(
                scope,
                req,
                "AbortError",
                "The versionchange transaction was aborted.",
            );
            return;
        }
        complete_transaction_now(scope, tx_obj);
    }
    let _ = dispatch_trusted_event(scope, req, "success", false, false);
}

fn factory_delete_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(req) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let op = WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
        .map(|rc| std::mem::replace(&mut rc.borrow_mut().pending_op, PendingOp::None));
    let Some(PendingOp::Delete { name }) = op else {
        return;
    };
    let old_ver = with_idb_mut(scope, |idb| {
        idb.databases.remove(&name).map_or(0, |db| db.version)
    });
    let undef = v8::undefined(scope);
    set_private(scope, req, PRIV_REQ_RESULT, undef.into());
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        rc.borrow_mut().ready_state = ReadyState::Done;
    }
    if let Some(ev) = new_version_change_event(scope, "success", old_ver, None) {
        let _ = dispatch_event_on(scope, req, ev);
    }
}

fn factory_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'open' on 'IDBFactory': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let version = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(n) = args.get(1).number_value(scope) else {
            return;
        };
        if !n.is_finite() || n.trunc() < 1.0 || n.trunc() > 9_007_199_254_740_991.0 {
            throw_type_error(
                scope,
                "Failed to execute 'open' on 'IDBFactory': Value is outside the 'unsigned long long' value range or is 0.",
            );
            return;
        }
        Some(n.trunc() as u64)
    } else {
        None
    };

    let Some(req) = new_request(scope, InterfaceId::IdbOpenDbRequest, None, None) else {
        return;
    };
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        rc.borrow_mut().pending_op = PendingOp::Open { name, version };
    }
    schedule_microtask(scope, factory_open_microtask_cb, req.into());
    rv.set(req.into());
}

fn factory_delete_database<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteDatabase' on 'IDBFactory': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(req) = new_request(scope, InterfaceId::IdbOpenDbRequest, None, None) else {
        return;
    };
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        rc.borrow_mut().pending_op = PendingOp::Delete { name };
    }
    schedule_microtask(scope, factory_delete_microtask_cb, req.into());
    rv.set(req.into());
}

fn factory_cmp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'cmp' on 'IDBFactory': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let k1 = match v8_to_idb_key(scope, args.get(0)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, "Failed to execute 'cmp' on 'IDBFactory'");
            return;
        }
    };
    let k2 = match v8_to_idb_key(scope, args.get(1)) {
        Ok(k) => k,
        Err(e) => {
            e.throw_on(scope, "Failed to execute 'cmp' on 'IDBFactory'");
            return;
        }
    };
    let ord = match k1.cmp(&k2) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    rv.set_int32(ord);
}

fn factory_databases<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let entries: Vec<(String, u64)> = with_idb(scope, |idb| {
        idb.databases
            .values()
            .map(|db| (db.name.clone(), db.version))
            .collect()
    })
    .unwrap_or_default();
    let arr = v8::Array::new(scope, entries.len() as i32);
    for (i, (name, ver)) in entries.into_iter().enumerate() {
        let info = v8::Object::new(scope);
        if let (Some(nk), Some(nv)) = (v8_str(scope, "name"), v8_str(scope, &name)) {
            let _ = info.create_data_property(scope, nk.into(), nv.into());
        }
        if let Some(vk) = v8_str(scope, "version") {
            let vv = v8::Number::new(scope, ver as f64);
            let _ = info.create_data_property(scope, vk.into(), vv.into());
        }
        arr.set_index(scope, i as u32, info.into());
    }
    if let Some(p) = make_resolved_promise(scope, arr.into()) {
        rv.set(p.into());
    }
}

// ============================================================================
// Global `indexedDB` accessor & non-enumerable persistence hooks
// ============================================================================

fn global_get_indexeddb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_INDEXEDDB) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::IdbFactory) {
            rv.set(existing);
            return;
        }
    }
    if let Some(factory) =
        WebIdlStore::new_instance(scope, InterfaceId::IdbFactory, IdbFactoryState)
    {
        set_private(scope, global, PRIV_WIN_INDEXEDDB, factory.into());
        rv.set(factory.into());
    }
}

fn export_idb_hook_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let snap = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let op_state = op_state_rc.borrow();
        export_state(&op_state)
    };
    let json = serde_json::to_string(&snap)
        .unwrap_or_else(|_| "{\"version\":1,\"databases\":[]}".to_string());
    if let Some(s) = v8_str(scope, &json) {
        rv.set(s.into());
    }
}

fn import_idb_hook_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arg = args.get(0);
    let parsed: Option<serde_json::Value> = if arg.is_string() {
        let raw = arg.to_rust_string_lossy(scope);
        if raw.trim().is_empty() {
            Some(serde_json::json!({ "version": 1, "databases": [] }))
        } else {
            serde_json::from_str(&raw).ok()
        }
    } else if arg.is_object() {
        v8::tc_scope!(let tc, scope);
        v8::json::stringify(tc, arg)
            .filter(|_| !tc.has_caught())
            .and_then(|s| serde_json::from_str(&s.to_rust_string_lossy(tc)).ok())
    } else {
        None
    };

    let Some(val) = parsed else {
        rv.set_bool(false);
        return;
    };
    let ok = {
        let op_state_rc = JsRuntime::op_state_from(scope);
        let mut op_state = op_state_rc.borrow_mut();
        import_state(&mut op_state, &val).is_ok()
    };
    rv.set_bool(ok);
}

/// Install `globalThis.indexedDB` accessor and non-enumerable
/// `__exportIndexedDB` / `__importIndexedDB` hooks into the current realm.
pub(super) fn install_realm_globals(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let (Some(key), Some(getter)) = (
        v8_str(scope, "indexedDB"),
        v8::Function::builder(global_get_indexeddb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        if let Some(gname) = v8_str(scope, "get indexedDB") {
            getter.set_name(gname);
        }
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = global.define_property(scope, key.into(), &desc);
    }

    let bo_obj = get_prop(scope, global, "_browser_oxide")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());

    if let (Some(ek), Some(efn)) = (
        v8_str(scope, "__exportIndexedDB"),
        v8::Function::builder(export_idb_hook_cb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        efn.set_name(ek);
        let _ = global.define_own_property(
            scope,
            ek.into(),
            efn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        if let Some(bo) = bo_obj {
            let _ = bo.set(scope, ek.into(), efn.into());
        }
    }
    if let (Some(ik), Some(ifn)) = (
        v8_str(scope, "__importIndexedDB"),
        v8::Function::builder(import_idb_hook_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        ifn.set_name(ik);
        let _ = global.define_own_property(
            scope,
            ik.into(),
            ifn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
        if let Some(bo) = bo_obj {
            let _ = bo.set(scope, ik.into(), ifn.into());
        }
    }
}

/// Register native `IDBFactory` interface.
pub(super) fn install_factory(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbFactory)
        .method("open", factory_open, 1)
        .method("deleteDatabase", factory_delete_database, 1)
        .method("cmp", factory_cmp, 2)
        .method("databases", factory_databases, 0)
        .finish();
}
