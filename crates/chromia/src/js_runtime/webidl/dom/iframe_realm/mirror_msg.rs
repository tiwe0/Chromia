//! Bidirectional `postMessage` and `<script>` extraction/evaluation for
//! `srcdoc` and same-origin `src` child iframe realms.
//!
//! Zero `v8::Global` strong roots and zero per-iframe `v8::FunctionTemplate`
//! leaks: every callback uses GC-collectable `v8::Function::builder`.

use super::super::spa_loader;
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::{clone_encoding, events};
use deno_core::v8;

// ---------------------------------------------------------------------------
// Bidirectional `postMessage`
// ---------------------------------------------------------------------------

/// Macrotask callback delivering a native `MessageEvent` onto `target_win` in
/// `target_win`'s own creation context (`[target_win, data, origin, source]`).
fn deliver_message_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(target_win) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let data = arr
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::null(scope).into());
    let origin = arr.get_index(scope, 2).unwrap_or_else(|| {
        v8_str(scope, "")
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into())
    });
    let source = arr
        .get_index(scope, 3)
        .unwrap_or_else(|| v8::null(scope).into());

    let Some(target_ctx) = target_win.get_creation_context(scope) else {
        return;
    };
    let ts = &mut v8::ContextScope::new(scope, target_ctx);
    let global = target_ctx.global(ts);
    let Some(me_ctor) = get_prop(ts, global, "MessageEvent")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(ev_type) = v8_str(ts, "message") else {
        return;
    };
    let init = v8::Object::new(ts);
    if let Some(k) = v8_str(ts, "data") {
        let _ = init.set(ts, k.into(), data);
    }
    if let Some(k) = v8_str(ts, "origin") {
        let _ = init.set(ts, k.into(), origin);
    }
    if let Some(k) = v8_str(ts, "source") {
        let _ = init.set(ts, k.into(), source);
    }
    v8::tc_scope!(let tc, ts);
    if let Some(ev) = me_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, target_win, ev);
    }
}

fn read_window_origin(scope: &mut v8::PinScope, win: v8::Local<v8::Object>) -> String {
    v8::tc_scope!(let tc, scope);
    if let Some(loc_origin) = get_prop(tc, win, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(tc, l, "origin"))
        .and_then(|v| to_rust_string(tc, v))
        .filter(|s| !s.is_empty() && s != "null")
    {
        return loc_origin;
    }
    if let Some(win_origin) = get_prop(tc, win, "origin")
        .and_then(|v| to_rust_string(tc, v))
        .filter(|s| !s.is_empty())
    {
        return win_origin;
    }
    "null".to_string()
}

fn origin_matches_target(target_origin: &str, dest_origin: &str) -> bool {
    if target_origin == "*" || target_origin == "/" {
        return true;
    }
    if dest_origin == "null" || dest_origin.is_empty() {
        return false;
    }
    if target_origin == dest_origin {
        return true;
    }
    url::Url::parse(target_origin)
        .ok()
        .is_some_and(|u| u.origin().ascii_serialization() == dest_origin)
}

/// Shared `postMessage(msg, targetOrigin)` callback for both parent→child
/// (`data = [child_win, parent_win, reply_source]`) and child→parent reply
/// (`data = [parent_win, child_win, child_win]`).
fn post_message_route_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cfg) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(dest_win) = cfg.get_index(scope, 0) else {
        return;
    };
    let origin_win = cfg
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let source_val = cfg
        .get_index(scope, 2)
        .unwrap_or_else(|| v8::null(scope).into());

    // Convert `targetOrigin` first (propagating Symbol / throwing `toString()`).
    let target_origin = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        s
    } else {
        "/".to_string()
    };

    // Structured-clone the message, propagating `DataCloneError` for unclonable values.
    let raw_msg = args.get(0);
    let Some(cloned) = clone_encoding::structured_clone_value(scope, raw_msg, None) else {
        return;
    };

    let sender_origin = origin_win
        .map(|w| read_window_origin(scope, w))
        .unwrap_or_else(|| "null".to_string());
    let dest_origin = v8::Local::<v8::Object>::try_from(dest_win)
        .ok()
        .map(|w| read_window_origin(scope, w))
        .unwrap_or_else(|| "null".to_string());

    if !origin_matches_target(&target_origin, &dest_origin) {
        return;
    }

    let Some(origin_v) = v8_str(scope, &sender_origin) else {
        return;
    };

    let payload =
        v8::Array::new_with_elements(scope, &[dest_win, cloned, origin_v.into(), source_val]);
    if let Some(task) = v8::Function::builder(deliver_message_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && !crate::js_runtime::webidl::timers::schedule_macrotask(scope, task)
    {
        scope.enqueue_microtask(task);
    }
}

fn reply_proxy_get_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let prop = args.get(1);
    if prop.is_string() && prop.to_rust_string_lossy(scope) == "postMessage" {
        rv.set(args.data());
        return;
    }
    if let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0))
        && let Some(v) = target.get(scope, prop)
    {
        rv.set(v);
    }
}

pub(super) fn install_bidirectional_post_message(
    cs: &mut v8::PinScope,
    child_global: v8::Local<v8::Object>,
    parent_win: v8::Local<v8::Object>,
) {
    let reply_cfg = v8::Array::new_with_elements(
        cs,
        &[parent_win.into(), child_global.into(), child_global.into()],
    );
    let Some(reply_fn) = v8::Function::builder(post_message_route_cb)
        .length(2)
        .data(reply_cfg.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(cs)
    else {
        return;
    };
    if let Some(n) = v8_str(cs, "postMessage") {
        reply_fn.set_name(n);
    }

    let handler = v8::Object::new(cs);
    if let (Some(k), Some(get_trap)) = (
        v8_str(cs, "get"),
        v8::Function::builder(reply_proxy_get_cb)
            .length(2)
            .data(reply_fn.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(cs),
    ) {
        let _ = handler.set(cs, k.into(), get_trap.into());
    }
    let reply_source: v8::Local<v8::Value> = match v8::Proxy::new(cs, parent_win, handler) {
        Some(p) => p.into(),
        None => {
            let fallback = v8::Object::new(cs);
            if let Some(k) = v8_str(cs, "postMessage") {
                let _ = fallback.set(cs, k.into(), reply_fn.into());
            }
            fallback.into()
        }
    };

    let to_child_cfg =
        v8::Array::new_with_elements(cs, &[child_global.into(), parent_win.into(), reply_source]);
    if let Some(pm_fn) = v8::Function::builder(post_message_route_cb)
        .length(2)
        .data(to_child_cfg.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(cs)
        && let Some(k) = v8_str(cs, "postMessage")
    {
        pm_fn.set_name(k);
        let _ = child_global.define_own_property(
            cs,
            k.into(),
            pm_fn.into(),
            v8::PropertyAttribute::NONE,
        );
    }
}

// ---------------------------------------------------------------------------
// Script extraction & execution inside `child_ctx` (`srcdoc` & same-origin `src`)
// ---------------------------------------------------------------------------

fn is_ascii_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn extract_html_attr(attrs: &str, name: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let lower = attrs.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(&needle) {
        let idx = pos + rel;
        let before_ok = idx == 0 || !is_ascii_ident_char(bytes[idx - 1]);
        let after = idx + needle.len();
        if before_ok {
            let trimmed = attrs[after..].trim_start();
            if let Some(after_eq) = trimmed.strip_prefix('=') {
                let val_part = after_eq.trim_start();
                if let Some(&first) = val_part.as_bytes().first() {
                    if first == b'"' || first == b'\'' {
                        let q = first as char;
                        if let Some(end) = val_part[1..].find(q) {
                            return Some(val_part[1..1 + end].to_string());
                        }
                    } else {
                        let end = val_part
                            .find(|c: char| c.is_ascii_whitespace() || c == '>')
                            .unwrap_or(val_part.len());
                        return Some(val_part[..end].to_string());
                    }
                }
            }
        }
        pos = after;
    }
    None
}

fn eval_snippet_in_child(cs: &mut v8::PinScope, code: &str) {
    let Some(src) = v8_str(cs, code) else {
        return;
    };
    v8::tc_scope!(let tc, cs);
    if let Some(script) = v8::Script::compile(tc, src, None) {
        let _ = script.run(tc);
    }
}

/// Scan `<script ...>...</script>` blocks in `html` and execute them in order
/// inside `cs` (the child realm's `ContextScope`). When `base_url` is `Some`,
/// external `<script src="...">` scripts are fetched synchronously via
/// `spa_loader::sync_fetch_text`.
pub(super) fn eval_html_scripts_in_child(
    cs: &mut v8::PinScope,
    html: &str,
    base_url: Option<&str>,
) {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;
    let mut count = 0usize;
    while count < 64 {
        let Some(rel_open) = lower[pos..].find("<script") else {
            break;
        };
        let open_idx = pos + rel_open;
        let after_tag = open_idx + 7;
        if let Some(&b) = html.as_bytes().get(after_tag)
            && is_ascii_ident_char(b)
        {
            pos = after_tag;
            continue;
        }
        let Some(rel_gt) = html[after_tag..].find('>') else {
            break;
        };
        let attrs_end = after_tag + rel_gt;
        let attrs = &html[after_tag..attrs_end];
        let body_start = attrs_end + 1;
        let Some(rel_close) = lower[body_start..].find("</script") else {
            break;
        };
        let body_end = body_start + rel_close;
        let body = &html[body_start..body_end];
        let next_pos = html[body_end..]
            .find('>')
            .map(|r| body_end + r + 1)
            .unwrap_or(html.len());
        pos = next_pos;
        count += 1;

        if let Some(ty) = extract_html_attr(attrs, "type") {
            let t = ty.trim().to_ascii_lowercase();
            if !t.is_empty()
                && !matches!(
                    t.as_str(),
                    "text/javascript"
                        | "application/javascript"
                        | "text/ecmascript"
                        | "application/ecmascript"
                        | "module"
                )
            {
                continue;
            }
        }

        if let (Some(base), Some(raw_src)) = (base_url, extract_html_attr(attrs, "src")) {
            let resolved = url::Url::parse(base)
                .ok()
                .and_then(|b| b.join(raw_src.trim()).ok())
                .map(String::from)
                .unwrap_or(raw_src);
            let code = spa_loader::sync_fetch_text(cs, &resolved, base);
            if !code.trim().is_empty() {
                eval_snippet_in_child(cs, &code);
            }
        } else if !body.trim().is_empty() {
            eval_snippet_in_child(cs, body);
        }
    }
}
