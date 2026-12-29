//! Native Worker & SharedWorker URL resolution, script loading, grace-unref
//! async message pump, and `SharedWorker` `MessageChannel` bridge.
//!
//! Replaces `spa_compat_bootstrap.js` §4 using captured pristine `Deno.core`
//! ops (`WebIdlStore::get_captured_fn`), zero `v8::Global` roots, and
//! GC-collectable `v8::Function::builder` callbacks.

use super::{
    current_location_href, get_or_create_chromia, CORE_UNREF_OP_PROMISE, OP_BLOB_FETCH_TEXT,
    OP_WORKER_AWAIT_MSG, OP_WORKER_POST, OP_WORKER_SPAWN, OP_WORKER_SYNC_FETCH,
    OP_WORKER_TERMINATE,
};
use crate::js_runtime::webidl::builder::{get_prop, to_rust_string, try_get_prop, v8_str};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn decode_base64_str(input: &str) -> Option<String> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        if chunk.len() >= 2 {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
        }
        if chunk.len() >= 3 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() == 4 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn resolve_worker_url_impl(scope: &mut v8::PinScope, raw: &str) -> String {
    if raw.starts_with("blob:") || raw.starts_with("data:") {
        return raw.to_string();
    }
    let base = current_location_href(scope);
    if !base.is_empty() && base != "about:blank" {
        if let Ok(b) = url::Url::parse(&base) {
            if let Ok(u) = b.join(raw) {
                return u.into();
            }
        }
    }
    url::Url::parse(raw)
        .map(String::from)
        .unwrap_or_else(|_| raw.to_string())
}

fn resolve_worker_script_impl(scope: &mut v8::PinScope, url_str: &str) -> String {
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    if url_str.starts_with("blob:") {
        if let (Some(op), Some(u)) = (
            WebIdlStore::get_captured_fn(scope, OP_BLOB_FETCH_TEXT),
            v8_str(scope, url_str),
        ) {
            v8::tc_scope!(let tc, scope);
            return op
                .call(tc, recv, &[u.into()])
                .filter(|v| v.is_string())
                .map(|v| v.to_rust_string_lossy(tc))
                .unwrap_or_default();
        }
        return String::new();
    }
    if let Some(rest) = url_str.strip_prefix("data:") {
        let Some((meta, body)) = rest.split_once(',') else {
            return String::new();
        };
        let decoded = String::from_utf8_lossy(&percent_decode(body)).into_owned();
        if meta.ends_with(";base64") {
            return decode_base64_str(&decoded).unwrap_or_default();
        }
        return decoded;
    }
    if url_str.starts_with("http:") || url_str.starts_with("https:") {
        if let (Some(op), Some(u)) = (
            WebIdlStore::get_captured_fn(scope, OP_WORKER_SYNC_FETCH),
            v8_str(scope, url_str),
        ) {
            v8::tc_scope!(let tc, scope);
            return op
                .call(tc, recv, &[u.into()])
                .filter(|v| v.is_string())
                .map(|v| v.to_rust_string_lossy(tc))
                .unwrap_or_default();
        }
    }
    String::new()
}

fn worker_unref_timer_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let settled = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|o| get_prop(scope, o, "done"))
        .map(|v| v.boolean_value(scope))
        .unwrap_or(true);
    let global = scope.get_current_context().global(scope);
    let keep_refed = get_prop(scope, global, "__keepLongTimersRefed")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if settled || keep_refed {
        return;
    }
    if let (Some(unref_fn), Some(p)) = (
        WebIdlStore::get_captured_fn(scope, CORE_UNREF_OP_PROMISE),
        arr.get_index(scope, 1),
    ) {
        let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
        v8::tc_scope!(let tc, scope);
        let _ = unref_fn.call(tc, recv, &[p]);
    }
}

fn worker_await_then_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(flag) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(k) = v8_str(scope, "done") {
            let t = v8::Boolean::new(scope, true);
            let _ = flag.set(scope, k.into(), t.into());
        }
    }
    let Some(get_id) = arr
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(on_data) = arr
        .get_index(scope, 2)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let raw = args.get(0);
    if !raw.is_string() {
        return;
    }
    let raw_str = raw.to_rust_string_lossy(scope);
    if raw_str.is_empty() {
        return;
    }
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    let wid = get_id
        .call(scope, recv, &[])
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    if wid <= 0 {
        return;
    }

    let parsed_opt = {
        let Some(rs) = v8_str(scope, &raw_str) else {
            return;
        };
        v8::tc_scope!(let tc, scope);
        v8::json::parse(tc, rs)
    };
    let Some(parsed) = parsed_opt else {
        await_worker_messages_impl(scope, get_id, on_data);
        return;
    };
    let raw_data = v8::Local::<v8::Object>::try_from(parsed)
        .ok()
        .and_then(|o| get_prop(scope, o, "data"))
        .unwrap_or_else(|| v8::undefined(scope).into());
    let data = get_or_create_chromia(scope)
        .and_then(|bo| get_prop(scope, bo, "deserializeFromWire"))
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|f| {
            v8::tc_scope!(let tc, scope);
            f.call(tc, recv, &[raw_data])
        })
        .unwrap_or(raw_data);

    {
        v8::tc_scope!(let tc, scope);
        let _ = on_data.call(tc, recv, &[data]);
    }
    await_worker_messages_impl(scope, get_id, on_data);
}

fn worker_await_catch_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(flag) = v8::Local::<v8::Object>::try_from(args.data()) {
        if let Some(k) = v8_str(scope, "done") {
            let t = v8::Boolean::new(scope, true);
            let _ = flag.set(scope, k.into(), t.into());
        }
    }
}

fn await_worker_messages_impl(
    scope: &mut v8::PinScope,
    get_id: v8::Local<v8::Function>,
    on_data: v8::Local<v8::Function>,
) {
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    let wid = get_id
        .call(scope, recv, &[])
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    if wid <= 0 {
        return;
    }
    let Some(await_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_AWAIT_MSG) else {
        return;
    };
    let wid_v = v8::Integer::new(scope, wid);
    let p_val = {
        v8::tc_scope!(let tc, scope);
        await_op.call(tc, recv, &[wid_v.into()])
    };
    let Some(promise) = p_val.and_then(|v| v8::Local::<v8::Promise>::try_from(v).ok()) else {
        return;
    };

    let flag = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "done") {
        let f = v8::Boolean::new(scope, false);
        let _ = flag.set(scope, k.into(), f.into());
    }

    let global = scope.get_current_context().global(scope);
    let keep_refed = get_prop(scope, global, "__keepLongTimersRefed")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if !keep_refed && WebIdlStore::get_captured_fn(scope, CORE_UNREF_OP_PROMISE).is_some() {
        if let Some(bg) = get_prop(scope, global, "__bgSetTimeout")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let timer_data = v8::Array::new_with_elements(scope, &[flag.into(), promise.into()]);
            if let Some(cb) = v8::Function::builder(worker_unref_timer_cb)
                .length(0)
                .data(timer_data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
            {
                let delay = v8::Integer::new(scope, 250);
                v8::tc_scope!(let tc, scope);
                let _ = bg.call(tc, global.into(), &[cb.into(), delay.into()]);
            }
        } else if let Some(unref_fn) = WebIdlStore::get_captured_fn(scope, CORE_UNREF_OP_PROMISE) {
            v8::tc_scope!(let tc, scope);
            let _ = unref_fn.call(tc, recv, &[promise.into()]);
        }
    }

    let then_data =
        v8::Array::new_with_elements(scope, &[flag.into(), get_id.into(), on_data.into()]);
    if let (Some(on_ok), Some(on_err)) = (
        v8::Function::builder(worker_await_then_cb)
            .length(1)
            .data(then_data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(worker_await_catch_cb)
            .length(1)
            .data(flag.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = promise.then2(scope, on_ok, on_err);
    }
}

fn sw_fire_error_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(sw) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let msg = arr
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let filename = arr
        .get_index(scope, 2)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let global = scope.get_current_context().global(scope);
    let ev = get_prop(scope, global, "ErrorEvent")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|ctor| {
            let init = v8::Object::new(scope);
            if let Some(k) = v8_str(scope, "message") {
                let _ = init.set(scope, k.into(), msg);
            }
            if let Some(k) = v8_str(scope, "filename") {
                let _ = init.set(scope, k.into(), filename);
            }
            let ty = v8_str(scope, "error")?;
            v8::tc_scope!(let tc, scope);
            ctor.new_instance(tc, &[ty.into(), init.into()])
        })
        .or_else(|| events::new_event(scope, "error", false, false));
    if let Some(ev_obj) = ev {
        v8::tc_scope!(let tc, scope);
        let _ = events::dispatch_event_on(tc, sw, ev_obj);
    }
}

fn sw_get_id_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = v8::Local::<v8::Object>::try_from(args.data())
        .ok()
        .and_then(|sw| get_prop(scope, sw, "_id"))
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    rv.set_int32(id);
}

fn sw_port_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let (Some(orig_close), Some(user_port)) = (
        arr.get_index(scope, 0)
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok()),
        arr.get_index(scope, 1),
    ) {
        v8::tc_scope!(let tc, scope);
        let _ = orig_close.call(tc, user_port, &[]);
    }
    if let Some(sw) = arr
        .get_index(scope, 2)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let wid = get_prop(scope, sw, "_id")
            .and_then(|v| v.int32_value(scope))
            .unwrap_or(0);
        if wid > 0 {
            if let Some(k) = v8_str(scope, "_id") {
                let zero = v8::Integer::new(scope, 0);
                let _ = sw.set(scope, k.into(), zero.into());
            }
            if let Some(term_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_TERMINATE) {
                let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
                let wv = v8::Integer::new(scope, wid);
                v8::tc_scope!(let tc, scope);
                let _ = term_op.call(tc, recv, &[wv.into()]);
            }
        }
    }
    if let Some(bridge_port) = arr
        .get_index(scope, 3)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(close_fn) = get_prop(scope, bridge_port, "close")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            v8::tc_scope!(let tc, scope);
            let _ = close_fn.call(tc, bridge_port.into(), &[]);
        }
    }
}

fn sw_bridge_onmessage_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(sw) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let wid = get_prop(scope, sw, "_id")
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(0);
    if wid <= 0 {
        return;
    }
    let raw_data = v8::Local::<v8::Object>::try_from(args.get(0))
        .ok()
        .and_then(|ev| get_prop(scope, ev, "data"))
        .unwrap_or_else(|| v8::undefined(scope).into());
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    let wire = get_or_create_chromia(scope)
        .and_then(|bo| get_prop(scope, bo, "serializeForWire"))
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .and_then(|f| {
            v8::tc_scope!(let tc, scope);
            f.call(tc, recv, &[raw_data])
        })
        .unwrap_or(raw_data);

    let wrapper = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "data") {
        let _ = wrapper.set(scope, k.into(), wire);
    }
    let payload_str = {
        v8::tc_scope!(let tc, scope);
        v8::json::stringify(tc, wrapper.into())
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "{\"data\":null}".to_string())
    };
    if let (Some(post_op), Some(pv)) = (
        WebIdlStore::get_captured_fn(scope, OP_WORKER_POST),
        v8_str(scope, &payload_str),
    ) {
        let wv = v8::Integer::new(scope, wid);
        v8::tc_scope!(let tc, scope);
        let _ = post_op.call(tc, recv, &[wv.into(), pv.into()]);
    }
}

fn sw_bridge_post_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(bridge_port) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    if let Some(post_fn) = get_prop(scope, bridge_port, "postMessage")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        v8::tc_scope!(let tc, scope);
        let _ = post_fn.call(tc, bridge_port.into(), &[args.get(0)]);
    }
}

pub(super) fn resolve_worker_url_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let resolved = resolve_worker_url_impl(scope, &raw);
    if let Some(s) = v8_str(scope, &resolved) {
        rv.set(s.into());
    }
}

pub(super) fn resolve_worker_script_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(url_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let code = resolve_worker_script_impl(scope, &url_str);
    if let Some(s) = v8_str(scope, &code) {
        rv.set(s.into());
    }
}

pub(super) fn await_worker_messages_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(get_id) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        return;
    };
    let Ok(on_data) = v8::Local::<v8::Function>::try_from(args.get(1)) else {
        return;
    };
    await_worker_messages_impl(scope, get_id, on_data);
}

pub(super) fn init_shared_worker_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(sw) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let Some(raw_url) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let resolved_url = resolve_worker_url_impl(scope, &raw_url);
    let opts = args.get(2);
    let (name, is_module) = if opts.is_string() {
        (opts.to_rust_string_lossy(scope), false)
    } else if let Ok(o) = v8::Local::<v8::Object>::try_from(opts) {
        let Ok(name_v) = try_get_prop(scope, o, "name") else {
            return;
        };
        let n = if name_v.is_undefined() {
            String::new()
        } else {
            let Some(s) = to_rust_string(scope, name_v) else {
                return;
            };
            s
        };
        let Ok(type_v) = try_get_prop(scope, o, "type") else {
            return;
        };
        let m = if type_v.is_undefined() {
            false
        } else {
            let Some(s) = to_rust_string(scope, type_v) else {
                return;
            };
            s == "module"
        };
        (n, m)
    } else {
        (String::new(), false)
    };

    let global = scope.get_current_context().global(scope);
    let Some(mc_ctor) = get_prop(scope, global, "MessageChannel")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(ch) = mc_ctor.new_instance(scope, &[]) else {
        return;
    };
    let (Some(user_port), Some(bridge_port)) = (
        get_prop(scope, ch, "port1").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
        get_prop(scope, ch, "port2").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok()),
    ) else {
        return;
    };

    if let Some(k) = v8_str(scope, "port") {
        let _ = sw.set(scope, k.into(), user_port.into());
    }
    if let Some(k) = v8_str(scope, "onerror") {
        let n = v8::null(scope);
        let _ = sw.set(scope, k.into(), n.into());
    }
    if let (Some(k), Some(u)) = (v8_str(scope, "_url"), v8_str(scope, &resolved_url)) {
        let _ = sw.set(scope, k.into(), u.into());
    }

    let enqueue_err = |sc: &mut v8::PinScope, msg: &str| {
        if let (Some(mv), Some(uv)) = (v8_str(sc, msg), v8_str(sc, &resolved_url)) {
            let d = v8::Array::new_with_elements(sc, &[sw.into(), mv.into(), uv.into()]);
            if let Some(cb) = v8::Function::builder(sw_fire_error_cb)
                .length(0)
                .data(d.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(sc)
            {
                sc.enqueue_microtask(cb);
            }
        }
    };

    let script = resolve_worker_script_impl(scope, &resolved_url);
    let Some(spawn_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_SPAWN) else {
        enqueue_err(
            scope,
            &format!("SharedWorker script could not be resolved: {resolved_url}"),
        );
        return;
    };
    if script.is_empty() {
        enqueue_err(
            scope,
            &format!("SharedWorker script could not be resolved: {resolved_url}"),
        );
        return;
    }

    let (Some(sv), Some(nv), Some(uv)) = (
        v8_str(scope, &script),
        v8_str(scope, &name),
        v8_str(scope, &resolved_url),
    ) else {
        return;
    };
    let mod_v = v8::Boolean::new(scope, is_module);
    let is_shared = v8::Boolean::new(scope, true);
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    let wid = {
        v8::tc_scope!(let tc, scope);
        spawn_op
            .call(
                tc,
                recv,
                &[
                    sv.into(),
                    nv.into(),
                    mod_v.into(),
                    uv.into(),
                    is_shared.into(),
                ],
            )
            .and_then(|v| v.int32_value(tc))
            .unwrap_or(0)
    };
    if wid <= 0 {
        enqueue_err(
            scope,
            &format!("SharedWorker failed to spawn: {resolved_url}"),
        );
        return;
    }
    if let Some(k) = v8_str(scope, "_id") {
        let wv = v8::Integer::new(scope, wid);
        let _ = sw.set(scope, k.into(), wv.into());
    }

    if let Some(orig_close) = get_prop(scope, user_port, "close") {
        let close_data = v8::Array::new_with_elements(
            scope,
            &[orig_close, user_port.into(), sw.into(), bridge_port.into()],
        );
        if let (Some(k), Some(cf)) = (
            v8_str(scope, "close"),
            v8::Function::builder(sw_port_close_cb)
                .length(0)
                .data(close_data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        ) {
            cf.set_name(k);
            let _ = user_port.define_own_property(
                scope,
                k.into(),
                cf.into(),
                v8::PropertyAttribute::DONT_ENUM,
            );
        }
    }

    if let (Some(k), Some(on_msg)) = (
        v8_str(scope, "onmessage"),
        v8::Function::builder(sw_bridge_onmessage_cb)
            .length(1)
            .data(sw.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = bridge_port.set(scope, k.into(), on_msg.into());
    }

    if let (Some(get_id), Some(on_data)) = (
        v8::Function::builder(sw_get_id_cb)
            .length(0)
            .data(sw.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(sw_bridge_post_cb)
            .length(1)
            .data(bridge_port.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        await_worker_messages_impl(scope, get_id, on_data);
    }
}
