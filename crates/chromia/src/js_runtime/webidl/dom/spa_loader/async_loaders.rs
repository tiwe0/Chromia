//! Loads scripts and style sheets that scripts put into the page, or that stand in
//! a document that `document.close()` has completed: side by side through the
//! client of the page, and past a `window.fetch` of its own. Also the events that
//! tell of them, and the errors of scripts.

use deno_core::v8;

use super::super::arena_ops::{get_attr, has_attr, is_in_active_document, with_dom};
use super::super::document::iframe_doc::add_dynamic_stylesheet;
use super::super::wrapper::try_node_id;
use super::ordered_queue::{self, Line, Place, Step};
use super::{
    OP_FETCH_RESOURCE_ASYNC, SpaLoaderState, Writes, current_generation, is_current_generation,
};
use crate::js_runtime::extensions::fetch_ext;
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::cssom::media_query::{MediaEnv, eval_media_query_with_env};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::navigation::{current_href, resolve_url};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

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
    let generation = arr.get_index(scope, 2);
    let generation = generation.and_then(|number| number.number_value(scope));
    if !generation.is_some_and(|generation| is_current_generation(scope, generation)) {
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

/// Load the classic script `address` of `element` and run it when the scripts
/// before it in its `line` have run, or as soon as it is there if it has none.
pub(super) fn load_classic_script(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    address: &str,
    line: Option<Line>,
    writes: Writes,
    nonce: &str,
) {
    let step = Step::External(writes);
    let place = ordered_queue::enqueue(scope, line, step, Some(element), address);
    if let Some(place) = place {
        load_resource(scope, place, address, "script", nonce);
    }
}

/// Load what the `<link>` `id` names if that is a style sheet. In a `line` the
/// scripts behind it wait for it.
pub(super) fn load_stylesheet(
    scope: &mut v8::PinScope,
    element: v8::Local<v8::Object>,
    id: u32,
    line: Option<Line>,
) {
    let Some(state) = WebIdlStore::clone_module_rc(scope, SpaLoaderState::default) else {
        return;
    };
    let link = with_dom(scope, |dom| {
        let attribute = |name| get_attr(dom, id, name).unwrap_or_default();
        let rel = attribute("rel");
        let mut words = rel.split_ascii_whitespace();
        let is_sheet = words.any(|word| word.eq_ignore_ascii_case("stylesheet"));
        let href = attribute("href").trim().to_string();
        (is_sheet && !href.is_empty()).then(|| (href, attribute("nonce")))
    });
    let Some((href, nonce)) = link.flatten() else {
        return;
    };
    if !state.borrow_mut().loaded_stylesheet_links.insert(id) {
        return;
    }
    let Some(address) = resolve_url(scope, &href).map(String::from) else {
        schedule_script_event(scope, element, "error");
        return;
    };
    // Nobody waits for a sheet that is not used.
    let line = line.filter(|_| is_used(scope, id));
    let place = ordered_queue::enqueue(scope, line, Step::Sheet, Some(element), &address);
    if let Some(place) = place {
        load_resource(scope, place, &address, "style", &nonce);
    }
}

/// Whether the style sheet of the `<link>` `id` counts.
fn is_used(scope: &mut v8::PinScope, id: u32) -> bool {
    let media = with_dom(scope, |dom| {
        let is_on = is_in_active_document(dom, id) && !has_attr(dom, id, "disabled");
        is_on.then(|| get_attr(dom, id, "media").unwrap_or_default())
    });
    media.flatten().is_some_and(|media| {
        let environment = MediaEnv::from_scope(scope);
        media.trim().is_empty() || eval_media_query_with_env(&environment, &media)
    })
}

/// Use the style sheet that has come for the `<link>` `element`.
pub(super) fn use_stylesheet(scope: &mut v8::PinScope, element: v8::Local<v8::Object>, css: &str) {
    let id = try_node_id(scope, element.into());
    if id.is_some_and(|id| is_used(scope, id)) {
        add_dynamic_stylesheet(scope, css);
    }
}

/// Load what stands at `place` and tell its line.
fn load_resource(scope: &mut v8::PinScope, place: Place, address: &str, kind: &str, nonce: &str) {
    let referrer = current_href(scope);
    let callbacks = (
        place.callback(scope, address, has_come),
        place.callback(scope, address, has_failed),
    );
    let answer = invoke_resource_async(scope, address, &referrer, kind, nonce);
    if let ((Some(has_come), Some(has_failed)), Some(answer)) = (callbacks, answer) {
        v8::tc_scope!(let tc, scope);
        let _ = answer.then2(tc, has_come, has_failed);
    } else {
        ordered_queue::run_later(scope, place, Err(()));
    }
}

fn has_come<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    drain_and_dispatch_csp_violations(scope);
    let outcome = parse_resource_result(scope, args.get(0)).ok_or(());
    if let Some((place, _)) = Place::of(scope, &args) {
        ordered_queue::run_later(scope, place, outcome);
    }
}

fn has_failed<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    drain_and_dispatch_csp_violations(scope);
    if let Some((place, _)) = Place::of(scope, &args) {
        ordered_queue::run_later(scope, place, Err(()));
    }
}
