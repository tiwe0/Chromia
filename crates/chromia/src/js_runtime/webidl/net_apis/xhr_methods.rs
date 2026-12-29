//! Native V8 `XMLHttpRequest` response accessors (`response`, `responseText`,
//! `responseXML`) and prototype methods (`open`, `setRequestHeader`,
//! `overrideMimeType`, `abort`, `getResponseHeader`, `getAllResponseHeaders`,
//! `setAttributionReporting`, `setPrivateToken`).

use deno_core::v8;

use super::shared::{
    current_generation, fire_progress_event, fire_simple_event, is_worker_isolate,
    resolve_url_against_location,
};
use super::xhr::{
    PRIV_XHR_CACHED_RESPONSE, PRIV_XHR_CACHED_XML, XHR_DONE, XHR_HEADERS_RECEIVED, XHR_LOADING,
    XHR_OPENED, XHR_UNSENT, XhrState, unref_and_clear_pending_promise,
};
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

fn is_valid_http_token(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    })
}

fn normalize_method(raw: &str) -> Result<String, (&'static str, String)> {
    if !is_valid_http_token(raw) {
        return Err((
            "SyntaxError",
            format!(
                "Failed to execute 'open' on 'XMLHttpRequest': '{raw}' is not a valid HTTP method."
            ),
        ));
    }
    let upper = raw.to_ascii_uppercase();
    if matches!(upper.as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err((
            "SecurityError",
            format!(
                "Failed to execute 'open' on 'XMLHttpRequest': '{raw}' HTTP method is unsupported."
            ),
        ));
    }
    if matches!(
        upper.as_str(),
        "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT"
    ) {
        Ok(upper)
    } else {
        Ok(raw.to_string())
    }
}

fn parse_response_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    text: &str,
    content_type: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let parse_mime = if mime == "text/html" {
        "text/html"
    } else if mime.is_empty()
        || mime == "text/xml"
        || mime == "application/xml"
        || mime.ends_with("+xml")
    {
        "application/xml"
    } else {
        return None;
    };
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let dp_ctor = get_prop(tc, global, "DOMParser")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let dp = dp_ctor.new_instance(tc, &[])?;
    let parse_fn = get_prop(tc, dp, "parseFromString")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    let text_v = v8_str(tc, text)?;
    let mime_v = v8_str(tc, parse_mime)?;
    parse_fn.call(tc, dp.into(), &[text_v.into(), mime_v.into()])
}

pub(super) fn xhr_get_response_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let (resp_type, text) = {
        let st = rc.borrow();
        let txt = if st.ready_state == XHR_LOADING || st.ready_state == XHR_DONE {
            String::from_utf8_lossy(&st.raw_bytes).into_owned()
        } else {
            String::new()
        };
        (st.response_type.clone(), txt)
    };
    if !resp_type.is_empty() && resp_type != "text" {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '{resp_type}')."
            ),
            "InvalidStateError",
        );
        return;
    }
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

pub(super) fn xhr_get_response<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, this.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let (resp_type, ready_state, raw_bytes, ct) = {
        let st = rc.borrow();
        (
            st.response_type.clone(),
            st.ready_state,
            st.raw_bytes.clone(),
            st.response_content_type(),
        )
    };
    if resp_type.is_empty() || resp_type == "text" {
        let text = if ready_state == XHR_LOADING || ready_state == XHR_DONE {
            String::from_utf8_lossy(&raw_bytes).into_owned()
        } else {
            String::new()
        };
        if let Some(s) = v8_str(scope, &text) {
            rv.set(s.into());
        }
        return;
    }
    if ready_state != XHR_DONE {
        rv.set_null();
        return;
    }
    if let Some(cached) =
        get_private(scope, this, PRIV_XHR_CACHED_RESPONSE).filter(|v| !v.is_undefined())
    {
        rv.set(cached);
        return;
    }
    let val: v8::Local<v8::Value> = match resp_type.as_str() {
        "arraybuffer" => {
            let store = v8::ArrayBuffer::new_backing_store_from_vec(raw_bytes).make_shared();
            v8::ArrayBuffer::with_backing_store(scope, &store).into()
        }
        "blob" => {
            let mime = ct
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            blob::new_blob(scope, raw_bytes, mime)
                .map(Into::into)
                .unwrap_or_else(|| v8::null(scope).into())
        }
        "json" => {
            let text = String::from_utf8_lossy(&raw_bytes);
            if let Some(js_str) = v8_str(scope, &text) {
                v8::tc_scope!(let tc, scope);
                v8::json::parse(tc, js_str).unwrap_or_else(|| v8::null(tc).into())
            } else {
                v8::null(scope).into()
            }
        }
        "document" => {
            let text = String::from_utf8_lossy(&raw_bytes);
            parse_response_document(scope, &text, &ct).unwrap_or_else(|| v8::null(scope).into())
        }
        _ => v8::null(scope).into(),
    };
    set_private(scope, this, PRIV_XHR_CACHED_RESPONSE, val);
    rv.set(val);
}

pub(super) fn xhr_get_response_xml<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, this.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let (resp_type, ready_state, raw_bytes, ct) = {
        let st = rc.borrow();
        (
            st.response_type.clone(),
            st.ready_state,
            st.raw_bytes.clone(),
            st.response_content_type(),
        )
    };
    if !resp_type.is_empty() && resp_type != "document" {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document' (was '{resp_type}')."
            ),
            "InvalidStateError",
        );
        return;
    }
    if ready_state != XHR_DONE {
        rv.set_null();
        return;
    }
    if let Some(cached) =
        get_private(scope, this, PRIV_XHR_CACHED_XML).filter(|v| !v.is_undefined())
    {
        rv.set(cached);
        return;
    }
    let text = String::from_utf8_lossy(&raw_bytes);
    let doc = parse_response_document(scope, &text, &ct).unwrap_or_else(|| v8::null(scope).into());
    set_private(scope, this, PRIV_XHR_CACHED_XML, doc);
    rv.set(doc);
}

pub(super) fn xhr_open<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'open' on 'XMLHttpRequest': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(raw_method) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let method = match normalize_method(&raw_method) {
        Ok(m) => m,
        Err((err_name, msg)) => {
            throw_dom_exception(scope, &msg, err_name);
            return;
        }
    };
    let Some(raw_url) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let async_flag = if args.length() >= 3 && !args.get(2).is_undefined() {
        args.get(2).boolean_value(scope)
    } else {
        true
    };
    let resolved_url = match resolve_url_against_location(scope, &raw_url) {
        Ok(u) => u,
        Err(_) => {
            if raw_url.contains("://") && url::Url::parse(&raw_url).is_err() {
                throw_dom_exception(
                    scope,
                    &format!(
                        "Failed to execute 'open' on 'XMLHttpRequest': Invalid URL '{raw_url}'."
                    ),
                    "SyntaxError",
                );
                return;
            }
            raw_url
        }
    };

    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, this.into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let bad_sync = {
        let st = rc.borrow();
        !async_flag
            && !is_worker_isolate(scope)
            && (st.timeout != 0 || st.with_credentials || !st.response_type.is_empty())
    };
    if bad_sync {
        throw_dom_exception(
            scope,
            "Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests from a document must not set a timeout, withCredentials, or non-empty responseType.",
            "InvalidAccessError",
        );
        return;
    }

    let generation = current_generation(scope);
    let fire_rsc = {
        let mut st = rc.borrow_mut();
        let was_opened = st.ready_state == XHR_OPENED;
        st.method = method;
        st.url = resolved_url;
        st.async_flag = async_flag;
        st.send_flag = false;
        st.aborted = false;
        st.send_seq = st.send_seq.wrapping_add(1);
        st.generation = generation;
        st.req_headers.clear();
        st.resp_headers.clear();
        st.raw_bytes.clear();
        st.status = 0;
        st.status_text.clear();
        st.response_url.clear();
        st.ready_state = XHR_OPENED;
        !was_opened
    };
    unref_and_clear_pending_promise(scope, this);
    delete_private(scope, this, PRIV_XHR_CACHED_RESPONSE);
    delete_private(scope, this, PRIV_XHR_CACHED_XML);
    if fire_rsc {
        fire_simple_event(scope, this, "readystatechange");
    }
}

pub(super) fn xhr_set_request_header<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    {
        let st = rc.borrow();
        if st.ready_state != XHR_OPENED || st.send_flag {
            throw_dom_exception(
                scope,
                "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.",
                "InvalidStateError",
            );
            return;
        }
    }
    if !is_valid_http_token(&name) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '{name}' is not a valid HTTP header field name."
            ),
            "SyntaxError",
        );
        return;
    }
    if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '{value}' is not a valid HTTP header field value."
            ),
            "SyntaxError",
        );
        return;
    }
    let trimmed = value.trim_matches(|c| c == ' ' || c == '\t');
    let mut st = rc.borrow_mut();
    if let Some((_, existing)) = st
        .req_headers
        .iter_mut()
        .find(|(k, _)| k.eq_ignore_ascii_case(&name))
    {
        existing.push_str(", ");
        existing.push_str(trimmed);
    } else {
        st.req_headers.push((name, trimmed.to_string()));
    }
}

pub(super) fn xhr_override_mime_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'overrideMimeType' on 'XMLHttpRequest': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(mime) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    {
        let st = rc.borrow();
        if st.ready_state == XHR_LOADING || st.ready_state == XHR_DONE {
            throw_dom_exception(
                scope,
                "Failed to execute 'overrideMimeType' on 'XMLHttpRequest': MimeType cannot be overridden when the state is LOADING or DONE.",
                "InvalidStateError",
            );
            return;
        }
    }
    rc.borrow_mut().override_mime = Some(mime);
}

pub(super) fn xhr_abort<'s>(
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
    let (fire_abort_sequence, abort_seq) = {
        let mut st = rc.borrow_mut();
        st.aborted = true;
        st.send_seq = st.send_seq.wrapping_add(1);
        let seq = st.send_seq;
        let in_flight = (st.ready_state == XHR_OPENED && st.send_flag)
            || st.ready_state == XHR_HEADERS_RECEIVED
            || st.ready_state == XHR_LOADING;
        st.send_flag = false;
        st.status = 0;
        st.status_text.clear();
        st.response_url.clear();
        st.resp_headers.clear();
        st.raw_bytes.clear();
        if in_flight {
            st.ready_state = XHR_DONE;
            (true, seq)
        } else {
            st.ready_state = XHR_UNSENT;
            (false, seq)
        }
    };
    unref_and_clear_pending_promise(scope, this);
    delete_private(scope, this, PRIV_XHR_CACHED_RESPONSE);
    delete_private(scope, this, PRIV_XHR_CACHED_XML);
    if fire_abort_sequence {
        fire_simple_event(scope, this, "readystatechange");
        if rc.borrow().send_seq == abort_seq {
            fire_progress_event(scope, this, "abort", 0.0, 0.0, false);
        }
        if rc.borrow().send_seq == abort_seq {
            fire_progress_event(scope, this, "loadend", 0.0, 0.0, false);
        }
        if rc.borrow().send_seq == abort_seq {
            rc.borrow_mut().ready_state = XHR_UNSENT;
        }
    }
}

pub(super) fn xhr_get_response_header<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getResponseHeader' on 'XMLHttpRequest': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let found: Option<String> = {
        let st = rc.borrow();
        if st.ready_state < XHR_HEADERS_RECEIVED {
            None
        } else {
            let mut vals: Vec<&str> = Vec::new();
            for (k, v) in &st.resp_headers {
                if k.eq_ignore_ascii_case(&name) {
                    vals.push(v.as_str());
                }
            }
            if vals.is_empty() {
                None
            } else {
                Some(vals.join(", "))
            }
        }
    };
    match found.and_then(|s| v8_str(scope, &s)) {
        Some(vs) => rv.set(vs.into()),
        None => rv.set_null(),
    }
}

pub(super) fn xhr_get_all_response_headers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) =
        WebIdlStore::clone_rc::<XhrState>(scope, args.this().into(), InterfaceId::XmlHttpRequest)
    else {
        return;
    };
    let out = {
        let st = rc.borrow();
        if st.ready_state < XHR_HEADERS_RECEIVED || st.resp_headers.is_empty() {
            String::new()
        } else {
            let mut pairs: Vec<(String, String)> = st
                .resp_headers
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
                .collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            let mut buf = String::new();
            for (k, v) in pairs {
                buf.push_str(&k);
                buf.push_str(": ");
                buf.push_str(&v);
                buf.push_str("\r\n");
            }
            buf
        }
    };
    if let Some(s) = v8_str(scope, &out) {
        rv.set(s.into());
    }
}

pub(super) fn xhr_set_attribution_reporting<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setAttributionReporting' on 'XMLHttpRequest': 1 argument required, but only 0 present.",
        );
    }
}

pub(super) fn xhr_set_private_token<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setPrivateToken' on 'XMLHttpRequest': 1 argument required, but only 0 present.",
        );
    }
}
