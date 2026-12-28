//! Native V8 WHATWG Streams `ReadableStream.prototype.pipeTo()` and
//! `ReadableStream.prototype.pipeThrough()` (`[Exposed=(Window,Worker)]`,
//! zero `v8::Global`).

use super::queuing::{
    deferred_promise, make_deferred, promise_resolve_value, reject_deferred, reject_type_error,
    resolve_deferred, then_handled,
};
use super::readable::{get_private_obj, readable_is_locked};
use super::readable_reader::{default_reader_read, new_default_reader, release_reader_lock};
use super::writable::writable_is_locked;
use crate::js_runtime::webidl::abort;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_rejected_promise, set_private, throw_type_error, try_get_opt_bool,
    try_get_prop, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_PIPE_READER: &str = "__bo_pipe_reader__";
const PRIV_PIPE_WRITER: &str = "__bo_pipe_writer__";
const PRIV_PIPE_DEFERRED: &str = "__bo_pipe_deferred__";
const PRIV_PIPE_SIGNAL: &str = "__bo_pipe_signal__";
const PRIV_PIPE_ABORT_FN: &str = "__bo_pipe_abort_fn__";
const PRIV_PIPE_FLAGS: &str = "__bo_pipe_flags__";

const PIPE_PREVENT_CLOSE: u32 = 1 << 0;
const PIPE_PREVENT_ABORT: u32 = 1 << 1;
const PIPE_PREVENT_CANCEL: u32 = 1 << 2;
const PIPE_SHUTTING_DOWN: u32 = 1 << 3;

fn get_flags(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> u32 {
    get_private(scope, obj, PRIV_PIPE_FLAGS)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0)
}

fn set_flags(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, flags: u32) {
    let v = v8::Integer::new_from_unsigned(scope, flags);
    set_private(scope, obj, PRIV_PIPE_FLAGS, v.into());
}

fn call_method<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    name: &str,
    call_args: &[v8::Local<v8::Value>],
) -> Option<v8::Local<'s, v8::Value>> {
    let fval = get_prop(scope, obj, name)?;
    let func = v8::Local::<v8::Function>::try_from(fval).ok()?;
    func.call(scope, obj.into(), call_args)
}

fn pipe_cleanup_and_settle(
    scope: &mut v8::PinScope,
    carrier: v8::Local<v8::Object>,
    error: Option<v8::Local<v8::Value>>,
) {
    if let (Some(sig), Some(afn)) = (
        get_private_obj(scope, carrier, PRIV_PIPE_SIGNAL),
        get_private(scope, carrier, PRIV_PIPE_ABORT_FN).filter(|v| v.is_function()),
    ) {
        if let Some(ev) = v8_str(scope, "abort") {
            let _ = call_method(scope, sig, "removeEventListener", &[ev.into(), afn]);
        }
    }
    if let Some(reader) = get_private_obj(scope, carrier, PRIV_PIPE_READER) {
        release_reader_lock(scope, reader);
    }
    if let Some(writer) = get_private_obj(scope, carrier, PRIV_PIPE_WRITER) {
        let _ = call_method(scope, writer, "releaseLock", &[]);
    }
    if let Some(def) = get_private(scope, carrier, PRIV_PIPE_DEFERRED) {
        match error {
            Some(err) => reject_deferred(scope, def, err, false),
            None => {
                let undef = v8::undefined(scope).into();
                resolve_deferred(scope, def, undef);
            }
        }
    }
}

fn pipe_finish_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(carrier)) = arr
        .get_index(scope, 0)
        .map(v8::Local::<v8::Object>::try_from)
    else {
        return;
    };
    let has_err = arr
        .get_index(scope, 2)
        .is_some_and(|v| v.boolean_value(scope));
    let err = if has_err {
        Some(
            arr.get_index(scope, 1)
                .unwrap_or_else(|| v8::undefined(scope).into()),
        )
    } else {
        None
    };
    pipe_cleanup_and_settle(scope, carrier, err);
}

fn pipe_finish_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(carrier)) = arr
        .get_index(scope, 0)
        .map(v8::Local::<v8::Object>::try_from)
    else {
        return;
    };
    let has_err = arr
        .get_index(scope, 2)
        .is_some_and(|v| v.boolean_value(scope));
    let err = if has_err {
        arr.get_index(scope, 1)
            .unwrap_or_else(|| v8::undefined(scope).into())
    } else {
        args.get(0)
    };
    pipe_cleanup_and_settle(scope, carrier, Some(err));
}

fn pipe_shutdown(
    scope: &mut v8::PinScope,
    carrier: v8::Local<v8::Object>,
    action_promise: Option<v8::Local<v8::Promise>>,
    final_error: Option<v8::Local<v8::Value>>,
) {
    let flags = get_flags(scope, carrier);
    if (flags & PIPE_SHUTTING_DOWN) != 0 {
        return;
    }
    set_flags(scope, carrier, flags | PIPE_SHUTTING_DOWN);

    let Some(p) = action_promise else {
        pipe_cleanup_and_settle(scope, carrier, final_error);
        return;
    };
    let has_err = v8::Boolean::new(scope, final_error.is_some());
    let err_slot = final_error.unwrap_or_else(|| v8::undefined(scope).into());
    let data = v8::Array::new_with_elements(scope, &[carrier.into(), err_slot, has_err.into()]);
    if let (Some(ok), Some(err)) = (
        v8::Function::builder(pipe_finish_ok_cb)
            .data(data.into())
            .build(scope),
        v8::Function::builder(pipe_finish_err_cb)
            .data(data.into())
            .build(scope),
    ) {
        then_handled(scope, p, ok, err);
    }
}

fn pipe_on_dest_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let flags = get_flags(scope, carrier);
    let reason = args.get(0);
    let action = if (flags & PIPE_PREVENT_CANCEL) == 0 {
        get_private_obj(scope, carrier, PRIV_PIPE_READER).and_then(|r| {
            call_method(scope, r, "cancel", &[reason]).and_then(|v| promise_resolve_value(scope, v))
        })
    } else {
        None
    };
    pipe_shutdown(scope, carrier, action, Some(reason));
}

fn pipe_on_source_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let flags = get_flags(scope, carrier);
    let reason = args.get(0);
    let action = if (flags & PIPE_PREVENT_ABORT) == 0 {
        get_private_obj(scope, carrier, PRIV_PIPE_WRITER).and_then(|w| {
            call_method(scope, w, "abort", &[reason]).and_then(|v| promise_resolve_value(scope, v))
        })
    } else {
        None
    };
    pipe_shutdown(scope, carrier, action, Some(reason));
}

fn pipe_on_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let reason = get_private_obj(scope, carrier, PRIV_PIPE_SIGNAL)
        .and_then(|s| get_prop(scope, s, "reason"))
        .unwrap_or_else(|| v8::undefined(scope).into());
    pipe_trigger_abort(scope, carrier, reason);
}

fn pipe_trigger_abort(
    scope: &mut v8::PinScope,
    carrier: v8::Local<v8::Object>,
    reason: v8::Local<v8::Value>,
) {
    let flags = get_flags(scope, carrier);
    if (flags & PIPE_SHUTTING_DOWN) != 0 {
        return;
    }
    let mut last_p = None;
    if (flags & PIPE_PREVENT_ABORT) == 0 {
        if let Some(w) = get_private_obj(scope, carrier, PRIV_PIPE_WRITER) {
            if let Some(p) = call_method(scope, w, "abort", &[reason])
                .and_then(|v| promise_resolve_value(scope, v))
            {
                p.mark_as_handled();
                last_p = Some(p);
            }
        }
    }
    if (flags & PIPE_PREVENT_CANCEL) == 0 {
        if let Some(r) = get_private_obj(scope, carrier, PRIV_PIPE_READER) {
            if let Some(p) = call_method(scope, r, "cancel", &[reason])
                .and_then(|v| promise_resolve_value(scope, v))
            {
                p.mark_as_handled();
                last_p = Some(p);
            }
        }
    }
    pipe_shutdown(scope, carrier, last_p, Some(reason));
}

fn pipe_on_read_ok<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let flags = get_flags(scope, carrier);
    if (flags & PIPE_SHUTTING_DOWN) != 0 {
        return;
    }
    let Ok(res) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    if get_prop(scope, res, "done").is_some_and(|v| v.boolean_value(scope)) {
        let action = if (flags & PIPE_PREVENT_CLOSE) == 0 {
            get_private_obj(scope, carrier, PRIV_PIPE_WRITER).and_then(|w| {
                call_method(scope, w, "close", &[]).and_then(|v| promise_resolve_value(scope, v))
            })
        } else {
            None
        };
        pipe_shutdown(scope, carrier, action, None);
        return;
    }

    let chunk = get_prop(scope, res, "value").unwrap_or_else(|| v8::undefined(scope).into());
    let Some(writer) = get_private_obj(scope, carrier, PRIV_PIPE_WRITER) else {
        return;
    };
    let Some(wp) =
        call_method(scope, writer, "write", &[chunk]).and_then(|v| promise_resolve_value(scope, v))
    else {
        return;
    };
    if let (Some(next), Some(err)) = (
        v8::Function::builder(pipe_step_cb)
            .data(carrier.into())
            .build(scope),
        v8::Function::builder(pipe_on_dest_err)
            .data(carrier.into())
            .build(scope),
    ) {
        then_handled(scope, wp, next, err);
    }
}

fn pipe_after_ready_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if (get_flags(scope, carrier) & PIPE_SHUTTING_DOWN) != 0 {
        return;
    }
    let Some(reader) = get_private_obj(scope, carrier, PRIV_PIPE_READER) else {
        return;
    };
    let Some(rp) = default_reader_read(scope, reader) else {
        return;
    };
    if let (Some(ok), Some(err)) = (
        v8::Function::builder(pipe_on_read_ok)
            .data(carrier.into())
            .build(scope),
        v8::Function::builder(pipe_on_source_err)
            .data(carrier.into())
            .build(scope),
    ) {
        then_handled(scope, rp, ok, err);
    }
}

fn pipe_step_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) {
        pipe_pump_step(scope, carrier);
    }
}

fn pipe_pump_step(scope: &mut v8::PinScope, carrier: v8::Local<v8::Object>) {
    if (get_flags(scope, carrier) & PIPE_SHUTTING_DOWN) != 0 {
        return;
    }
    let Some(writer) = get_private_obj(scope, carrier, PRIV_PIPE_WRITER) else {
        return;
    };
    let Some(ready_p) =
        get_prop(scope, writer, "ready").and_then(|v| promise_resolve_value(scope, v))
    else {
        return;
    };
    if let (Some(ok), Some(err)) = (
        v8::Function::builder(pipe_after_ready_cb)
            .data(carrier.into())
            .build(scope),
        v8::Function::builder(pipe_on_dest_err)
            .data(carrier.into())
            .build(scope),
    ) {
        then_handled(scope, ready_p, ok, err);
    }
}

struct PipeOpts<'s> {
    flags: u32,
    signal: Option<v8::Local<'s, v8::Object>>,
}

enum PipeOptErr {
    JsThrown,
    TypeError(&'static str),
}

fn parse_pipe_opts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    opts_val: v8::Local<v8::Value>,
) -> Result<PipeOpts<'s>, PipeOptErr> {
    if opts_val.is_undefined() || opts_val.is_null() {
        return Ok(PipeOpts {
            flags: 0,
            signal: None,
        });
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(opts_val) else {
        return Err(PipeOptErr::TypeError(
            "StreamPipeOptions must be an object.",
        ));
    };
    let mut flags = 0u32;
    if try_get_opt_bool(scope, obj, "preventClose")
        .map_err(|()| PipeOptErr::JsThrown)?
        .unwrap_or(false)
    {
        flags |= PIPE_PREVENT_CLOSE;
    }
    if try_get_opt_bool(scope, obj, "preventAbort")
        .map_err(|()| PipeOptErr::JsThrown)?
        .unwrap_or(false)
    {
        flags |= PIPE_PREVENT_ABORT;
    }
    if try_get_opt_bool(scope, obj, "preventCancel")
        .map_err(|()| PipeOptErr::JsThrown)?
        .unwrap_or(false)
    {
        flags |= PIPE_PREVENT_CANCEL;
    }
    let sig_val = try_get_prop(scope, obj, "signal").map_err(|()| PipeOptErr::JsThrown)?;
    let signal = if sig_val.is_undefined() {
        None
    } else if WebIdlStore::is_instance(scope, sig_val, InterfaceId::AbortSignal) {
        v8::Local::<v8::Object>::try_from(sig_val).ok()
    } else {
        return Err(PipeOptErr::TypeError(
            "StreamPipeOptions.signal must be an AbortSignal.",
        ));
    };
    Ok(PipeOpts { flags, signal })
}

fn pipe_to_with_opts<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<v8::Object>,
    dest: v8::Local<v8::Object>,
    opts: PipeOpts<'_>,
) -> Option<v8::Local<'s, v8::Promise>> {
    if readable_is_locked(scope, stream) {
        return reject_type_error(scope, "Cannot pipe a locked ReadableStream.");
    }
    if writable_is_locked(scope, dest.into()) {
        return reject_type_error(scope, "Cannot pipe to a locked WritableStream.");
    }
    let reader = new_default_reader(scope, stream)?;
    let Some(writer) = call_method(scope, dest, "getWriter", &[])
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        release_reader_lock(scope, reader);
        return reject_type_error(scope, "Failed to acquire WritableStream writer.");
    };

    let def = make_deferred(scope)?;
    let promise = deferred_promise(scope, def.into())?;

    let carrier = v8::Object::new(scope);
    set_private(scope, carrier, PRIV_PIPE_READER, reader.into());
    set_private(scope, carrier, PRIV_PIPE_WRITER, writer.into());
    set_private(scope, carrier, PRIV_PIPE_DEFERRED, def.into());
    set_flags(scope, carrier, opts.flags);

    if let Some(sig) = opts.signal {
        set_private(scope, carrier, PRIV_PIPE_SIGNAL, sig.into());
        if abort::is_aborted(scope, sig.into()) {
            let reason =
                get_prop(scope, sig, "reason").unwrap_or_else(|| v8::undefined(scope).into());
            pipe_trigger_abort(scope, carrier, reason);
            return Some(promise);
        }
        if let Some(afn) = v8::Function::builder(pipe_on_abort)
            .data(carrier.into())
            .build(scope)
        {
            set_private(scope, carrier, PRIV_PIPE_ABORT_FN, afn.into());
            if let Some(ev) = v8_str(scope, "abort") {
                let _ = call_method(scope, sig, "addEventListener", &[ev.into(), afn.into()]);
            }
        }
    }

    pipe_pump_step(scope, carrier);
    Some(promise)
}

pub(super) fn rs_pipe_to_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let stream = args.this();
    let dest_val = args.get(0);
    if !WebIdlStore::is_instance(scope, dest_val, InterfaceId::WritableStream) {
        if let Some(p) = reject_type_error(scope, "Destination must be a WritableStream.") {
            rv.set(p.into());
        }
        return;
    }
    let Ok(dest) = v8::Local::<v8::Object>::try_from(dest_val) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let opts = match parse_pipe_opts(tc, args.get(1)) {
        Ok(o) => o,
        Err(PipeOptErr::JsThrown) => {
            let ex = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            if let Some(p) = make_rejected_promise(tc, ex) {
                rv.set(p.into());
            }
            return;
        }
        Err(PipeOptErr::TypeError(msg)) => {
            if let Some(p) = reject_type_error(tc, msg) {
                rv.set(p.into());
            }
            return;
        }
    };
    if let Some(p) = pipe_to_with_opts(tc, stream, dest, opts) {
        rv.set(p.into());
    }
}

pub(super) fn rs_pipe_through_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let stream = args.this();
    let Ok(transform) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(scope, "Parameter 1 is not of type 'ReadableWritablePair'.");
        return;
    };
    let Ok(readable_val) = try_get_prop(scope, transform, "readable") else {
        return;
    };
    let Ok(writable_val) = try_get_prop(scope, transform, "writable") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, readable_val, InterfaceId::ReadableStream) {
        throw_type_error(scope, "transform.readable is not a ReadableStream.");
        return;
    }
    if !WebIdlStore::is_instance(scope, writable_val, InterfaceId::WritableStream) {
        throw_type_error(scope, "transform.writable is not a WritableStream.");
        return;
    }
    let Ok(writable) = v8::Local::<v8::Object>::try_from(writable_val) else {
        return;
    };
    let opts = match parse_pipe_opts(scope, args.get(1)) {
        Ok(o) => o,
        Err(PipeOptErr::JsThrown) => return,
        Err(PipeOptErr::TypeError(msg)) => {
            throw_type_error(scope, msg);
            return;
        }
    };
    if readable_is_locked(scope, stream) {
        throw_type_error(scope, "Cannot pipe a locked ReadableStream.");
        return;
    }
    if writable_is_locked(scope, writable_val) {
        throw_type_error(scope, "Cannot pipe to a locked WritableStream.");
        return;
    }
    if let Some(p) = pipe_to_with_opts(scope, stream, writable, opts) {
        p.mark_as_handled();
    }
    rv.set(readable_val);
}
