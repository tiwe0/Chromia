//! Native V8 `XMLHttpRequest.prototype.send(body)` execution engine:
//! - Synchronous XHR (`async == false`) via captured `op_net_xhr_sync`
//! - Asynchronous `blob:` URL fast path via captured `op_blob_fetch_bytes`
//! - Asynchronous HTTP/`data:` XHR via captured `op_fetch` + timeout timer +
//!   cookie sync + `_chromia.__perfResourceEntries` / `__fetchLog` hooks.

use deno_core::v8;

use super::shared::{
    MAX_BODY_BYTES, PRIV_OP_BLOB_FETCH, PRIV_OP_COOKIE_GET, PRIV_OP_FETCH, PRIV_OP_XHR_SYNC,
    copy_buffer_source_bytes, current_generation, current_origin, fire_progress_event,
    fire_simple_event, get_net_op, perf_now, record_fetch_error, record_fetch_log,
    record_perf_entry, schedule_bg_timeout, schedule_macrotask, serialize_xhr_body,
    wait_for_request,
};
use super::xhr::{
    PRIV_XHR_CACHED_RESPONSE, PRIV_XHR_CACHED_XML, PRIV_XHR_WAITING, XHR_DONE,
    XHR_HEADERS_RECEIVED, XHR_LOADING, XHR_OPENED, XhrState, stop_waiting,
};
use crate::js_runtime::webidl::builder::{
    delete_private, get_prop, set_private, throw_dom_exception, v8_str, was_ended,
};
use crate::js_runtime::webidl::navigation;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

fn sync_cookies_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(cookie_str) = args
        .get(0)
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
    else {
        return;
    };
    if !cookie_str.is_empty() {
        crate::js_runtime::internal_state::merge_js_cookies_str(scope, &cookie_str);
    }
}

fn trigger_cookie_sync(scope: &mut v8::PinScope) {
    let page_href = navigation::current_href(scope);
    if !page_href.starts_with("http://") && !page_href.starts_with("https://") {
        return;
    }
    let Some(op_ck) = get_net_op(scope, PRIV_OP_COOKIE_GET) else {
        return;
    };
    let Some(url_v) = v8_str(scope, &page_href) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    if let Some(p_val) = op_ck.call(tc, global.into(), &[url_v.into()])
        && let Ok(p) = v8::Local::<v8::Promise>::try_from(p_val)
        && let Some(cb) = v8::Function::builder(sync_cookies_cb)
            .length(1)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(tc)
    {
        let _ = p.then(tc, cb);
    }
}

#[inline]
fn is_seq_active(rc: &std::rc::Rc<std::cell::RefCell<XhrState>>, expected_seq: u64) -> bool {
    let st = rc.borrow();
    !st.aborted && st.send_seq == expected_seq
}

struct XhrResponsePayload {
    status: u16,
    status_text: String,
    response_url: String,
    resp_headers: Vec<(String, String)>,
    raw_bytes: Vec<u8>,
}

/// Apply completed response state and fire `HEADERS_RECEIVED -> LOADING -> DONE`
/// + `progress` + `load` + `loadend`.
fn finish_xhr_success(
    scope: &mut v8::PinScope,
    xhr_obj: v8::Local<v8::Object>,
    expected_seq: u64,
    payload: XhrResponsePayload,
) {
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, xhr_obj.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let byte_len = payload.raw_bytes.len() as f64;
    {
        let mut st = rc.borrow_mut();
        if st.aborted || st.send_seq != expected_seq || st.generation != current_generation(scope) {
            return;
        }
        st.status = payload.status;
        st.status_text = payload.status_text;
        st.response_url = payload.response_url;
        st.resp_headers = payload.resp_headers;
        st.raw_bytes = payload.raw_bytes;
        st.ready_state = XHR_HEADERS_RECEIVED;
    }
    stop_waiting(scope, xhr_obj);
    delete_private(scope, xhr_obj, PRIV_XHR_CACHED_RESPONSE);
    delete_private(scope, xhr_obj, PRIV_XHR_CACHED_XML);

    fire_simple_event(scope, xhr_obj, "readystatechange");
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    rc.borrow_mut().ready_state = XHR_LOADING;
    fire_simple_event(scope, xhr_obj, "readystatechange");
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    fire_progress_event(scope, xhr_obj, "progress", byte_len, byte_len, true);
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    {
        let mut st = rc.borrow_mut();
        st.send_flag = false;
        st.ready_state = XHR_DONE;
    }
    fire_simple_event(scope, xhr_obj, "readystatechange");
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    fire_progress_event(scope, xhr_obj, "load", byte_len, byte_len, true);
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    fire_progress_event(scope, xhr_obj, "loadend", byte_len, byte_len, true);
}

fn finish_xhr_error(
    scope: &mut v8::PinScope,
    xhr_obj: v8::Local<v8::Object>,
    expected_seq: u64,
    event_name: &str,
) {
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, xhr_obj.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    {
        let mut st = rc.borrow_mut();
        if st.aborted || st.send_seq != expected_seq || st.generation != current_generation(scope) {
            return;
        }
        st.send_flag = false;
        st.status = 0;
        st.status_text.clear();
        st.raw_bytes.clear();
        st.resp_headers.clear();
        st.ready_state = XHR_DONE;
    }
    stop_waiting(scope, xhr_obj);
    delete_private(scope, xhr_obj, PRIV_XHR_CACHED_RESPONSE);
    delete_private(scope, xhr_obj, PRIV_XHR_CACHED_XML);

    fire_simple_event(scope, xhr_obj, "readystatechange");
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    fire_progress_event(scope, xhr_obj, event_name, 0.0, 0.0, false);
    if !is_seq_active(&rc, expected_seq) {
        return;
    }
    fire_progress_event(scope, xhr_obj, "loadend", 0.0, 0.0, false);
}

fn xhr_fetch_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(xhr_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_seq = cb_data
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0) as u64;
    let still_active =
        WebIdlStore::clone_rc::<XhrState>(scope, xhr_obj.into(), InterfaceId::XmlHttpRequest)
            .is_some_and(|rc| {
                let st = rc.borrow();
                !st.aborted
                    && st.send_seq == expected_seq
                    && st.generation == current_generation(scope)
            });
    if !still_active {
        return;
    }
    let start_time = cb_data
        .get_index(scope, 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let req_url = cb_data
        .get_index(scope, 3)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let req_method = cb_data
        .get_index(scope, 4)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "GET".to_string());

    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let status = get_prop(scope, res_obj, "status")
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0) as u16;
    let status_text = get_prop(scope, res_obj, "status_text")
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let resp_url = get_prop(scope, res_obj, "url")
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| req_url.clone());
    let body_str = get_prop(scope, res_obj, "body")
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    let mut resp_headers: Vec<(String, String)> = Vec::new();
    if let Some(hdrs_val) = get_prop(scope, res_obj, "headers")
        && let Ok(hdrs_obj) = v8::Local::<v8::Object>::try_from(hdrs_val)
        && let Some(keys) =
            hdrs_obj.get_own_property_names(scope, v8::GetPropertyNamesArgs::default())
    {
        let len = keys.length();
        for i in 0..len {
            if let Some(kv) = keys.get_index(scope, i)
                && let (Some(ks), Some(vv)) = (kv.to_string(scope), hdrs_obj.get(scope, kv))
                && let Some(vs) = vv.to_string(scope)
            {
                resp_headers.push((
                    ks.to_rust_string_lossy(scope).to_ascii_lowercase(),
                    vs.to_rust_string_lossy(scope),
                ));
            }
        }
    }

    let has_body = cb_data
        .get_index(scope, 5)
        .is_some_and(|v| v.boolean_value(scope));
    record_fetch_log(
        scope,
        &req_method,
        &req_url,
        status,
        has_body,
        start_time,
        &resp_headers,
    );
    record_perf_entry(scope, &req_url, start_time, body_str.len());
    trigger_cookie_sync(scope);

    // Status 0 from op_fetch indicates a CSP-blocked network error, and bodies
    // exceeding MAX_BODY_BYTES fail with a network error to bound memory.
    if status == 0 || body_str.len() > MAX_BODY_BYTES {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    }

    finish_xhr_success(
        scope,
        xhr_obj,
        expected_seq,
        XhrResponsePayload {
            status,
            status_text,
            response_url: resp_url,
            resp_headers,
            raw_bytes: body_str.into_bytes(),
        },
    );
}

fn xhr_fetch_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(xhr_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_seq = cb_data
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0) as u64;
    let still_active =
        WebIdlStore::clone_rc::<XhrState>(scope, xhr_obj.into(), InterfaceId::XmlHttpRequest)
            .is_some_and(|rc| {
                let st = rc.borrow();
                !st.aborted
                    && st.send_seq == expected_seq
                    && st.generation == current_generation(scope)
            });
    if still_active {
        let req_url = cb_data
            .get_index(scope, 3)
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        let req_method = cb_data
            .get_index(scope, 4)
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_else(|| "GET".to_string());
        let has_body = cb_data
            .get_index(scope, 5)
            .is_some_and(|v| v.boolean_value(scope));
        let err_val = args.get(0);
        let err_msg = v8::Local::<v8::Object>::try_from(err_val)
            .ok()
            .and_then(|o| get_prop(scope, o, "message"))
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_else(|| err_val.to_rust_string_lossy(scope));
        let msg = if err_msg.is_empty() {
            "XHR network error".to_string()
        } else {
            err_msg
        };
        record_fetch_error(scope, &req_method, &req_url, has_body, &msg);
    }
    finish_xhr_error(scope, xhr_obj, expected_seq, "error");
}

fn xhr_timeout_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(xhr_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_seq = cb_data
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0) as u64;
    let still_in_flight =
        WebIdlStore::clone_rc::<XhrState>(scope, xhr_obj.into(), InterfaceId::XmlHttpRequest)
            .is_some_and(|rc| {
                let st = rc.borrow();
                st.send_flag
                    && !st.aborted
                    && st.send_seq == expected_seq
                    && st.generation == current_generation(scope)
            });
    if still_in_flight {
        finish_xhr_error(scope, xhr_obj, expected_seq, "timeout");
    }
}

fn xhr_blob_deliver_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(xhr_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let expected_seq = cb_data
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0) as u64;
    let url = cb_data
        .get_index(scope, 2)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    let Some(blob_op) = get_net_op(scope, PRIV_OP_BLOB_FETCH) else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let Some(url_v) = v8_str(scope, &url) else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let Some(res_val) = blob_op.call(tc, global.into(), &[url_v.into()]) else {
        finish_xhr_error(tc, xhr_obj, expected_seq, "error");
        return;
    };
    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(res_val) else {
        finish_xhr_error(tc, xhr_obj, expected_seq, "error");
        return;
    };
    let found = get_prop(tc, res_obj, "found").is_some_and(|v| v.boolean_value(tc));
    if !found {
        finish_xhr_error(tc, xhr_obj, expected_seq, "error");
        return;
    }
    let ct = get_prop(tc, res_obj, "content_type")
        .and_then(|v| v.to_string(tc))
        .map(|s| s.to_rust_string_lossy(tc))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "application/octet-stream".to_string());
    let mut raw_bytes = Vec::new();
    if let Some(bv) = get_prop(tc, res_obj, "bytes") {
        if let Ok(Some(bytes)) = copy_buffer_source_bytes(tc, bv, MAX_BODY_BYTES) {
            raw_bytes = bytes;
        } else if let Ok(arr) = v8::Local::<v8::Array>::try_from(bv) {
            let len = (arr.length() as usize).min(MAX_BODY_BYTES);
            raw_bytes.reserve(len);
            for i in 0..len {
                let b = arr
                    .get_index(tc, i as u32)
                    .and_then(|v| v.uint32_value(tc))
                    .unwrap_or(0) as u8;
                raw_bytes.push(b);
            }
        }
    }
    finish_xhr_success(
        tc,
        xhr_obj,
        expected_seq,
        XhrResponsePayload {
            status: 200,
            status_text: "OK".to_string(),
            response_url: url,
            resp_headers: vec![("content-type".to_string(), ct)],
            raw_bytes,
        },
    );
}

fn execute_sync_xhr(
    scope: &mut v8::PinScope,
    xhr_obj: v8::Local<v8::Object>,
    expected_seq: u64,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body_encoded: &str,
) {
    let Some(sync_op) = get_net_op(scope, PRIV_OP_XHR_SYNC) else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let origin = current_origin(scope);
    let headers_json = serde_json::to_string(
        &headers
            .iter()
            .map(|(k, v)| [k.as_str(), v.as_str()])
            .collect::<Vec<[&str; 2]>>(),
    )
    .unwrap_or_else(|_| "[]".to_string());

    let start_time = perf_now(scope);
    let (Some(u_v), Some(m_v), Some(h_v), Some(b_v), Some(o_v)) = (
        v8_str(scope, url),
        v8_str(scope, method),
        v8_str(scope, &headers_json),
        v8_str(scope, body_encoded),
        v8_str(scope, &origin),
    ) else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let global = scope.get_current_context().global(scope);
    let raw_json = {
        v8::tc_scope!(let tc, scope);
        let answer = sync_op
            .call(
                tc,
                global.into(),
                &[u_v.into(), m_v.into(), h_v.into(), b_v.into(), o_v.into()],
            )
            .and_then(|v| v.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc));
        if was_ended(tc) {
            return;
        }
        answer
    };
    let Some(json_str) = raw_json else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&json_str) else {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    };
    let status = parsed.get("status").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
    let body_text = parsed
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let resp_url = parsed
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(url)
        .to_string();
    let mut resp_headers = Vec::new();
    if let Some(arr) = parsed.get("headers").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(pair) = item.as_array()
                && let (Some(k), Some(v)) = (
                    pair.first().and_then(|x| x.as_str()),
                    pair.get(1).and_then(|x| x.as_str()),
                )
            {
                resp_headers.push((k.to_ascii_lowercase(), v.to_string()));
            }
        }
    }
    if let Some(err_str) = parsed.get("error").and_then(|v| v.as_str())
        && status == 0
    {
        record_fetch_error(scope, method, url, !body_encoded.is_empty(), err_str);
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    }
    record_fetch_log(
        scope,
        method,
        url,
        status,
        !body_encoded.is_empty(),
        start_time,
        &resp_headers,
    );
    record_perf_entry(scope, url, start_time, body_text.len());
    if body_text.len() > MAX_BODY_BYTES {
        finish_xhr_error(scope, xhr_obj, expected_seq, "error");
        return;
    }
    finish_xhr_success(
        scope,
        xhr_obj,
        expected_seq,
        XhrResponsePayload {
            status,
            status_text: String::new(),
            response_url: resp_url,
            resp_headers,
            raw_bytes: body_text.into_bytes(),
        },
    );
}

/// Native `XMLHttpRequest.prototype.send(body = null)` callback.
pub(super) fn xhr_send<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, this.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };

    let (method, url, async_flag, timeout_ms, mut req_headers) = {
        let st = rc.borrow();
        if st.ready_state != XHR_OPENED || st.send_flag {
            throw_dom_exception(
                scope,
                "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.",
                "InvalidStateError",
            );
            return;
        }
        (
            st.method.clone(),
            st.url.clone(),
            st.async_flag,
            st.timeout,
            st.req_headers.clone(),
        )
    };

    let body_encoded = if method == "GET" || method == "HEAD" {
        String::new()
    } else {
        let body_val = if args.length() >= 1 {
            args.get(0)
        } else {
            v8::null(scope).into()
        };
        let Ok((encoded, auto_ct)) = serialize_xhr_body(scope, body_val) else {
            return;
        };
        if let Some((ct, force)) = auto_ct {
            if force {
                req_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                req_headers.push(("Content-Type".to_string(), ct));
            } else if !req_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("content-type"))
            {
                req_headers.push(("Content-Type".to_string(), ct));
            }
        }
        encoded
    };

    let expected_seq = {
        let mut st = rc.borrow_mut();
        st.send_flag = true;
        st.aborted = false;
        st.send_seq = st.send_seq.wrapping_add(1);
        st.send_seq
    };

    if !async_flag {
        execute_sync_xhr(
            scope,
            this,
            expected_seq,
            &method,
            &url,
            &req_headers,
            &body_encoded,
        );
        return;
    }

    fire_progress_event(scope, this, "loadstart", 0.0, 0.0, false);

    // Abort or re-open inside `onloadstart` listener cancels this send cleanly.
    let still_active = {
        let st = rc.borrow();
        st.send_flag && !st.aborted && st.send_seq == expected_seq
    };
    if !still_active {
        return;
    }

    if url.starts_with("blob:") {
        let seq_v = v8::Number::new(scope, expected_seq as f64);
        let url_v: v8::Local<v8::Value> = v8_str(scope, &url)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into());
        let data = v8::Array::new_with_elements(scope, &[this.into(), seq_v.into(), url_v]);
        if let Some(cb) = v8::Function::builder(xhr_blob_deliver_cb)
            .length(0)
            .data(data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            schedule_macrotask(scope, cb);
        }
        return;
    }

    let Some(fetch_op) = get_net_op(scope, PRIV_OP_FETCH) else {
        finish_xhr_error(scope, this, expected_seq, "error");
        return;
    };

    let headers_obj = v8::Object::new(scope);
    for (k, v) in &req_headers {
        let lower = k.to_ascii_lowercase();
        if lower == "x-chromia-origin" || lower == "x-chromia-request-type" {
            continue;
        }
        if let (Some(ks), Some(vs)) = (v8_str(scope, &lower), v8_str(scope, v)) {
            let _ = headers_obj.set(scope, ks.into(), vs.into());
        }
    }
    let origin = current_origin(scope);
    if !origin.is_empty()
        && let (Some(ks), Some(vs)) = (v8_str(scope, "x-chromia-origin"), v8_str(scope, &origin))
    {
        let _ = headers_obj.set(scope, ks.into(), vs.into());
    }
    if let (Some(ks), Some(vs)) = (
        v8_str(scope, "x-chromia-request-type"),
        v8_str(scope, "xhr"),
    ) {
        let _ = headers_obj.set(scope, ks.into(), vs.into());
    }

    let start_time = perf_now(scope);
    let (Some(u_v), Some(m_v), Some(b_v)) = (
        v8_str(scope, &url),
        v8_str(scope, &method),
        v8_str(scope, &body_encoded),
    ) else {
        finish_xhr_error(scope, this, expected_seq, "error");
        return;
    };
    let global = scope.get_current_context().global(scope);
    let raw_p = {
        v8::tc_scope!(let tc, scope);
        fetch_op.call(
            tc,
            global.into(),
            &[u_v.into(), m_v.into(), headers_obj.into(), b_v.into()],
        )
    };
    let Some(promise) = raw_p.and_then(|v| v8::Local::<v8::Promise>::try_from(v).ok()) else {
        finish_xhr_error(scope, this, expected_seq, "error");
        return;
    };
    let waiting = v8::Array::new_with_elements(scope, &[promise.into()]);
    wait_for_request(scope, waiting);
    set_private(scope, this, PRIV_XHR_WAITING, waiting.into());

    if timeout_ms > 0 {
        let seq_v = v8::Number::new(scope, expected_seq as f64);
        let td = v8::Array::new_with_elements(scope, &[this.into(), seq_v.into()]);
        if let Some(t_cb) = v8::Function::builder(xhr_timeout_cb)
            .length(0)
            .data(td.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
        {
            let delay = i32::try_from(timeout_ms).unwrap_or(i32::MAX);
            schedule_bg_timeout(scope, t_cb, delay);
        }
    }

    let seq_v = v8::Number::new(scope, expected_seq as f64);
    let st_v = v8::Number::new(scope, start_time);
    let has_body_v = v8::Boolean::new(scope, !body_encoded.is_empty());
    let cb_data = v8::Array::new_with_elements(
        scope,
        &[
            this.into(),
            seq_v.into(),
            st_v.into(),
            u_v.into(),
            m_v.into(),
            has_body_v.into(),
        ],
    );
    if let (Some(on_ok), Some(on_err)) = (
        v8::Function::builder(xhr_fetch_ok_cb)
            .length(1)
            .data(cb_data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(xhr_fetch_err_cb)
            .length(1)
            .data(cb_data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = promise.then2(scope, on_ok, on_err);
    }
}
