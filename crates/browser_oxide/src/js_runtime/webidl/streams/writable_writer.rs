//! Native V8 WHATWG Streams §5.4 `WritableStreamDefaultWriter`,
//! `WritableStreamDefaultController` (wired to Wave 1 native
//! `AbortController`/`AbortSignal`), and GC-safe deferred-Promise helpers
//! (`[promise, resolveFn, rejectFn]` stored in `v8::Private` slots — zero
//! `v8::Global` roots).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use deno_core::v8;

use super::queuing::{
    deferred_promise, make_deferred, reject_deferred as queuing_reject_deferred, reject_type_error,
    resolve_deferred as queuing_resolve_deferred, then_handled,
};
use super::writable::{
    abort_stream, enqueue_close, enqueue_write, error_writable_stream, PRIV_WS_CONTROLLER,
    PRIV_WS_QUEUE_CELLS, PRIV_WS_QUEUE_CHUNKS, PRIV_WS_STORED_ERROR, PRIV_WS_WRITER,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, make_resolved_promise, require_construct_call,
    set_private, throw_type_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Lifecycle phase of a `WritableStream` (WHATWG Streams §5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WritablePhase {
    Writable,
    Erroring,
    Errored,
    Closed,
}

/// Pure-POD Rust state backing `WritableStream` (zero `v8::Global` roots).
pub(super) struct WritableState {
    pub phase: WritablePhase,
    pub locked: bool,
    pub started: bool,
    pub high_water_mark: f64,
    pub queue_total_size: f64,
    pub backpressure: bool,
    pub queue_meta: VecDeque<(f64, bool)>,
    pub in_flight_write: bool,
    pub in_flight_chunk_size: f64,
    pub in_flight_close: bool,
    pub close_requested: bool,
    pub pending_abort: bool,
    pub pending_abort_was_already_erroring: bool,
}

impl WritableState {
    pub(super) fn new(high_water_mark: f64) -> Self {
        Self {
            phase: WritablePhase::Writable,
            locked: false,
            started: false,
            high_water_mark,
            queue_total_size: 0.0,
            backpressure: high_water_mark <= 0.0,
            queue_meta: VecDeque::new(),
            in_flight_write: false,
            in_flight_chunk_size: 0.0,
            in_flight_close: false,
            close_requested: false,
            pending_abort: false,
            pending_abort_was_already_erroring: false,
        }
    }

    pub(super) fn desired_size(&self) -> Option<f64> {
        match self.phase {
            WritablePhase::Errored | WritablePhase::Erroring => None,
            WritablePhase::Closed => Some(0.0),
            WritablePhase::Writable => Some(self.high_water_mark - self.queue_total_size),
        }
    }
}

pub(super) fn clone_ws_state(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Rc<RefCell<WritableState>>> {
    WebIdlStore::clone_rc::<WritableState>(scope, val, InterfaceId::WritableStream)
}

pub(super) fn stored_error_or_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
    fallback: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(err) = get_private(scope, stream, PRIV_WS_STORED_ERROR) {
        return err;
    }
    let msg = v8_str(scope, fallback).unwrap();
    v8::Exception::type_error(scope, msg)
}

const PRIV_WSW_STREAM: &str = "__bo_wsw_stream__";
const PRIV_WSW_READY_PROMISE: &str = "__bo_wsw_ready_p__";
const PRIV_WSW_READY_CELL: &str = "__bo_wsw_ready_c__";
const PRIV_WSW_CLOSED_PROMISE: &str = "__bo_wsw_closed_p__";
const PRIV_WSW_CLOSED_CELL: &str = "__bo_wsw_closed_c__";

const PRIV_WSC_STREAM: &str = "__bo_wsc_stream__";
const PRIV_WSC_ABORT_CTRL: &str = "__bo_wsc_abort_ctrl__";
const PRIV_WSC_SIGNAL: &str = "__bo_wsc_signal__";

struct WritableWriterMarker;
struct WritableControllerMarker;

// ============================================================================
// GC-safe deferred Promise cell `[promise, resolveFn, rejectFn]` (via queuing)
// ============================================================================

/// Allocate a GC-safe deferred Promise stored as a 3-element `v8::Array`
/// `[promise, resolveFn, rejectFn]` (zero `v8::Global`, zero `unsafe`).
pub(super) fn new_deferred<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Promise>, v8::Local<'s, v8::Array>)> {
    let cell = make_deferred(scope)?;
    let p = deferred_promise(scope, cell.into())?;
    Some((p, cell))
}

/// Extract the `v8::Promise` stored at index `0` of a deferred cell.
pub(super) fn deferred_promise_from_cell<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    cell: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    deferred_promise(scope, cell)
}

/// Resolve a deferred cell created by [`new_deferred`].
pub(super) fn resolve_deferred(
    scope: &mut v8::PinScope,
    cell: v8::Local<v8::Value>,
    val: v8::Local<v8::Value>,
) {
    queuing_resolve_deferred(scope, cell, val);
}

/// Reject a deferred cell created by [`new_deferred`], optionally marking the
/// underlying Promise as handled **before** invoking `rejectFn` so V8 does not
/// fire a spurious `PromiseRejectWithNoHandler` for internal spec transitions.
pub(super) fn reject_deferred(
    scope: &mut v8::PinScope,
    cell: v8::Local<v8::Value>,
    reason: v8::Local<v8::Value>,
    mark_handled: bool,
) {
    if mark_handled {
        if let Some(p) = deferred_promise(scope, cell) {
            p.mark_as_handled();
        }
    }
    queuing_reject_deferred(scope, cell, reason, mark_handled);
}

/// Fulfillment trampoline resolving the deferred cell in `args.data()` with `undefined`.
pub(super) fn resolve_undef_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let undef = v8::undefined(scope);
    resolve_deferred(scope, args.data(), undef.into());
}

/// Rejection trampoline forwarding `args.get(0)` to the deferred cell in `args.data()`.
pub(super) fn reject_fwd_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    reject_deferred(scope, args.data(), args.get(0), false);
}

/// Retrieve `(chunks, cells)` queue arrays stored on `stream`.
pub(super) fn get_queue_arrays<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<(v8::Local<'s, v8::Array>, v8::Local<'s, v8::Array>)> {
    let c = get_private(scope, stream, PRIV_WS_QUEUE_CHUNKS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())?;
    let r = get_private(scope, stream, PRIV_WS_QUEUE_CELLS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())?;
    Some((c, r))
}

/// Reject and clear all queued write/close requests on `stream`.
pub(super) fn reject_all_queued(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) {
    if let Some(rc) = clone_ws_state(scope, stream.into()) {
        let mut st = rc.borrow_mut();
        st.queue_meta.clear();
        st.queue_total_size = 0.0;
    }
    let Some((chunks, cells)) = get_queue_arrays(scope, stream) else {
        return;
    };
    for i in 0..cells.length() {
        if let Some(cell) = cells.get_index(scope, i) {
            reject_deferred(scope, cell, reason, true);
        }
    }
    if let Some(lk) = v8_str(scope, "length") {
        let zero = v8::Integer::new_from_unsigned(scope, 0);
        let _ = chunks.set(scope, lk.into(), zero.into());
        let _ = cells.set(scope, lk.into(), zero.into());
    }
}

// ============================================================================
// WritableStreamDefaultController + native Wave 1 AbortSignal
// ============================================================================

/// Allocate a `WritableStreamDefaultController` linked to `stream` with a
/// genuine Wave 1 native `AbortController`/`AbortSignal`.
pub(super) fn create_controller_with_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ctrl = WebIdlStore::new_instance(
        scope,
        InterfaceId::WritableStreamDefaultController,
        WritableControllerMarker,
    )?;
    set_private(scope, ctrl, PRIV_WSC_STREAM, stream.into());
    if let Some(ac_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::AbortController) {
        if let Some(ac) = ac_ctor.new_instance(scope, &[]) {
            set_private(scope, ctrl, PRIV_WSC_ABORT_CTRL, ac.into());
            if let Some(sig) = get_prop(scope, ac, "signal") {
                set_private(scope, ctrl, PRIV_WSC_SIGNAL, sig);
            }
        }
    }
    Some(ctrl)
}

/// Abort `stream`'s `WritableStreamDefaultController.signal` with `reason`.
pub(super) fn abort_controller_signal(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) {
    let Some(ctrl) = get_private(scope, stream, PRIV_WS_CONTROLLER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(ac) = get_private(scope, ctrl, PRIV_WSC_ABORT_CTRL)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(abort_fn) =
        get_prop(scope, ac, "abort").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = abort_fn.call(tc, ac.into(), &[reason]);
}

fn wsc_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'WritableStreamDefaultController': Illegal constructor",
    );
}

fn wsc_get_signal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(sig) = get_private(scope, args.this(), PRIV_WSC_SIGNAL) {
        rv.set(sig);
    }
}

fn wsc_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(sv) = get_private(scope, args.this(), PRIV_WSC_STREAM) {
        if let Ok(stream) = v8::Local::<v8::Object>::try_from(sv) {
            error_writable_stream(scope, stream, args.get(0));
        }
    }
}

// ============================================================================
// WritableStreamDefaultWriter state transitions
// ============================================================================

fn writer_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, writer, PRIV_WSW_STREAM)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn stream_writer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, stream, PRIV_WS_WRITER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn set_ready_resolved(scope: &mut v8::PinScope, writer: v8::Local<v8::Object>) {
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        set_private(scope, writer, PRIV_WSW_READY_PROMISE, p.into());
    }
    delete_private(scope, writer, PRIV_WSW_READY_CELL);
}

fn set_ready_pending(scope: &mut v8::PinScope, writer: v8::Local<v8::Object>) {
    if let Some((p, cell)) = new_deferred(scope) {
        set_private(scope, writer, PRIV_WSW_READY_PROMISE, p.into());
        set_private(scope, writer, PRIV_WSW_READY_CELL, cell.into());
    }
}

fn make_handled_rejected_promise<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reason: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let p = resolver.get_promise(scope);
    p.mark_as_handled();
    resolver.reject(scope, reason);
    Some(p)
}

fn set_ready_rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    if let Some(cell) = get_private(scope, writer, PRIV_WSW_READY_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, writer, PRIV_WSW_READY_CELL);
        reject_deferred(scope, cell.into(), reason, true);
        return;
    }
    if let Some(p) = make_handled_rejected_promise(scope, reason) {
        set_private(scope, writer, PRIV_WSW_READY_PROMISE, p.into());
    }
}

fn set_closed_pending(scope: &mut v8::PinScope, writer: v8::Local<v8::Object>) {
    if let Some((cp, cell)) = new_deferred(scope) {
        set_private(scope, writer, PRIV_WSW_CLOSED_PROMISE, cp.into());
        set_private(scope, writer, PRIV_WSW_CLOSED_CELL, cell.into());
    }
}

/// Shift and return element `0` from a `v8::Array`.
pub(super) fn array_shift<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    arr: v8::Local<'s, v8::Array>,
) -> Option<v8::Local<'s, v8::Value>> {
    let len = arr.length();
    if len == 0 {
        return None;
    }
    let first = arr.get_index(scope, 0)?;
    for i in 1..len {
        if let Some(v) = arr.get_index(scope, i) {
            arr.set_index(scope, i - 1, v);
        }
    }
    if let Some(lk) = v8_str(scope, "length") {
        let new_len = v8::Integer::new_from_unsigned(scope, len - 1);
        let _ = arr.set(scope, lk.into(), new_len.into());
    }
    Some(first)
}

/// Push `val` to the end of a `v8::Array`.
pub(super) fn array_push(
    scope: &mut v8::PinScope,
    arr: v8::Local<v8::Array>,
    val: v8::Local<v8::Value>,
) {
    let idx = arr.length();
    arr.set_index(scope, idx, val);
}

/// Chain `(ok_cb, err_cb)` with `data` onto `promise` (marked handled).
pub(super) fn attach_then_with_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    promise: v8::Local<'s, v8::Promise>,
    data: v8::Local<'s, v8::Value>,
    ok_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    err_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(ok_f), Some(err_f)) = (
        v8::Function::builder(ok_cb)
            .length(1)
            .data(data)
            .build(scope),
        v8::Function::builder(err_cb)
            .length(1)
            .data(data)
            .build(scope),
    ) {
        then_handled(scope, promise, ok_f, err_f);
    }
}

fn init_writer_on_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    writer: v8::Local<'s, v8::Object>,
    stream: v8::Local<'s, v8::Object>,
) -> bool {
    let Some(rc) = clone_ws_state(scope, stream.into()) else {
        throw_type_error(scope, "Parameter 1 is not of type 'WritableStream'.");
        return false;
    };
    let (locked, phase, backpressure) = {
        let mut st = rc.borrow_mut();
        if st.locked {
            (true, st.phase, st.backpressure)
        } else {
            st.locked = true;
            (false, st.phase, st.backpressure)
        }
    };
    if locked {
        throw_type_error(scope, "WritableStream is locked to a writer.");
        return false;
    }

    set_private(scope, writer, PRIV_WSW_STREAM, stream.into());
    set_private(scope, stream, PRIV_WS_WRITER, writer.into());

    match phase {
        WritablePhase::Writable => {
            if backpressure {
                set_ready_pending(scope, writer);
            } else {
                set_ready_resolved(scope, writer);
            }
            set_closed_pending(scope, writer);
        }
        WritablePhase::Erroring => {
            let err = stored_error_or_type_error(scope, stream, "WritableStream erroring");
            set_ready_rejected(scope, writer, err);
            set_closed_pending(scope, writer);
        }
        WritablePhase::Closed => {
            set_ready_resolved(scope, writer);
            let undef = v8::undefined(scope);
            if let Some(cp) = make_resolved_promise(scope, undef.into()) {
                set_private(scope, writer, PRIV_WSW_CLOSED_PROMISE, cp.into());
            }
            delete_private(scope, writer, PRIV_WSW_CLOSED_CELL);
        }
        WritablePhase::Errored => {
            let err = stored_error_or_type_error(scope, stream, "WritableStream errored");
            set_ready_rejected(scope, writer, err);
            if let Some(cp) = make_handled_rejected_promise(scope, err) {
                set_private(scope, writer, PRIV_WSW_CLOSED_PROMISE, cp.into());
            }
            delete_private(scope, writer, PRIV_WSW_CLOSED_CELL);
        }
    }
    true
}

/// Allocate and attach a `WritableStreamDefaultWriter` to `stream`.
pub(super) fn create_writer_for_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let writer = WebIdlStore::new_instance(
        scope,
        InterfaceId::WritableStreamDefaultWriter,
        WritableWriterMarker,
    )?;
    if !init_writer_on_stream(scope, writer, stream) {
        return None;
    }
    Some(writer)
}

/// Notify active writer when `stream` backpressure toggles.
pub(super) fn on_backpressure_change(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    backpressure: bool,
) {
    let Some(writer) = stream_writer(scope, stream) else {
        return;
    };
    if backpressure {
        set_ready_pending(scope, writer);
    } else if let Some(cell) = get_private(scope, writer, PRIV_WSW_READY_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, writer, PRIV_WSW_READY_CELL);
        let undef = v8::undefined(scope);
        resolve_deferred(scope, cell.into(), undef.into());
    } else {
        set_ready_resolved(scope, writer);
    }
}

/// Notify active writer when `stream` enters `Erroring` (rejects `ready`).
pub(super) fn on_stream_erroring<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    if let Some(writer) = stream_writer(scope, stream) {
        set_ready_rejected(scope, writer, reason);
    }
}

/// Notify active writer when `stream` reaches `Errored` (rejects `ready` + `closed`).
pub(super) fn on_stream_errored<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    let Some(writer) = stream_writer(scope, stream) else {
        return;
    };
    set_ready_rejected(scope, writer, reason);
    if let Some(cell) = get_private(scope, writer, PRIV_WSW_CLOSED_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, writer, PRIV_WSW_CLOSED_CELL);
        reject_deferred(scope, cell.into(), reason, true);
        return;
    }
    if let Some(cp) = make_handled_rejected_promise(scope, reason) {
        set_private(scope, writer, PRIV_WSW_CLOSED_PROMISE, cp.into());
    }
}

/// Notify active writer when `stream` reaches `Closed` (resolves `closed` + `ready`).
pub(super) fn on_stream_closed(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    let Some(writer) = stream_writer(scope, stream) else {
        return;
    };
    let undef = v8::undefined(scope);
    if let Some(cell) = get_private(scope, writer, PRIV_WSW_READY_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, writer, PRIV_WSW_READY_CELL);
        resolve_deferred(scope, cell.into(), undef.into());
    }
    if let Some(cell) = get_private(scope, writer, PRIV_WSW_CLOSED_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, writer, PRIV_WSW_CLOSED_CELL);
        resolve_deferred(scope, cell.into(), undef.into());
    }
}

// ============================================================================
// WritableStreamDefaultWriter WebIDL callbacks
// ============================================================================

fn wsw_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "WritableStreamDefaultWriter") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'WritableStreamDefaultWriter': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(stream_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to construct 'WritableStreamDefaultWriter': parameter 1 is not of type 'WritableStream'.",
        );
        return;
    };
    let this = args.this();
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::WritableStreamDefaultWriter,
        WritableWriterMarker,
    );
    let _ = init_writer_on_stream(scope, this, stream_obj);
}

fn wsw_get_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = get_private(scope, args.this(), PRIV_WSW_CLOSED_PROMISE) {
        rv.set(p);
    }
}

fn wsw_get_ready<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = get_private(scope, args.this(), PRIV_WSW_READY_PROMISE) {
        rv.set(p);
    }
}

fn wsw_get_desired_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = writer_stream(scope, args.this()) else {
        throw_type_error(
            scope,
            "Cannot read 'desiredSize' on a released WritableStreamDefaultWriter.",
        );
        return;
    };
    let desired = clone_ws_state(scope, stream.into()).and_then(|rc| rc.borrow().desired_size());
    match desired {
        Some(n) => rv.set_double(n),
        None => rv.set_null(),
    }
}

fn wsw_write<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = writer_stream(scope, args.this()) else {
        if let Some(p) = reject_type_error(
            scope,
            "Cannot write to a released WritableStreamDefaultWriter.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    if let Some(p) = enqueue_write(scope, stream, args.get(0)) {
        rv.set(p.into());
    }
}

fn wsw_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = writer_stream(scope, args.this()) else {
        if let Some(p) = reject_type_error(
            scope,
            "Cannot close a released WritableStreamDefaultWriter.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    if let Some(p) = enqueue_close(scope, stream) {
        rv.set(p.into());
    }
}

fn wsw_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = writer_stream(scope, args.this()) else {
        if let Some(p) = reject_type_error(
            scope,
            "Cannot abort a released WritableStreamDefaultWriter.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    if let Some(p) = abort_stream(scope, stream, args.get(0)) {
        rv.set(p.into());
    }
}

fn wsw_release_lock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(stream) = writer_stream(scope, this) else {
        return;
    };
    if let Some(rc) = clone_ws_state(scope, stream.into()) {
        rc.borrow_mut().locked = false;
    }
    delete_private(scope, stream, PRIV_WS_WRITER);
    delete_private(scope, this, PRIV_WSW_STREAM);

    let msg = v8_str(
        scope,
        "This writable stream writer has been released and cannot be used to monitor the stream's state.",
    )
    .unwrap();
    let err = v8::Exception::type_error(scope, msg);

    set_ready_rejected(scope, this, err);
    if let Some(cell) = get_private(scope, this, PRIV_WSW_CLOSED_CELL)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        delete_private(scope, this, PRIV_WSW_CLOSED_CELL);
        reject_deferred(scope, cell.into(), err, true);
        return;
    }
    if let Some(cp) = make_handled_rejected_promise(scope, err) {
        set_private(scope, this, PRIV_WSW_CLOSED_PROMISE, cp.into());
    }
}

/// Install `WritableStreamDefaultWriter` and `WritableStreamDefaultController`
/// into the current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::WritableStreamDefaultWriter, wsw_ctor, 1)
        .getter("closed", wsw_get_closed)
        .getter("desiredSize", wsw_get_desired_size)
        .getter("ready", wsw_get_ready)
        .method("abort", wsw_abort, 0)
        .method("close", wsw_close, 0)
        .method("releaseLock", wsw_release_lock, 0)
        .method("write", wsw_write, 0)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::WritableStreamDefaultController,
        wsc_ctor,
        0,
    )
    .getter("signal", wsc_get_signal)
    .method("error", wsc_error, 0)
    .finish();
}
