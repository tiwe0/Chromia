//! Async dynamic `<script>` (classic + ES module) and `<link rel="stylesheet">`
//! loaders + error recording and single-fire event dispatch for `spa_loader`.

use super::super::arena_ops::{get_attr, has_attr, is_in_active_document, with_dom};
use super::super::document::iframe_doc::add_dynamic_stylesheet;
use super::super::wrapper::try_node_id;
use super::{
    adjust_pending_scripts, current_generation, eval_classic_script, is_current_generation,
    resolve_url_against_location, SpaLoaderState, PRIV_DYNAMIC_IMPORT_FN,
};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::WebIdlStore;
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

    let global = scope.get_current_context().global(scope);
    let arr: v8::Local<v8::Array> = match get_prop(scope, global, "__scriptErrors")
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        Some(a) => a,
        None => {
            let fresh = v8::Array::new(scope, 0);
            if let Some(k) = v8_str(scope, "__scriptErrors") {
                let _ = global.define_own_property(
                    scope,
                    k.into(),
                    fresh.into(),
                    v8::PropertyAttribute::DONT_ENUM,
                );
            }
            fresh
        }
    };
    if let Some(msg_v) = v8_str(scope, &formatted) {
        let len = arr.length();
        let _ = arr.set_index(scope, len, msg_v.into());
    }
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
    if let Some(existing) = get_private(scope, global, PRIV_DYNAMIC_IMPORT_FN) {
        if let Ok(f) = v8::Local::<v8::Function>::try_from(existing) {
            return Some(f);
        }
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
    adjust_pending_scripts(scope, -1);
    let has_url = arr
        .get_index(scope, 1)
        .is_some_and(|v| v.is_string() && !v.to_rust_string_lossy(scope).is_empty());
    if has_url {
        if let Some(el) = arr
            .get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            fire_script_event(scope, el, "load");
        }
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
    adjust_pending_scripts(scope, -1);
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
    if !url.is_empty() {
        if let Some(el) = arr
            .get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        {
            fire_script_event(scope, el, "error");
        }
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
    if let Some(p_val) = import_fn.call(tc, recv, &[spec_v.into()]) {
        if let Ok(promise) = v8::Local::<v8::Promise>::try_from(p_val) {
            let _ = promise.then2(tc, on_ok, on_err);
            return;
        }
    }
    adjust_pending_scripts(tc, -1);
}

fn async_script_text_cb<'s>(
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
    adjust_pending_scripts(scope, -1);
    let Some(el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let url = arr
        .get_index(scope, 1)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let code = to_rust_string(scope, args.get(0)).unwrap_or_default();
    eval_classic_script(scope, el, &code, &url);
    fire_script_event(scope, el, "load");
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
    adjust_pending_scripts(scope, -1);
    if let Some(el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        fire_script_event(scope, el, "error");
    }
}

fn async_script_resp_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let data = args.data();
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(data) {
        if payload_is_stale(scope, arr, 2) {
            return;
        }
    } else {
        return;
    }
    let Ok(resp) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        async_script_fail_cb(scope, args, _rv);
        return;
    };
    let ok = get_prop(scope, resp, "ok")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if !ok {
        async_script_fail_cb(scope, args, _rv);
        return;
    }
    let Some(text_fn) =
        get_prop(scope, resp, "text").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        async_script_fail_cb(scope, args, _rv);
        return;
    };
    let (Some(on_text), Some(on_fail)) = (
        v8::Function::builder(async_script_text_cb)
            .length(1)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(async_script_fail_cb)
            .length(1)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) else {
        adjust_pending_scripts(scope, -1);
        return;
    };
    v8::tc_scope!(let tc, scope);
    if let Some(p_val) = text_fn.call(tc, resp.into(), &[]) {
        if let Ok(promise) = v8::Local::<v8::Promise>::try_from(p_val) {
            let _ = promise.then2(tc, on_text, on_fail);
            return;
        }
    }
    adjust_pending_scripts(tc, -1);
}

pub(super) fn run_async_classic_script(
    scope: &mut v8::PinScope,
    script_el: v8::Local<v8::Object>,
    full_url: &str,
) {
    let global = scope.get_current_context().global(scope);
    let Some(fetch_fn) =
        get_prop(scope, global, "fetch").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        fire_script_event(scope, script_el, "error");
        return;
    };
    let Some(url_v) = v8_str(scope, full_url) else {
        return;
    };
    let gen_v: v8::Local<v8::Value> =
        v8::Number::new(scope, current_generation(scope) as f64).into();
    let data = v8::Array::new_with_elements(scope, &[script_el.into(), url_v.into(), gen_v]);
    let (Some(on_resp), Some(on_fail)) = (
        v8::Function::builder(async_script_resp_cb)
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
    v8::tc_scope!(let tc, scope);
    if let Some(p_val) = fetch_fn.call(tc, global.into(), &[url_v.into()]) {
        if let Ok(promise) = v8::Local::<v8::Promise>::try_from(p_val) {
            let _ = promise.then2(tc, on_resp, on_fail);
            return;
        }
    }
    adjust_pending_scripts(tc, -1);
}

fn css_text_cb<'s>(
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
    adjust_pending_scripts(scope, -1);
    let Some(link_el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let css = to_rust_string(scope, args.get(0)).unwrap_or_default();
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
    adjust_pending_scripts(scope, -1);
    if let Some(link_el) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        fire_script_event(scope, link_el, "error");
    }
}

fn css_resp_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let data = args.data();
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(data) {
        if payload_is_stale(scope, arr, 1) {
            return;
        }
    } else {
        return;
    }
    let Ok(resp) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        css_fail_cb(scope, args, _rv);
        return;
    };
    let ok = get_prop(scope, resp, "ok")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if !ok {
        css_fail_cb(scope, args, _rv);
        return;
    }
    let Some(text_fn) =
        get_prop(scope, resp, "text").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        css_fail_cb(scope, args, _rv);
        return;
    };
    let (Some(on_css), Some(on_fail)) = (
        v8::Function::builder(css_text_cb)
            .length(1)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(css_fail_cb)
            .length(1)
            .data(data)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) else {
        adjust_pending_scripts(scope, -1);
        return;
    };
    v8::tc_scope!(let tc, scope);
    if let Some(p_val) = text_fn.call(tc, resp.into(), &[]) {
        if let Ok(promise) = v8::Local::<v8::Promise>::try_from(p_val) {
            let _ = promise.then2(tc, on_css, on_fail);
            return;
        }
    }
    adjust_pending_scripts(tc, -1);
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
    let Some((rel, raw_href)) = with_dom(scope, |dom| {
        let rel = get_attr(dom, node_id, "rel").unwrap_or_default();
        let href = get_attr(dom, node_id, "href").unwrap_or_default();
        (rel, href)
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

    let full_url = resolve_url_against_location(scope, href_trimmed);
    let global = scope.get_current_context().global(scope);
    let Some(fetch_fn) =
        get_prop(scope, global, "fetch").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        fire_script_event(scope, link_el, "error");
        return;
    };
    let Some(url_v) = v8_str(scope, &full_url) else {
        return;
    };
    let gen_v: v8::Local<v8::Value> =
        v8::Number::new(scope, current_generation(scope) as f64).into();
    let data = v8::Array::new_with_elements(scope, &[link_el.into(), gen_v]);
    let (Some(on_resp), Some(on_fail)) = (
        v8::Function::builder(css_resp_cb)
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
    v8::tc_scope!(let tc, scope);
    if let Some(p_val) = fetch_fn.call(tc, global.into(), &[url_v.into()]) {
        if let Ok(promise) = v8::Local::<v8::Promise>::try_from(p_val) {
            let _ = promise.then2(tc, on_resp, on_fail);
            return;
        }
    }
    adjust_pending_scripts(tc, -1);
}
