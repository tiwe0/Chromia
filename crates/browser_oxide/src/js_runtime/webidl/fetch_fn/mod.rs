//! Native V8 WHATWG `fetch(input, init)` and non-enumerable
//! `__drainCspViolations()` (`[Exposed=(Window,Worker)]`, Wave 6).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC-cycle roots.
//! - Pristine `Deno.core.ops.{op_fetch, op_blob_fetch_bytes, op_cookie_get,
//!   op_drain_csp_violations}` are captured into `v8::Private` slots on
//!   `globalThis` before `cleanup_bootstrap.js` strips `Deno`, and inherited
//!   into child iframe realms via [`WebIdlStore::capture_deno_op`].
//! - All synchronous validation/conversion errors return a rejected Promise
//!   per WHATWG Fetch §5.6 (never throwing synchronously).
//! - ZERO install-time timers or microtasks scheduled (avoids MultiThread
//!   tokio abort when runtimes are created in test harnesses).

mod execute;
mod local_schemes;
mod request_parse;
mod telemetry;

use crate::js_runtime::webidl::builder::{
    get_private, get_prop, make_rejected_promise, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) const PRIV_OP_FETCH: &str = "__bo_fetch_op_fetch__";
pub(super) const PRIV_OP_BLOB_FETCH: &str = "__bo_fetch_op_blob__";
pub(super) const PRIV_OP_COOKIE_GET: &str = "__bo_fetch_op_cookie_get__";
pub(super) const PRIV_OP_DRAIN_CSP: &str = "__bo_fetch_op_drain_csp__";
pub(super) const PRIV_UNREF_OP: &str = "__bo_fetch_unref_op__";
const PRIV_ORIG_PROMISE: &str = "__bo_fetch_orig_promise__";

/// Upper bound (64 MiB) on serialized HTTP/blob fetch payloads to prevent
/// single-call OOM DoS.
pub(super) const MAX_FETCH_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Upper bound (16 MiB) on decoded inline `data:` URL payloads.
pub(super) const MAX_DATA_URI_BYTES: usize = 16 * 1024 * 1024;

/// Register native `globalThis.fetch` and non-enumerable
/// `globalThis.__drainCspViolations` in the current realm and all future
/// child iframe realms.
pub fn install(scope: &mut v8::PinScope, _is_worker: bool) {
    install_fetch_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_fetch_in_context);
}

/// Reset hook invoked on warm page reuse.
///
/// Deliberately leaves `globalThis.fetch` untouched because `page.rs` wraps
/// `globalThis.fetch` once at page construction for `_browser_oxide.__fetchLog`
/// and only clears the log array during `Page::reset_for_reuse`.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    // Re-capture ops if missing (no-op when already captured) and ensure the
    // non-enumerable CSP drain helper remains intact.
    capture_fetch_ops(scope);
}

fn capture_fetch_ops(scope: &mut v8::PinScope) {
    WebIdlStore::capture_deno_op(scope, PRIV_OP_FETCH, "op_fetch");
    WebIdlStore::capture_deno_op(scope, PRIV_OP_BLOB_FETCH, "op_blob_fetch_bytes");
    WebIdlStore::capture_deno_op(scope, PRIV_OP_COOKIE_GET, "op_cookie_get");
    WebIdlStore::capture_deno_op(scope, PRIV_OP_DRAIN_CSP, "op_drain_csp_violations");
    WebIdlStore::capture_deno_core_fn(scope, PRIV_UNREF_OP, "unrefOpPromise");
}

fn install_fetch_in_context(scope: &mut v8::PinScope) {
    capture_fetch_ops(scope);

    let global = scope.get_current_context().global(scope);
    if get_private(scope, global, PRIV_ORIG_PROMISE).is_none_or(|v| !v.is_function()) {
        if let Some(p) = get_prop(scope, global, "Promise") {
            if p.is_function() {
                set_private(scope, global, PRIV_ORIG_PROMISE, p);
            }
        }
    }

    // `globalThis.fetch`: [Exposed=(Window,Worker)], length 1, non-constructable,
    // writable + enumerable + configurable (Chrome 148 + page.rs `__fetchLog`).
    if let (Some(k), Some(fetch_fn)) = (
        v8_str(scope, "fetch"),
        v8::Function::builder(fetch_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        fetch_fn.set_name(k);
        let _ = global.define_own_property(
            scope,
            k.into(),
            fetch_fn.into(),
            v8::PropertyAttribute::NONE,
        );
    }

    // Non-enumerable `globalThis.__drainCspViolations` (preserves
    // `tests/csp_enforcement.rs` without leaking into `Object.keys(window)`).
    if let (Some(k), Some(drain_fn)) = (
        v8_str(scope, "__drainCspViolations"),
        v8::Function::builder(drain_csp_violations_cb)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        drain_fn.set_name(k);
        let _ = global.define_own_property(
            scope,
            k.into(),
            drain_fn.into(),
            v8::PropertyAttribute::DONT_ENUM,
        );
    }
}

/// Extract the abort reason from an `AbortSignal`, defaulting to
/// `new DOMException("The operation was aborted.", "AbortError")` per Fetch.
pub(super) fn abort_reason_or_default<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(reason) = get_prop(scope, signal, "reason") {
        if !reason.is_undefined() {
            return reason;
        }
    }
    if let Some(ex) = new_dom_exception(scope, "The operation was aborted.", "AbortError") {
        return ex.into();
    }
    if let Some(s) = v8_str(scope, "The operation was aborted.") {
        v8::Exception::error(scope, s)
    } else {
        v8::undefined(scope).into()
    }
}

fn capture_resolvers_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(tuple) = v8::Local::<v8::Array>::try_from(args.data()) {
        let _ = tuple.set_index(scope, 1, args.get(0));
        let _ = tuple.set_index(scope, 2, args.get(1));
    }
}

/// Allocate a GC-safe deferred promise tuple `[promise, resolveFn, rejectFn]`
/// using the pristine realm `Promise` constructor (zero `v8::Global` roots).
pub(super) fn make_deferred<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<(v8::Local<'s, v8::Array>, v8::Local<'s, v8::Promise>)> {
    let global = scope.get_current_context().global(scope);
    let p_val = get_private(scope, global, PRIV_ORIG_PROMISE)
        .filter(|v| v.is_function())
        .or_else(|| get_prop(scope, global, "Promise"))?;
    let p_ctor = v8::Local::<v8::Function>::try_from(p_val).ok()?;
    let tuple = v8::Array::new(scope, 3);
    let exec = v8::Function::builder(capture_resolvers_cb)
        .length(2)
        .data(tuple.into())
        .build(scope)?;
    let prom_obj = p_ctor.new_instance(scope, &[exec.into()])?;
    let prom = v8::Local::<v8::Promise>::try_from(v8::Local::<v8::Value>::from(prom_obj)).ok()?;
    let _ = tuple.set_index(scope, 0, prom.into());
    Some((tuple, prom))
}

/// Resolve a deferred tuple created by [`make_deferred`] with `val`.
pub(super) fn resolve_deferred(
    scope: &mut v8::PinScope,
    deferred: v8::Local<v8::Array>,
    val: v8::Local<v8::Value>,
) {
    if let Some(Ok(resolve_fn)) = deferred
        .get_index(scope, 1)
        .map(v8::Local::<v8::Function>::try_from)
    {
        let undef = v8::undefined(scope).into();
        let _ = resolve_fn.call(scope, undef, &[val]);
    }
}

/// Reject a deferred tuple created by [`make_deferred`] with `reason`.
pub(super) fn reject_deferred(
    scope: &mut v8::PinScope,
    deferred: v8::Local<v8::Array>,
    reason: v8::Local<v8::Value>,
) {
    if let Some(Ok(reject_fn)) = deferred
        .get_index(scope, 2)
        .map(v8::Local::<v8::Function>::try_from)
    {
        let undef = v8::undefined(scope).into();
        let _ = reject_fn.call(scope, undef, &[reason]);
    }
}

/// Helper to create a rejected Promise with a `TypeError` message.
pub(super) fn reject_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let s = v8_str(scope, msg)?;
    let err = v8::Exception::type_error(scope, s);
    make_rejected_promise(scope, err)
}

fn fetch_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let promise: Option<v8::Local<'s, v8::Promise>> = {
        v8::tc_scope!(let tc, scope);
        match request_parse::parse_fetch_args(tc, &args) {
            Ok(parsed) => execute::dispatch_fetch(tc, parsed),
            Err(request_parse::ParseErr::JsThrown) => {
                let exc = tc.exception().unwrap_or_else(|| {
                    let s = v8_str(tc, "Failed to execute 'fetch'").unwrap();
                    v8::Exception::type_error(tc, s)
                });
                make_rejected_promise(tc, exc)
            }
            Err(request_parse::ParseErr::TypeError(msg)) => reject_type_error(tc, &msg),
            Err(request_parse::ParseErr::RejectValue(val)) => make_rejected_promise(tc, val),
        }
    };
    if let Some(p) = promise {
        rv.set(p.into());
    }
}

fn drain_csp_violations_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(drain_op) = WebIdlStore::get_captured_fn(scope, PRIV_OP_DRAIN_CSP) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let violations_val = {
        v8::tc_scope!(let tc, scope);
        drain_op.call(tc, global.into(), &[])
    };
    let Some(Ok(violations)) = violations_val.map(v8::Local::<v8::Array>::try_from) else {
        return;
    };
    let len = violations.length();
    if len == 0 {
        return;
    }

    let spv_ctor = WebIdlStore::get_constructor(scope, InterfaceId::SecurityPolicyViolationEvent);
    let custom_ctor = WebIdlStore::get_constructor(scope, InterfaceId::CustomEvent);
    let doc_obj =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());

    for i in 0..len {
        let Some(item_val) = violations.get_index(scope, i) else {
            continue;
        };
        let Ok(item) = v8::Local::<v8::Object>::try_from(item_val) else {
            continue;
        };
        let blocked_uri = get_prop(scope, item, "blockedURI")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        let effective_dir = get_prop(scope, item, "effectiveDirective")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        let violated_dir = get_prop(scope, item, "violatedDirective")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_default();
        let disposition = get_prop(scope, item, "disposition")
            .and_then(|v| to_rust_string(scope, v))
            .unwrap_or_else(|| "enforce".to_string());

        let ev_obj = build_spv_event(
            scope,
            spv_ctor,
            custom_ctor,
            &SpvFields {
                blocked_uri: &blocked_uri,
                violated_dir: &violated_dir,
                effective_dir: &effective_dir,
                disposition: &disposition,
            },
            item,
        );

        if let Some(ev) = ev_obj {
            if let Some(doc) = doc_obj {
                dispatch_best_effort(scope, doc, ev);
            }
            dispatch_best_effort(scope, global, ev);
        }

        // Log matching Chrome's CSP console error.
        v8::tc_scope!(let tc, scope);
        if let Some(console_obj) =
            get_prop(tc, global, "console").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            if let Some(err_fn) = get_prop(tc, console_obj, "error")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            {
                let msg = format!(
                    "Refused to load '{blocked_uri}' because it violates the following Content Security Policy directive: \"{effective_dir}\"."
                );
                if let Some(m) = v8_str(tc, &msg) {
                    let _ = err_fn.call(tc, console_obj.into(), &[m.into()]);
                }
            }
        }
    }
}

struct SpvFields<'a> {
    blocked_uri: &'a str,
    violated_dir: &'a str,
    effective_dir: &'a str,
    disposition: &'a str,
}

fn build_spv_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spv_ctor: Option<v8::Local<'s, v8::Function>>,
    custom_ctor: Option<v8::Local<'s, v8::Function>>,
    fields: &SpvFields<'_>,
    raw_item: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ev_type = v8_str(scope, "securitypolicyviolation")?;
    if let Some(ctor) = spv_ctor {
        let init = v8::Object::new(scope);
        set_obj_prop(scope, init, "bubbles", v8::Boolean::new(scope, true).into());
        set_obj_prop(
            scope,
            init,
            "cancelable",
            v8::Boolean::new(scope, false).into(),
        );
        if let Some(v) = v8_str(scope, fields.blocked_uri) {
            set_obj_prop(scope, init, "blockedURI", v.into());
        }
        if let Some(v) = v8_str(scope, fields.violated_dir) {
            set_obj_prop(scope, init, "violatedDirective", v.into());
        }
        if let Some(v) = v8_str(scope, fields.effective_dir) {
            set_obj_prop(scope, init, "effectiveDirective", v.into());
        }
        if let Some(v) = v8_str(scope, fields.disposition) {
            set_obj_prop(scope, init, "disposition", v.into());
        }
        v8::tc_scope!(let tc, scope);
        if let Some(ev) = ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
            return Some(ev);
        }
    }
    if let Some(ctor) = custom_ctor {
        let init = v8::Object::new(scope);
        set_obj_prop(scope, init, "bubbles", v8::Boolean::new(scope, true).into());
        set_obj_prop(
            scope,
            init,
            "cancelable",
            v8::Boolean::new(scope, false).into(),
        );
        set_obj_prop(scope, init, "detail", raw_item.into());
        v8::tc_scope!(let tc, scope);
        if let Some(ev) = ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
            return Some(ev);
        }
    }
    None
}

fn set_obj_prop(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    val: v8::Local<v8::Value>,
) {
    if let Some(k) = v8_str(scope, name) {
        let _ = obj.set(scope, k.into(), val);
    }
}

fn dispatch_best_effort(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event: v8::Local<v8::Object>,
) {
    v8::tc_scope!(let tc, scope);
    if let Some(df) = get_prop(tc, target, "dispatchEvent")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let _ = df.call(tc, target.into(), &[event.into()]);
    }
}
