//! HTTP(S) execution backend for native `fetch()`:
//! - Dispatches local schemes (`blob:`, `data:`) to [`super::local_schemes`]
//! - Executes HTTP(S) requests via captured `op_fetch`
//! - Honors mid-flight `AbortSignal` cancellation across both async body
//!   draining and network wait (zero `v8::Global` cycles)
//! - Constructs genuine native `Response` objects directly in Rust via
//!   [`WebIdlStore::new_native_response`] and delegates telemetry/cookie sync
//!   to [`super::telemetry`].

use super::local_schemes::{dispatch_blob_fetch, dispatch_data_fetch};
use super::request_parse::{FetchBody, FetchScheme, ParsedFetchRequest};
use super::telemetry::{
    FetchTelemetryRecord, perf_now, record_fetch_telemetry, sync_cookies_then_resolve,
};
use super::{
    MAX_FETCH_BODY_BYTES, PRIV_OP_FETCH, PRIV_UNREF_OP, abort_reason_or_default, make_deferred,
    reject_deferred,
};
use crate::js_runtime::webidl::abort;
use crate::js_runtime::webidl::builder::{
    get_opt_f64, get_opt_string, get_prop, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::headers::HeadersData;
use crate::js_runtime::webidl::store::{NativeResponseSpec, WebIdlStore};
use base64::Engine as _;
use deno_core::v8;

/// Dispatch a parsed fetch request to its scheme handler and return a `Promise`.
pub(super) fn dispatch_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: ParsedFetchRequest<'s>,
) -> Option<v8::Local<'s, v8::Promise>> {
    match req.scheme {
        FetchScheme::Blob => dispatch_blob_fetch(scope, &req.url, &req.method),
        FetchScheme::Data => dispatch_data_fetch(scope, &req.url),
        FetchScheme::Http => dispatch_http_fetch(scope, req),
    }
}

fn headers_to_v8_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    headers: &HeadersData,
) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    for (k, v) in headers.sorted_pairs() {
        if let (Some(ks), Some(vs)) = (v8_str(scope, &k), v8_str(scope, &v)) {
            let _ = obj.set(scope, ks.into(), vs.into());
        }
    }
    obj
}

fn encode_body_wire(body: FetchBody<'_>) -> Option<String> {
    match body {
        FetchBody::Empty => Some(String::new()),
        FetchBody::Text(s) => Some(format!("s:{s}")),
        FetchBody::Binary(bytes) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            Some(format!("b:{b64}"))
        }
        FetchBody::AsyncArrayBuffer(_) => None,
    }
}

fn dispatch_http_fetch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    req: ParsedFetchRequest<'s>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let headers_obj = headers_to_v8_object(scope, &req.headers);
    let url_v8 = v8_str(scope, &req.url)?;
    let method_v8 = v8_str(scope, &req.method)?;

    match req.body {
        FetchBody::AsyncArrayBuffer(ab_promise) => {
            let (deferred, out_promise) = make_deferred(scope)?;
            let settled_box =
                v8::Array::new_with_elements(scope, &[v8::Boolean::new(scope, false).into()]);
            let op_promise_slot =
                v8::Array::new_with_elements(scope, &[v8::undefined(scope).into()]);
            let (sig_val, abort_fn_val) =
                attach_abort_handler(scope, deferred, settled_box, op_promise_slot, req.signal);

            let state = v8::Array::new_with_elements(
                scope,
                &[
                    deferred.into(),
                    url_v8.into(),
                    method_v8.into(),
                    headers_obj.into(),
                    sig_val,
                    settled_box.into(),
                    abort_fn_val,
                    op_promise_slot.into(),
                ],
            );
            let on_ab = v8::Function::builder(on_async_body_ready_cb)
                .length(1)
                .data(state.into())
                .build(scope)?;
            let on_ab_err = v8::Function::builder(on_async_body_err_cb)
                .length(1)
                .data(state.into())
                .build(scope)?;
            let _ = ab_promise.then2(scope, on_ab, on_ab_err);
            Some(out_promise)
        }
        sync_body => {
            let wire = encode_body_wire(sync_body).unwrap_or_default();
            let body_v8 = v8_str(scope, &wire)?;
            let (deferred, out_promise) = make_deferred(scope)?;
            let settled_box =
                v8::Array::new_with_elements(scope, &[v8::Boolean::new(scope, false).into()]);
            let op_promise_slot =
                v8::Array::new_with_elements(scope, &[v8::undefined(scope).into()]);
            let (_, abort_fn_val) =
                attach_abort_handler(scope, deferred, settled_box, op_promise_slot, req.signal);
            start_op_fetch(
                scope,
                OpFetchStart {
                    deferred,
                    settled_box,
                    op_promise_slot,
                    url_v8,
                    method_v8,
                    headers_obj,
                    body_v8,
                    signal_opt: req.signal,
                    abort_fn_val,
                },
            );
            Some(out_promise)
        }
    }
}

fn on_async_body_ready_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(state) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(deferred)) = state
        .get_index(scope, 0)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let Some(Ok(url_v8)) = state
        .get_index(scope, 1)
        .map(v8::Local::<v8::String>::try_from)
    else {
        return;
    };
    let Some(Ok(method_v8)) = state
        .get_index(scope, 2)
        .map(v8::Local::<v8::String>::try_from)
    else {
        return;
    };
    let Some(Ok(headers_obj)) = state
        .get_index(scope, 3)
        .map(v8::Local::<v8::Object>::try_from)
    else {
        return;
    };
    let signal_opt = state
        .get_index(scope, 4)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let Some(Ok(settled_box)) = state
        .get_index(scope, 5)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let abort_fn_val = state
        .get_index(scope, 6)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let Some(Ok(op_promise_slot)) = state
        .get_index(scope, 7)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };

    if is_settled(scope, settled_box) {
        return;
    }
    if let Some(sig) = signal_opt
        && abort::is_aborted(scope, sig.into())
    {
        remove_abort_handler(scope, Some(sig), abort_fn_val);
        mark_settled(scope, settled_box);
        let reason = abort_reason_or_default(scope, sig);
        reject_deferred(scope, deferred, reason);
        return;
    }

    let bytes = if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(args.get(0)) {
        let len = ab.byte_length();
        if len > MAX_FETCH_BODY_BYTES {
            remove_abort_handler(scope, signal_opt, abort_fn_val);
            mark_settled(scope, settled_box);
            if let Some(m) = v8_str(scope, "Failed to fetch: Request body exceeds size limit") {
                let err = v8::Exception::type_error(scope, m);
                reject_deferred(scope, deferred, err);
            }
            return;
        }
        if len == 0 {
            Vec::new()
        } else if let Some(u8a) = v8::Uint8Array::new(scope, ab, 0, len) {
            let mut out = vec![0u8; len];
            let copied = u8a.copy_contents(&mut out);
            out.truncate(copied);
            out
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };

    let wire = if bytes.is_empty() {
        String::new()
    } else {
        format!(
            "b:{}",
            base64::engine::general_purpose::STANDARD.encode(&bytes)
        )
    };
    let Some(body_v8) = v8_str(scope, &wire) else {
        return;
    };
    start_op_fetch(
        scope,
        OpFetchStart {
            deferred,
            settled_box,
            op_promise_slot,
            url_v8,
            method_v8,
            headers_obj,
            body_v8,
            signal_opt,
            abort_fn_val,
        },
    );
}

fn on_async_body_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(state) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(deferred)) = state
        .get_index(scope, 0)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let signal_opt = state
        .get_index(scope, 4)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let Some(Ok(settled_box)) = state
        .get_index(scope, 5)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let abort_fn_val = state
        .get_index(scope, 6)
        .unwrap_or_else(|| v8::undefined(scope).into());
    remove_abort_handler(scope, signal_opt, abort_fn_val);
    if is_settled(scope, settled_box) {
        return;
    }
    mark_settled(scope, settled_box);
    reject_deferred(scope, deferred, args.get(0));
}

struct OpFetchStart<'s> {
    deferred: v8::Local<'s, v8::Array>,
    settled_box: v8::Local<'s, v8::Array>,
    op_promise_slot: v8::Local<'s, v8::Array>,
    url_v8: v8::Local<'s, v8::String>,
    method_v8: v8::Local<'s, v8::String>,
    headers_obj: v8::Local<'s, v8::Object>,
    body_v8: v8::Local<'s, v8::String>,
    signal_opt: Option<v8::Local<'s, v8::Object>>,
    abort_fn_val: v8::Local<'s, v8::Value>,
}

fn is_sse_headers_obj(scope: &mut v8::PinScope, headers_obj: v8::Local<v8::Object>) -> bool {
    get_opt_string(scope, headers_obj, "accept")
        .or_else(|| get_opt_string(scope, headers_obj, "Accept"))
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"))
}

fn unref_op_promise_val(scope: &mut v8::PinScope, promise_val: v8::Local<v8::Value>) {
    if promise_val.is_undefined() || promise_val.is_null() {
        return;
    }
    let Some(unref_fn) = WebIdlStore::get_captured_fn(scope, PRIV_UNREF_OP) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let _ = unref_fn.call(tc, global.into(), &[promise_val]);
}

fn clear_op_promise_slot(scope: &mut v8::PinScope, cb_data: v8::Local<v8::Array>) {
    if let Some(Ok(slot)) = cb_data
        .get_index(scope, 7)
        .map(v8::Local::<v8::Array>::try_from)
    {
        let undef = v8::undefined(scope).into();
        let _ = slot.set_index(scope, 0, undef);
    }
}

fn attach_abort_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    deferred: v8::Local<'s, v8::Array>,
    settled_box: v8::Local<'s, v8::Array>,
    op_promise_slot: v8::Local<'s, v8::Array>,
    signal_opt: Option<v8::Local<'s, v8::Object>>,
) -> (v8::Local<'s, v8::Value>, v8::Local<'s, v8::Value>) {
    if let Some(sig) = signal_opt {
        let abort_data = v8::Array::new_with_elements(
            scope,
            &[
                deferred.into(),
                settled_box.into(),
                sig.into(),
                op_promise_slot.into(),
            ],
        );
        if let Some(on_abort) = v8::Function::builder(on_midflight_abort_cb)
            .length(0)
            .data(abort_data.into())
            .build(scope)
        {
            register_abort_listener(scope, sig, on_abort);
            return (sig.into(), on_abort.into());
        }
        return (sig.into(), v8::undefined(scope).into());
    }
    (v8::undefined(scope).into(), v8::undefined(scope).into())
}

fn remove_abort_handler(
    scope: &mut v8::PinScope,
    signal_opt: Option<v8::Local<v8::Object>>,
    abort_fn_val: v8::Local<v8::Value>,
) {
    let (Some(sig), Ok(listener)) = (
        signal_opt,
        v8::Local::<v8::Function>::try_from(abort_fn_val),
    ) else {
        return;
    };
    v8::tc_scope!(let tc, scope);
    if let Some(rem_fn) = get_prop(tc, sig, "removeEventListener")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        && let Some(ev_name) = v8_str(tc, "abort")
    {
        let _ = rem_fn.call(tc, sig.into(), &[ev_name.into(), listener.into()]);
    }
}

fn start_op_fetch(scope: &mut v8::PinScope, params: OpFetchStart<'_>) {
    let OpFetchStart {
        deferred,
        settled_box,
        op_promise_slot,
        url_v8,
        method_v8,
        headers_obj,
        body_v8,
        signal_opt,
        abort_fn_val,
    } = params;

    let Some(op_fetch) = WebIdlStore::get_captured_fn(scope, PRIV_OP_FETCH) else {
        remove_abort_handler(scope, signal_opt, abort_fn_val);
        if !is_settled(scope, settled_box) {
            mark_settled(scope, settled_box);
            if let Some(m) = v8_str(scope, "Failed to fetch: network op unavailable") {
                let err = v8::Exception::type_error(scope, m);
                reject_deferred(scope, deferred, err);
            }
        }
        return;
    };

    let start_ms = perf_now(scope);
    let global = scope.get_current_context().global(scope);
    let fetch_promise_val = {
        v8::tc_scope!(let tc, scope);
        match op_fetch.call(
            tc,
            global.into(),
            &[
                url_v8.into(),
                method_v8.into(),
                headers_obj.into(),
                body_v8.into(),
            ],
        ) {
            Some(v) => v,
            None => {
                remove_abort_handler(tc, signal_opt, abort_fn_val);
                if !is_settled(tc, settled_box) {
                    mark_settled(tc, settled_box);
                    let msg = tc
                        .exception()
                        .and_then(|e| to_rust_string(tc, e))
                        .unwrap_or_else(|| "network error".to_string());
                    if let Some(m) = v8_str(tc, &format!("Failed to fetch: {msg}")) {
                        let err = v8::Exception::type_error(tc, m);
                        reject_deferred(tc, deferred, err);
                    }
                }
                return;
            }
        }
    };

    let Ok(op_promise) = v8::Local::<v8::Promise>::try_from(fetch_promise_val) else {
        remove_abort_handler(scope, signal_opt, abort_fn_val);
        if !is_settled(scope, settled_box) {
            mark_settled(scope, settled_box);
            if let Some(m) = v8_str(scope, "Failed to fetch: op_fetch did not return a Promise") {
                let err = v8::Exception::type_error(scope, m);
                reject_deferred(scope, deferred, err);
            }
        }
        return;
    };

    if is_settled(scope, settled_box) {
        unref_op_promise_val(scope, op_promise.into());
        return;
    }
    let _ = op_promise_slot.set_index(scope, 0, op_promise.into());
    // SSE streams (`Accept: text/event-stream`) are intentionally long-lived;
    // unref their deno_core op promise so they run asynchronously without
    // pinning `BrowserEventLoop::run_until_idle` during navigation/hydration.
    if is_sse_headers_obj(scope, headers_obj) {
        unref_op_promise_val(scope, op_promise.into());
    }

    let start_num = v8::Number::new(scope, start_ms);
    let sig_val: v8::Local<v8::Value> = signal_opt
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let has_body_val = v8::Boolean::new(scope, !body_v8.to_rust_string_lossy(scope).is_empty());

    // Callback tuple: [0]=deferred, [1]=settled_box, [2]=url, [3]=method,
    //                 [4]=start_ms, [5]=signal, [6]=on_abort_fn,
    //                 [7]=op_promise_slot, [8]=has_body
    let cb_data = v8::Array::new_with_elements(
        scope,
        &[
            deferred.into(),
            settled_box.into(),
            url_v8.into(),
            method_v8.into(),
            start_num.into(),
            sig_val,
            abort_fn_val,
            op_promise_slot.into(),
            has_body_val.into(),
        ],
    );

    let Some(on_ok) = v8::Function::builder(on_op_fetch_ok_cb)
        .length(1)
        .data(cb_data.into())
        .build(scope)
    else {
        return;
    };
    let Some(on_err) = v8::Function::builder(on_op_fetch_err_cb)
        .length(1)
        .data(cb_data.into())
        .build(scope)
    else {
        return;
    };
    let _ = op_promise.then2(scope, on_ok, on_err);
}

fn register_abort_listener(
    scope: &mut v8::PinScope,
    sig: v8::Local<v8::Object>,
    listener: v8::Local<v8::Function>,
) {
    v8::tc_scope!(let tc, scope);
    let Some(add_fn) = get_prop(tc, sig, "addEventListener")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let Some(ev_name) = v8_str(tc, "abort") else {
        return;
    };
    let opts = v8::Object::new(tc);
    if let Some(k) = v8_str(tc, "once") {
        let _ = opts.set(tc, k.into(), v8::Boolean::new(tc, true).into());
    }
    let _ = add_fn.call(
        tc,
        sig.into(),
        &[ev_name.into(), listener.into(), opts.into()],
    );
}

fn cleanup_abort_listener(scope: &mut v8::PinScope, cb_data: v8::Local<v8::Array>) {
    let sig_opt = cb_data
        .get_index(scope, 5)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let abort_fn_val = cb_data
        .get_index(scope, 6)
        .unwrap_or_else(|| v8::undefined(scope).into());
    remove_abort_handler(scope, sig_opt, abort_fn_val);
}

fn is_settled(scope: &mut v8::PinScope, settled_box: v8::Local<v8::Array>) -> bool {
    settled_box
        .get_index(scope, 0)
        .is_some_and(|v| v.boolean_value(scope))
}

fn mark_settled(scope: &mut v8::PinScope, settled_box: v8::Local<v8::Array>) {
    let _ = settled_box.set_index(scope, 0, v8::Boolean::new(scope, true).into());
}

fn on_midflight_abort_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(Ok(deferred)) = data
        .get_index(scope, 0)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let Some(Ok(settled_box)) = data
        .get_index(scope, 1)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    if is_settled(scope, settled_box) {
        return;
    }
    mark_settled(scope, settled_box);
    if let Some(Ok(slot)) = data
        .get_index(scope, 3)
        .map(v8::Local::<v8::Array>::try_from)
    {
        if let Some(op_p) = slot.get_index(scope, 0) {
            unref_op_promise_val(scope, op_p);
        }
        let undef = v8::undefined(scope).into();
        let _ = slot.set_index(scope, 0, undef);
    }
    let reason = data
        .get_index(scope, 2)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .map(|sig| abort_reason_or_default(scope, sig))
        .unwrap_or_else(|| {
            let s = v8_str(scope, "The operation was aborted.").unwrap();
            v8::Exception::error(scope, s)
        });
    reject_deferred(scope, deferred, reason);
}

fn on_op_fetch_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    cleanup_abort_listener(scope, cb_data);
    clear_op_promise_slot(scope, cb_data);

    let Some(Ok(deferred)) = cb_data
        .get_index(scope, 0)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let Some(Ok(settled_box)) = cb_data
        .get_index(scope, 1)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    if is_settled(scope, settled_box) {
        return;
    }
    mark_settled(scope, settled_box);

    let req_url = cb_data
        .get_index(scope, 2)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let method = cb_data
        .get_index(scope, 3)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "GET".to_string());
    let start_ms = cb_data
        .get_index(scope, 4)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);

    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        if let Some(m) = v8_str(scope, "Failed to fetch: malformed response") {
            let err = v8::Exception::type_error(scope, m);
            reject_deferred(scope, deferred, err);
        }
        return;
    };

    let status = get_opt_f64(scope, res_obj, "status")
        .filter(|n| n.is_finite() && (0.0..=599.0).contains(n))
        .map(|n| n.trunc() as u16)
        .unwrap_or(0);
    let status_text = get_opt_string(scope, res_obj, "status_text").unwrap_or_default();
    let res_url = get_opt_string(scope, res_obj, "url").unwrap_or_default();
    let body_str = get_opt_string(scope, res_obj, "body").unwrap_or_default();

    let mut headers_vec = Vec::new();
    if let Some(Ok(hdr_obj)) =
        get_prop(scope, res_obj, "headers").map(v8::Local::<v8::Object>::try_from)
        && let Some(keys) =
            hdr_obj.get_own_property_names(scope, v8::GetPropertyNamesArgs::default())
    {
        for i in 0..keys.length() {
            if let Some(k) = keys.get_index(scope, i)
                && let Some(v) = hdr_obj.get(scope, k)
            {
                headers_vec.push((k.to_rust_string_lossy(scope), v.to_rust_string_lossy(scope)));
            }
        }
    }

    let has_body = cb_data
        .get_index(scope, 8)
        .is_some_and(|v| v.boolean_value(scope));
    record_fetch_telemetry(
        scope,
        FetchTelemetryRecord {
            method: &method,
            url: &req_url,
            status,
            has_body,
            error: None,
            start_ms,
            body_len: body_str.len(),
            resp_headers: &headers_vec,
        },
    );

    let redirected = !res_url.is_empty() && !req_url.is_empty() && res_url != req_url;
    let resp_type = if status == 0 {
        "opaque".to_string()
    } else {
        "basic".to_string()
    };
    let is_null_body = status == 0 || matches!(status, 101 | 204 | 205 | 304);
    let body_bytes = if is_null_body && body_str.is_empty() {
        None
    } else {
        Some(body_str.into_bytes())
    };

    let Some(response) = WebIdlStore::new_native_response(
        scope,
        NativeResponseSpec {
            resp_type,
            url: res_url,
            redirected,
            status,
            status_text,
            headers: headers_vec,
            body: body_bytes,
        },
    ) else {
        if let Some(m) = v8_str(scope, "Failed to fetch: Response construction failed") {
            let err = v8::Exception::type_error(scope, m);
            reject_deferred(scope, deferred, err);
        }
        return;
    };

    sync_cookies_then_resolve(scope, deferred, response);
}

fn on_op_fetch_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    cleanup_abort_listener(scope, cb_data);
    clear_op_promise_slot(scope, cb_data);

    let Some(Ok(deferred)) = cb_data
        .get_index(scope, 0)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    let Some(Ok(settled_box)) = cb_data
        .get_index(scope, 1)
        .map(v8::Local::<v8::Array>::try_from)
    else {
        return;
    };
    if is_settled(scope, settled_box) {
        return;
    }
    mark_settled(scope, settled_box);

    let req_url = cb_data
        .get_index(scope, 2)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let method = cb_data
        .get_index(scope, 3)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "GET".to_string());
    let err_val = args.get(0);
    let err_msg = v8::Local::<v8::Object>::try_from(err_val)
        .ok()
        .and_then(|o| get_opt_string(scope, o, "message"))
        .unwrap_or_else(|| err_val.to_rust_string_lossy(scope));

    let has_body = cb_data
        .get_index(scope, 8)
        .is_some_and(|v| v.boolean_value(scope));
    record_fetch_telemetry(
        scope,
        FetchTelemetryRecord {
            method: &method,
            url: &req_url,
            status: 0,
            has_body,
            error: Some(&err_msg),
            start_ms: 0.0,
            body_len: 0,
            resp_headers: &[],
        },
    );

    if let Some(m) = v8_str(scope, &format!("Failed to fetch: {err_msg}")) {
        let err = v8::Exception::type_error(scope, m);
        reject_deferred(scope, deferred, err);
    }
}
