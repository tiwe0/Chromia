//! Core state, internal queue/pull algorithms, and `pub(crate)` inter-stream
//! API for native V8 WHATWG `ReadableStream` (`[Exposed=(Window,Worker)]`).
//!
//! All JS-facing references live in `v8::Private` slots (zero `v8::Global`) so
//! V8's GC traces and collects cyclic graphs cleanly. Every `RefCell` borrow is
//! dropped before invoking any JS callback or Promise settlement.

use super::queuing::{
    make_read_result, measure_chunk_size, promise_resolve_value, reject_deferred, resolve_deferred,
    then_handled,
};
use super::{readable_byob, readable_ctor, readable_reader};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise, set_private,
    throw_type_error,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

pub(super) const PRIV_RS_CONTROLLER: &str = "__bo_rs_controller__";
pub(super) const PRIV_RS_READER: &str = "__bo_rs_reader__";
pub(super) const PRIV_RS_STORED_ERROR: &str = "__bo_rs_stored_error__";
pub(super) const PRIV_RS_QUEUE: &str = "__bo_rs_queue__";
pub(super) const PRIV_RS_READ_REQS: &str = "__bo_rs_read_reqs__";
pub(super) const PRIV_RS_SOURCE_OBJ: &str = "__bo_rs_source_obj__";
pub(super) const PRIV_RS_PULL_FN: &str = "__bo_rs_pull_fn__";
pub(super) const PRIV_RS_CANCEL_FN: &str = "__bo_rs_cancel_fn__";
pub(super) const PRIV_RS_SIZE_FN: &str = "__bo_rs_size_fn__";

pub(super) const PRIV_CTL_STREAM: &str = "__bo_ctl_stream__";
pub(super) const PRIV_CTL_BYOB_REQ: &str = "__bo_ctl_byob_req__";
pub(super) const PRIV_RDR_STREAM: &str = "__bo_rdr_stream__";
pub(super) const PRIV_RDR_CLOSED_DEFERRED: &str = "__bo_rdr_closed_deferred__";
pub(super) const PRIV_RDR_CLOSED_PROMISE: &str = "__bo_rdr_closed_promise__";
pub(super) const PRIV_BYOB_CONTROLLER: &str = "__bo_byob_controller__";
pub(super) const PRIV_BYOB_VIEW: &str = "__bo_byob_view__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StreamState {
    Readable,
    Closed,
    Errored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReaderKind {
    None,
    Default,
    Byob,
}

/// Pure-POD Rust state backing a native `ReadableStream` (zero `v8::Global`).
pub(super) struct ReadableStreamState {
    pub(super) state: StreamState,
    pub(super) is_byte_stream: bool,
    pub(super) disturbed: bool,
    pub(super) reader_kind: ReaderKind,
    pub(super) close_requested: bool,
    pub(super) started: bool,
    pub(super) pulling: bool,
    pub(super) pull_again: bool,
    pub(super) high_water_mark: f64,
    pub(super) auto_allocate_chunk_size: Option<usize>,
    pub(super) chunk_head: u32,
    pub(super) chunk_tail: u32,
    pub(super) queue_sizes: VecDeque<f64>,
    pub(super) queue_total_size: f64,
    pub(super) byte_queue: VecDeque<u8>,
    pub(super) read_head: u32,
    pub(super) read_tail: u32,
}

impl ReadableStreamState {
    pub(super) fn new(
        is_byte_stream: bool,
        high_water_mark: f64,
        auto_allocate_chunk_size: Option<usize>,
        started: bool,
    ) -> Self {
        Self {
            state: StreamState::Readable,
            is_byte_stream,
            disturbed: false,
            reader_kind: ReaderKind::None,
            close_requested: false,
            started,
            pulling: false,
            pull_again: false,
            high_water_mark,
            auto_allocate_chunk_size,
            chunk_head: 0,
            chunk_tail: 0,
            queue_sizes: VecDeque::new(),
            queue_total_size: 0.0,
            byte_queue: VecDeque::new(),
            read_head: 0,
            read_tail: 0,
        }
    }

    pub(super) fn pending_read_count(&self) -> u32 {
        self.read_tail.saturating_sub(self.read_head)
    }

    pub(super) fn desired_size(&self) -> Option<f64> {
        match self.state {
            StreamState::Errored => None,
            StreamState::Closed => Some(0.0),
            StreamState::Readable => Some(self.high_water_mark - self.queue_total_size),
        }
    }
}

/// Unit state for `ReadableStreamDefaultController` and `ReadableByteStreamController`.
pub(super) struct ControllerTag;

// ---------------------------------------------------------------------------
// Internal slot & queue helpers shared across readable_*.rs
// ---------------------------------------------------------------------------

pub(super) fn get_stream_state(
    scope: &v8::PinScope,
    stream: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<ReadableStreamState>>> {
    WebIdlStore::clone_rc::<ReadableStreamState>(scope, stream.into(), InterfaceId::ReadableStream)
}

pub(super) fn get_private_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let val = get_private(scope, obj, key)?;
    v8::Local::<v8::Object>::try_from(val).ok()
}

pub(super) fn get_private_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Option<v8::Local<'s, v8::Map>> {
    let val = get_private(scope, obj, key)?;
    v8::Local::<v8::Map>::try_from(val).ok()
}

pub(super) fn push_read_req(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    entry: v8::Local<v8::Value>,
) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let idx = {
        let mut s = rc.borrow_mut();
        let i = s.read_tail;
        s.read_tail = s.read_tail.wrapping_add(1);
        i
    };
    if let Some(map) = get_private_map(scope, stream, PRIV_RS_READ_REQS) {
        let k = v8::Integer::new_from_unsigned(scope, idx);
        let _ = map.set(scope, k.into(), entry);
    }
}

pub(super) fn pop_read_req<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rc = get_stream_state(scope, stream)?;
    let idx = {
        let mut s = rc.borrow_mut();
        if s.read_head == s.read_tail {
            return None;
        }
        let i = s.read_head;
        s.read_head = s.read_head.wrapping_add(1);
        i
    };
    let map = get_private_map(scope, stream, PRIV_RS_READ_REQS)?;
    let k = v8::Integer::new_from_unsigned(scope, idx);
    let val = map.get(scope, k.into());
    let _ = map.delete(scope, k.into());
    val
}

pub(super) fn peek_read_req<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rc = get_stream_state(scope, stream)?;
    let idx = {
        let s = rc.borrow();
        if s.read_head == s.read_tail {
            return None;
        }
        s.read_head
    };
    let map = get_private_map(scope, stream, PRIV_RS_READ_REQS)?;
    let k = v8::Integer::new_from_unsigned(scope, idx);
    map.get(scope, k.into())
}

pub(super) fn shift_chunk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Value>> {
    let rc = get_stream_state(scope, stream)?;
    let idx = {
        let mut s = rc.borrow_mut();
        let sz = s.queue_sizes.pop_front()?;
        let i = s.chunk_head;
        s.chunk_head = s.chunk_head.wrapping_add(1);
        if s.queue_sizes.is_empty() {
            s.queue_total_size = 0.0;
        } else {
            s.queue_total_size = (s.queue_total_size - sz).max(0.0);
        }
        i
    };
    let map = get_private_map(scope, stream, PRIV_RS_QUEUE)?;
    let k = v8::Integer::new_from_unsigned(scope, idx);
    let val = map.get(scope, k.into());
    let _ = map.delete(scope, k.into());
    val
}

fn push_chunk(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    chunk: v8::Local<v8::Value>,
    size: f64,
) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let idx = {
        let mut s = rc.borrow_mut();
        let i = s.chunk_tail;
        s.chunk_tail = s.chunk_tail.wrapping_add(1);
        s.queue_sizes.push_back(size);
        s.queue_total_size += size;
        i
    };
    if let Some(map) = get_private_map(scope, stream, PRIV_RS_QUEUE) {
        let k = v8::Integer::new_from_unsigned(scope, idx);
        let _ = map.set(scope, k.into(), chunk);
    }
}

fn clear_source_and_queue(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    if let Some(rc) = get_stream_state(scope, stream) {
        let mut s = rc.borrow_mut();
        s.queue_sizes.clear();
        s.queue_total_size = 0.0;
        s.byte_queue.clear();
        s.chunk_head = 0;
        s.chunk_tail = 0;
    }
    if let Some(map) = get_private_map(scope, stream, PRIV_RS_QUEUE) {
        map.clear();
    }
    delete_private(scope, stream, PRIV_RS_SOURCE_OBJ);
    delete_private(scope, stream, PRIV_RS_PULL_FN);
    delete_private(scope, stream, PRIV_RS_CANCEL_FN);
    delete_private(scope, stream, PRIV_RS_SIZE_FN);
}

pub(super) fn resolve_reader_closed(scope: &mut v8::PinScope, reader: v8::Local<v8::Object>) {
    if let Some(def) = get_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED) {
        delete_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED);
        let undef = v8::undefined(scope).into();
        resolve_deferred(scope, def, undef);
    }
}

pub(super) fn reject_reader_closed(
    scope: &mut v8::PinScope,
    reader: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) {
    if let Some(def) = get_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED) {
        delete_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED);
        reject_deferred(scope, def, reason, true);
    }
}

pub(super) fn reject_all_pending_reads(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) {
    while let Some(entry) = pop_read_req(scope, stream) {
        reject_deferred(scope, entry, reason, false);
    }
}

pub(super) fn close_stream_now(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let reader_kind = {
        let mut s = rc.borrow_mut();
        if s.state != StreamState::Readable {
            return;
        }
        s.state = StreamState::Closed;
        s.reader_kind
    };
    clear_source_and_queue(scope, stream);

    if let Some(reader) = get_private_obj(scope, stream, PRIV_RS_READER) {
        resolve_reader_closed(scope, reader);
    }

    // Per WHATWG Streams §4.10.3, closing with a DefaultReader resolves all
    // pending reads immediately; with a BYOBReader, `byobRequest.respond(0)`
    // settles the active pull-into.
    if reader_kind != ReaderKind::Byob {
        while let Some(entry) = pop_read_req(scope, stream) {
            let undef = v8::undefined(scope).into();
            let res = make_read_result(scope, undef, true);
            resolve_deferred(scope, entry, res.into());
        }
    }
}

// ---------------------------------------------------------------------------
// Pull-if-needed microtask driver
// ---------------------------------------------------------------------------

fn on_pull_fulfilled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let again = {
        let mut s = rc.borrow_mut();
        s.pulling = false;
        let a = s.pull_again;
        s.pull_again = false;
        a
    };
    if again {
        call_pull_if_needed(scope, stream);
    }
}

fn on_pull_rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(rc) = get_stream_state(scope, stream) {
        let mut s = rc.borrow_mut();
        s.pulling = false;
        s.pull_again = false;
    }
    readable_error(scope, stream, args.get(0));
}

pub(super) fn call_pull_if_needed(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let is_byte = {
        let mut s = rc.borrow_mut();
        if s.state != StreamState::Readable || s.close_requested || !s.started {
            return;
        }
        let need = (s.reader_kind != ReaderKind::None && s.pending_read_count() > 0)
            || (s.high_water_mark - s.queue_total_size > 0.0);
        if !need {
            return;
        }
        if s.pulling {
            s.pull_again = true;
            return;
        }
        s.pulling = true;
        s.pull_again = false;
        s.is_byte_stream
    };

    let pull_fn = get_private(scope, stream, PRIV_RS_PULL_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let Some(pull_fn) = pull_fn else {
        rc.borrow_mut().pulling = false;
        return;
    };

    if is_byte {
        readable_byob::ensure_auto_allocate_byob_request(scope, stream);
    }

    let src = get_private(scope, stream, PRIV_RS_SOURCE_OBJ)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let Some(ctl) = get_private_obj(scope, stream, PRIV_RS_CONTROLLER) else {
        rc.borrow_mut().pulling = false;
        return;
    };

    let pull_res = {
        v8::tc_scope!(let tc, scope);
        match pull_fn.call(tc, src, &[ctl.into()]) {
            Some(v) => Ok(v),
            None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
        }
    };

    match pull_res {
        Err(ex) => {
            rc.borrow_mut().pulling = false;
            readable_error(scope, stream, ex);
        }
        Ok(val) => {
            if let Some(p) = promise_resolve_value(scope, val) {
                if let (Some(ok), Some(err)) = (
                    v8::Function::builder(on_pull_fulfilled)
                        .data(stream.into())
                        .build(scope),
                    v8::Function::builder(on_pull_rejected)
                        .data(stream.into())
                        .build(scope),
                ) {
                    then_handled(scope, p, ok, err);
                }
            } else {
                rc.borrow_mut().pulling = false;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// pub(crate) API for TransformStream, CompressionStream, Fetch, and tee()
// ---------------------------------------------------------------------------

pub(crate) fn new_internal_readable_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    pull_fn: Option<v8::Local<v8::Function>>,
    cancel_fn: Option<v8::Local<v8::Function>>,
    high_water_mark: f64,
    size_fn: Option<v8::Local<v8::Function>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(ReadableStreamState::new(
        false,
        high_water_mark,
        None,
        true,
    )));
    let stream = WebIdlStore::new_instance(scope, InterfaceId::ReadableStream, state)?;
    let ctl = WebIdlStore::new_instance(
        scope,
        InterfaceId::ReadableStreamDefaultController,
        ControllerTag,
    )?;
    set_private(scope, stream, PRIV_RS_CONTROLLER, ctl.into());
    set_private(scope, ctl, PRIV_CTL_STREAM, stream.into());
    let qmap = v8::Map::new(scope);
    let rmap = v8::Map::new(scope);
    set_private(scope, stream, PRIV_RS_QUEUE, qmap.into());
    set_private(scope, stream, PRIV_RS_READ_REQS, rmap.into());
    if let Some(f) = pull_fn {
        set_private(scope, stream, PRIV_RS_PULL_FN, f.into());
    }
    if let Some(f) = cancel_fn {
        set_private(scope, stream, PRIV_RS_CANCEL_FN, f.into());
    }
    if let Some(f) = size_fn {
        set_private(scope, stream, PRIV_RS_SIZE_FN, f.into());
    }
    Some(stream)
}

pub(crate) fn readable_desired_size(
    scope: &v8::PinScope,
    stream: v8::Local<v8::Object>,
) -> Option<f64> {
    let rc = get_stream_state(scope, stream)?;
    let res = rc.borrow().desired_size();
    res
}

pub(crate) fn readable_enqueue(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    chunk: v8::Local<v8::Value>,
) -> Result<(), ()> {
    let Some(rc) = get_stream_state(scope, stream) else {
        throw_type_error(scope, "Illegal invocation");
        return Err(());
    };
    let (can_enqueue, has_pending) = {
        let s = rc.borrow();
        (
            s.state == StreamState::Readable && !s.close_requested,
            s.reader_kind == ReaderKind::Default && s.pending_read_count() > 0,
        )
    };
    if !can_enqueue {
        throw_type_error(scope, "Cannot enqueue into a closed or errored stream.");
        return Err(());
    }

    if has_pending {
        if let Some(entry) = pop_read_req(scope, stream) {
            let res = make_read_result(scope, chunk, false);
            resolve_deferred(scope, entry, res.into());
            call_pull_if_needed(scope, stream);
            return Ok(());
        }
    }

    let size_fn = get_private(scope, stream, PRIV_RS_SIZE_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let size_res = {
        v8::tc_scope!(let tc, scope);
        match measure_chunk_size(tc, size_fn, chunk) {
            Ok(sz) => Ok(sz),
            Err(()) => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
        }
    };
    match size_res {
        Ok(sz) => {
            push_chunk(scope, stream, chunk, sz);
            call_pull_if_needed(scope, stream);
            Ok(())
        }
        Err(ex) => {
            readable_error(scope, stream, ex);
            scope.throw_exception(ex);
            Err(())
        }
    }
}

pub(crate) fn readable_close(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
) -> Result<(), ()> {
    let Some(rc) = get_stream_state(scope, stream) else {
        throw_type_error(scope, "Illegal invocation");
        return Err(());
    };
    let close_now = {
        let mut s = rc.borrow_mut();
        if s.state != StreamState::Readable || s.close_requested {
            drop(s);
            throw_type_error(scope, "Cannot close a non-readable or closing stream.");
            return Err(());
        }
        s.close_requested = true;
        s.queue_sizes.is_empty() && s.byte_queue.is_empty()
    };
    if close_now {
        close_stream_now(scope, stream);
    }
    Ok(())
}

pub(crate) fn readable_error(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    {
        let mut s = rc.borrow_mut();
        if s.state != StreamState::Readable {
            return;
        }
        s.state = StreamState::Errored;
    }
    set_private(scope, stream, PRIV_RS_STORED_ERROR, reason);
    readable_byob::invalidate_byob_request(scope, stream);
    clear_source_and_queue(scope, stream);
    reject_all_pending_reads(scope, stream, reason);
    if let Some(reader) = get_private_obj(scope, stream, PRIV_RS_READER) {
        reject_reader_closed(scope, reader, reason);
    }
}

pub(crate) fn readable_is_locked(scope: &v8::PinScope, stream: v8::Local<v8::Object>) -> bool {
    get_stream_state(scope, stream).is_some_and(|rc| rc.borrow().reader_kind != ReaderKind::None)
}

fn return_undefined_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::undefined(scope).into());
}

pub(crate) fn readable_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let rc = get_stream_state(scope, stream)?;
    let cur = {
        let mut s = rc.borrow_mut();
        s.disturbed = true;
        s.state
    };
    match cur {
        StreamState::Closed => {
            let undef = v8::undefined(scope).into();
            make_resolved_promise(scope, undef)
        }
        StreamState::Errored => {
            let err = get_private(scope, stream, PRIV_RS_STORED_ERROR)
                .unwrap_or_else(|| v8::undefined(scope).into());
            make_rejected_promise(scope, err)
        }
        StreamState::Readable => {
            let src = get_private(scope, stream, PRIV_RS_SOURCE_OBJ)
                .unwrap_or_else(|| v8::undefined(scope).into());
            let cancel_fn = get_private(scope, stream, PRIV_RS_CANCEL_FN)
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
            readable_byob::invalidate_byob_request(scope, stream);
            close_stream_now(scope, stream);
            // Resolve any remaining BYOB reads with `{ value: undefined, done: true }`.
            while let Some(entry) = pop_read_req(scope, stream) {
                let undef = v8::undefined(scope).into();
                let res = make_read_result(scope, undef, true);
                resolve_deferred(scope, entry, res.into());
            }
            let Some(cf) = cancel_fn else {
                let undef = v8::undefined(scope).into();
                return make_resolved_promise(scope, undef);
            };
            let call_res = {
                v8::tc_scope!(let tc, scope);
                match cf.call(tc, src, &[reason]) {
                    Some(v) => Ok(v),
                    None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
                }
            };
            match call_res {
                Err(ex) => make_rejected_promise(scope, ex),
                Ok(v) => {
                    let p = promise_resolve_value(scope, v)?;
                    let map_undef = v8::Function::builder(return_undefined_cb).build(scope)?;
                    p.then(scope, map_undef)
                }
            }
        }
    }
}

/// Install all 6 Readable Stream interfaces into the current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    readable_ctor::install(scope);
    readable_reader::install(scope);
    readable_byob::install(scope);
}
