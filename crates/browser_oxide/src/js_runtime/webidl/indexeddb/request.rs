//! Native V8 `IDBVersionChangeEvent`, `IDBRequest`, `IDBOpenDBRequest`,
//! `IDBFactory`, `globalThis.indexedDB`, and non-enumerable
//! `__exportIndexedDB` / `__importIndexedDB` snapshot hooks.
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Request result/error/source/transaction/handlers live in `v8::Private` slots.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::transaction::{
    abort_transaction, bubble_error_to_tx_and_db, is_tx_aborted, tx_finish_pending,
    tx_register_pending,
};
use super::value_codec::{
    dispatch_trusted_event, get_event_handler, schedule_microtask, set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::events::{
    current_timestamp, dispatch_event_on, EventExtra, EventState,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_VCE_OLD_VER: &str = "__bo_idb_vce_old__";
const PRIV_VCE_NEW_VER: &str = "__bo_idb_vce_new__";
const PRIV_VCE_DATA_LOSS: &str = "__bo_idb_vce_dl__";
const PRIV_VCE_DATA_LOSS_MSG: &str = "__bo_idb_vce_dlm__";

pub(super) const PRIV_REQ_RESULT: &str = "__bo_idb_req_result__";
const PRIV_REQ_PENDING_RESULT: &str = "__bo_idb_req_pending_res__";
const PRIV_REQ_ERROR: &str = "__bo_idb_req_error__";
const PRIV_REQ_SOURCE: &str = "__bo_idb_req_source__";
pub(super) const PRIV_REQ_TX: &str = "__bo_idb_req_tx__";
const PRIV_REQ_ONSUCCESS: &str = "__bo_idb_req_onsuccess__";
const PRIV_REQ_ONERROR: &str = "__bo_idb_req_onerror__";
const PRIV_REQ_ONBLOCKED: &str = "__bo_idb_req_onblocked__";
const PRIV_REQ_ONUPGRADENEEDED: &str = "__bo_idb_req_onupgradeneeded__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadyState {
    Pending,
    Done,
}

#[derive(Debug, Clone)]
pub(super) enum PendingOp {
    None,
    Error(&'static str, String),
    Open { name: String, version: Option<u64> },
    Delete { name: String },
    UpgradeFinish,
}

/// Pure-Rust backing state for an `IDBRequest` / `IDBOpenDBRequest`.
pub(crate) struct IdbRequestState {
    pub(crate) ready_state: ReadyState,
    pub(super) pending_op: PendingOp,
}

// ============================================================================
// IDBVersionChangeEvent (InterfaceId::IdbVersionChangeEvent)
// ============================================================================

fn parse_u64_opt(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
    allow_null: bool,
) -> Result<Option<u64>, ()> {
    let raw = try_get_prop(scope, obj, key)?;
    if raw.is_undefined() || (allow_null && raw.is_null()) {
        return Ok(None);
    }
    let Some(n) = raw.number_value(scope) else {
        return Err(());
    };
    if !n.is_finite() || n < 0.0 {
        return Ok(Some(0));
    }
    Ok(Some((n.trunc() as u64).min(9_007_199_254_740_991)))
}

fn vce_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "IDBVersionChangeEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'IDBVersionChangeEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut bubbles = false;
    let mut cancelable = false;
    let mut composed = false;
    let mut old_ver: u64 = 0;
    let mut new_ver: Option<u64> = None;
    let mut data_loss = "none".to_string();
    let mut data_loss_msg = String::new();

    let init_val = args.get(1);
    if !init_val.is_undefined() && !init_val.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
            throw_type_error(
                scope,
                "Failed to construct 'IDBVersionChangeEvent': The provided value is not of type 'IDBVersionChangeEventInit'.",
            );
            return;
        };
        let Ok(b) = try_get_opt_bool(scope, dict, "bubbles") else {
            return;
        };
        let Ok(c) = try_get_opt_bool(scope, dict, "cancelable") else {
            return;
        };
        let Ok(cm) = try_get_opt_bool(scope, dict, "composed") else {
            return;
        };
        bubbles = b.unwrap_or(false);
        cancelable = c.unwrap_or(false);
        composed = cm.unwrap_or(false);

        let Ok(ov) = parse_u64_opt(scope, dict, "oldVersion", false) else {
            return;
        };
        old_ver = ov.unwrap_or(0);
        let Ok(nv) = parse_u64_opt(scope, dict, "newVersion", true) else {
            return;
        };
        new_ver = nv;
        let Ok(dl) = try_get_opt_string(scope, dict, "dataLoss") else {
            return;
        };
        if let Some(s) = dl {
            if !matches!(s.as_str(), "none" | "total") {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to construct 'IDBVersionChangeEvent': The provided value '{s}' is not a valid enum value of type IDBDataLossAmount."
                    ),
                );
                return;
            }
            data_loss = s;
        }
        let Ok(dlm) = try_get_opt_string(scope, dict, "dataLossMessage") else {
            return;
        };
        if let Some(s) = dlm {
            data_loss_msg = s;
        }
    }

    let this = args.this();
    let ov_val = v8::Number::new(scope, old_ver as f64);
    set_private(scope, this, PRIV_VCE_OLD_VER, ov_val.into());
    match new_ver {
        Some(v) => {
            let nv_val = v8::Number::new(scope, v as f64);
            set_private(scope, this, PRIV_VCE_NEW_VER, nv_val.into());
        }
        None => {
            let null_v = v8::null(scope);
            set_private(scope, this, PRIV_VCE_NEW_VER, null_v.into());
        }
    }
    if let Some(s) = v8_str(scope, &data_loss) {
        set_private(scope, this, PRIV_VCE_DATA_LOSS, s.into());
    }
    if let Some(s) = v8_str(scope, &data_loss_msg) {
        set_private(scope, this, PRIV_VCE_DATA_LOSS_MSG, s.into());
    }

    let ts = current_timestamp(scope);
    let ev_state = Rc::new(RefCell::new(EventState::new(
        ev_type,
        bubbles,
        cancelable,
        composed,
        ts,
        EventExtra::Base,
    )));
    WebIdlStore::wrap(scope, this, InterfaceId::IdbVersionChangeEvent, ev_state);
}

pub(super) fn new_version_change_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ev_type: &str,
    old_ver: u64,
    new_ver: Option<u64>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ts = current_timestamp(scope);
    let mut ev_state = EventState::new(
        ev_type.to_string(),
        false,
        false,
        false,
        ts,
        EventExtra::Base,
    );
    ev_state.is_trusted = true;
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::IdbVersionChangeEvent,
        Rc::new(RefCell::new(ev_state)),
    )?;
    let ov_val = v8::Number::new(scope, old_ver as f64);
    set_private(scope, obj, PRIV_VCE_OLD_VER, ov_val.into());
    match new_ver {
        Some(v) => {
            let nv_val = v8::Number::new(scope, v as f64);
            set_private(scope, obj, PRIV_VCE_NEW_VER, nv_val.into());
        }
        None => {
            let null_v = v8::null(scope);
            set_private(scope, obj, PRIV_VCE_NEW_VER, null_v.into());
        }
    }
    if let Some(s) = v8_str(scope, "none") {
        set_private(scope, obj, PRIV_VCE_DATA_LOSS, s.into());
    }
    if let Some(s) = v8_str(scope, "") {
        set_private(scope, obj, PRIV_VCE_DATA_LOSS_MSG, s.into());
    }
    Some(obj)
}

fn vce_get_old_version<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = get_private(scope, args.this(), PRIV_VCE_OLD_VER)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    rv.set_double(v);
}

fn vce_get_new_version<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_VCE_NEW_VER) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

fn vce_get_data_loss<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_VCE_DATA_LOSS) {
        if v.is_string() {
            rv.set(v);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "none") {
        rv.set(s.into());
    }
}

fn vce_get_data_loss_msg<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_VCE_DATA_LOSS_MSG) {
        if v.is_string() {
            rv.set(v);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

// ============================================================================
// IDBRequest & IDBOpenDBRequest helpers
// ============================================================================

/// Construct a pending `IDBRequest` or `IDBOpenDBRequest` bound to optional
/// `source` and `transaction`.
pub(crate) fn new_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    iface: InterfaceId,
    source: Option<v8::Local<'s, v8::Value>>,
    tx_obj: Option<v8::Local<'s, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(IdbRequestState {
        ready_state: ReadyState::Pending,
        pending_op: PendingOp::None,
    }));
    let req = WebIdlStore::new_instance(scope, iface, state)?;
    if let Some(src) = source {
        set_private(scope, req, PRIV_REQ_SOURCE, src);
    }
    if let Some(tx) = tx_obj {
        set_private(scope, req, PRIV_REQ_TX, tx.into());
        tx_register_pending(scope, tx);
    }
    Some(req)
}

/// Reset a cursor request back to `pending` prior to advancing/continuing.
pub(crate) fn reset_request_pending(
    scope: &mut v8::PinScope,
    req: v8::Local<v8::Object>,
    tx_obj: v8::Local<v8::Object>,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        let mut st = rc.borrow_mut();
        st.ready_state = ReadyState::Pending;
        st.pending_op = PendingOp::None;
    }
    delete_private(scope, req, PRIV_REQ_RESULT);
    delete_private(scope, req, PRIV_REQ_ERROR);
    tx_register_pending(scope, tx_obj);
}

/// Queue a microtask completing `req` with `result_val` and firing `"success"`.
pub(crate) fn schedule_request_success(
    scope: &mut v8::PinScope,
    req: v8::Local<v8::Object>,
    result_val: v8::Local<v8::Value>,
) {
    set_private(scope, req, PRIV_REQ_PENDING_RESULT, result_val);
    schedule_microtask(scope, req_deliver_success_cb, req.into());
}

/// Queue a microtask failing `req` with `DOMException(msg, name)` and firing `"error"`.
pub(crate) fn schedule_request_error(
    scope: &mut v8::PinScope,
    req: v8::Local<v8::Object>,
    err_name: &'static str,
    err_msg: String,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        rc.borrow_mut().pending_op = PendingOp::Error(err_name, err_msg);
    }
    schedule_microtask(scope, req_deliver_error_cb, req.into());
}

pub(super) fn deliver_error_now(
    scope: &mut v8::PinScope,
    req: v8::Local<v8::Object>,
    err_name: &str,
    err_msg: &str,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        let mut st = rc.borrow_mut();
        st.ready_state = ReadyState::Done;
        st.pending_op = PendingOp::None;
    }
    delete_private(scope, req, PRIV_REQ_RESULT);
    if let Some(ex) = new_dom_exception(scope, err_msg, err_name) {
        set_private(scope, req, PRIV_REQ_ERROR, ex.into());
    }
    let ts = current_timestamp(scope);
    let mut ev_state =
        EventState::new("error".to_string(), true, true, false, ts, EventExtra::Base);
    ev_state.is_trusted = true;
    let ev_rc = Rc::new(RefCell::new(ev_state));
    let mut not_canceled = true;
    if let Some(ev_obj) = WebIdlStore::new_instance(scope, InterfaceId::Event, ev_rc.clone()) {
        not_canceled = dispatch_event_on(scope, req, ev_obj).unwrap_or(true);
        if !ev_rc.borrow().stop_propagation {
            if let Some(tx_val) = get_private(scope, req, PRIV_REQ_TX) {
                if let Ok(tx_obj) = v8::Local::<v8::Object>::try_from(tx_val) {
                    bubble_error_to_tx_and_db(scope, tx_obj, ev_obj);
                    not_canceled = !ev_rc.borrow().default_prevented;
                }
            }
        }
    }
    if let Some(tx_val) = get_private(scope, req, PRIV_REQ_TX) {
        if let Ok(tx_obj) = v8::Local::<v8::Object>::try_from(tx_val) {
            if not_canceled && !is_tx_aborted(scope, tx_obj) {
                abort_transaction(scope, tx_obj, Some(err_name), Some(err_msg));
            }
            tx_finish_pending(scope, tx_obj);
        }
    }
}

fn req_deliver_success_cb<'s>(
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
        if is_tx_aborted(scope, tx_obj) {
            deliver_error_now(scope, req, "AbortError", "The transaction was aborted.");
            return;
        }
    }
    let res_val = get_private(scope, req, PRIV_REQ_PENDING_RESULT)
        .unwrap_or_else(|| v8::undefined(scope).into());
    delete_private(scope, req, PRIV_REQ_PENDING_RESULT);
    set_private(scope, req, PRIV_REQ_RESULT, res_val);
    delete_private(scope, req, PRIV_REQ_ERROR);
    if let Some(rc) =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
    {
        rc.borrow_mut().ready_state = ReadyState::Done;
    }
    let _ = dispatch_trusted_event(scope, req, "success", false, false);
    if let Some(tx_obj) = tx_opt {
        tx_finish_pending(scope, tx_obj);
    }
}

fn req_deliver_error_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(req) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let op = WebIdlStore::clone_rc::<IdbRequestState>(scope, req.into(), InterfaceId::IdbRequest)
        .map(|rc| std::mem::replace(&mut rc.borrow_mut().pending_op, PendingOp::None));
    if let Some(PendingOp::Error(ename, emsg)) = op {
        deliver_error_now(scope, req, ename, &emsg);
    }
}

fn req_get_result<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let is_pending =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, this.into(), InterfaceId::IdbRequest)
            .is_some_and(|rc| rc.borrow().ready_state == ReadyState::Pending);
    if is_pending {
        throw_dom_exception(
            scope,
            "Failed to read the 'result' property from 'IDBRequest': The request has not finished.",
            "InvalidStateError",
        );
        return;
    }
    if let Some(val) = get_private(scope, this, PRIV_REQ_RESULT) {
        rv.set(val);
    } else {
        rv.set_undefined();
    }
}

fn req_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let is_pending =
        WebIdlStore::clone_rc::<IdbRequestState>(scope, this.into(), InterfaceId::IdbRequest)
            .is_some_and(|rc| rc.borrow().ready_state == ReadyState::Pending);
    if is_pending {
        throw_dom_exception(
            scope,
            "Failed to read the 'error' property from 'IDBRequest': The request has not finished.",
            "InvalidStateError",
        );
        return;
    }
    if let Some(val) = get_private(scope, this, PRIV_REQ_ERROR) {
        if !val.is_undefined() {
            rv.set(val);
            return;
        }
    }
    rv.set_null();
}

fn req_get_source<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_REQ_SOURCE) {
        if !val.is_undefined() {
            rv.set(val);
            return;
        }
    }
    rv.set_null();
}

fn req_get_transaction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, args.this(), PRIV_REQ_TX) {
        if !val.is_undefined() {
            rv.set(val);
            return;
        }
    }
    rv.set_null();
}

fn req_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let label = WebIdlStore::clone_rc::<IdbRequestState>(
        scope,
        args.this().into(),
        InterfaceId::IdbRequest,
    )
    .map(|rc| match rc.borrow().ready_state {
        ReadyState::Pending => "pending",
        ReadyState::Done => "done",
    })
    .unwrap_or("pending");
    if let Some(s) = v8_str(scope, label) {
        rv.set(s.into());
    }
}

fn req_get_onsuccess<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_REQ_ONSUCCESS));
}
fn req_set_onsuccess<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_REQ_ONSUCCESS, args.get(0));
}
fn req_get_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_REQ_ONERROR));
}
fn req_set_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_REQ_ONERROR, args.get(0));
}
fn open_req_get_onblocked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(scope, args.this(), PRIV_REQ_ONBLOCKED));
}
fn open_req_set_onblocked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_REQ_ONBLOCKED, args.get(0));
}
fn open_req_get_onupgradeneeded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(
        scope,
        args.this(),
        PRIV_REQ_ONUPGRADENEEDED,
    ));
}
fn open_req_set_onupgradeneeded<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_REQ_ONUPGRADENEEDED, args.get(0));
}

/// Register native `IDBVersionChangeEvent`, `IDBRequest`, and `IDBOpenDBRequest`.
pub(super) fn install_requests(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::IdbVersionChangeEvent, vce_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("oldVersion", vce_get_old_version)
        .getter("newVersion", vce_get_new_version)
        .getter("dataLoss", vce_get_data_loss)
        .getter("dataLossMessage", vce_get_data_loss_msg)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbRequest)
        .inherit(InterfaceId::EventTarget)
        .getter("result", req_get_result)
        .getter("error", req_get_error)
        .getter("source", req_get_source)
        .getter("transaction", req_get_transaction)
        .getter("readyState", req_get_ready_state)
        .getter_setter("onsuccess", req_get_onsuccess, req_set_onsuccess)
        .getter_setter("onerror", req_get_onerror, req_set_onerror)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdbOpenDbRequest)
        .inherit(InterfaceId::IdbRequest)
        .getter_setter("onblocked", open_req_get_onblocked, open_req_set_onblocked)
        .getter_setter(
            "onupgradeneeded",
            open_req_get_onupgradeneeded,
            open_req_set_onupgradeneeded,
        )
        .finish();
}
