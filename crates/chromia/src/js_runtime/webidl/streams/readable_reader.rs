//! Native V8 WHATWG Streams §4.5 `ReadableStreamDefaultReader`
//! (`[Exposed=(Window,Worker)]`).

use super::queuing::{
    deferred_promise, make_deferred, make_read_result, make_uint8_array, reject_deferred,
    reject_type_error,
};
use super::readable::{
    call_pull_if_needed, close_stream_now, get_private_obj, get_stream_state, push_read_req,
    readable_cancel, reject_all_pending_reads, shift_chunk, ReaderKind, StreamState,
    PRIV_RDR_CLOSED_DEFERRED, PRIV_RDR_CLOSED_PROMISE, PRIV_RDR_STREAM, PRIV_RS_READER,
    PRIV_RS_STORED_ERROR,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise,
    require_construct_call, set_private, throw_type_error, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

struct DefaultReaderTag;

pub(super) fn init_reader_closed_promise(
    scope: &mut v8::PinScope,
    reader: v8::Local<v8::Object>,
    stream: v8::Local<v8::Object>,
) {
    let Some(rc) = get_stream_state(scope, stream) else {
        return;
    };
    let state = rc.borrow().state;
    match state {
        StreamState::Readable => {
            if let Some(def) = make_deferred(scope) {
                if let Some(p) = deferred_promise(scope, def.into()) {
                    set_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED, def.into());
                    set_private(scope, reader, PRIV_RDR_CLOSED_PROMISE, p.into());
                }
            }
        }
        StreamState::Closed => {
            let undef = v8::undefined(scope).into();
            if let Some(p) = make_resolved_promise(scope, undef) {
                set_private(scope, reader, PRIV_RDR_CLOSED_PROMISE, p.into());
            }
        }
        StreamState::Errored => {
            let reason = get_private(scope, stream, PRIV_RS_STORED_ERROR)
                .unwrap_or_else(|| v8::undefined(scope).into());
            if let Some(p) = make_rejected_promise(scope, reason) {
                p.mark_as_handled();
                set_private(scope, reader, PRIV_RDR_CLOSED_PROMISE, p.into());
            }
        }
    }
}

pub(super) fn release_reader_lock(scope: &mut v8::PinScope, reader: v8::Local<v8::Object>) {
    let Some(stream) = get_private_obj(scope, reader, PRIV_RDR_STREAM) else {
        return;
    };
    let Some(msg) = v8_str(scope, "Reader was released.") else {
        return;
    };
    let release_err = v8::Exception::type_error(scope, msg);

    reject_all_pending_reads(scope, stream, release_err);

    let was_readable = get_stream_state(scope, stream).is_some_and(|rc| {
        let mut s = rc.borrow_mut();
        s.reader_kind = ReaderKind::None;
        s.state == StreamState::Readable
    });

    delete_private(scope, stream, PRIV_RS_READER);
    delete_private(scope, reader, PRIV_RDR_STREAM);

    if was_readable {
        if let Some(def) =
            get_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED).filter(|v| v.is_array())
        {
            delete_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED);
            reject_deferred(scope, def, release_err, true);
            return;
        }
    }

    delete_private(scope, reader, PRIV_RDR_CLOSED_DEFERRED);
    if let Some(p) = make_rejected_promise(scope, release_err) {
        p.mark_as_handled();
        set_private(scope, reader, PRIV_RDR_CLOSED_PROMISE, p.into());
    }
}

fn attach_default_reader(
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
        if s.reader_kind != ReaderKind::None {
            drop(s);
            throw_type_error(scope, "ReadableStream is locked to a reader.");
            return false;
        }
        s.reader_kind = ReaderKind::Default;
    }
    set_private(scope, stream, PRIV_RS_READER, reader.into());
    set_private(scope, reader, PRIV_RDR_STREAM, stream.into());
    init_reader_closed_promise(scope, reader, stream);
    true
}

pub(super) fn new_default_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let rc = get_stream_state(scope, stream)?;
    if rc.borrow().reader_kind != ReaderKind::None {
        throw_type_error(scope, "ReadableStream is locked.");
        return None;
    }
    let reader = WebIdlStore::new_instance(
        scope,
        InterfaceId::ReadableStreamDefaultReader,
        DefaultReaderTag,
    )?;
    if !attach_default_reader(scope, reader, stream) {
        return None;
    }
    Some(reader)
}

pub(super) fn default_reader_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    reader: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let Some(stream) = get_private_obj(scope, reader, PRIV_RDR_STREAM) else {
        return reject_type_error(scope, "Cannot read from a released reader.");
    };
    let rc = get_stream_state(scope, stream)?;
    let (state, is_byte, has_chunk, has_bytes) = {
        let mut s = rc.borrow_mut();
        s.disturbed = true;
        (
            s.state,
            s.is_byte_stream,
            !s.queue_sizes.is_empty(),
            !s.byte_queue.is_empty(),
        )
    };

    match state {
        StreamState::Closed => {
            let undef = v8::undefined(scope).into();
            let res = make_read_result(scope, undef, true);
            make_resolved_promise(scope, res.into())
        }
        StreamState::Errored => {
            let err = get_private(scope, stream, PRIV_RS_STORED_ERROR)
                .unwrap_or_else(|| v8::undefined(scope).into());
            make_rejected_promise(scope, err)
        }
        StreamState::Readable => {
            if !is_byte && has_chunk {
                let chunk =
                    shift_chunk(scope, stream).unwrap_or_else(|| v8::undefined(scope).into());
                let close_now = {
                    let s = rc.borrow();
                    s.queue_sizes.is_empty() && s.close_requested
                };
                if close_now {
                    close_stream_now(scope, stream);
                } else {
                    call_pull_if_needed(scope, stream);
                }
                let res = make_read_result(scope, chunk, false);
                return make_resolved_promise(scope, res.into());
            }

            if is_byte && has_bytes {
                let (bytes, close_now) = {
                    let mut s = rc.borrow_mut();
                    let b: Vec<u8> = s.byte_queue.drain(..).collect();
                    s.queue_total_size = 0.0;
                    (b, s.close_requested)
                };
                let u8a = make_uint8_array(scope, &bytes)?;
                if close_now {
                    close_stream_now(scope, stream);
                } else {
                    call_pull_if_needed(scope, stream);
                }
                let res = make_read_result(scope, u8a.into(), false);
                return make_resolved_promise(scope, res.into());
            }

            let def = make_deferred(scope)?;
            let promise = deferred_promise(scope, def.into())?;
            push_read_req(scope, stream, def.into());
            call_pull_if_needed(scope, stream);
            Some(promise)
        }
    }
}

fn rdr_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ReadableStreamDefaultReader") {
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
        InterfaceId::ReadableStreamDefaultReader,
        DefaultReaderTag,
    );
    attach_default_reader(scope, this, stream);
}

fn rdr_get_closed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = get_private(scope, args.this(), PRIV_RDR_CLOSED_PROMISE) {
        rv.set(p);
    }
}

fn rdr_read<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(p) = default_reader_read(scope, args.this()) {
        rv.set(p.into());
    }
}

fn rdr_cancel<'s>(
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

fn rdr_release_lock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    release_reader_lock(scope, args.this());
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::ReadableStreamDefaultReader, rdr_ctor, 1)
        .getter("closed", rdr_get_closed)
        .method("cancel", rdr_cancel, 0)
        .method("read", rdr_read, 0)
        .method("releaseLock", rdr_release_lock, 0)
        .finish();
}
