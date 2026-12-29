//! `ReadableStream` constructor, prototype getters/methods,
//! `[Symbol.asyncIterator]` context hook, and `ReadableStreamDefaultController`
//! callbacks (`[Exposed=(Window,Worker)]`).

use super::queuing::{
    extract_strategy, promise_resolve_value, reject_type_error, then_handled, try_get_opt_method,
};
use super::readable::{
    call_pull_if_needed, get_private_obj, get_stream_state, readable_cancel, readable_close,
    readable_desired_size, readable_enqueue, readable_error, readable_is_locked, ControllerTag,
    ReadableStreamState, PRIV_CTL_STREAM, PRIV_RS_CANCEL_FN, PRIV_RS_CONTROLLER, PRIV_RS_PULL_FN,
    PRIV_RS_QUEUE, PRIV_RS_READ_REQS, PRIV_RS_SIZE_FN, PRIV_RS_SOURCE_OBJ,
};
use super::{readable_byob, readable_pipe, readable_reader, readable_tee};
use crate::js_runtime::webidl::builder::{
    get_prop, require_construct_call, set_private, throw_range_error, throw_type_error,
    try_get_opt_string, try_get_prop, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

fn on_start_fulfilled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(rc) = get_stream_state(scope, stream) {
        rc.borrow_mut().started = true;
    }
    call_pull_if_needed(scope, stream);
}

fn on_start_rejected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(stream) = v8::Local::<v8::Object>::try_from(args.data()) {
        readable_error(scope, stream, args.get(0));
    }
}

fn rs_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ReadableStream") {
        return;
    }
    let src_val = args.get(0);
    let src_obj = if src_val.is_undefined() || src_val.is_null() {
        None
    } else if let Ok(o) = v8::Local::<v8::Object>::try_from(src_val) {
        Some(o)
    } else {
        throw_type_error(scope, "Underlying source must be an object.");
        return;
    };

    let mut is_byte = false;
    let mut auto_alloc: Option<usize> = None;
    let mut start_fn = None;
    let mut pull_fn = None;
    let mut cancel_fn = None;

    if let Some(obj) = src_obj {
        let Ok(type_str) = try_get_opt_string(scope, obj, "type") else {
            return;
        };
        if let Some(t) = type_str {
            if t == "bytes" {
                is_byte = true;
            } else {
                throw_type_error(
                    scope,
                    &format!("Failed to construct 'ReadableStream': Invalid type '{t}'."),
                );
                return;
            }
        }
        if is_byte {
            let Ok(av) = try_get_prop(scope, obj, "autoAllocateChunkSize") else {
                return;
            };
            if !av.is_undefined() {
                let Some(n) = av.number_value(scope) else {
                    return;
                };
                if !n.is_finite() || n < 1.0 || n.fract() != 0.0 || n > (u32::MAX as f64) {
                    throw_type_error(scope, "autoAllocateChunkSize must be a positive integer.");
                    return;
                }
                auto_alloc = Some(n as usize);
            }
        }
        let Ok(s) = try_get_opt_method(scope, obj, "start") else {
            return;
        };
        let Ok(p) = try_get_opt_method(scope, obj, "pull") else {
            return;
        };
        let Ok(c) = try_get_opt_method(scope, obj, "cancel") else {
            return;
        };
        start_fn = s;
        pull_fn = p;
        cancel_fn = c;
    }

    let default_hwm = if is_byte { 0.0 } else { 1.0 };
    let Ok(strat) = extract_strategy(scope, args.get(1), default_hwm) else {
        return;
    };
    if is_byte && strat.size_fn.is_some() {
        throw_range_error(
            scope,
            "The strategy for a byte stream cannot have a size function.",
        );
        return;
    }

    let this = args.this();
    let state = Rc::new(RefCell::new(ReadableStreamState::new(
        is_byte,
        strat.high_water_mark,
        auto_alloc,
        false,
    )));
    WebIdlStore::wrap(scope, this, InterfaceId::ReadableStream, state);

    let ctl_id = if is_byte {
        InterfaceId::ReadableByteStreamController
    } else {
        InterfaceId::ReadableStreamDefaultController
    };
    let Some(ctl) = WebIdlStore::new_instance(scope, ctl_id, ControllerTag) else {
        return;
    };
    set_private(scope, this, PRIV_RS_CONTROLLER, ctl.into());
    set_private(scope, ctl, PRIV_CTL_STREAM, this.into());
    let qmap = v8::Map::new(scope);
    let rmap = v8::Map::new(scope);
    set_private(scope, this, PRIV_RS_QUEUE, qmap.into());
    set_private(scope, this, PRIV_RS_READ_REQS, rmap.into());
    if let Some(o) = src_obj {
        set_private(scope, this, PRIV_RS_SOURCE_OBJ, o.into());
    }
    if let Some(f) = pull_fn {
        set_private(scope, this, PRIV_RS_PULL_FN, f.into());
    }
    if let Some(f) = cancel_fn {
        set_private(scope, this, PRIV_RS_CANCEL_FN, f.into());
    }
    if let Some(f) = strat.size_fn {
        set_private(scope, this, PRIV_RS_SIZE_FN, f.into());
    }

    let start_res = if let Some(sf) = start_fn {
        let recv = src_obj
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let Some(res) = sf.call(scope, recv, &[ctl.into()]) else {
            return;
        };
        res
    } else {
        v8::undefined(scope).into()
    };

    if let Some(promise) = promise_resolve_value(scope, start_res) {
        if let (Some(ok), Some(err)) = (
            v8::Function::builder(on_start_fulfilled)
                .data(this.into())
                .build(scope),
            v8::Function::builder(on_start_rejected)
                .data(this.into())
                .build(scope),
        ) {
            then_handled(scope, promise, ok, err);
        }
    }
}

fn rs_get_locked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(readable_is_locked(scope, args.this()));
}

fn rs_cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if readable_is_locked(scope, this) {
        if let Some(p) = reject_type_error(scope, "Cannot cancel a locked stream.") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = readable_cancel(scope, this, args.get(0)) {
        rv.set(p.into());
    }
}

fn rs_get_reader<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let opts = args.get(0);
    let mode = if opts.is_undefined() || opts.is_null() {
        None
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(opts) {
        let Ok(m) = try_get_opt_string(scope, obj, "mode") else {
            return;
        };
        m
    } else {
        throw_type_error(scope, "getReader options must be an object.");
        return;
    };
    let reader = match mode.as_deref() {
        None => readable_reader::new_default_reader(scope, this),
        Some("byob") => readable_byob::new_byob_reader(scope, this),
        Some(other) => {
            throw_type_error(scope, &format!("Invalid reader mode '{other}'."));
            None
        }
    };
    if let Some(r) = reader {
        rv.set(r.into());
    }
}

fn ctl_desired_size<'s>(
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

fn ctl_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) {
        let _ = readable_close(scope, stream);
    }
}

fn ctl_enqueue<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) {
        let _ = readable_enqueue(scope, stream, args.get(0));
    }
}

fn ctl_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(stream) = get_private_obj(scope, args.this(), PRIV_CTL_STREAM) {
        readable_error(scope, stream, args.get(0));
    }
}

fn install_async_iterator_alias(scope: &mut v8::PinScope) {
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::ReadableStream) else {
        return;
    };
    let Some(values_fn) = get_prop(scope, proto, "values") else {
        return;
    };
    let sym = v8::Symbol::get_async_iterator(scope);
    let _ = proto.define_own_property(
        scope,
        sym.into(),
        values_fn,
        v8::PropertyAttribute::DONT_ENUM,
    );
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::ReadableStream, rs_ctor, 0)
        .getter("locked", rs_get_locked)
        .method("cancel", rs_cancel, 0)
        .method("getReader", rs_get_reader, 0)
        .method("pipeThrough", readable_pipe::rs_pipe_through_cb, 1)
        .method("pipeTo", readable_pipe::rs_pipe_to_cb, 1)
        .method("tee", readable_tee::rs_tee_cb, 0)
        .method("values", readable_tee::rs_values_cb, 0)
        .finish();

    install_async_iterator_alias(scope);
    WebIdlStore::register_context_hook(scope, install_async_iterator_alias);

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ReadableStreamDefaultController)
        .getter("desiredSize", ctl_desired_size)
        .method("close", ctl_close, 0)
        .method("enqueue", ctl_enqueue, 0)
        .method("error", ctl_error, 0)
        .finish();
}
