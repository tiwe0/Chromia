//! Child-realm prototype mirroring (`Navigator`, `Screen`), native
//! `devicePixelRatio` accessor, bidirectional `postMessage`, and `<script>`
//! extraction/evaluation for `srcdoc` and same-origin `src` iframes.
//!
//! Zero `v8::Global` strong roots and zero per-iframe `v8::FunctionTemplate`
//! leaks: every callback uses GC-collectable `v8::Function::builder`.

use super::super::spa_loader;
use crate::js_runtime::webidl::builder::{define_on_global, get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::{clone_encoding, events};
use deno_core::v8;

// ---------------------------------------------------------------------------
// GC-collectable native delegators for child `Navigator` & `Screen` prototypes
// ---------------------------------------------------------------------------

fn mirror_getter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(target) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(key) = arr.get_index(scope, 1) else {
        return;
    };
    if let Some(val) = target.get(scope, key) {
        rv.set(val);
    }
}

fn mirror_setter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(target) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(key) = arr.get_index(scope, 1) else {
        return;
    };
    let _ = target.set(scope, key, args.get(0));
}

fn mirror_method_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(target) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(key) = arr.get_index(scope, 1) else {
        return;
    };
    let Some(fn_val) = target.get(scope, key) else {
        return;
    };
    let Ok(func) = v8::Local::<v8::Function>::try_from(fn_val) else {
        return;
    };
    let mut call_args = Vec::with_capacity(args.length().max(0) as usize);
    for i in 0..args.length() {
        call_args.push(args.get(i));
    }
    if let Some(res) = func.call(scope, target.into(), &call_args) {
        rv.set(res);
    }
}

/// Mirror every string-keyed own property of `parent_proto` onto `child_proto`
/// using GC-collectable native `v8::Function::builder` delegators targeting
/// `parent_singleton`. Preserves exact `Object.getOwnPropertyNames` parity and
/// genuine `[native code]` `Function.prototype.toString` with zero template leaks.
fn mirror_prototype_members(
    cs: &mut v8::PinScope,
    child_proto: v8::Local<v8::Object>,
    parent_proto: v8::Local<v8::Object>,
    parent_singleton: v8::Local<v8::Object>,
) {
    let filter_args = v8::GetPropertyNamesArgsBuilder::new()
        .mode(v8::KeyCollectionMode::OwnOnly)
        .property_filter(v8::PropertyFilter::ALL_PROPERTIES)
        .build();
    let Some(names) = parent_proto.get_own_property_names(cs, filter_args) else {
        return;
    };
    for i in 0..names.length() {
        let Some(key_val) = names.get_index(cs, i) else {
            continue;
        };
        if !key_val.is_string() {
            continue;
        }
        let Ok(key_name) = v8::Local::<v8::Name>::try_from(key_val) else {
            continue;
        };
        let prop_name = key_val.to_rust_string_lossy(cs);
        if prop_name == "constructor" {
            continue;
        }
        v8::tc_scope!(let tc, cs);
        let Some(desc_val) = parent_proto.get_own_property_descriptor(tc, key_name) else {
            continue;
        };
        let Ok(desc_obj) = v8::Local::<v8::Object>::try_from(desc_val) else {
            continue;
        };
        let enumerable = get_prop(tc, desc_obj, "enumerable")
            .map(|v| v.boolean_value(tc))
            .unwrap_or(false);
        let configurable = get_prop(tc, desc_obj, "configurable")
            .map(|v| v.boolean_value(tc))
            .unwrap_or(true);

        let get_v = get_prop(tc, desc_obj, "get");
        let set_v = get_prop(tc, desc_obj, "set");
        let has_get = get_v.is_some_and(|v| v.is_function());
        let has_set = set_v.is_some_and(|v| v.is_function());
        let pair = v8::Array::new_with_elements(tc, &[parent_singleton.into(), key_val]);

        if has_get || has_set {
            let getter: v8::Local<v8::Value> = if has_get {
                match v8::Function::builder(mirror_getter_cb)
                    .length(0)
                    .data(pair.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(tc)
                {
                    Some(f) => {
                        if let Some(n) = v8_str(tc, &format!("get {prop_name}")) {
                            f.set_name(n);
                        }
                        f.into()
                    }
                    None => v8::undefined(tc).into(),
                }
            } else {
                v8::undefined(tc).into()
            };
            let setter: v8::Local<v8::Value> = if has_set {
                match v8::Function::builder(mirror_setter_cb)
                    .length(1)
                    .data(pair.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(tc)
                {
                    Some(f) => {
                        if let Some(n) = v8_str(tc, &format!("set {prop_name}")) {
                            f.set_name(n);
                        }
                        f.into()
                    }
                    None => v8::undefined(tc).into(),
                }
            } else {
                v8::undefined(tc).into()
            };
            let mut pd = v8::PropertyDescriptor::new_from_get_set(getter, setter);
            pd.set_enumerable(enumerable);
            pd.set_configurable(configurable);
            let _ = child_proto.define_property(tc, key_name, &pd);
        } else if let Some(val) = get_prop(tc, desc_obj, "value") {
            let writable = get_prop(tc, desc_obj, "writable")
                .map(|v| v.boolean_value(tc))
                .unwrap_or(true);
            let final_val: v8::Local<v8::Value> = if val.is_function() {
                let len = v8::Local::<v8::Object>::try_from(val)
                    .ok()
                    .and_then(|o| get_prop(tc, o, "length"))
                    .and_then(|v| v.int32_value(tc))
                    .unwrap_or(0);
                match v8::Function::builder(mirror_method_cb)
                    .length(len)
                    .data(pair.into())
                    .constructor_behavior(v8::ConstructorBehavior::Throw)
                    .build(tc)
                {
                    Some(f) => {
                        if let Some(n) = v8_str(tc, &prop_name) {
                            f.set_name(n);
                        }
                        f.into()
                    }
                    None => val,
                }
            } else {
                val
            };
            let mut pd = v8::PropertyDescriptor::new_from_value_writable(final_val, writable);
            pd.set_enumerable(enumerable);
            pd.set_configurable(configurable);
            let _ = child_proto.define_property(tc, key_name, &pd);
        }
    }
}

/// Install a realm-distinct `Navigator` or `Screen` constructor, mirrored
/// prototype, and zero-own-property singleton instance in `child_ctx`.
pub(super) fn install_mirrored_singleton(
    cs: &mut v8::PinScope,
    child_global: v8::Local<v8::Object>,
    tmpl: v8::Local<v8::FunctionTemplate>,
    ctor_name: &str,
    singleton_prop: &str,
    parent_proto: Option<v8::Local<v8::Object>>,
    parent_singleton: Option<v8::Local<v8::Object>>,
) {
    let Some(ctor) = tmpl.get_function(cs) else {
        return;
    };
    if let Some(n) = v8_str(cs, ctor_name) {
        ctor.set_name(n);
    }
    define_on_global(cs, ctor_name, ctor.into());
    let Some(child_proto) = get_prop(cs, ctor.into(), "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if let (Some(pp), Some(ps)) = (parent_proto, parent_singleton) {
        mirror_prototype_members(cs, child_proto, pp, ps);
    }
    if let Some(inst) = tmpl.instance_template(cs).new_instance(cs) {
        inst.set_prototype(cs, child_proto.into());
        if let Some(k) = v8_str(cs, singleton_prop) {
            let _ = child_global.define_own_property(
                cs,
                k.into(),
                inst.into(),
                v8::PropertyAttribute::NONE,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Native `devicePixelRatio` accessor & bidirectional `postMessage`
// ---------------------------------------------------------------------------

fn dpr_get_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.data());
}

fn dpr_set_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(k) = v8_str(scope, "devicePixelRatio") {
        let _ = args.this().define_own_property(
            scope,
            k.into(),
            args.get(0),
            v8::PropertyAttribute::NONE,
        );
    }
}

pub(super) fn install_dpr_accessor(
    cs: &mut v8::PinScope,
    child_global: v8::Local<v8::Object>,
    dpr: f64,
) {
    let dpr_val = v8::Number::new(cs, dpr);
    let gfn = v8::Function::builder(dpr_get_cb)
        .length(0)
        .data(dpr_val.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(cs);
    let sfn = v8::Function::builder(dpr_set_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(cs);
    if let (Some(k), Some(gfn), Some(sfn)) = (v8_str(cs, "devicePixelRatio"), gfn, sfn) {
        if let Some(gn) = v8_str(cs, "get devicePixelRatio") {
            gfn.set_name(gn);
        }
        if let Some(sn) = v8_str(cs, "set devicePixelRatio") {
            sfn.set_name(sn);
        }
        let mut pd = v8::PropertyDescriptor::new_from_get_set(gfn.into(), sfn.into());
        pd.set_enumerable(true);
        pd.set_configurable(true);
        let _ = child_global.define_property(cs, k.into(), &pd);
    }
}

/// Microtask callback delivering a native `MessageEvent` onto `target_win` in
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
    if let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) {
        if let Some(v) = target.get(scope, prop) {
            rv.set(v);
        }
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
    {
        if let Some(k) = v8_str(cs, "postMessage") {
            pm_fn.set_name(k);
            let _ = child_global.define_own_property(
                cs,
                k.into(),
                pm_fn.into(),
                v8::PropertyAttribute::NONE,
            );
        }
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
        if let Some(&b) = html.as_bytes().get(after_tag) {
            if is_ascii_ident_char(b) {
                pos = after_tag;
                continue;
            }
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
