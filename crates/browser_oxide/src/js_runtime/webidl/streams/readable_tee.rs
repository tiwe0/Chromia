//! Native V8 WHATWG Streams `ReadableStream.prototype.tee()` and
//! `ReadableStream.prototype.values()` / `[Symbol.asyncIterator]`
//! (`[Exposed=(Window,Worker)]`, zero `v8::Global`).

use super::queuing::{
    deferred_promise, make_deferred, make_read_result, promise_resolve_value, reject_deferred,
    reject_type_error, resolve_deferred, then_handled,
};
use super::readable::{
    get_private_obj, new_internal_readable_stream, readable_cancel, readable_close,
    readable_enqueue, readable_error, PRIV_RDR_CLOSED_PROMISE,
};
use super::readable_reader::{default_reader_read, new_default_reader, release_reader_lock};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_rejected_promise, make_resolved_promise, set_private,
    throw_type_error, try_get_opt_bool, v8_str,
};
use deno_core::v8;

const PRIV_TEE_STREAM: &str = "__bo_tee_stream__";
const PRIV_TEE_READER: &str = "__bo_tee_reader__";
const PRIV_TEE_B1: &str = "__bo_tee_b1__";
const PRIV_TEE_B2: &str = "__bo_tee_b2__";
const PRIV_TEE_R1: &str = "__bo_tee_r1__";
const PRIV_TEE_R2: &str = "__bo_tee_r2__";
const PRIV_TEE_CANCEL_DEF: &str = "__bo_tee_cancel_def__";
const PRIV_TEE_FLAGS: &str = "__bo_tee_flags__";

const TEE_READING: u32 = 1 << 0;
const TEE_READ_AGAIN: u32 = 1 << 1;
const TEE_CANCELED_1: u32 = 1 << 2;
const TEE_CANCELED_2: u32 = 1 << 3;
const TEE_SETTLED: u32 = 1 << 4;

const PRIV_ITER_READER: &str = "__bo_rs_iter_reader__";
const PRIV_ITER_PREVENT_CANCEL: &str = "__bo_rs_iter_pc__";
const PRIV_ITER_DONE: &str = "__bo_rs_iter_done__";
const PRIV_ITER_PROTO: &str = "__bo_rs_async_iter_proto__";

fn get_flags(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> u32 {
    get_private(scope, obj, PRIV_TEE_FLAGS)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0)
}

fn set_flags(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, flags: u32) {
    let v = v8::Integer::new_from_unsigned(scope, flags);
    set_private(scope, obj, PRIV_TEE_FLAGS, v.into());
}

// ---------------------------------------------------------------------------
// tee()
// ---------------------------------------------------------------------------

fn tee_on_read_ok<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let mut flags = get_flags(scope, carrier);
    flags &= !TEE_READING;
    let read_again = (flags & TEE_READ_AGAIN) != 0;
    flags &= !TEE_READ_AGAIN;
    set_flags(scope, carrier, flags);

    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    if get_prop(scope, res_obj, "done").is_some_and(|v| v.boolean_value(scope)) {
        set_flags(scope, carrier, flags | TEE_SETTLED);
        if (flags & TEE_CANCELED_1) == 0 {
            if let Some(b1) = get_private_obj(scope, carrier, PRIV_TEE_B1) {
                let _ = readable_close(scope, b1);
            }
        }
        if (flags & TEE_CANCELED_2) == 0 {
            if let Some(b2) = get_private_obj(scope, carrier, PRIV_TEE_B2) {
                let _ = readable_close(scope, b2);
            }
        }
        if let Some(def) = get_private(scope, carrier, PRIV_TEE_CANCEL_DEF) {
            let undef = v8::undefined(scope).into();
            resolve_deferred(scope, def, undef);
        }
        return;
    }

    let chunk = get_prop(scope, res_obj, "value").unwrap_or_else(|| v8::undefined(scope).into());
    if (flags & TEE_CANCELED_1) == 0 {
        if let Some(b1) = get_private_obj(scope, carrier, PRIV_TEE_B1) {
            let _ = readable_enqueue(scope, b1, chunk);
        }
    }
    if (flags & TEE_CANCELED_2) == 0 {
        if let Some(b2) = get_private_obj(scope, carrier, PRIV_TEE_B2) {
            let _ = readable_enqueue(scope, b2, chunk);
        }
    }
    if read_again {
        tee_pull_impl(scope, carrier);
    }
}

fn tee_on_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let flags = get_flags(scope, carrier);
    if (flags & TEE_SETTLED) != 0 {
        return;
    }
    set_flags(scope, carrier, (flags & !TEE_READING) | TEE_SETTLED);
    let reason = args.get(0);
    if (flags & TEE_CANCELED_1) == 0 {
        if let Some(b1) = get_private_obj(scope, carrier, PRIV_TEE_B1) {
            readable_error(scope, b1, reason);
        }
    }
    if (flags & TEE_CANCELED_2) == 0 {
        if let Some(b2) = get_private_obj(scope, carrier, PRIV_TEE_B2) {
            readable_error(scope, b2, reason);
        }
    }
    // WHATWG Streams §4.3.14 step 17: if either branch is not yet canceled,
    // settle the shared cancelPromise with undefined so a canceled sibling
    // never hangs forever when the source errors.
    if (flags & (TEE_CANCELED_1 | TEE_CANCELED_2)) != (TEE_CANCELED_1 | TEE_CANCELED_2) {
        if let Some(def) = get_private(scope, carrier, PRIV_TEE_CANCEL_DEF).filter(|v| v.is_array())
        {
            let undef = v8::undefined(scope).into();
            resolve_deferred(scope, def, undef);
        }
    }
}

fn tee_pull_impl(scope: &mut v8::PinScope, carrier: v8::Local<v8::Object>) {
    let flags = get_flags(scope, carrier);
    if (flags & TEE_SETTLED) != 0 {
        return;
    }
    if (flags & TEE_READING) != 0 {
        set_flags(scope, carrier, flags | TEE_READ_AGAIN);
        return;
    }
    set_flags(scope, carrier, flags | TEE_READING);

    let Some(reader) = get_private_obj(scope, carrier, PRIV_TEE_READER) else {
        return;
    };
    let Some(rp) = default_reader_read(scope, reader) else {
        return;
    };
    if let (Some(ok), Some(err)) = (
        v8::Function::builder(tee_on_read_ok)
            .data(carrier.into())
            .build(scope),
        v8::Function::builder(tee_on_error)
            .data(carrier.into())
            .build(scope),
    ) {
        then_handled(scope, rp, ok, err);
    }
}

fn tee_pull_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) {
        tee_pull_impl(scope, carrier);
    }
}

fn tee_cancel_resolve_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    resolve_deferred(scope, args.data(), args.get(0));
}

fn tee_cancel_reject_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    reject_deferred(scope, args.data(), args.get(0), false);
}

fn tee_cancel_branch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    carrier: v8::Local<v8::Object>,
    branch_flag: u32,
    reason_key: &str,
    reason: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let flags = get_flags(scope, carrier) | branch_flag;
    set_flags(scope, carrier, flags);
    set_private(scope, carrier, reason_key, reason);

    if (flags & (TEE_CANCELED_1 | TEE_CANCELED_2)) == (TEE_CANCELED_1 | TEE_CANCELED_2) {
        let r1 =
            get_private(scope, carrier, PRIV_TEE_R1).unwrap_or_else(|| v8::undefined(scope).into());
        let r2 =
            get_private(scope, carrier, PRIV_TEE_R2).unwrap_or_else(|| v8::undefined(scope).into());
        let composite = v8::Array::new_with_elements(scope, &[r1, r2]);
        if let Some(stream) = get_private_obj(scope, carrier, PRIV_TEE_STREAM) {
            if let Some(cp) = readable_cancel(scope, stream, composite.into()) {
                if let Some(def) = get_private(scope, carrier, PRIV_TEE_CANCEL_DEF) {
                    if let (Some(ok), Some(err)) = (
                        v8::Function::builder(tee_cancel_resolve_cb)
                            .data(def)
                            .build(scope),
                        v8::Function::builder(tee_cancel_reject_cb)
                            .data(def)
                            .build(scope),
                    ) {
                        then_handled(scope, cp, ok, err);
                    }
                }
            }
        }
    }
    let def = get_private(scope, carrier, PRIV_TEE_CANCEL_DEF)?;
    deferred_promise(scope, def).map(Into::into)
}

fn tee_cancel1_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) {
        if let Some(p) = tee_cancel_branch(scope, carrier, TEE_CANCELED_1, PRIV_TEE_R1, args.get(0))
        {
            rv.set(p);
        }
    }
}

fn tee_cancel2_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Ok(carrier) = v8::Local::<v8::Object>::try_from(args.data()) {
        if let Some(p) = tee_cancel_branch(scope, carrier, TEE_CANCELED_2, PRIV_TEE_R2, args.get(0))
        {
            rv.set(p);
        }
    }
}

fn noop_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

pub(super) fn rs_tee_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let stream = args.this();
    let Some(reader) = new_default_reader(scope, stream) else {
        return;
    };
    let Some(cancel_def) = make_deferred(scope) else {
        return;
    };

    let carrier = v8::Object::new(scope);
    set_private(scope, carrier, PRIV_TEE_STREAM, stream.into());
    set_private(scope, carrier, PRIV_TEE_READER, reader.into());
    set_private(scope, carrier, PRIV_TEE_CANCEL_DEF, cancel_def.into());
    set_flags(scope, carrier, 0);

    let Some(p1) = v8::Function::builder(tee_pull_cb)
        .data(carrier.into())
        .build(scope)
    else {
        return;
    };
    let Some(p2) = v8::Function::builder(tee_pull_cb)
        .data(carrier.into())
        .build(scope)
    else {
        return;
    };
    let Some(c1) = v8::Function::builder(tee_cancel1_cb)
        .data(carrier.into())
        .build(scope)
    else {
        return;
    };
    let Some(c2) = v8::Function::builder(tee_cancel2_cb)
        .data(carrier.into())
        .build(scope)
    else {
        return;
    };

    let Some(b1) = new_internal_readable_stream(scope, Some(p1), Some(c1), 1.0, None) else {
        return;
    };
    let Some(b2) = new_internal_readable_stream(scope, Some(p2), Some(c2), 1.0, None) else {
        return;
    };
    set_private(scope, carrier, PRIV_TEE_B1, b1.into());
    set_private(scope, carrier, PRIV_TEE_B2, b2.into());

    if let Some(cval) = get_private(scope, reader, PRIV_RDR_CLOSED_PROMISE) {
        if let Ok(cp) = v8::Local::<v8::Promise>::try_from(cval) {
            if let (Some(noop), Some(err_fn)) = (
                v8::Function::builder(noop_cb).build(scope),
                v8::Function::builder(tee_on_error)
                    .data(carrier.into())
                    .build(scope),
            ) {
                then_handled(scope, cp, noop, err_fn);
            }
        }
    }

    let out = v8::Array::new_with_elements(scope, &[b1.into(), b2.into()]);
    rv.set(out.into());
}

// ---------------------------------------------------------------------------
// values() & [Symbol.asyncIterator]
// ---------------------------------------------------------------------------

fn iter_on_read_ok<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if let (Ok(iter), Ok(res_obj)) = (
        v8::Local::<v8::Object>::try_from(args.data()),
        v8::Local::<v8::Object>::try_from(val),
    ) {
        if get_prop(scope, res_obj, "done").is_some_and(|v| v.boolean_value(scope)) {
            let t = v8::Boolean::new(scope, true);
            set_private(scope, iter, PRIV_ITER_DONE, t.into());
            if let Some(r) = get_private_obj(scope, iter, PRIV_ITER_READER) {
                release_reader_lock(scope, r);
            }
        }
    }
    rv.set(val);
}

fn iter_on_read_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Ok(iter) = v8::Local::<v8::Object>::try_from(args.data()) {
        let t = v8::Boolean::new(scope, true);
        set_private(scope, iter, PRIV_ITER_DONE, t.into());
        if let Some(r) = get_private_obj(scope, iter, PRIV_ITER_READER) {
            release_reader_lock(scope, r);
        }
    }
    if let Some(p) = make_rejected_promise(scope, args.get(0)) {
        rv.set(p.into());
    }
}

fn iter_next_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if get_private(scope, this, PRIV_ITER_DONE).is_some_and(|v| v.boolean_value(scope)) {
        let undef = v8::undefined(scope).into();
        let res = make_read_result(scope, undef, true);
        if let Some(p) = make_resolved_promise(scope, res.into()) {
            rv.set(p.into());
        }
        return;
    }
    let Some(reader) = get_private_obj(scope, this, PRIV_ITER_READER) else {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    let Some(read_p) = default_reader_read(scope, reader) else {
        return;
    };
    if let (Some(ok), Some(err)) = (
        v8::Function::builder(iter_on_read_ok)
            .data(this.into())
            .build(scope),
        v8::Function::builder(iter_on_read_err)
            .data(this.into())
            .build(scope),
    ) {
        if let Some(chained) = read_p.then2(scope, ok, err) {
            rv.set(chained.into());
        }
    }
}

fn iter_return_finish_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let res = make_read_result(scope, args.data(), true);
    rv.set(res.into());
}

fn iter_return_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let ret_val = args.get(0);
    if get_private(scope, this, PRIV_ITER_DONE).is_some_and(|v| v.boolean_value(scope)) {
        let res = make_read_result(scope, ret_val, true);
        if let Some(p) = make_resolved_promise(scope, res.into()) {
            rv.set(p.into());
        }
        return;
    }
    let t = v8::Boolean::new(scope, true);
    set_private(scope, this, PRIV_ITER_DONE, t.into());

    let prevent_cancel =
        get_private(scope, this, PRIV_ITER_PREVENT_CANCEL).is_some_and(|v| v.boolean_value(scope));
    let Some(reader) = get_private_obj(scope, this, PRIV_ITER_READER) else {
        let res = make_read_result(scope, ret_val, true);
        if let Some(p) = make_resolved_promise(scope, res.into()) {
            rv.set(p.into());
        }
        return;
    };

    if prevent_cancel {
        release_reader_lock(scope, reader);
        let res = make_read_result(scope, ret_val, true);
        if let Some(p) = make_resolved_promise(scope, res.into()) {
            rv.set(p.into());
        }
        return;
    }

    let cancel_p = get_prop(scope, reader, "cancel")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|f| f.call(scope, reader.into(), &[ret_val]))
        .and_then(|v| promise_resolve_value(scope, v));
    release_reader_lock(scope, reader);
    if let Some(cp) = cancel_p {
        if let Some(fin) = v8::Function::builder(iter_return_finish_cb)
            .data(ret_val)
            .build(scope)
        {
            if let Some(chained) = cp.then(scope, fin) {
                rv.set(chained.into());
                return;
            }
        }
    }
    let res = make_read_result(scope, ret_val, true);
    if let Some(p) = make_resolved_promise(scope, res.into()) {
        rv.set(p.into());
    }
}

fn iter_self_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.this().into());
}

fn get_or_create_async_iter_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_ITER_PROTO) {
        if let Ok(o) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(o);
        }
    }
    let proto = v8::Object::new(scope);
    let next_fn = v8::Function::builder(iter_next_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(n) = v8_str(scope, "next") {
        next_fn.set_name(n);
        let _ =
            proto.define_own_property(scope, n.into(), next_fn.into(), v8::PropertyAttribute::NONE);
    }
    let ret_fn = v8::Function::builder(iter_return_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(n) = v8_str(scope, "return") {
        ret_fn.set_name(n);
        let _ =
            proto.define_own_property(scope, n.into(), ret_fn.into(), v8::PropertyAttribute::NONE);
    }
    let self_fn = v8::Function::builder(iter_self_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)?;
    if let Some(n) = v8_str(scope, "[Symbol.asyncIterator]") {
        self_fn.set_name(n);
    }
    let sym = v8::Symbol::get_async_iterator(scope);
    let _ = proto.define_own_property(
        scope,
        sym.into(),
        self_fn.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
    set_private(scope, global, PRIV_ITER_PROTO, proto.into());
    Some(proto)
}

pub(super) fn rs_values_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let stream = args.this();
    let opts = args.get(0);
    let prevent_cancel = if opts.is_undefined() || opts.is_null() {
        false
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(opts) {
        let Ok(pc) = try_get_opt_bool(scope, obj, "preventCancel") else {
            return;
        };
        pc.unwrap_or(false)
    } else {
        throw_type_error(scope, "values options must be an object.");
        return;
    };

    let Some(reader) = new_default_reader(scope, stream) else {
        return;
    };
    let Some(proto) = get_or_create_async_iter_proto(scope) else {
        return;
    };
    let iter = v8::Object::new(scope);
    iter.set_prototype(scope, proto.into());
    set_private(scope, iter, PRIV_ITER_READER, reader.into());
    let pc_v = v8::Boolean::new(scope, prevent_cancel);
    set_private(scope, iter, PRIV_ITER_PREVENT_CANCEL, pc_v.into());
    let done_v = v8::Boolean::new(scope, false);
    set_private(scope, iter, PRIV_ITER_DONE, done_v.into());
    rv.set(iter.into());
}
