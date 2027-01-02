//! Native V8 WHATWG `fetch(input, init)` and non-enumerable
//! `__drainCspViolations()` (`[Exposed=(Window,Worker)]`, Wave 6).
//!
//! - The request is a `fetch_ext::Request`, and its answer a delivery
//!   (`js_runtime::deliveries`).
//! - The `v8::Global`s of a fetch live until it is settled or its window is gone.
//! - `op_drain_csp_violations` is captured into a `v8::Private` slot on
//!   `globalThis` before `cleanup_bootstrap.js` strips `Deno`, and inherited
//!   into child iframe realms via [`WebIdlStore::capture_deno_op`].
//! - All synchronous validation/conversion errors return a rejected Promise
//!   per WHATWG Fetch §5.6 (never throwing synchronously).

mod execute;
mod request_parse;

use crate::js_runtime::webidl::builder::{get_prop, make_rejected_promise, to_rust_string, v8_str};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_OP_DRAIN_CSP: &str = "__bo_fetch_op_drain_csp__";

/// The most that a fetch sends (64 MiB).
const MAX_FETCH_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Register native `globalThis.fetch` and non-enumerable
/// `globalThis.__drainCspViolations` in the current realm and all future
/// child iframe realms.
pub fn install(scope: &mut v8::PinScope, _is_worker: bool) {
    install_fetch_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_fetch_in_context);
}

/// Reset hook invoked on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    execute::reset_for_reuse(scope);
}

fn install_fetch_in_context(scope: &mut v8::PinScope) {
    WebIdlStore::capture_deno_op(scope, PRIV_OP_DRAIN_CSP, "op_drain_csp_violations");

    let global = scope.get_current_context().global(scope);
    // `globalThis.fetch`: [Exposed=(Window,Worker)], length 1, non-constructable,
    // writable + enumerable + configurable (Chrome 148).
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
}

/// Extract the abort reason from an `AbortSignal`, defaulting to
/// `new DOMException("The operation was aborted.", "AbortError")` per Fetch.
fn abort_reason_or_default<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    signal: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Value> {
    if let Some(reason) = get_prop(scope, signal, "reason")
        && !reason.is_undefined()
    {
        return reason;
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

/// Helper to create a rejected Promise with a `TypeError` message.
fn reject_type_error<'s>(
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

/// Drain queued Rust CSP violations, record them in pure-Rust
/// `InternalPageState.csp_violations`, dispatch `securitypolicyviolation`
/// events on `document` & `window`, and emit Chrome-matching console errors.
/// Zero JS globals exposed on `globalThis`.
pub fn drain_csp_violations_native(scope: &mut v8::PinScope) {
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

        crate::js_runtime::internal_state::push_csp_violation(
            scope,
            crate::js_runtime::internal_state::CspViolationEntry {
                blocked_uri: blocked_uri.clone(),
                violated_directive: violated_dir.clone(),
                effective_directive: effective_dir.clone(),
                disposition: disposition.clone(),
                ..Default::default()
            },
        );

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
            && let Some(err_fn) = get_prop(tc, console_obj, "error")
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
