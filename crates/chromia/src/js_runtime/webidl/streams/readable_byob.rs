//! Native V8 WHATWG Streams §4.10–4.11 byte stream interfaces:
//! `ReadableByteStreamController`, `ReadableStreamBYOBRequest`, and
//! `ReadableStreamBYOBReader` (`[Exposed=(Window,Worker)]`, zero `unsafe`).

use super::queuing::{
    deferred_promise, make_deferred, make_read_result, make_uint8_array, reject_type_error,
    resolve_deferred,
};
use super::readable::{
    call_pull_if_needed, close_stream_now, get_private_obj, get_stream_state, peek_read_req,
    pop_read_req, push_read_req, readable_cancel, readable_desired_size, readable_error,
    ReaderKind, StreamState, PRIV_BYOB_CONTROLLER, PRIV_BYOB_VIEW, PRIV_CTL_BYOB_REQ,
    PRIV_CTL_STREAM, PRIV_RDR_CLOSED_PROMISE, PRIV_RDR_STREAM, PRIV_RS_CONTROLLER, PRIV_RS_READER,
    PRIV_RS_STORED_ERROR,
};
use super::readable_reader::{init_reader_closed_promise, release_reader_lock};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise,
    require_construct_call, set_private, throw_range_error, throw_type_error, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

struct ByobReaderTag;
struct ByobRequestTag;

/// Identified `ArrayBufferView` subtype + byte element size.
#[derive(Debug, Clone, Copy)]
enum ViewKind {
    Uint8,
    Int8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
    DataView,
}

impl ViewKind {
    fn from_view(view: v8::Local<v8::ArrayBufferView>) -> Self {
        let v: v8::Local<v8::Value> = view.into();
        if v.is_uint8_array() {
            Self::Uint8
        } else if v.is_int8_array() {
            Self::Int8
        } else if v.is_uint8_clamped_array() {
            Self::Uint8Clamped
        } else if v.is_int16_array() {
            Self::Int16
        } else if v.is_uint16_array() {
            Self::Uint16
        } else if v.is_int32_array() {
            Self::Int32
        } else if v.is_uint32_array() {
            Self::Uint32
        } else if v.is_float32_array() {
            Self::Float32
        } else if v.is_float64_array() {
            Self::Float64
        } else if v.is_big_int64_array() {
            Self::BigInt64
        } else if v.is_big_uint64_array() {
            Self::BigUint64
        } else {
            Self::DataView
        }
    }

    fn element_size(self) -> usize {
        match self {
            Self::Uint8 | Self::Int8 | Self::Uint8Clamped | Self::DataView => 1,
            Self::Int16 | Self::Uint16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    fn make_view<'s>(
        self,
        scope: &mut v8::PinScope<'s, '_>,
        bytes: Vec<u8>,
    ) -> Option<v8::Local<'s, v8::Value>> {
        let len = bytes.len();
        let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        let ab = v8::ArrayBuffer::with_backing_store(scope, &store);
        let elems = len / self.element_size();
        match self {
            Self::Uint8 => v8::Uint8Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Int8 => v8::Int8Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Uint8Clamped => v8::Uint8ClampedArray::new(scope, ab, 0, elems).map(Into::into),
            Self::Int16 => v8::Int16Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Uint16 => v8::Uint16Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Int32 => v8::Int32Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Uint32 => v8::Uint32Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Float32 => v8::Float32Array::new(scope, ab, 0, elems).map(Into::into),
            Self::Float64 => v8::Float64Array::new(scope, ab, 0, elems).map(Into::into),
            Self::BigInt64 => v8::BigInt64Array::new(scope, ab, 0, elems).map(Into::into),
            Self::BigUint64 => v8::BigUint64Array::new(scope, ab, 0, elems).map(Into::into),
            Self::DataView => Some(v8::DataView::new(scope, ab, 0, len).into()),
        }
    }
}

/// Extract the target `ArrayBufferView` from a pending BYOB read tuple
/// `[promise, resolve, reject, targetView]`.
fn byob_entry_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    entry: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::ArrayBufferView>> {
    let arr = v8::Local::<v8::Array>::try_from(entry).ok()?;
    let vval = arr.get_index(scope, 3)?;
    v8::Local::<v8::ArrayBufferView>::try_from(vval).ok()
}

pub(super) fn invalidate_byob_request(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    if let Some(ctl) = get_private_obj(scope, stream, PRIV_RS_CONTROLLER) {
        if let Some(req) = get_private_obj(scope, ctl, PRIV_CTL_BYOB_REQ) {
            delete_private(scope, req, PRIV_BYOB_VIEW);
            delete_private(scope, req, PRIV_BYOB_CONTROLLER);
        }
        delete_private(scope, ctl, PRIV_CTL_BYOB_REQ);
    }
}

fn make_byob_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctl: v8::Local<v8::Object>,
    byte_len: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let view = make_uint8_array(scope, &vec![0u8; byte_len])?;
    let req = WebIdlStore::new_instance(
        scope,
        InterfaceId::ReadableStreamByobRequest,
        ByobRequestTag,
    )?;
    set_private(scope, req, PRIV_BYOB_CONTROLLER, ctl.into());
    set_private(scope, req, PRIV_BYOB_VIEW, view.into());
    set_private(scope, ctl, PRIV_CTL_BYOB_REQ, req.into());
    Some(req)
}

pub(super) fn ensure_auto_allocate_byob_request(
    scope: &mut v8::PinScope,
    stream: v8::Local<v8::Object>,
) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let (auto_size, has_byob) = {
        let s = rc.borrow();
        (
            s.auto_allocate_chunk_size,
            s.reader_kind == ReaderKind::Byob && s.pending_read_count() > 0,
        )
    };
    let Some(ctl) = get_private_obj(scope, stream, PRIV_RS_CONTROLLER) else {
        return;
    };
    if get_private_obj(scope, ctl, PRIV_CTL_BYOB_REQ).is_some() {
        return;
    }
    if has_byob {
        if let Some(view) = peek_read_req(scope, stream).and_then(|e| byob_entry_view(scope, e)) {
            let _ = make_byob_request(scope, ctl, view.byte_length());
        }
        return;
    }
    if let Some(sz) = auto_size {
        let _ = make_byob_request(scope, ctl, sz);
    }
}

fn deliver_bytes(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>, mut bytes: Vec<u8>) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    let kind = rc.borrow().reader_kind;

    if kind == ReaderKind::Default && rc.borrow().pending_read_count() > 0 {
        if let Some(entry) = pop_read_req(scope, stream) {
            if let Some(u8a) = make_uint8_array(scope, &bytes) {
                let res = make_read_result(scope, u8a.into(), false);
                resolve_deferred(scope, entry, res.into());
            }
            call_pull_if_needed(scope, stream);
            return;
        }
    }

    if kind == ReaderKind::Byob && rc.borrow().pending_read_count() > 0 {
        let mut combined = {
            let mut s = rc.borrow_mut();
            let mut v: Vec<u8> = s.byte_queue.drain(..).collect();
            v.append(&mut bytes);
            s.queue_total_size = 0.0;
            v
        };
        while !combined.is_empty() && rc.borrow().pending_read_count() > 0 {
            let Some(entry) = peek_read_req(scope, stream) else {
                break;
            };
            let Some(tv) = byob_entry_view(scope, entry) else {
                break;
            };
            let vk = ViewKind::from_view(tv);
            let elem = vk.element_size();
            let take = (combined.len().min(tv.byte_length()) / elem) * elem;
            if take == 0 {
                break;
            }
            let _ = pop_read_req(scope, stream);
            let rest = combined.split_off(take);
            if let Some(out) = vk.make_view(scope, combined) {
                let res = make_read_result(scope, out, false);
                resolve_deferred(scope, entry, res.into());
            }
            combined = rest;
        }
        if !combined.is_empty() {
            let mut s = rc.borrow_mut();
            s.byte_queue.extend(combined);
            s.queue_total_size = s.byte_queue.len() as f64;
        }
        call_pull_if_needed(scope, stream);
        return;
    }

    {
        let mut s = rc.borrow_mut();
        s.byte_queue.extend(bytes);
        s.queue_total_size = s.byte_queue.len() as f64;
    }
    call_pull_if_needed(scope, stream);
}

// ---------------------------------------------------------------------------
// ReadableByteStreamController
// ---------------------------------------------------------------------------

fn byte_ctl_get_byob_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ctl = args.this();
    if let Some(req) = get_private_obj(scope, ctl, PRIV_CTL_BYOB_REQ) {
        rv.set(req.into());
        return;
    }
    let Some(stream) = get_private_obj(scope, ctl, PRIV_CTL_STREAM) else {
        rv.set_null();
        return;
    };
    let has_byob = get_stream_state(scope, stream).is_some_and(|rc| {
        rc.borrow().reader_kind == ReaderKind::Byob && rc.borrow().pending_read_count() > 0
    });
    if has_byob {
        if let Some(view) = peek_read_req(scope, stream).and_then(|e| byob_entry_view(scope, e)) {
            if let Some(req) = make_byob_request(scope, ctl, view.byte_length()) {
                rv.set(req.into());
                return;
            }
        }
    }
    rv.set_null();
}

fn byte_ctl_desired_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) else {
        rv.set_null();
        return;
    };
    match readable_desired_size(scope, stream) {
        Some(v) => rv.set_double(v),
        None => rv.set_null(),
    }
}

fn byte_ctl_enqueue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) else {
        return;
    };
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    if rc.borrow().state != StreamState::Readable || rc.borrow().close_requested {
        throw_type_error(
            scope,
            "Cannot enqueue into a closed or errored byte stream.",
        );
        return;
    }
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(args.get(0)) else {
        throw_type_error(scope, "Chunk must be an ArrayBufferView.");
        return;
    };
    let len = view.byte_length();
    if len == 0 {
        throw_type_error(scope, "Chunk must have non-zero byteLength.");
        return;
    }
    let mut bytes = vec![0u8; len];
    view.copy_contents(&mut bytes);
    invalidate_byob_request(scope, stream);
    deliver_bytes(scope, stream, bytes);
}

fn byte_ctl_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) else {
        return;
    };
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let (q_len, has_byob_pending) = {
        let s = rc.borrow();
        if s.state != StreamState::Readable || s.close_requested {
            drop(s);
            throw_type_error(scope, "Cannot close a non-readable or closing byte stream.");
            return;
        }
        (
            s.byte_queue.len(),
            s.reader_kind == ReaderKind::Byob && s.pending_read_count() > 0,
        )
    };
    // WHATWG Streams §4.10.3: closing with unaligned leftover bytes for a
    // pending typed BYOB read errors the stream and throws TypeError instead
    // of leaving the BYOB read hanging forever.
    if q_len > 0 && has_byob_pending {
        if let Some(tv) = peek_read_req(scope, stream).and_then(|e| byob_entry_view(scope, e)) {
            let elem = ViewKind::from_view(tv).element_size();
            if elem > q_len || !q_len.is_multiple_of(elem) {
                if let Some(msg) = v8_str(
                    scope,
                    "Cannot close byte stream with unaligned trailing bytes for pending BYOB read.",
                ) {
                    let err = v8::Exception::type_error(scope, msg);
                    readable_error(scope, stream, err);
                    scope.throw_exception(err);
                }
                return;
            }
        }
    }
    let close_now = {
        let mut s = rc.borrow_mut();
        s.close_requested = true;
        s.byte_queue.is_empty()
    };
    if close_now {
        close_stream_now(scope, stream);
    }
}

fn byte_ctl_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) {
        readable_error(scope, stream, args.get(0));
    }
}

// ---------------------------------------------------------------------------
// ReadableStreamBYOBRequest
// ---------------------------------------------------------------------------

fn byob_req_get_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_BYOB_VIEW).filter(|v| v.is_array_buffer_view()) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn settle_closed_byob_read(scope: &mut v8::PinScope, stream: v8::Local<v8::Object>) {
    if let Some(entry) = pop_read_req(scope, stream) {
        if let Some(tv) = byob_entry_view(scope, entry) {
            if let Some(empty) = ViewKind::from_view(tv).make_view(scope, Vec::new()) {
                let res = make_read_result(scope, empty, true);
                resolve_deferred(scope, entry, res.into());
            }
        }
    }
}

fn extract_active_byob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: v8::Local<v8::Object>,
) -> Option<(
    v8::Local<'s, v8::Object>,
    v8::Local<'s, v8::ArrayBufferView>,
)> {
    let ctl = get_private_obj(scope, req, PRIV_BYOB_CONTROLLER)?;
    let view = get_private(scope, req, PRIV_BYOB_VIEW)
        .and_then(|v| v8::Local::<v8::ArrayBufferView>::try_from(v).ok())?;
    let stream = get_private_obj(scope, ctl, PRIV_CTL_STREAM)?;
    Some((stream, view))
}

fn byob_req_respond<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((stream, view)) = extract_active_byob(scope, args.this()) else {
        throw_type_error(scope, "This BYOB request has been invalidated.");
        return;
    };
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let Some(raw_n) = args.get(0).number_value(scope) else {
        return;
    };
    let max_len = view.byte_length();
    if !raw_n.is_finite() || raw_n < 0.0 || raw_n.fract() != 0.0 || raw_n > (max_len as f64) {
        throw_range_error(scope, "bytesWritten is out of range.");
        return;
    }
    let n = raw_n as usize;
    let st = rc.borrow().state;
    match st {
        StreamState::Closed => {
            if n != 0 {
                throw_type_error(scope, "bytesWritten must be 0 for a closed stream.");
                return;
            }
            invalidate_byob_request(scope, stream);
            settle_closed_byob_read(scope, stream);
        }
        StreamState::Readable => {
            if n == 0 {
                throw_type_error(scope, "bytesWritten must be > 0 for a readable stream.");
                return;
            }
            if let Some(tv) = peek_read_req(scope, stream).and_then(|e| byob_entry_view(scope, e)) {
                let elem = ViewKind::from_view(tv).element_size();
                if !n.is_multiple_of(elem) {
                    throw_range_error(scope, "bytesWritten must align with view element size.");
                    return;
                }
            }
            let mut bytes = vec![0u8; n];
            view.copy_contents(&mut bytes);
            invalidate_byob_request(scope, stream);
            deliver_bytes(scope, stream, bytes);
        }
        StreamState::Errored => throw_type_error(scope, "Cannot respond to an errored stream."),
    }
}

fn byob_req_respond_with_new_view<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((stream, orig_view)) = extract_active_byob(scope, args.this()) else {
        throw_type_error(scope, "This BYOB request has been invalidated.");
        return;
    };
    let Ok(new_view) = v8::Local::<v8::ArrayBufferView>::try_from(args.get(0)) else {
        throw_type_error(scope, "Parameter 1 is not of type 'ArrayBufferView'.");
        return;
    };
    let new_len = new_view.byte_length();
    if new_len > orig_view.byte_length() {
        throw_range_error(scope, "New view byteLength exceeds request capacity.");
        return;
    }
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let st = rc.borrow().state;
    match st {
        StreamState::Closed => {
            if new_len != 0 {
                throw_type_error(scope, "New view byteLength must be 0 for a closed stream.");
                return;
            }
            invalidate_byob_request(scope, stream);
            settle_closed_byob_read(scope, stream);
        }
        StreamState::Readable => {
            if new_len == 0 {
                throw_type_error(scope, "New view byteLength must be > 0.");
                return;
            }
            if let Some(tv) = peek_read_req(scope, stream).and_then(|e| byob_entry_view(scope, e)) {
                let elem = ViewKind::from_view(tv).element_size();
                if !new_len.is_multiple_of(elem) {
                    throw_range_error(
                        scope,
                        "New view byteLength must align with view element size.",
                    );
                    return;
                }
            }
            let mut bytes = vec![0u8; new_len];
            new_view.copy_contents(&mut bytes);
            invalidate_byob_request(scope, stream);
            deliver_bytes(scope, stream, bytes);
        }
        StreamState::Errored => throw_type_error(scope, "Cannot respond to an errored stream."),
    }
}

// ---------------------------------------------------------------------------
// ReadableStreamBYOBReader
// ---------------------------------------------------------------------------

fn attach_byob_reader(
    scope: &mut v8::PinScope,
    reader: v8::Local<v8::Object>,
    stream: v8::Local<v8::Object>,
) -> bool {
    let Some(rc) = get_stream_state(scope, stream) else {
        throw_type_error(scope, "Parameter 1 is not of type 'ReadableStream'.");
        return false;
    };
    {
        let mut s = rc.borrow_mut();
        if !s.is_byte_stream {
            drop(s);
            throw_type_error(scope, "Cannot use a BYOB reader with a non-byte stream.");
            return false;
        }
        if s.reader_kind != ReaderKind::None {
            drop(s);
            throw_type_error(scope, "ReadableStream is locked to a reader.");
            return false;
        }
        s.reader_kind = ReaderKind::Byob;
    }
    set_private(scope, stream, PRIV_RS_READER, reader.into());
    set_private(scope, reader, PRIV_RDR_STREAM, stream.into());
    init_reader_closed_promise(scope, reader, stream);
    true
}

pub(super) fn new_byob_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let rc = get_stream_state(scope, stream)?;
    {
        let s = rc.borrow();
        if !s.is_byte_stream {
            drop(s);
            throw_type_error(scope, "Cannot use a BYOB reader with a non-byte stream.");
            return None;
        }
        if s.reader_kind != ReaderKind::None {
            drop(s);
            throw_type_error(scope, "ReadableStream is locked.");
            return None;
        }
    }
    let reader =
        WebIdlStore::new_instance(scope, InterfaceId::ReadableStreamByobReader, ByobReaderTag)?;
    if !attach_byob_reader(scope, reader, stream) {
        return None;
    }
    Some(reader)
}

fn byob_rdr_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ReadableStreamBYOBReader") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(scope, "1 argument required, but only 0 present.");
        return;
    }
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(scope, "Parameter 1 is not of type 'ReadableStream'.");
        return;
    };
    let this = args.this();
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::ReadableStreamByobReader,
        ByobReaderTag,
    );
    attach_byob_reader(scope, this, stream);
}

fn byob_rdr_get_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = get_private(scope, args.this(), PRIV_RDR_CLOSED_PROMISE) {
        rv.set(p);
    }
}

fn byob_rdr_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = get_private_obj(scope, args.this(), PRIV_RDR_STREAM) else {
        if let Some(p) = reject_type_error(scope, "Cannot read from a released BYOB reader.") {
            rv.set(p.into());
        }
        return;
    };
    let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(args.get(0)) else {
        if let Some(p) = reject_type_error(scope, "Parameter 1 is not of type 'ArrayBufferView'.") {
            rv.set(p.into());
        }
        return;
    };
    let view_len = view.byte_length();
    if view_len == 0 || view.buffer(scope).is_some_and(|ab| ab.was_detached()) {
        if let Some(p) = reject_type_error(scope, "View must be non-empty and not detached.") {
            rv.set(p.into());
        }
        return;
    }
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let kind = ViewKind::from_view(view);
    let elem = kind.element_size();
    let st = {
        let mut s = rc.borrow_mut();
        s.disturbed = true;
        s.state
    };

    match st {
        StreamState::Closed => {
            if let Some(empty) = kind.make_view(scope, Vec::new()) {
                let res = make_read_result(scope, empty, true);
                if let Some(p) = make_resolved_promise(scope, res.into()) {
                    rv.set(p.into());
                }
            }
        }
        StreamState::Errored => {
            let err = get_private(scope, stream, PRIV_RS_STORED_ERROR)
                .unwrap_or_else(|| v8::undefined(scope).into());
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
        StreamState::Readable => {
            let drained = {
                let mut s = rc.borrow_mut();
                let take = (s.byte_queue.len().min(view_len) / elem) * elem;
                if take > 0 {
                    let b: Vec<u8> = s.byte_queue.drain(..take).collect();
                    s.queue_total_size = s.byte_queue.len() as f64;
                    Some((b, s.byte_queue.is_empty() && s.close_requested))
                } else {
                    None
                }
            };
            if let Some((bytes, close_now)) = drained {
                if close_now {
                    close_stream_now(scope, stream);
                } else {
                    call_pull_if_needed(scope, stream);
                }
                if let Some(out) = kind.make_view(scope, bytes) {
                    let res = make_read_result(scope, out, false);
                    if let Some(p) = make_resolved_promise(scope, res.into()) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            if rc.borrow().close_requested {
                if let Some(msg) = v8_str(
                    scope,
                    "Insufficient remaining bytes to fill typed BYOB view before close.",
                ) {
                    let err = v8::Exception::type_error(scope, msg);
                    readable_error(scope, stream, err);
                    if let Some(p) = make_rejected_promise(scope, err) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            let Some(def) = make_deferred(scope) else {
                return;
            };
            let _ = def.set_index(scope, 3, view.into());
            let Some(promise) = deferred_promise(scope, def.into()) else {
                return;
            };
            push_read_req(scope, stream, def.into());
            call_pull_if_needed(scope, stream);
            rv.set(promise.into());
        }
    }
}

fn byob_rdr_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(stream) = get_private_obj(scope, args.this(), PRIV_RDR_STREAM) else {
        if let Some(p) = reject_type_error(scope, "Cannot cancel using a released reader.") {
            rv.set(p.into());
        }
        return;
    };
    if let Some(p) = readable_cancel(scope, stream, args.get(0)) {
        rv.set(p.into());
    }
}

fn byob_rdr_release_lock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(stream) = get_private_obj(scope, args.this(), PRIV_RDR_STREAM) {
        invalidate_byob_request(scope, stream);
    }
    release_reader_lock(scope, args.this());
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ReadableByteStreamController)
        .getter("byobRequest", byte_ctl_get_byob_request)
        .getter("desiredSize", byte_ctl_desired_size)
        .method("close", byte_ctl_close, 0)
        .method("enqueue", byte_ctl_enqueue, 1)
        .method("error", byte_ctl_error, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ReadableStreamByobRequest)
        .getter("view", byob_req_get_view)
        .method("respond", byob_req_respond, 1)
        .method("respondWithNewView", byob_req_respond_with_new_view, 1)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::ReadableStreamByobReader,
        byob_rdr_ctor,
        1,
    )
    .getter("closed", byob_rdr_get_closed)
    .method("cancel", byob_rdr_cancel, 0)
    .method("read", byob_rdr_read, 1)
    .method("releaseLock", byob_rdr_release_lock, 0)
    .finish();
}
