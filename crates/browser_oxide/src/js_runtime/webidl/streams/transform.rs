//! Native V8 WHATWG Streams §6 `TransformStream` and
//! `TransformStreamDefaultController` (`[Exposed=(Window,Worker)]`).
//!
//! Wires `[SameObject]` `readable` (`ReadableStream`) and `writable`
//! (`WritableStream`) together via `v8::Private` slots (zero `v8::Global`
//! cycles), supporting `start`, `transform`, `flush`, and `cancel` transformer
//! callbacks and readable-side backpressure propagation.

use deno_core::v8;

use super::queuing::{extract_strategy, promise_resolve_value, then_handled, try_get_opt_method};
use super::readable::{
    new_internal_readable_stream, readable_close, readable_desired_size, readable_enqueue,
    readable_error,
};
use super::writable::{
    new_internal_writable_stream, writable_error_internal, writable_mark_started,
};
use super::writable_writer::{new_deferred, reject_deferred, resolve_deferred};
use crate::js_runtime::webidl::builder::{
    get_private, make_rejected_promise, make_resolved_promise, require_construct_call, set_private,
    throw_range_error, throw_type_error, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_TS_READABLE: &str = "__bo_ts_readable__";
const PRIV_TS_WRITABLE: &str = "__bo_ts_writable__";
const PRIV_TS_CONTROLLER: &str = "__bo_ts_controller__";
const PRIV_TS_TRANSFORMER: &str = "__bo_ts_transformer__";
const PRIV_TS_TRANSFORM_FN: &str = "__bo_ts_transform_fn__";
const PRIV_TS_FLUSH_FN: &str = "__bo_ts_flush_fn__";
const PRIV_TS_CANCEL_FN: &str = "__bo_ts_cancel_fn__";

const PRIV_TSC_STREAM: &str = "__bo_tsc_stream__";

struct TransformStreamMarker;
struct TransformControllerMarker;

fn ts_readable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ts: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, ts, PRIV_TS_READABLE).and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn ts_writable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ts: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, ts, PRIV_TS_WRITABLE).and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn ts_controller<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ts: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, ts, PRIV_TS_CONTROLLER)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn tsc_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctrl: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    get_private(scope, ctrl, PRIV_TSC_STREAM)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn error_both_sides<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ts: v8::Local<'s, v8::Object>,
    reason: v8::Local<'s, v8::Value>,
) {
    if let Some(r) = ts_readable(scope, ts) {
        readable_error(scope, r, reason);
    }
    if let Some(w) = ts_writable(scope, ts) {
        writable_error_internal(scope, w, reason);
    }
}

// ============================================================================
// Internal sink/source callbacks bridging Writable <-> Transformer <-> Readable
// ============================================================================

fn ts_readable_pull_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn ts_readable_cancel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(ts) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let reason = args.get(0);
    let cancel_fn = get_private(scope, ts, PRIV_TS_CANCEL_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let recv =
        get_private(scope, ts, PRIV_TS_TRANSFORMER).unwrap_or_else(|| v8::undefined(scope).into());

    let res = match cancel_fn {
        Some(f) => {
            v8::tc_scope!(let tc, scope);
            match f.call(tc, recv, &[reason]) {
                Some(v) => Ok(v),
                None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
            }
        }
        None => Ok(v8::undefined(scope).into()),
    };

    if let Some(w) = ts_writable(scope, ts) {
        writable_error_internal(scope, w, reason);
    }

    match res {
        Ok(v) => {
            if let Some(p) = promise_resolve_value(scope, v) {
                rv.set(p.into());
            }
        }
        Err(e) => {
            if let Some(p) = make_rejected_promise(scope, e) {
                rv.set(p.into());
            }
        }
    }
}

fn ts_writable_write_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(ts) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let chunk = args.get(0);
    let Some(readable) = ts_readable(scope, ts) else {
        return;
    };
    let Some(ctrl) = ts_controller(scope, ts) else {
        return;
    };

    let transform_fn = get_private(scope, ts, PRIV_TS_TRANSFORM_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());

    if let Some(tf) = transform_fn {
        let recv = get_private(scope, ts, PRIV_TS_TRANSFORMER)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let call_res = {
            v8::tc_scope!(let tc, scope);
            match tf.call(tc, recv, &[chunk, ctrl.into()]) {
                Some(v) => Ok(v),
                None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
            }
        };
        match call_res {
            Ok(v) => {
                if let Some(p) = promise_resolve_value(scope, v) {
                    if let (Some(ok_f), Some(err_f)) = (
                        v8::Function::builder(ts_noop_cb).length(1).build(scope),
                        v8::Function::builder(ts_error_both_cb)
                            .length(1)
                            .data(ts.into())
                            .build(scope),
                    ) {
                        then_handled(scope, p, ok_f, err_f);
                    }
                    rv.set(p.into());
                }
            }
            Err(e) => {
                error_both_sides(scope, ts, e);
                if let Some(p) = make_rejected_promise(scope, e) {
                    rv.set(p.into());
                }
            }
        }
        return;
    }

    // Identity transform when `transformer.transform` is omitted.
    let enq_res = {
        v8::tc_scope!(let tc, scope);
        match readable_enqueue(tc, readable, chunk) {
            Ok(()) => Ok(()),
            Err(()) => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
        }
    };
    match enq_res {
        Ok(()) => {
            let undef = v8::undefined(scope);
            if let Some(p) = make_resolved_promise(scope, undef.into()) {
                rv.set(p.into());
            }
        }
        Err(e) => {
            error_both_sides(scope, ts, e);
            if let Some(p) = make_rejected_promise(scope, e) {
                rv.set(p.into());
            }
        }
    }
}

fn ts_writable_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(ts) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(readable) = ts_readable(scope, ts) else {
        return;
    };
    let Some(ctrl) = ts_controller(scope, ts) else {
        return;
    };

    let flush_fn = get_private(scope, ts, PRIV_TS_FLUSH_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let Some(ff) = flush_fn else {
        let _ = readable_close(scope, readable);
        let undef = v8::undefined(scope);
        if let Some(p) = make_resolved_promise(scope, undef.into()) {
            rv.set(p.into());
        }
        return;
    };

    let recv =
        get_private(scope, ts, PRIV_TS_TRANSFORMER).unwrap_or_else(|| v8::undefined(scope).into());
    let call_res = {
        v8::tc_scope!(let tc, scope);
        match ff.call(tc, recv, &[ctrl.into()]) {
            Some(v) => Ok(v),
            None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
        }
    };
    match call_res {
        Ok(v) => {
            let Some(flush_p) = promise_resolve_value(scope, v) else {
                return;
            };
            let Some((out_p, out_cell)) = new_deferred(scope) else {
                return;
            };
            let pair = v8::Array::new_with_elements(scope, &[ts.into(), out_cell.into()]);
            if let (Some(ok_f), Some(err_f)) = (
                v8::Function::builder(ts_flush_ok_cb)
                    .length(1)
                    .data(pair.into())
                    .build(scope),
                v8::Function::builder(ts_flush_err_cb)
                    .length(1)
                    .data(pair.into())
                    .build(scope),
            ) {
                then_handled(scope, flush_p, ok_f, err_f);
            }
            rv.set(out_p.into());
        }
        Err(e) => {
            error_both_sides(scope, ts, e);
            if let Some(p) = make_rejected_promise(scope, e) {
                rv.set(p.into());
            }
        }
    }
}

fn ts_flush_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(pair) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(ts)) = pair
        .get_index(scope, 0)
        .map(v8::Local::<v8::Object>::try_from)
    else {
        return;
    };
    let Some(out_cell) = pair.get_index(scope, 1) else {
        return;
    };
    if let Some(readable) = ts_readable(scope, ts) {
        let _ = readable_close(scope, readable);
    }
    let undef = v8::undefined(scope);
    resolve_deferred(scope, out_cell, undef.into());
}

fn ts_flush_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(pair) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(ts)) = pair
        .get_index(scope, 0)
        .map(v8::Local::<v8::Object>::try_from)
    else {
        return;
    };
    let Some(out_cell) = pair.get_index(scope, 1) else {
        return;
    };
    let err = args.get(0);
    error_both_sides(scope, ts, err);
    reject_deferred(scope, out_cell, err, false);
}

fn ts_writable_abort_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(ts) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let reason = args.get(0);
    let cancel_fn = get_private(scope, ts, PRIV_TS_CANCEL_FN)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let recv =
        get_private(scope, ts, PRIV_TS_TRANSFORMER).unwrap_or_else(|| v8::undefined(scope).into());

    let res = match cancel_fn {
        Some(f) => {
            v8::tc_scope!(let tc, scope);
            match f.call(tc, recv, &[reason]) {
                Some(v) => Ok(v),
                None => Err(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
            }
        }
        None => Ok(v8::undefined(scope).into()),
    };

    if let Some(readable) = ts_readable(scope, ts) {
        readable_error(scope, readable, reason);
    }

    match res {
        Ok(v) => {
            if let Some(p) = promise_resolve_value(scope, v) {
                rv.set(p.into());
            }
        }
        Err(e) => {
            if let Some(p) = make_rejected_promise(scope, e) {
                rv.set(p.into());
            }
        }
    }
}

fn ts_noop_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn ts_start_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(ts) = v8::Local::<v8::Object>::try_from(args.data()) {
        if let Some(w) = ts_writable(scope, ts) {
            writable_mark_started(scope, w);
        }
    }
}

fn ts_error_both_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(ts) = v8::Local::<v8::Object>::try_from(args.data()) {
        error_both_sides(scope, ts, args.get(0));
    }
}

// ============================================================================
// TransformStream & TransformStreamDefaultController WebIDL callbacks
// ============================================================================

fn ts_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "TransformStream") {
        return;
    }
    let tr_arg = args.get(0);
    let (tr_obj, start_fn, transform_fn, flush_fn, cancel_fn) = if tr_arg.is_undefined() {
        (None, None, None, None, None)
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(tr_arg) {
        let Ok(rt) = try_get_prop(scope, obj, "readableType") else {
            return;
        };
        if !rt.is_undefined() {
            throw_range_error(
                scope,
                "Failed to construct 'TransformStream': Invalid readableType is specified.",
            );
            return;
        }
        let Ok(wt) = try_get_prop(scope, obj, "writableType") else {
            return;
        };
        if !wt.is_undefined() {
            throw_range_error(
                scope,
                "Failed to construct 'TransformStream': Invalid writableType is specified.",
            );
            return;
        }
        let Ok(st) = try_get_opt_method(scope, obj, "start") else {
            return;
        };
        let Ok(tr) = try_get_opt_method(scope, obj, "transform") else {
            return;
        };
        let Ok(fl) = try_get_opt_method(scope, obj, "flush") else {
            return;
        };
        let Ok(ca) = try_get_opt_method(scope, obj, "cancel") else {
            return;
        };
        (Some(obj), st, tr, fl, ca)
    } else {
        throw_type_error(
            scope,
            "Failed to construct 'TransformStream': transformer must be an object.",
        );
        return;
    };

    let Ok(w_strat) = extract_strategy(scope, args.get(1), 1.0) else {
        return;
    };
    let Ok(r_strat) = extract_strategy(scope, args.get(2), 0.0) else {
        return;
    };

    let this = args.this();
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::TransformStream,
        TransformStreamMarker,
    );

    let Some(ctrl) = WebIdlStore::new_instance(
        scope,
        InterfaceId::TransformStreamDefaultController,
        TransformControllerMarker,
    ) else {
        return;
    };
    set_private(scope, ctrl, PRIV_TSC_STREAM, this.into());
    set_private(scope, this, PRIV_TS_CONTROLLER, ctrl.into());
    if let Some(t) = tr_obj {
        set_private(scope, this, PRIV_TS_TRANSFORMER, t.into());
    }
    if let Some(f) = transform_fn {
        set_private(scope, this, PRIV_TS_TRANSFORM_FN, f.into());
    }
    if let Some(f) = flush_fn {
        set_private(scope, this, PRIV_TS_FLUSH_FN, f.into());
    }
    if let Some(f) = cancel_fn {
        set_private(scope, this, PRIV_TS_CANCEL_FN, f.into());
    }

    let pull_fn = v8::Function::builder(ts_readable_pull_cb)
        .length(0)
        .data(this.into())
        .build(scope);
    let r_cancel_fn = v8::Function::builder(ts_readable_cancel_cb)
        .length(1)
        .data(this.into())
        .build(scope);
    let Some(readable) = new_internal_readable_stream(
        scope,
        pull_fn,
        r_cancel_fn,
        r_strat.high_water_mark,
        r_strat.size_fn,
    ) else {
        return;
    };

    let w_write_fn = v8::Function::builder(ts_writable_write_cb)
        .length(2)
        .data(this.into())
        .build(scope);
    let w_close_fn = v8::Function::builder(ts_writable_close_cb)
        .length(0)
        .data(this.into())
        .build(scope);
    let w_abort_fn = v8::Function::builder(ts_writable_abort_cb)
        .length(1)
        .data(this.into())
        .build(scope);
    let Some(writable) = new_internal_writable_stream(
        scope,
        w_write_fn,
        w_close_fn,
        w_abort_fn,
        w_strat.high_water_mark,
        w_strat.size_fn,
        start_fn.is_none(),
    ) else {
        return;
    };

    set_private(scope, this, PRIV_TS_READABLE, readable.into());
    set_private(scope, this, PRIV_TS_WRITABLE, writable.into());

    if let Some(sf) = start_fn {
        let recv = tr_obj
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let Some(v) = sf.call(scope, recv, &[ctrl.into()]) else {
            return;
        };
        if let Some(p) = promise_resolve_value(scope, v) {
            if let (Some(ok_f), Some(err_f)) = (
                v8::Function::builder(ts_start_ok_cb)
                    .length(1)
                    .data(this.into())
                    .build(scope),
                v8::Function::builder(ts_error_both_cb)
                    .length(1)
                    .data(this.into())
                    .build(scope),
            ) {
                then_handled(scope, p, ok_f, err_f);
            }
        }
    }
}

fn ts_get_readable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = ts_readable(scope, args.this()) {
        rv.set(r.into());
    }
}

fn ts_get_writable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(w) = ts_writable(scope, args.this()) {
        rv.set(w.into());
    }
}

fn tsc_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(
        scope,
        "Failed to construct 'TransformStreamDefaultController': Illegal constructor",
    );
}

fn tsc_get_desired_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let desired = tsc_stream(scope, args.this())
        .and_then(|ts| ts_readable(scope, ts))
        .and_then(|r| readable_desired_size(scope, r));
    match desired {
        Some(n) => rv.set_double(n),
        None => rv.set_null(),
    }
}

fn tsc_enqueue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(ts) = tsc_stream(scope, args.this()) else {
        return;
    };
    let Some(r) = ts_readable(scope, ts) else {
        return;
    };
    let _ = readable_enqueue(scope, r, args.get(0));
}

fn tsc_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(ts) = tsc_stream(scope, args.this()) {
        error_both_sides(scope, ts, args.get(0));
    }
}

fn tsc_terminate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(ts) = tsc_stream(scope, args.this()) else {
        return;
    };
    if let Some(r) = ts_readable(scope, ts) {
        let _ = readable_close(scope, r);
    }
    if let Some(w) = ts_writable(scope, ts) {
        if let Some(m) = v8_str(scope, "TransformStream has been terminated.") {
            let err = v8::Exception::type_error(scope, m);
            writable_error_internal(scope, w, err);
        }
    }
}

/// Install `TransformStream` and `TransformStreamDefaultController` into the
/// current context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::TransformStream, ts_ctor, 0)
        .getter("readable", ts_get_readable)
        .getter("writable", ts_get_writable)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::TransformStreamDefaultController,
        tsc_ctor,
        0,
    )
    .getter("desiredSize", tsc_get_desired_size)
    .method("enqueue", tsc_enqueue, 0)
    .method("error", tsc_error, 0)
    .method("terminate", tsc_terminate, 0)
    .finish();
}
