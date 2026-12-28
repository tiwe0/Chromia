//! Native V8 WHATWG Streams §5 `WritableStream` (`[Exposed=(Window,Worker)]`).
//!
//! Implements full HWM backpressure queuing, async `start`/`write`/`close`/
//! `abort` sink callbacks, zero `v8::Global` GC-cycle roots (all JS links and
//! deferred Promise cells live in `v8::Private` slots), and zero `RefCell`
//! borrows held across JS callback or Promise execution.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::queuing::{
    extract_strategy, measure_chunk_size, promise_resolve_value, reject_type_error,
    try_get_opt_method,
};
use super::writable_writer::{
    self, abort_controller_signal, array_push, array_shift, attach_then_with_data, clone_ws_state,
    create_controller_with_abort, deferred_promise_from_cell, get_queue_arrays, new_deferred,
    reject_all_queued, reject_deferred, reject_fwd_cb, resolve_deferred, resolve_undef_cb,
    stored_error_or_type_error, WritablePhase, WritableState,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise,
    require_construct_call, set_private, throw_range_error, throw_type_error, try_get_prop, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const PRIV_WS_CONTROLLER: &str = "__bo_ws_controller__";
pub(super) const PRIV_WS_WRITER: &str = "__bo_ws_writer__";
pub(super) const PRIV_WS_STORED_ERROR: &str = "__bo_ws_stored_error__";
const PRIV_WS_SINK: &str = "__bo_ws_sink__";
const PRIV_WS_WRITE_FN: &str = "__bo_ws_write_fn__";
const PRIV_WS_CLOSE_FN: &str = "__bo_ws_close_fn__";
const PRIV_WS_ABORT_FN: &str = "__bo_ws_abort_fn__";
const PRIV_WS_SIZE_FN: &str = "__bo_ws_size_fn__";
pub(super) const PRIV_WS_QUEUE_CHUNKS: &str = "__bo_ws_q_chunks__";
pub(super) const PRIV_WS_QUEUE_CELLS: &str = "__bo_ws_q_cells__";
const PRIV_WS_IN_FLIGHT_CELL: &str = "__bo_ws_in_flight_cell__";
const PRIV_WS_ABORT_CELL: &str = "__bo_ws_abort_cell__";
const PRIV_WS_ABORT_REASON: &str = "__bo_ws_abort_reason__";

/// Returns `true` iff `val` is a locked native `WritableStream`.
pub(crate) fn writable_is_locked(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    clone_ws_state(scope, val).is_some_and(|rc| rc.borrow().locked)
}

fn update_backpressure(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        return;
    };
    let new_bp = {
        let mut st = rc.borrow_mut();
        if st.phase != WritablePhase::Writable {
            return;
        }
        let bp = st.desired_size().is_some_and(|d| d <= 0.0);
        if bp == st.backpressure {
            return;
        }
        st.backpressure = bp;
        bp
    };
    writable_writer::on_backpressure_change(scope, stream, new_bp);
}

/// Transition `stream` into `Erroring` or directly into `Errored`.
pub(super) fn error_writable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        return;
    };
    let should_finish_now = {
        let mut st = rc.borrow_mut();
        if st.phase != WritablePhase::Writable {
            return;
        }
        st.phase = WritablePhase::Erroring;
        !(st.in_flight_write || st.in_flight_close)
    };
    set_private(scope, stream, PRIV_WS_STORED_ERROR, reason);
    writable_writer::on_stream_erroring(scope, stream, reason);
    if should_finish_now {
        finish_erroring(scope, stream);
    }
}

fn finish_erroring<'s>(scope: &mut v8::PinScope<'s, '_>, stream: v8::Local<'s, v8::Object>) {
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        return;
    };
    let (pending_abort, was_already_erroring) = {
        let mut st = rc.borrow_mut();
        if st.phase == WritablePhase::Errored || st.phase == WritablePhase::Closed {
            return;
        }
        st.phase = WritablePhase::Errored;
        let pa = st.pending_abort;
        let wae = st.pending_abort_was_already_erroring;
        st.pending_abort = false;
        st.pending_abort_was_already_erroring = false;
        (pa, wae)
    };
    let reason = stored_error_or_type_error(scope, stream, "WritableStream errored");
    reject_all_queued(scope, stream, reason);

    if pending_abort {
        let abort_cell = get_private(scope, stream, PRIV_WS_ABORT_CELL)
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
            .map(Into::into);
        let abort_reason = get_private(scope, stream, PRIV_WS_ABORT_REASON).unwrap_or(reason);
        delete_private(scope, stream, PRIV_WS_ABORT_CELL);
        delete_private(scope, stream, PRIV_WS_ABORT_REASON);
        if was_already_erroring {
            if let Some(cell) = abort_cell {
                reject_deferred(scope, cell, reason, false);
            }
        } else {
            invoke_sink_abort(scope, stream, abort_reason, abort_cell);
        }
    }
    writable_writer::on_stream_errored(scope, stream, reason);
}

fn invoke_sink_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
    abort_cell: Option<v8::Local<'s, v8::Value>>,
) {
    abort_controller_signal(scope, stream, reason);
    let abort_fn = get_private(scope, stream, PRIV_WS_ABORT_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let Some(f) = abort_fn else {
        if let Some(cell) = abort_cell {
            let undef = v8::undefined(scope);
            resolve_deferred(scope, cell, undef.into());
        }
        return;
    };
    let recv =
        get_private(scope, stream, PRIV_WS_SINK).unwrap_or_else(|| v8::undefined(scope).into());
    let call_res = {
        v8::tc_scope!(let tc, scope);
        f.call(tc, recv, &[reason])
            .ok_or_else(|| tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))
    };
    match call_res {
        Ok(v) => {
            if let (Some(cell), Some(p)) = (abort_cell, promise_resolve_value(scope, v)) {
                attach_then_with_data(scope, p, cell, resolve_undef_cb, reject_fwd_cb);
            }
        }
        Err(e) => {
            if let Some(cell) = abort_cell {
                reject_deferred(scope, cell, e, false);
            }
        }
    }
}

/// Queue a chunk write on `stream` and advance the queue if idle.
pub(super) fn enqueue_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    chunk: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let rc = clone_ws_state(scope, stream.into())?;
    let (phase, close_req) = {
        let st = rc.borrow();
        (st.phase, st.close_requested)
    };
    if phase == WritablePhase::Errored || phase == WritablePhase::Erroring {
        let err = stored_error_or_type_error(scope, stream, "WritableStream is errored");
        return make_rejected_promise(scope, err);
    }
    if phase == WritablePhase::Closed || close_req {
        return reject_type_error(scope, "Cannot write to a closing or closed WritableStream.");
    }

    let size_fn = get_private(scope, stream, PRIV_WS_SIZE_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let chunk_size = {
        v8::tc_scope!(let tc, scope);
        match measure_chunk_size(tc, size_fn, chunk) {
            Ok(sz) => sz,
            Err(()) => {
                let err = tc.exception().unwrap_or_else(|| {
                    let m = v8_str(tc, "Invalid chunk size").unwrap();
                    v8::Exception::range_error(tc, m)
                });
                error_writable_stream(tc, stream, err);
                return make_rejected_promise(tc, err);
            }
        }
    };

    let (promise, cell) = new_deferred(scope)?;
    let (chunks, cells) = get_queue_arrays(scope, stream)?;
    array_push(scope, chunks, chunk);
    array_push(scope, cells, cell.into());
    {
        let mut st = rc.borrow_mut();
        st.queue_meta.push_back((chunk_size, false));
        st.queue_total_size += chunk_size;
    }
    update_backpressure(scope, stream);
    advance_queue(scope, stream);
    Some(promise)
}

/// Queue a close operation on `stream` and advance the queue if idle.
pub(super) fn enqueue_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let rc = clone_ws_state(scope, stream.into())?;
    {
        let mut st = rc.borrow_mut();
        if st.phase == WritablePhase::Closed || st.close_requested {
            return reject_type_error(scope, "Cannot close a closing or closed WritableStream.");
        }
        if st.phase == WritablePhase::Errored || st.phase == WritablePhase::Erroring {
            drop(st);
            let err = stored_error_or_type_error(scope, stream, "WritableStream is errored");
            return make_rejected_promise(scope, err);
        }
        st.close_requested = true;
    }
    let (promise, cell) = new_deferred(scope)?;
    let (chunks, cells) = get_queue_arrays(scope, stream)?;
    let undef = v8::undefined(scope);
    array_push(scope, chunks, undef.into());
    array_push(scope, cells, cell.into());
    rc.borrow_mut().queue_meta.push_back((0.0, true));
    advance_queue(scope, stream);
    Some(promise)
}

/// Abort `stream` with `reason`, firing `WritableStreamDefaultController.signal`.
pub(super) fn abort_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let rc = clone_ws_state(scope, stream.into())?;
    let (phase, in_flight, has_pending_abort) = {
        let st = rc.borrow();
        (
            st.phase,
            st.in_flight_write || st.in_flight_close,
            st.pending_abort,
        )
    };
    if phase == WritablePhase::Closed {
        let undef = v8::undefined(scope);
        return make_resolved_promise(scope, undef.into());
    }
    if phase == WritablePhase::Errored {
        let err = stored_error_or_type_error(scope, stream, "WritableStream is errored");
        return make_rejected_promise(scope, err);
    }
    if has_pending_abort {
        if let Some(cell) = get_private(scope, stream, PRIV_WS_ABORT_CELL) {
            if let Some(p) = deferred_promise_from_cell(scope, cell) {
                return Some(p);
            }
        }
    }

    let (promise, cell) = new_deferred(scope)?;
    if phase == WritablePhase::Erroring {
        {
            let mut st = rc.borrow_mut();
            st.pending_abort = true;
            st.pending_abort_was_already_erroring = true;
        }
        set_private(scope, stream, PRIV_WS_ABORT_CELL, cell.into());
        return Some(promise);
    }

    abort_controller_signal(scope, stream, reason);
    if in_flight {
        {
            let mut st = rc.borrow_mut();
            st.phase = WritablePhase::Erroring;
            st.pending_abort = true;
            st.pending_abort_was_already_erroring = false;
        }
        set_private(scope, stream, PRIV_WS_STORED_ERROR, reason);
        set_private(scope, stream, PRIV_WS_ABORT_CELL, cell.into());
        set_private(scope, stream, PRIV_WS_ABORT_REASON, reason);
        reject_all_queued(scope, stream, reason);
        writable_writer::on_stream_erroring(scope, stream, reason);
        return Some(promise);
    }

    {
        let mut st = rc.borrow_mut();
        st.phase = WritablePhase::Errored;
        st.pending_abort = false;
        st.pending_abort_was_already_erroring = false;
    }
    set_private(scope, stream, PRIV_WS_STORED_ERROR, reason);
    reject_all_queued(scope, stream, reason);
    invoke_sink_abort(scope, stream, reason, Some(cell.into()));
    writable_writer::on_stream_errored(scope, stream, reason);
    Some(promise)
}

fn advance_queue<'s>(scope: &mut v8::PinScope<'s, '_>, stream: v8::Local<'s, v8::Object>) {
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        return;
    };
    let is_close = {
        let mut st = rc.borrow_mut();
        if !st.started
            || st.in_flight_write
            || st.in_flight_close
            || st.phase != WritablePhase::Writable
        {
            return;
        }
        let Some((sz, ic)) = st.queue_meta.pop_front() else {
            return;
        };
        if ic {
            st.in_flight_close = true;
        } else {
            st.in_flight_write = true;
            st.in_flight_chunk_size = sz;
        }
        ic
    };

    let Some((chunks, cells)) = get_queue_arrays(scope, stream) else {
        return;
    };
    let (Some(chunk), Some(cell_v)) = (array_shift(scope, chunks), array_shift(scope, cells))
    else {
        return;
    };
    set_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL, cell_v);
    let recv =
        get_private(scope, stream, PRIV_WS_SINK).unwrap_or_else(|| v8::undefined(scope).into());

    if is_close {
        let close_fn = get_private(scope, stream, PRIV_WS_CLOSE_FN)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
        let call_res = match close_fn {
            Some(f) => {
                v8::tc_scope!(let tc, scope);
                f.call(tc, recv, &[])
                    .ok_or_else(|| tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))
            }
            None => Ok(v8::undefined(scope).into()),
        };
        match call_res {
            Ok(v) => {
                if let Some(p) = promise_resolve_value(scope, v) {
                    attach_then_with_data(scope, p, stream.into(), on_close_ok_cb, on_close_err_cb);
                }
            }
            Err(e) => finish_in_flight_err(scope, stream, e, true),
        }
        return;
    }

    let write_fn = get_private(scope, stream, PRIV_WS_WRITE_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let ctrl = get_private(scope, stream, PRIV_WS_CONTROLLER)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let call_res = match write_fn {
        Some(f) => {
            v8::tc_scope!(let tc, scope);
            f.call(tc, recv, &[chunk, ctrl])
                .ok_or_else(|| tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))
        }
        None => Ok(v8::undefined(scope).into()),
    };
    match call_res {
        Ok(v) => {
            if let Some(p) = promise_resolve_value(scope, v) {
                attach_then_with_data(scope, p, stream.into(), on_write_ok_cb, on_write_err_cb);
            }
        }
        Err(e) => finish_in_flight_err(scope, stream, e, false),
    }
}

fn finish_in_flight_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
    is_close: bool,
) {
    if let Some(rc) = clone_ws_state(scope, stream.into()) {
        let mut st = rc.borrow_mut();
        if is_close {
            st.in_flight_close = false;
        } else {
            st.in_flight_write = false;
            st.queue_total_size = (st.queue_total_size - st.in_flight_chunk_size).max(0.0);
            st.in_flight_chunk_size = 0.0;
        }
        if st.phase == WritablePhase::Writable {
            st.phase = WritablePhase::Erroring;
            drop(st);
            set_private(scope, stream, PRIV_WS_STORED_ERROR, reason);
        }
    }
    if let Some(cell) = get_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL);
        reject_deferred(scope, cell.into(), reason, false);
    }
    finish_erroring(scope, stream);
}

fn on_write_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        return;
    };
    let should_finish_err = {
        let mut st = rc.borrow_mut();
        st.in_flight_write = false;
        st.queue_total_size = (st.queue_total_size - st.in_flight_chunk_size).max(0.0);
        st.in_flight_chunk_size = 0.0;
        st.phase == WritablePhase::Erroring || st.pending_abort
    };
    if let Some(cell) = get_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL);
        let undef = v8::undefined(scope);
        resolve_deferred(scope, cell.into(), undef.into());
    }
    if should_finish_err {
        finish_erroring(scope, stream);
    } else {
        update_backpressure(scope, stream);
        advance_queue(scope, stream);
    }
}

fn on_write_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) {
        finish_in_flight_err(scope, stream, args.get(0), false);
    }
}

fn on_close_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        return;
    };
    let should_finish_err = {
        let mut st = rc.borrow_mut();
        st.in_flight_close = false;
        if st.phase == WritablePhase::Erroring || st.pending_abort {
            true
        } else {
            st.phase = WritablePhase::Closed;
            false
        }
    };
    if let Some(cell) = get_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, stream, PRIV_WS_IN_FLIGHT_CELL);
        if should_finish_err {
            let err = stored_error_or_type_error(scope, stream, "WritableStream aborted");
            reject_deferred(scope, cell.into(), err, false);
        } else {
            let undef = v8::undefined(scope);
            resolve_deferred(scope, cell.into(), undef.into());
        }
    }
    if should_finish_err {
        finish_erroring(scope, stream);
    } else {
        writable_writer::on_stream_closed(scope, stream);
    }
}

fn on_close_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) {
        finish_in_flight_err(scope, stream, args.get(0), true);
    }
}

fn on_start_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(rc) = clone_ws_state(scope, stream.into()) {
        rc.borrow_mut().started = true;
    }
    advance_queue(scope, stream);
}

fn on_start_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(rc) = clone_ws_state(scope, stream.into()) {
        rc.borrow_mut().started = true;
    }
    error_writable_stream(scope, stream, args.get(0));
}

fn wire_stream_slots<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    sink_obj: Option<v8::Local<'s, v8::Object>>,
    write_fn: Option<v8::Local<'s, v8::Function>>,
    close_fn: Option<v8::Local<'s, v8::Function>>,
    abort_fn: Option<v8::Local<'s, v8::Function>>,
    size_fn: Option<v8::Local<'s, v8::Function>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctrl = create_controller_with_abort(scope, stream)?;
    set_private(scope, stream, PRIV_WS_CONTROLLER, ctrl.into());
    if let Some(s) = sink_obj {
        set_private(scope, stream, PRIV_WS_SINK, s.into());
    }
    if let Some(f) = write_fn {
        set_private(scope, stream, PRIV_WS_WRITE_FN, f.into());
    }
    if let Some(f) = close_fn {
        set_private(scope, stream, PRIV_WS_CLOSE_FN, f.into());
    }
    if let Some(f) = abort_fn {
        set_private(scope, stream, PRIV_WS_ABORT_FN, f.into());
    }
    if let Some(f) = size_fn {
        set_private(scope, stream, PRIV_WS_SIZE_FN, f.into());
    }
    let q_chunks = v8::Array::new(scope, 0);
    let q_cells = v8::Array::new(scope, 0);
    set_private(scope, stream, PRIV_WS_QUEUE_CHUNKS, q_chunks.into());
    set_private(scope, stream, PRIV_WS_QUEUE_CELLS, q_cells.into());
    Some(ctrl)
}

/// Construct an internal `WritableStream` backed by native Rust closures.
pub(crate) fn new_internal_writable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    write_fn: Option<v8::Local<'s, v8::Function>>,
    close_fn: Option<v8::Local<'s, v8::Function>>,
    abort_fn: Option<v8::Local<'s, v8::Function>>,
    high_water_mark: f64,
    size_fn: Option<v8::Local<'s, v8::Function>>,
    started: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut state = WritableState::new(high_water_mark);
    state.started = started;
    let stream = WebIdlStore::new_instance(
        scope,
        InterfaceId::WritableStream,
        Rc::new(RefCell::new(state)),
    )?;
    wire_stream_slots(scope, stream, None, write_fn, close_fn, abort_fn, size_fn)?;
    Some(stream)
}

/// Mark an internal `WritableStream` as started and drain any queued writes.
pub(crate) fn writable_mark_started<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
) {
    if let Some(rc) = clone_ws_state(scope, stream.into()) {
        rc.borrow_mut().started = true;
    }
    advance_queue(scope, stream);
}

/// Error an internal `WritableStream` directly from `TransformStream` or
/// `CompressionStream` / `DecompressionStream`.
pub(crate) fn writable_error_internal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    error_writable_stream(scope, stream, reason);
}

// ============================================================================
// WritableStream WebIDL callbacks
// ============================================================================

fn ws_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "WritableStream") {
        return;
    }
    let sink_arg = args.get(0);
    let (sink_obj, start_fn, write_fn, close_fn, abort_fn) = if sink_arg.is_undefined() {
        (None, None, None, None, None)
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(sink_arg) {
        let Ok(type_val) = try_get_prop(scope, obj, "type") else {
            return;
        };
        if !type_val.is_undefined() {
            throw_range_error(
                scope,
                "Failed to construct 'WritableStream': Invalid type is specified.",
            );
            return;
        }
        let Ok(st) = try_get_opt_method(scope, obj, "start") else {
            return;
        };
        let Ok(wr) = try_get_opt_method(scope, obj, "write") else {
            return;
        };
        let Ok(cl) = try_get_opt_method(scope, obj, "close") else {
            return;
        };
        let Ok(ab) = try_get_opt_method(scope, obj, "abort") else {
            return;
        };
        (Some(obj), st, wr, cl, ab)
    } else {
        throw_type_error(
            scope,
            "Failed to construct 'WritableStream': underlyingSink must be an object.",
        );
        return;
    };

    let Ok(strat) = extract_strategy(scope, args.get(1), 1.0) else {
        return;
    };

    let this = args.this();
    let state = Rc::new(RefCell::new(WritableState::new(strat.high_water_mark)));
    WebIdlStore::wrap(scope, this, InterfaceId::WritableStream, state);

    let Some(ctrl) = wire_stream_slots(
        scope,
        this,
        sink_obj,
        write_fn,
        close_fn,
        abort_fn,
        strat.size_fn,
    ) else {
        return;
    };

    let start_res = if let Some(sf) = start_fn {
        let recv = sink_obj
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let Some(v) = sf.call(scope, recv, &[ctrl.into()]) else {
            return;
        };
        v
    } else {
        v8::undefined(scope).into()
    };

    if let Some(p) = promise_resolve_value(scope, start_res) {
        attach_then_with_data(scope, p, this.into(), on_start_ok_cb, on_start_err_cb);
    }
}

fn ws_get_locked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(writable_is_locked(scope, args.this().into()));
}

fn ws_get_writer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(writer) = writable_writer::create_writer_for_stream(scope, args.this()) {
        rv.set(writer.into());
    }
}

fn ws_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if writable_is_locked(scope, this.into()) {
        if let Some(p) = reject_type_error(scope, "Cannot abort a locked WritableStream.") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = abort_stream(scope, this, args.get(0)) {
        rv.set(p.into());
    }
}

fn ws_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if writable_is_locked(scope, this.into()) {
        if let Some(p) = reject_type_error(scope, "Cannot close a locked WritableStream.") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = enqueue_close(scope, this) {
        rv.set(p.into());
    }
}

/// Install `WritableStream`, `WritableStreamDefaultWriter`, and
/// `WritableStreamDefaultController` into the current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::WritableStream, ws_ctor, 0)
        .getter("locked", ws_get_locked)
        .method("abort", ws_abort, 0)
        .method("close", ws_close, 0)
        .method("getWriter", ws_get_writer, 0)
        .finish();

    writable_writer::install(scope);
}
