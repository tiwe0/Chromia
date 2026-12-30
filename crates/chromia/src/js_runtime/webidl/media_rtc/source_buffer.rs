//! Native V8 Media Source Extensions `SourceBuffer` (`205`,
//! `[Exposed=(Window,Worker)]`).
//!
//! Stores parent `MediaSource` and `on*` event handlers in `v8::Private` slots
//! (zero `v8::Global`) and runs `appendBuffer`/`remove`/`abort` transitions
//! asynchronously via the engine's ref'd internal macrotask queue.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::media_source::{is_media_source_open, reopen_if_ended};
use super::media_source_registry::{dispatch_trusted_event, schedule_mse_macrotask};
use super::shared::{get_event_handler, is_media_type_supported, set_event_handler};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_SB_PARENT_MS: &str = "__bo_sb_parent_ms__";
const PRIV_SB_ONUPDATESTART: &str = "__bo_sb_onupdatestart__";
const PRIV_SB_ONUPDATE: &str = "__bo_sb_onupdate__";
const PRIV_SB_ONUPDATEEND: &str = "__bo_sb_onupdateend__";
const PRIV_SB_ONERROR: &str = "__bo_sb_onerror__";
const PRIV_SB_ONABORT: &str = "__bo_sb_onabort__";

struct SourceBufferState {
    mode: &'static str,
    updating: bool,
    removed: bool,
    timestamp_offset: f64,
    append_window_start: f64,
    append_window_end: f64,
    mime_type: String,
    appended_bytes: usize,
    op_seq: u64,
}

fn sb_update_macrotask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(sb_obj) = payload
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_seq = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;
    let Some(rc) =
        WebIdlStore::clone_rc::<SourceBufferState>(scope, sb_obj.into(), InterfaceId::SourceBuffer)
    else {
        return;
    };
    {
        let st = rc.borrow();
        if st.removed || !st.updating || st.op_seq != expected_seq {
            return;
        }
    }
    dispatch_trusted_event(scope, sb_obj, "updatestart");
    {
        let mut st = rc.borrow_mut();
        if st.removed || !st.updating || st.op_seq != expected_seq {
            return;
        }
        st.updating = false;
    }
    dispatch_trusted_event(scope, sb_obj, "update");
    dispatch_trusted_event(scope, sb_obj, "updateend");
}

fn sb_abort_macrotask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(sb_obj) = payload
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_seq = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;
    let matches_seq = |scope: &v8::PinScope| {
        WebIdlStore::clone_rc::<SourceBufferState>(scope, sb_obj.into(), InterfaceId::SourceBuffer)
            .is_some_and(|rc| rc.borrow().op_seq == expected_seq)
    };
    if !matches_seq(scope) {
        return;
    }
    dispatch_trusted_event(scope, sb_obj, "abort");
    if !matches_seq(scope) {
        return;
    }
    dispatch_trusted_event(scope, sb_obj, "updateend");
}

fn queue_sb_abort(scope: &mut v8::PinScope, sb_obj: v8::Local<v8::Object>, op_seq: u64) {
    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, sb_obj.into());
    let seq_val = v8::Number::new(scope, op_seq as f64);
    payload.set_index(scope, 1, seq_val.into());
    schedule_mse_macrotask(scope, sb_abort_macrotask_cb, payload.into());
}

fn queue_sb_update_cycle(scope: &mut v8::PinScope, sb_obj: v8::Local<v8::Object>, op_seq: u64) {
    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, sb_obj.into());
    let seq_val = v8::Number::new(scope, op_seq as f64);
    payload.set_index(scope, 1, seq_val.into());
    schedule_mse_macrotask(scope, sb_update_macrotask_cb, payload.into());
}

/// Construct a native `SourceBuffer` bound to `parent_ms` for `mime_type`.
pub(super) fn new_source_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_ms: v8::Local<'s, v8::Object>,
    mime_type: String,
) -> Option<v8::Local<'s, v8::Object>> {
    let st = Rc::new(RefCell::new(SourceBufferState {
        mode: "segments",
        updating: false,
        removed: false,
        timestamp_offset: 0.0,
        append_window_start: 0.0,
        append_window_end: f64::INFINITY,
        mime_type,
        appended_bytes: 0,
        op_seq: 0,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::SourceBuffer, st)?;
    set_private(scope, obj, PRIV_SB_PARENT_MS, parent_ms.into());
    Some(obj)
}

/// Return `true` iff `val` is a `SourceBuffer` with `updating == true`.
pub(super) fn sb_is_updating(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    WebIdlStore::clone_rc::<SourceBufferState>(scope, val, InterfaceId::SourceBuffer)
        .is_some_and(|rc| rc.borrow().updating)
}

/// Mark `sb_obj` removed on media-element detach (without firing `abort`).
pub(super) fn sb_mark_detached_silent(scope: &mut v8::PinScope, sb_obj: v8::Local<v8::Object>) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<SourceBufferState>(scope, sb_obj.into(), InterfaceId::SourceBuffer)
    {
        let mut st = rc.borrow_mut();
        st.updating = false;
        st.removed = true;
        st.op_seq = st.op_seq.wrapping_add(1);
    }
    delete_private(scope, sb_obj, PRIV_SB_PARENT_MS);
}

/// Mark `sb_obj` removed via `removeSourceBuffer`, cancelling any in-flight
/// update and queueing `abort` + `updateend` if it was `updating`.
pub(super) fn sb_mark_removed_and_abort(scope: &mut v8::PinScope, sb_obj: v8::Local<v8::Object>) {
    let abort_seq = if let Some(rc) =
        WebIdlStore::clone_rc::<SourceBufferState>(scope, sb_obj.into(), InterfaceId::SourceBuffer)
    {
        let mut st = rc.borrow_mut();
        let was_updating = st.updating;
        st.updating = false;
        st.removed = true;
        st.op_seq = st.op_seq.wrapping_add(1);
        was_updating.then_some(st.op_seq)
    } else {
        None
    };
    delete_private(scope, sb_obj, PRIV_SB_PARENT_MS);
    if let Some(op_seq) = abort_seq {
        queue_sb_abort(scope, sb_obj, op_seq);
    }
}

// ============================================================================
// SourceBuffer WebIDL callbacks
// ============================================================================

fn buffer_source_byte_len(val: v8::Local<v8::Value>) -> Option<usize> {
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        return Some(view.byte_length());
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        return Some(ab.byte_length());
    }
    None
}

fn require_attached_not_updating<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sb_obj: v8::Local<'s, v8::Object>,
    action: &str,
) -> Option<(Rc<RefCell<SourceBufferState>>, v8::Local<'s, v8::Object>)> {
    let rc = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        sb_obj.into(),
        InterfaceId::SourceBuffer,
    )?;
    {
        let st = rc.borrow();
        if st.removed {
            drop(st);
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to {action} on 'SourceBuffer': This SourceBuffer has been removed from the parent media source."
                ),
                "InvalidStateError",
            );
            return None;
        }
        if st.updating {
            drop(st);
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to {action} on 'SourceBuffer': This SourceBuffer is still processing an 'appendBuffer' or 'remove' operation."
                ),
                "InvalidStateError",
            );
            return None;
        }
    }
    let parent_ms = get_private(scope, sb_obj, PRIV_SB_PARENT_MS)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let Some(ms_obj) = parent_ms else {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to {action} on 'SourceBuffer': This SourceBuffer has been removed from the parent media source."
            ),
            "InvalidStateError",
        );
        return None;
    };
    Some((rc, ms_obj))
}

fn sb_get_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let m = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().mode)
    .unwrap_or("segments");
    if let Some(s) = v8_str(scope, m) {
        rv.set(s.into());
    }
}

fn sb_set_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mode = match s.as_str() {
        "segments" => "segments",
        "sequence" => "sequence",
        _ => return,
    };
    let Some((rc, ms_obj)) =
        require_attached_not_updating(scope, args.this(), "set the 'mode' property")
    else {
        return;
    };
    if !reopen_if_ended(scope, ms_obj) {
        throw_dom_exception(
            scope,
            "Failed to set the 'mode' property on 'SourceBuffer': The parent MediaSource's readyState is 'closed'.",
            "InvalidStateError",
        );
        return;
    }
    rc.borrow_mut().mode = mode;
}

fn sb_get_updating<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(sb_is_updating(scope, args.this().into()));
}

fn sb_get_buffered<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let removed = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .is_some_and(|rc| rc.borrow().removed);
    if removed {
        throw_dom_exception(
            scope,
            "Failed to read the 'buffered' property from 'SourceBuffer': This SourceBuffer has been removed from the parent media source.",
            "InvalidStateError",
        );
        return;
    }
    if let Some(tr) = super::media_recorder::new_empty_time_ranges(scope) {
        rv.set(tr.into());
    } else {
        rv.set_null();
    }
}

fn sb_get_ts_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().timestamp_offset)
    .unwrap_or(0.0);
    rv.set_double(v);
}

fn sb_set_ts_offset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(
            scope,
            "Failed to set the 'timestampOffset' property on 'SourceBuffer': The provided double value is non-finite.",
        );
        return;
    }
    let Some((rc, ms_obj)) =
        require_attached_not_updating(scope, args.this(), "set the 'timestampOffset' property")
    else {
        return;
    };
    if !reopen_if_ended(scope, ms_obj) {
        throw_dom_exception(
            scope,
            "Failed to set the 'timestampOffset' property on 'SourceBuffer': The parent MediaSource's readyState is 'closed'.",
            "InvalidStateError",
        );
        return;
    }
    rc.borrow_mut().timestamp_offset = n;
}

fn sb_get_aw_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().append_window_start)
    .unwrap_or(0.0);
    rv.set_double(v);
}

fn sb_set_aw_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(
            scope,
            "Failed to set the 'appendWindowStart' property on 'SourceBuffer': The provided double value is non-finite.",
        );
        return;
    }
    let Some((rc, _)) =
        require_attached_not_updating(scope, args.this(), "set the 'appendWindowStart' property")
    else {
        return;
    };
    let mut st = rc.borrow_mut();
    if n < 0.0 || n >= st.append_window_end {
        drop(st);
        throw_type_error(
            scope,
            "Failed to set the 'appendWindowStart' property on 'SourceBuffer': appendWindowStart must be non-negative and less than appendWindowEnd.",
        );
        return;
    }
    st.append_window_start = n;
}

fn sb_get_aw_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<SourceBufferState>(
        scope,
        args.this().into(),
        InterfaceId::SourceBuffer,
    )
    .map(|rc| rc.borrow().append_window_end)
    .unwrap_or(f64::INFINITY);
    rv.set_double(v);
}

fn sb_set_aw_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    let Some((rc, _)) =
        require_attached_not_updating(scope, args.this(), "set the 'appendWindowEnd' property")
    else {
        return;
    };
    let mut st = rc.borrow_mut();
    if n.is_nan() || n <= st.append_window_start {
        drop(st);
        throw_type_error(
            scope,
            "Failed to set the 'appendWindowEnd' property on 'SourceBuffer': appendWindowEnd must be greater than appendWindowStart.",
        );
        return;
    }
    st.append_window_end = n;
}

fn sb_append_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'appendBuffer' on 'SourceBuffer': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(byte_len) = buffer_source_byte_len(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'appendBuffer' on 'SourceBuffer': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
        );
        return;
    };
    let this = args.this();
    let Some((rc, ms_obj)) = require_attached_not_updating(scope, this, "execute 'appendBuffer'")
    else {
        return;
    };
    if !reopen_if_ended(scope, ms_obj) {
        throw_dom_exception(
            scope,
            "Failed to execute 'appendBuffer' on 'SourceBuffer': The parent MediaSource's readyState is 'closed'.",
            "InvalidStateError",
        );
        return;
    }
    let op_seq = {
        let mut st = rc.borrow_mut();
        st.updating = true;
        st.appended_bytes = st.appended_bytes.saturating_add(byte_len);
        st.op_seq = st.op_seq.wrapping_add(1);
        st.op_seq
    };
    queue_sb_update_cycle(scope, this, op_seq);
}

fn sb_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'remove' on 'SourceBuffer': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(start) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(end) = args.get(1).number_value(scope) else {
        return;
    };
    if !start.is_finite() || !end.is_finite() {
        throw_type_error(
            scope,
            "Failed to execute 'remove' on 'SourceBuffer': The provided double value is non-finite.",
        );
        return;
    }
    if start < 0.0 || end <= start {
        throw_type_error(
            scope,
            "Failed to execute 'remove' on 'SourceBuffer': The start value must be non-negative and less than end.",
        );
        return;
    }
    let this = args.this();
    let Some((rc, ms_obj)) = require_attached_not_updating(scope, this, "execute 'remove'") else {
        return;
    };
    if !reopen_if_ended(scope, ms_obj) {
        throw_dom_exception(
            scope,
            "Failed to execute 'remove' on 'SourceBuffer': The parent MediaSource's readyState is 'closed'.",
            "InvalidStateError",
        );
        return;
    }
    let op_seq = {
        let mut st = rc.borrow_mut();
        st.updating = true;
        st.op_seq = st.op_seq.wrapping_add(1);
        st.op_seq
    };
    queue_sb_update_cycle(scope, this, op_seq);
}

fn sb_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<SourceBufferState>(scope, this.into(), InterfaceId::SourceBuffer)
    else {
        return;
    };
    let removed = rc.borrow().removed;
    let parent_open = !removed
        && get_private(scope, this, PRIV_SB_PARENT_MS)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .is_some_and(|ms| is_media_source_open(scope, ms));
    if !parent_open {
        throw_dom_exception(
            scope,
            "Failed to execute 'abort' on 'SourceBuffer': The parent MediaSource's readyState is not 'open'.",
            "InvalidStateError",
        );
        return;
    }
    let abort_seq = {
        let mut st = rc.borrow_mut();
        let was_updating = st.updating;
        st.updating = false;
        st.op_seq = st.op_seq.wrapping_add(1);
        st.append_window_start = 0.0;
        st.append_window_end = f64::INFINITY;
        was_updating.then_some(st.op_seq)
    };
    if let Some(op_seq) = abort_seq {
        queue_sb_abort(scope, this, op_seq);
    }
}

fn sb_change_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'changeType' on 'SourceBuffer': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(mime) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if mime.trim().is_empty() {
        throw_type_error(
            scope,
            "Failed to execute 'changeType' on 'SourceBuffer': The type provided ('') is empty.",
        );
        return;
    }
    let Some((rc, ms_obj)) =
        require_attached_not_updating(scope, args.this(), "execute 'changeType'")
    else {
        return;
    };
    if !is_media_type_supported(&mime) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'changeType' on 'SourceBuffer': The type provided ('{mime}') is unsupported."
            ),
            "NotSupportedError",
        );
        return;
    }
    if !reopen_if_ended(scope, ms_obj) {
        throw_dom_exception(
            scope,
            "Failed to execute 'changeType' on 'SourceBuffer': The parent MediaSource's readyState is 'closed'.",
            "InvalidStateError",
        );
        return;
    }
    rc.borrow_mut().mime_type = mime;
}

macro_rules! sb_eh_pair {
    ($g:ident, $s:ident, $k:expr) => {
        fn $g<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            rv.set(get_event_handler(scope, args.this(), $k));
        }
        fn $s<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            set_event_handler(scope, args.this(), $k, args.get(0));
        }
    };
}

sb_eh_pair!(
    sb_get_onupdatestart,
    sb_set_onupdatestart,
    PRIV_SB_ONUPDATESTART
);
sb_eh_pair!(sb_get_onupdate, sb_set_onupdate, PRIV_SB_ONUPDATE);
sb_eh_pair!(sb_get_onupdateend, sb_set_onupdateend, PRIV_SB_ONUPDATEEND);
sb_eh_pair!(sb_get_onerror, sb_set_onerror, PRIV_SB_ONERROR);
sb_eh_pair!(sb_get_onabort, sb_set_onabort, PRIV_SB_ONABORT);

/// Register `SourceBuffer` (`205`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SourceBuffer)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("mode", sb_get_mode, sb_set_mode)
        .getter("updating", sb_get_updating)
        .getter("buffered", sb_get_buffered)
        .getter_setter("timestampOffset", sb_get_ts_offset, sb_set_ts_offset)
        .getter_setter("appendWindowStart", sb_get_aw_start, sb_set_aw_start)
        .getter_setter("appendWindowEnd", sb_get_aw_end, sb_set_aw_end)
        .getter_setter("onupdatestart", sb_get_onupdatestart, sb_set_onupdatestart)
        .getter_setter("onupdate", sb_get_onupdate, sb_set_onupdate)
        .getter_setter("onupdateend", sb_get_onupdateend, sb_set_onupdateend)
        .getter_setter("onerror", sb_get_onerror, sb_set_onerror)
        .getter_setter("onabort", sb_get_onabort, sb_set_onabort)
        .method("abort", sb_abort, 0)
        .method("appendBuffer", sb_append_buffer, 1)
        .method("changeType", sb_change_type, 1)
        .method("remove", sb_remove, 2)
        .finish();
}
