//! Async dynamic `<script>` (classic parallel/ordered + ES module) and
//! `<link rel="stylesheet">` loaders backed by pristine `op_fetch_resource_async`
//! (shared HTTP/2 pool, exact `script-src-elem`/`style-src-elem` CSP + nonce,
//! immune to `window.fetch` overrides) plus error recording and event dispatch.

use super::super::arena_ops::{get_attr, has_attr, is_in_active_document, with_dom};
use super::super::document::iframe_doc::add_dynamic_stylesheet;
use super::super::wrapper::try_node_id;
use super::ordered_queue::{Line, complete_ordered_script, enqueue_ordered_script};
use super::{
    OP_FETCH_RESOURCE_ASYNC, PRIV_DYNAMIC_IMPORT_FN, SpaLoaderState, adjust_pending_scripts,
    current_generation, eval_classic_script, is_current_generation,
};
use crate::js_runtime::extensions::fetch_ext;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::navigation::{current_href, resolve_url};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) fn record_script_error(
    scope: &mut v8::PinScope,
    err_val: v8::Local<v8::Value>,
    source: &str,
) {
    let base_msg = v8::Local::<v8::Object>::try_from(err_val)
        .ok()
        .and_then(|o| get_prop(scope, o, "message"))
        .filter(|v| !v.is_undefined())
        .and_then(|v| to_rust_string(scope, v))
        .or_else(|| to_rust_string(scope, err_val))
        .unwrap_or_else(|| "Script error".to_string());
    let stack = v8::Local::<v8::Object>::try_from(err_val)
        .ok()
        .and_then(|o| get_prop(scope, o, "stack"))
        .filter(|v| !v.is_undefined())
        .and_then(|v| to_rust_string(scope, v))
        .unwrap_or_default();
    let stack_part = if stack.is_empty() {
        String::new()
    } else {
        let truncated: String = stack.chars().take(800).collect();
        format!("\n{truncated}")
    };
    let src_label = if source.is_empty() { "inline" } else { source };
    let formatted = format!("{base_msg} @{src_label}:0{stack_part}");
    crate::js_runtime::internal_state::push_script_error(scope, formatted);
}

pub(super) fn fire_script_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
) {
    let Some(ev) = events::new_event(scope, ev_type, false, false) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    let _ = events::dispatch_event_on(tc, target, ev);
}

fn deferred_script_event_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 2) {
        return;
    }
    let Some(target) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let ev_type = arr
        .get_index(scope, 1)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if !ev_type.is_empty() {
        fire_script_event(scope, target, &ev_type);
    }
}

/// Defer a `<script>` / `<link>` `load` or `error` event onto a ref'd macrotask
/// (falling back to a microtask in bare isolates without timers) so events
/// never fire synchronously inside `appendChild` (prevents React Error #327).
pub(super) fn schedule_script_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev_type: &str,
) {
    let Some(ev_v) = v8_str(scope, ev_type) else {
        return;
    };
    let gen_v: v8::Local<v8::Value> =
        v8::Number::new(scope, current_generation(scope) as f64).into();
    let data = v8::Array::new_with_elements(scope, &[target.into(), ev_v.into(), gen_v]);
    let Some(cb) = v8::Function::builder(deferred_script_event_cb)
        .length(0)
        .data(data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if !crate::js_runtime::webidl::timers::schedule_macrotask(scope, cb) {
        scope.enqueue_microtask(cb);
    }
}

fn set_str_prop(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str, val: &str) {
    if let (Some(k), Some(v)) = (v8_str(scope, key), v8_str(scope, val)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
}

/// Drain thread-local CSP violations recorded by `op_fetch_resource_async` and
/// dispatch native `SecurityPolicyViolationEvent` on `document` and `window`.
fn drain_and_dispatch_csp_violations(scope: &mut v8::PinScope) {
    let violations = fetch_ext::drain_csp_violations();
    if violations.is_empty() {
        return;
    }
    let global = scope.get_current_context().global(scope);
    let doc_obj =
        get_prop(scope, global, "document").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let doc_uri = current_href(scope);
    let spv_ctor = WebIdlStore::get_constructor(scope, InterfaceId::SecurityPolicyViolationEvent);
    let Some(ev_type) = v8_str(scope, "securitypolicyviolation") else {
        return;
    };
    for v in violations {
        let Some(ctor) = spv_ctor else {
            continue;
        };
        let init = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "bubbles") {
            let b = v8::Boolean::new(scope, true);
            let _ = init.set(scope, k.into(), b.into());
        }
        if let Some(k) = v8_str(scope, "cancelable") {
            let b = v8::Boolean::new(scope, false);
            let _ = init.set(scope, k.into(), b.into());
        }
        set_str_prop(scope, init, "documentURI", &doc_uri);
        set_str_prop(scope, init, "blockedURI", &v.blocked_uri);
        set_str_prop(scope, init, "violatedDirective", &v.violated_directive);
        set_str_prop(scope, init, "effectiveDirective", &v.effective_directive);
        set_str_prop(scope, init, "disposition", &v.disposition);

        let ev_opt = {
            v8::tc_scope!(let tc, scope);
            ctor.new_instance(tc, &[ev_type.into(), init.into()])
        };
        if let Some(ev) = ev_opt {
            if let Some(doc) = doc_obj {
                v8::tc_scope!(let tc, scope);
                let _ = events::dispatch_event_on(tc, doc, ev);
            }
            v8::tc_scope!(let tc, scope);
            let _ = events::dispatch_event_on(tc, global, ev);
        }
    }
}

fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(*b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn get_or_create_dynamic_import_fn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Function>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_DYNAMIC_IMPORT_FN)
        && let Ok(f) = v8::Local::<v8::Function>::try_from(existing)
    {
        return Some(f);
    }
    let src = v8_str(scope, "(s) => import(s)")?;
    v8::tc_scope!(let tc, scope);
    let script = v8::Script::compile(tc, src, None)?;
    let val = script.run(tc)?;
    let func = v8::Local::<v8::Function>::try_from(val).ok()?;
    set_private(tc, global, PRIV_DYNAMIC_IMPORT_FN, func.into());
    Some(func)
}

fn payload_is_stale(scope: &mut v8::PinScope, arr: v8::Local<v8::Array>, gen_idx: u32) -> bool {
    arr.get_index(scope, gen_idx)
        .and_then(|v| v.number_value(scope))
        .is_none_or(|g| !is_current_generation(scope, g))
}

fn invoke_resource_async<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    full_url: &str,
    referer: &str,
    kind: &str,
    nonce: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let op_fn = WebIdlStore::get_captured_fn(scope, OP_FETCH_RESOURCE_ASYNC)?;
    let (Some(u), Some(r), Some(k), Some(n)) = (
        v8_str(scope, full_url),
        v8_str(scope, referer),
        v8_str(scope, kind),
        v8_str(scope, nonce),
    ) else {
        return None;
    };
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    let val = op_fn.call(tc, recv, &[u.into(), r.into(), k.into(), n.into()])?;
    v8::Local::<v8::Promise>::try_from(val).ok()
}

/// Extract `(ok && !blocked, body)` from a `ResourceFetchResult` JS object.
fn parse_resource_result(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
    let ok = get_prop(scope, obj, "ok")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    let blocked = get_prop(scope, obj, "blocked")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if !ok || blocked {
        return None;
    }
    let body = get_prop(scope, obj, "body")
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    Some(body)
}

// ---------------------------------------------------------------------------
// Dynamic ES module loader (`<script type="module">`)
// ---------------------------------------------------------------------------

fn mod_load_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 2) {
        return;
    }
    let generation = arr
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0);
    let has_url = arr
        .get_index(scope, 1)
        .is_some_and(|v| v.is_string() && !v.to_rust_string_lossy(scope).is_empty());
    if has_url
        && let Some(el) = arr
            .get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        fire_script_event(scope, el, "load");
    }
    if is_current_generation(scope, generation) {
        adjust_pending_scripts(scope, -1);
    }
}

fn mod_load_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 2) {
        return;
    }
    let generation = arr
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0);
    let url = arr
        .get_index(scope, 1)
        .filter(|v| v.is_string())
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let label = if url.is_empty() {
        "inline-module"
    } else {
        url.as_str()
    };
    record_script_error(scope, args.get(0), label);
    if !url.is_empty()
        && let Some(el) = arr
            .get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        fire_script_event(scope, el, "error");
    }
    if is_current_generation(scope, generation) {
        adjust_pending_scripts(scope, -1);
    }
}

pub(super) fn load_dynamic_module(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    full_url: Option<&str>,
    inline_code: Option<&str>,
) {
    let spec = match full_url {
        Some(u) if !u.is_empty() => u.to_string(),
        _ => match inline_code {
            Some(c) if !c.trim().is_empty() => {
                format!(
                    "data:text/javascript;charset=utf-8,{}",
                    encode_uri_component(c)
                )
            }
            _ => return,
        },
    };
    let Some(import_fn) = get_or_create_dynamic_import_fn(scope) else {
        return;
    };
    let Some(spec_v) = v8_str(scope, &spec) else {
        return;
    };
    let url_v: v8::Local<v8::Value> = full_url
        .and_then(|u| v8_str(scope, u))
        .map(Into::into)
        .unwrap_or_else(|| v8::null(scope).into());
    let gen_v: v8::Local<v8::Value> =
        v8::Number::new(scope, current_generation(scope) as f64).into();
    let data = v8::Array::new_with_elements(scope, &[script_el.into(), url_v, gen_v]);

    let (Some(on_ok), Some(on_err)) = (
        v8::Function::builder(mod_load_ok_cb)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(mod_load_err_cb)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) else {
        return;
    };

    adjust_pending_scripts(scope, 1);
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    if let Some(p_val) = import_fn.call(tc, recv, &[spec_v.into()])
        && let Ok(promise) = v8::Local::<v8::Promise>::try_from(p_val)
    {
        let _ = promise.then2(tc, on_ok, on_err);
        return;
    }
    adjust_pending_scripts(tc, -1);
}

// ---------------------------------------------------------------------------
// Dynamic classic `<script src>` loader (parallel unordered & parallel ordered)
// ---------------------------------------------------------------------------

fn async_script_res_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 2) {
        return;
    }
    let generation = arr
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0);
    drain_and_dispatch_csp_violations(scope);
    if !is_current_generation(scope, generation) {
        return;
    }
    let Some(el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        adjust_pending_scripts(scope, -1);
        return;
    };
    let url = arr
        .get_index(scope, 1)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    if let Some(code) = parse_resource_result(scope, args.get(0)) {
        eval_classic_script(scope, el, &code, &url);
        if is_current_generation(scope, generation) {
            fire_script_event(scope, el, "load");
        }
    } else {
        fire_script_event(scope, el, "error");
    }
    if is_current_generation(scope, generation) {
        adjust_pending_scripts(scope, -1);
    }
}

fn async_script_fail_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 2) {
        return;
    }
    let generation = arr
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0);
    drain_and_dispatch_csp_violations(scope);
    if !is_current_generation(scope, generation) {
        return;
    }
    if let Some(el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        fire_script_event(scope, el, "error");
    }
    if is_current_generation(scope, generation) {
        adjust_pending_scripts(scope, -1);
    }
}

fn ordered_script_res_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(slot_f) = arr.get_index(scope, 0).and_then(|v| v.number_value(scope)) else {
        return;
    };
    let Some(gen_f) = arr.get_index(scope, 1).and_then(|v| v.number_value(scope)) else {
        return;
    };
    if !is_current_generation(scope, gen_f) {
        return;
    }
    drain_and_dispatch_csp_violations(scope);
    let outcome = match parse_resource_result(scope, args.get(0)) {
        Some(code) => Ok(code),
        None => Err(()),
    };
    complete_ordered_script(scope, slot_f as u64, gen_f as u64, outcome);
}

fn ordered_script_fail_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(slot_f) = arr.get_index(scope, 0).and_then(|v| v.number_value(scope)) else {
        return;
    };
    let Some(gen_f) = arr.get_index(scope, 1).and_then(|v| v.number_value(scope)) else {
        return;
    };
    if !is_current_generation(scope, gen_f) {
        return;
    }
    drain_and_dispatch_csp_violations(scope);
    complete_ordered_script(scope, slot_f as u64, gen_f as u64, Err(()));
}

/// Load a classic script and run it: when the scripts before it in its `line`
/// have run, or as soon as it is there if it has none.
pub(super) fn load_classic_script(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    full_url: &str,
    line: Option<Line>,
    nonce: &str,
) {
    let referer = current_href(scope);
    let Some(line) = line else {
        let Some(url_v) = v8_str(scope, full_url) else {
            return;
        };
        let gen_v: v8::Local<v8::Value> =
            v8::Number::new(scope, current_generation(scope) as f64).into();
        let data = v8::Array::new_with_elements(scope, &[script_el.into(), url_v.into(), gen_v]);
        let (Some(on_res), Some(on_fail)) = (
            v8::Function::builder(async_script_res_cb)
                .length(1)
                .data(data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
            v8::Function::builder(async_script_fail_cb)
                .length(1)
                .data(data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        ) else {
            return;
        };
        adjust_pending_scripts(scope, 1);
        if let Some(promise) = invoke_resource_async(scope, full_url, &referer, "script", nonce) {
            v8::tc_scope!(let tc, scope);
            let _ = promise.then2(tc, on_res, on_fail);
            return;
        }
        adjust_pending_scripts(scope, -1);
        schedule_script_event(scope, script_el, "error");
        return;
    };

    // Ordered script (such as `script.async === false`): fetch immediately in
    // parallel over HTTP/2, execute strictly in DOM insertion order.
    let place = enqueue_ordered_script(scope, line, script_el, full_url);
    let Some((slot_id, generation)) = place else {
        schedule_script_event(scope, script_el, "error");
        return;
    };
    let slot_v: v8::Local<v8::Value> = v8::Number::new(scope, slot_id as f64).into();
    let gen_v: v8::Local<v8::Value> = v8::Number::new(scope, generation as f64).into();
    let data = v8::Array::new_with_elements(scope, &[slot_v, gen_v]);
    let (Some(on_res), Some(on_fail)) = (
        v8::Function::builder(ordered_script_res_cb)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(ordered_script_fail_cb)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) else {
        complete_ordered_script(scope, slot_id, generation, Err(()));
        return;
    };
    if let Some(promise) = invoke_resource_async(scope, full_url, &referer, "script", nonce) {
        v8::tc_scope!(let tc, scope);
        let _ = promise.then2(tc, on_res, on_fail);
        return;
    }
    if !crate::js_runtime::webidl::timers::schedule_macrotask(scope, on_fail) {
        scope.enqueue_microtask(on_fail);
    }
}

// ---------------------------------------------------------------------------
// Dynamic `<link rel="stylesheet">` loader
// ---------------------------------------------------------------------------

fn css_res_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 1) {
        return;
    }
    let generation = arr
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0);
    drain_and_dispatch_csp_violations(scope);
    if !is_current_generation(scope, generation) {
        return;
    }
    let Some(link_el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        adjust_pending_scripts(scope, -1);
        return;
    };
    let Some(css) = parse_resource_result(scope, args.get(0)) else {
        fire_script_event(scope, link_el, "error");
        if is_current_generation(scope, generation) {
            adjust_pending_scripts(scope, -1);
        }
        return;
    };
    if !css.is_empty() {
        let should_apply = try_node_id(scope, link_el.into())
            .and_then(|id| {
                with_dom(scope, |dom| {
                    let connected = is_in_active_document(dom, id);
                    let disabled = has_attr(dom, id, "disabled");
                    let media = get_attr(dom, id, "media").unwrap_or_default();
                    (connected && !disabled, media)
                })
            })
            .is_some_and(|(ok, media)| {
                if !ok {
                    return false;
                }
                let trimmed = media.trim();
                if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("all") {
                    return true;
                }
                let global = scope.get_current_context().global(scope);
                let Some(mm) = get_prop(scope, global, "matchMedia")
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                else {
                    return true;
                };
                let Some(mv) = v8_str(scope, trimmed) else {
                    return true;
                };
                v8::tc_scope!(let tc, scope);
                mm.call(tc, global.into(), &[mv.into()])
                    .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                    .and_then(|mql| get_prop(tc, mql, "matches"))
                    .map(|v| v.boolean_value(tc))
                    .unwrap_or(true)
            });
        if should_apply {
            add_dynamic_stylesheet(scope, &css);
        }
    }
    fire_script_event(scope, link_el, "load");
    if is_current_generation(scope, generation) {
        adjust_pending_scripts(scope, -1);
    }
}

fn css_fail_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if payload_is_stale(scope, arr, 1) {
        return;
    }
    let generation = arr
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0);
    drain_and_dispatch_csp_violations(scope);
    if !is_current_generation(scope, generation) {
        return;
    }
    if let Some(link_el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        fire_script_event(scope, link_el, "error");
    }
    if is_current_generation(scope, generation) {
        adjust_pending_scripts(scope, -1);
    }
}

pub(super) fn load_dynamic_stylesheet(
    scope: &mut v8::PinScope,
    link_el: v8::Local<v8::Object>,
    node_id: u32,
) {
    let Some(state_rc) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    if state_rc.borrow().loaded_stylesheet_links.contains(&node_id) {
        return;
    }
    let Some((rel, raw_href, nonce)) = with_dom(scope, |dom| {
        let rel = get_attr(dom, node_id, "rel").unwrap_or_default();
        let href = get_attr(dom, node_id, "href").unwrap_or_default();
        let nonce = get_attr(dom, node_id, "nonce").unwrap_or_default();
        (rel, href, nonce)
    }) else {
        return;
    };
    let is_sheet = rel
        .split_ascii_whitespace()
        .any(|tok| tok.eq_ignore_ascii_case("stylesheet"));
    let href_trimmed = raw_href.trim();
    if !is_sheet || href_trimmed.is_empty() {
        return;
    }
    state_rc
        .borrow_mut()
        .loaded_stylesheet_links
        .insert(node_id);

    let Some(full_url) = resolve_url(scope, href_trimmed).map(String::from) else {
        schedule_script_event(scope, link_el, "error");
        return;
    };
    let referer = current_href(scope);
    let gen_v: v8::Local<v8::Value> =
        v8::Number::new(scope, current_generation(scope) as f64).into();
    let data = v8::Array::new_with_elements(scope, &[link_el.into(), gen_v]);
    let (Some(on_res), Some(on_fail)) = (
        v8::Function::builder(css_res_cb)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(css_fail_cb)
            .length(1)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) else {
        return;
    };
    adjust_pending_scripts(scope, 1);
    if let Some(promise) = invoke_resource_async(scope, &full_url, &referer, "style", &nonce) {
        v8::tc_scope!(let tc, scope);
        let _ = promise.then2(tc, on_res, on_fail);
        return;
    }
    adjust_pending_scripts(scope, -1);
    schedule_script_event(scope, link_el, "error");
}
