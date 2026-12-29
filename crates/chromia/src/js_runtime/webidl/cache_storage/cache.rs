//! Native V8 W3C Service Workers `Cache` and `CacheStorage` V8 callbacks
//! (`[Exposed=(Window,Worker), SecureContext]`).

use super::cache_add::{cache_add, cache_add_all};
use super::cache_store::{
    build_request_from_cached, build_response_from_cached, parse_query_options, parse_request_info,
    request_matches_entry, store_put_entry, validate_cacheable_request,
    validate_cacheable_response, CacheStoreState, CachedRequest, CachedResponse, ParseErr,
};
use super::{make_rejected_dom_error, make_rejected_type_error, make_rejected_with};
use crate::js_runtime::webidl::builder::{
    get_prop, make_resolved_promise, to_rust_string, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

struct CacheHandle {
    name: String,
}

pub(super) fn new_cache_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    name: String,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Cache, CacheHandle { name })
}

pub(super) fn require_cache_name(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Value>,
) -> Option<String> {
    WebIdlStore::with_state::<CacheHandle, _>(scope, this, InterfaceId::Cache, |h| h.name.clone())
}

pub(super) fn reject_parse_err<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: ParseErr<'s>,
    rv: &mut v8::ReturnValue,
) {
    let p = match err {
        ParseErr::TypeErr(msg) => make_rejected_type_error(scope, &msg),
        ParseErr::JsException(exc) => make_rejected_with(scope, exc),
    };
    if let Some(prom) = p {
        rv.set(prom.into());
    }
}

pub(super) fn coerce_string_or_reject<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
    rv: &mut v8::ReturnValue,
) -> Option<String> {
    v8::tc_scope!(let tc, scope);
    if let Some(s) = to_rust_string(tc, val) {
        return Some(s);
    }
    if let Some(exc) = tc.exception() {
        if let Some(p) = make_rejected_with(tc, exc) {
            rv.set(p.into());
        }
    } else if let Some(p) = make_rejected_type_error(tc, "Failed to convert argument to string") {
        rv.set(p.into());
    }
    None
}

pub(super) fn call_response_array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    resp_val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resp_obj = v8::Local::<v8::Object>::try_from(resp_val).ok()?;
    let proto = WebIdlStore::get_prototype(scope, InterfaceId::Response)?;
    let ab_fn = get_prop(scope, proto, "arrayBuffer")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    v8::tc_scope!(let tc, scope);
    let res = ab_fn.call(tc, resp_obj.into(), &[])?;
    v8::Local::<v8::Promise>::try_from(res).ok()
}

pub(super) fn read_ab_bytes(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Vec<u8> {
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        let len = ab.byte_length();
        if len == 0 || ab.was_detached() {
            return Vec::new();
        }
        if let Some(u8v) = v8::Uint8Array::new(scope, ab, 0, len) {
            let mut out = vec![0u8; len];
            let copied = u8v.copy_contents(&mut out);
            out.truncate(copied);
            return out;
        }
    }
    Vec::new()
}

fn cache_put_stream_finish<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let token = args.data().number_value(scope).unwrap_or(0.0) as u64;
    let pending = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .and_then(|rc| rc.borrow_mut().pending_puts.remove(&token));
    let Some((cache_name, req, mut cached_resp)) = pending else {
        if let Some(p) = make_rejected_dom_error(
            scope,
            "Failed to execute 'put' on 'Cache': operation was aborted",
            "AbortError",
        ) {
            rv.set(p.into());
        }
        return;
    };
    cached_resp.body = Some(read_ab_bytes(scope, args.get(0)));
    if let Err(msg) = store_put_entry(scope, &cache_name, req, cached_resp) {
        if let Some(p) = make_rejected_dom_error(scope, msg, "QuotaExceededError") {
            rv.set(p.into());
        }
        return;
    }
    rv.set(v8::undefined(scope).into());
}

fn cache_put_stream_abort<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let token = args.data().number_value(scope).unwrap_or(0.0) as u64;
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope) {
        rc.borrow_mut().pending_puts.remove(&token);
    }
    if let Some(p) = make_rejected_with(scope, args.get(0)) {
        rv.set(p.into());
    }
}

// ---------------------------------------------------------------------------
// Cache.prototype callbacks
// ---------------------------------------------------------------------------

fn cache_put<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    if args.length() < 2 {
        let msg = format!(
            "Failed to execute 'put' on 'Cache': 2 arguments required, but only {} present.",
            args.length()
        );
        if let Some(p) = make_rejected_type_error(scope, &msg) {
            rv.set(p.into());
        }
        return;
    }
    let req_arg = args.get(0);
    let req = match parse_request_info(scope, req_arg) {
        Ok(r) => r,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    if let Err(msg) = validate_cacheable_request(&req, "put") {
        if let Some(p) = make_rejected_type_error(scope, &msg) {
            rv.set(p.into());
        }
        return;
    }
    let resp_val = args.get(1);
    let Some(snap) = WebIdlStore::inspect_native_response(scope, resp_val) else {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'put' on 'Cache': parameter 2 is not of type 'Response'.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    if let Err(msg) = validate_cacheable_response(&snap, "put", false) {
        if let Some(p) = make_rejected_type_error(scope, &msg) {
            rv.set(p.into());
        }
        return;
    }
    let cached_resp = CachedResponse {
        resp_type: snap.resp_type,
        url: snap.url,
        redirected: snap.redirected,
        status: snap.status,
        status_text: snap.status_text,
        headers: snap.headers,
        body: snap.body,
    };
    if cached_resp.body.is_none() && snap.has_stream {
        let Some(ab_prom) = call_response_array_buffer(scope, resp_val) else {
            if let Some(p) = make_rejected_type_error(
                scope,
                "Failed to execute 'put' on 'Cache': Failed to read response body stream",
            ) {
                rv.set(p.into());
            }
            return;
        };
        let Some(rc) = WebIdlStore::clone_module_rc(scope, CacheStoreState::default) else {
            return;
        };
        let token = {
            let mut st = rc.borrow_mut();
            let t = st.alloc_token();
            st.pending_puts.insert(t, (cache_name, req, cached_resp));
            t
        };
        let token_val = v8::Number::new(scope, token as f64);
        let on_ok = v8::Function::builder(cache_put_stream_finish)
            .data(token_val.into())
            .build(scope);
        let on_err = v8::Function::builder(cache_put_stream_abort)
            .data(token_val.into())
            .build(scope);
        if let (Some(ok_fn), Some(err_fn)) = (on_ok, on_err) {
            if let Some(out) = ab_prom.then2(scope, ok_fn, err_fn) {
                rv.set(out.into());
                return;
            }
        }
        rc.borrow_mut().pending_puts.remove(&token);
        return;
    }
    let _ = call_response_array_buffer(scope, resp_val);
    if let Err(msg) = store_put_entry(scope, &cache_name, req, cached_resp) {
        if let Some(p) = make_rejected_dom_error(scope, msg, "QuotaExceededError") {
            rv.set(p.into());
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn cache_match<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'match' on 'Cache': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let req = match parse_request_info(scope, args.get(0)) {
        Ok(r) => r,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let opts = match parse_query_options(scope, args.get(1), false) {
        Ok(o) => o,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let matched = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope).and_then(|rc| {
        let store = rc.borrow();
        store.find_cache(&cache_name).and_then(|c| {
            c.entries
                .iter()
                .find(|e| request_matches_entry(&req, e, &opts))
                .map(|e| e.response.clone())
        })
    });
    let val: v8::Local<v8::Value> = match matched {
        Some(resp) => build_response_from_cached(scope, &resp)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into()),
        None => v8::undefined(scope).into(),
    };
    if let Some(p) = make_resolved_promise(scope, val) {
        rv.set(p.into());
    }
}

fn cache_match_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    let req_opt = if args.length() >= 1 && !args.get(0).is_undefined() {
        match parse_request_info(scope, args.get(0)) {
            Ok(r) => Some(r),
            Err(err) => {
                reject_parse_err(scope, err, &mut rv);
                return;
            }
        }
    } else {
        None
    };
    let opts = match parse_query_options(scope, args.get(1), false) {
        Ok(o) => o,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let matched: Vec<CachedResponse> = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| {
            let store = rc.borrow();
            store
                .find_cache(&cache_name)
                .map(|c| {
                    c.entries
                        .iter()
                        .filter(|e| {
                            req_opt
                                .as_ref()
                                .is_none_or(|r| request_matches_entry(r, e, &opts))
                        })
                        .map(|e| e.response.clone())
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let arr = v8::Array::new(scope, matched.len() as i32);
    for (i, resp) in matched.iter().enumerate() {
        if let Some(obj) = build_response_from_cached(scope, resp) {
            let _ = arr.set_index(scope, i as u32, obj.into());
        }
    }
    if let Some(p) = make_resolved_promise(scope, arr.into()) {
        rv.set(p.into());
    }
}

fn cache_delete<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'delete' on 'Cache': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let req = match parse_request_info(scope, args.get(0)) {
        Ok(r) => r,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let opts = match parse_query_options(scope, args.get(1), false) {
        Ok(o) => o,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let deleted = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| {
            let mut store = rc.borrow_mut();
            let mut freed_bytes = 0usize;
            let mut removed_count = 0usize;
            if let Some(cache) = store.find_cache_mut(&cache_name) {
                cache.entries.retain(|e| {
                    if request_matches_entry(&req, e, &opts) {
                        freed_bytes += e.approx_bytes;
                        removed_count += 1;
                        false
                    } else {
                        true
                    }
                });
            }
            store.total_bytes = store.total_bytes.saturating_sub(freed_bytes);
            store.total_entries = store.total_entries.saturating_sub(removed_count);
            removed_count > 0
        })
        .unwrap_or(false);
    let b = v8::Boolean::new(scope, deleted);
    if let Some(p) = make_resolved_promise(scope, b.into()) {
        rv.set(p.into());
    }
}

fn cache_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cache_name) = require_cache_name(scope, args.this().into()) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    let req_opt = if args.length() >= 1 && !args.get(0).is_undefined() {
        match parse_request_info(scope, args.get(0)) {
            Ok(r) => Some(r),
            Err(err) => {
                reject_parse_err(scope, err, &mut rv);
                return;
            }
        }
    } else {
        None
    };
    let opts = match parse_query_options(scope, args.get(1), false) {
        Ok(o) => o,
        Err(err) => {
            reject_parse_err(scope, err, &mut rv);
            return;
        }
    };
    let keys: Vec<CachedRequest> = WebIdlStore::try_clone_module_rc::<CacheStoreState>(scope)
        .map(|rc| {
            let store = rc.borrow();
            store
                .find_cache(&cache_name)
                .map(|c| {
                    c.entries
                        .iter()
                        .filter(|e| {
                            req_opt
                                .as_ref()
                                .is_none_or(|r| request_matches_entry(r, e, &opts))
                        })
                        .map(|e| e.request.clone())
                        .collect()
                })
                .unwrap_or_default()
        })
        .unwrap_or_default();
    let arr = v8::Array::new(scope, keys.len() as i32);
    for (i, req) in keys.iter().enumerate() {
        if let Some(obj) = build_request_from_cached(scope, req) {
            let _ = arr.set_index(scope, i as u32, obj.into());
        }
    }
    if let Some(p) = make_resolved_promise(scope, arr.into()) {
        rv.set(p.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Cache)
        .method_unchecked("add", cache_add, 1)
        .method_unchecked("addAll", cache_add_all, 1)
        .method_unchecked("delete", cache_delete, 1)
        .method_unchecked("keys", cache_keys, 0)
        .method_unchecked("match", cache_match, 1)
        .method_unchecked("matchAll", cache_match_all, 0)
        .method_unchecked("put", cache_put, 2)
        .finish();
}
