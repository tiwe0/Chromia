//! WHATWG Fetch §5.6 argument, `RequestInit`, URL, `AbortSignal`, header,
//! and `BodyInit` parsing for native `fetch(input, init)`.
//!
//! Enforces WebIDL §3.2.2 single-read dictionary conversions, propagates
//! throwing getters as Promise rejections, and avoids holding any `RefCell`
//! borrow across JS/V8 calls.

use super::{MAX_FETCH_BODY_BYTES, abort_reason_or_default};
use crate::js_runtime::webidl::abort;
use crate::js_runtime::webidl::blob::blob_bytes_and_type;
use crate::js_runtime::webidl::builder::{get_opt_string, get_prop, to_rust_string, try_get_prop};
use crate::js_runtime::webidl::form_data::{FormDataData, is_blob_value, serialize_multipart};
use crate::js_runtime::webidl::headers::{
    HeadersData, is_valid_header_name, populate_headers_from_init,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::url as webidl_url;
use deno_core::v8;

/// Structured parse failure converted to a rejected Promise by `fetch_cb`.
pub(super) enum ParseErr<'s> {
    /// A JS exception was already thrown on `tc` (`tc.exception()`).
    JsThrown,
    /// A WebIDL `TypeError` message.
    TypeError(String),
    /// Reject directly with an existing JS value (e.g. `signal.reason`).
    RejectValue(v8::Local<'s, v8::Value>),
}

/// Prepared request payload ready for dispatch.
pub(super) enum FetchBody<'s> {
    Empty,
    /// UTF-8 string body (encoded as `"s:<text>"` for `op_fetch`).
    Text(String),
    /// Raw binary body (encoded as `"b:<base64>"` for `op_fetch`).
    Binary(Vec<u8>),
    /// Async `Promise<ArrayBuffer>` (from a `ReadableStream` or unconsumed
    /// `Request` input body) that must resolve before invoking `op_fetch`.
    AsyncArrayBuffer(v8::Local<'s, v8::Promise>),
}

/// Fully validated, normalized fetch request ready for execution.
pub(super) struct ParsedFetchRequest<'s> {
    pub(super) url: String,
    pub(super) scheme: FetchScheme,
    pub(super) method: String,
    pub(super) headers: HeadersData,
    pub(super) body: FetchBody<'s>,
    pub(super) signal: Option<v8::Local<'s, v8::Object>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FetchScheme {
    Http,
    Data,
    Blob,
}

fn normalize_method(raw: &str) -> Result<String, String> {
    if !is_valid_header_name(raw) {
        return Err(format!("'{raw}' is not a valid HTTP method."));
    }
    let upper = raw.to_ascii_uppercase();
    if matches!(upper.as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err(format!("'{raw}' HTTP method is unsupported."));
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

fn resolve_fetch_url(scope: &mut v8::PinScope, raw: &str) -> Result<(String, FetchScheme), String> {
    let parsed = if raw.starts_with("http://")
        || raw.starts_with("https://")
        || raw.starts_with("data:")
        || raw.starts_with("blob:")
    {
        url::Url::parse(raw).map_err(|e| format!("Failed to parse URL from {raw}: {e}"))?
    } else {
        let global = scope.get_current_context().global(scope);
        let mut base_href = get_prop(scope, global, "location")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|loc| get_opt_string(scope, loc, "href"));
        if base_href
            .as_deref()
            .is_none_or(|s| s.is_empty() || s == "about:blank" || s == "javascript:;")
        {
            base_href = get_prop(scope, global, "parent")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .and_then(|parent| get_prop(scope, parent, "location"))
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .and_then(|loc| get_opt_string(scope, loc, "href"))
                .filter(|s| !s.is_empty() && s != "about:blank" && s != "javascript:;")
                .or_else(|| crate::js_runtime::internal_state::base_url(scope));
        }
        if let Some(base_str) = base_href.filter(|s| !s.is_empty() && s != "about:blank") {
            if let Ok(base) = url::Url::parse(&base_str) {
                if raw.is_empty() {
                    base
                } else {
                    base.join(raw)
                        .map_err(|e| format!("Failed to parse URL from {raw}: {e}"))?
                }
            } else {
                url::Url::parse(raw).map_err(|e| format!("Failed to parse URL from {raw}: {e}"))?
            }
        } else {
            url::Url::parse(raw).map_err(|e| format!("Failed to parse URL from {raw}: {e}"))?
        }
    };

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(
            "Failed to execute 'fetch': Request cannot be constructed from a URL that includes credentials."
                .to_string(),
        );
    }

    let scheme = match parsed.scheme() {
        "http" | "https" => FetchScheme::Http,
        "data" => FetchScheme::Data,
        "blob" => FetchScheme::Blob,
        _ => return Err("Failed to fetch".to_string()),
    };

    Ok((parsed.to_string(), scheme))
}

fn read_opt_str_once<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<String>, ParseErr<'s>> {
    let val = try_get_prop(scope, obj, key).map_err(|_| ParseErr::JsThrown)?;
    if val.is_undefined() {
        return Ok(None);
    }
    to_rust_string(scope, val)
        .map(Some)
        .ok_or(ParseErr::JsThrown)
}

fn validate_enum<'s>(val: &str, allowed: &[&str], field: &str) -> Result<(), ParseErr<'s>> {
    if allowed.contains(&val) {
        Ok(())
    } else {
        Err(ParseErr::TypeError(format!(
            "Failed to execute 'fetch': Invalid {field} '{val}'."
        )))
    }
}

fn copy_array_buffer_bytes(
    scope: &mut v8::PinScope,
    ab: v8::Local<v8::ArrayBuffer>,
) -> Result<Vec<u8>, String> {
    if ab.was_detached() {
        return Ok(Vec::new());
    }
    let len = ab.byte_length();
    if len > MAX_FETCH_BODY_BYTES {
        return Err(format!(
            "Failed to execute 'fetch': Request body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
        ));
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let Some(u8a) = v8::Uint8Array::new(scope, ab, 0, len) else {
        return Err("Failed to execute 'fetch': Failed to read ArrayBuffer body.".to_string());
    };
    let mut out = vec![0u8; len];
    let copied = u8a.copy_contents(&mut out);
    out.truncate(copied);
    Ok(out)
}

fn copy_view_bytes(
    scope: &mut v8::PinScope,
    view: v8::Local<v8::ArrayBufferView>,
) -> Result<Vec<u8>, String> {
    if let Some(ab) = view.buffer(scope)
        && ab.was_detached()
    {
        return Ok(Vec::new());
    }
    let len = view.byte_length();
    if len > MAX_FETCH_BODY_BYTES {
        return Err(format!(
            "Failed to execute 'fetch': Request body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
        ));
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut out = vec![0u8; len];
    let copied = view.copy_contents(&mut out);
    out.truncate(copied);
    Ok(out)
}

fn drain_readable_stream_to_ab<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    stream: v8::Local<'s, v8::Object>,
) -> Result<v8::Local<'s, v8::Promise>, ParseErr<'s>> {
    let locked = crate::js_runtime::webidl::streams::readable_is_locked(scope, stream)
        || try_get_prop(scope, stream, "locked")
            .map_err(|_| ParseErr::JsThrown)?
            .boolean_value(scope);
    if locked {
        return Err(ParseErr::TypeError(
            "Failed to execute 'fetch': ReadableStream is locked.".to_string(),
        ));
    }
    let Some(resp_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::Response) else {
        return Err(ParseErr::TypeError(
            "Failed to execute 'fetch': Response constructor unavailable.".to_string(),
        ));
    };
    let resp_obj = resp_ctor
        .new_instance(scope, &[stream.into()])
        .ok_or(ParseErr::JsThrown)?;
    let ab_fn_val = try_get_prop(scope, resp_obj, "arrayBuffer").map_err(|_| ParseErr::JsThrown)?;
    let Ok(ab_fn) = v8::Local::<v8::Function>::try_from(ab_fn_val) else {
        return Err(ParseErr::TypeError(
            "Failed to execute 'fetch': Response.prototype.arrayBuffer unavailable.".to_string(),
        ));
    };
    let res = ab_fn
        .call(scope, resp_obj.into(), &[])
        .ok_or(ParseErr::JsThrown)?;
    v8::Local::<v8::Promise>::try_from(res).map_err(|_| {
        ParseErr::TypeError(
            "Failed to execute 'fetch': Failed to drain ReadableStream.".to_string(),
        )
    })
}

/// Extract a `BodyInit` value into `(FetchBody, optional_content_type, force_content_type)`.
fn extract_fetch_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Result<(FetchBody<'s>, Option<String>, bool), ParseErr<'s>> {
    if val.is_undefined() || val.is_null() {
        return Ok((FetchBody::Empty, None, false));
    }
    if val.is_string() {
        let s = to_rust_string(scope, val).ok_or(ParseErr::JsThrown)?;
        if s.len() > MAX_FETCH_BODY_BYTES {
            return Err(ParseErr::TypeError(format!(
                "Failed to execute 'fetch': Request body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
            )));
        }
        return Ok((
            FetchBody::Text(s),
            Some("text/plain;charset=UTF-8".to_string()),
            false,
        ));
    }
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        let bytes = copy_array_buffer_bytes(scope, ab).map_err(ParseErr::TypeError)?;
        return Ok((FetchBody::Binary(bytes), None, false));
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        let bytes = copy_view_bytes(scope, view).map_err(ParseErr::TypeError)?;
        return Ok((FetchBody::Binary(bytes), None, false));
    }
    if let Some(fd_rc) = WebIdlStore::clone_rc::<FormDataData>(scope, val, InterfaceId::FormData) {
        let fd_obj = v8::Local::<v8::Object>::try_from(val).map_err(|_| ParseErr::JsThrown)?;
        // Clone entries and drop the RefCell borrow BEFORE calling
        // `serialize_multipart`, which reads V8 properties on entries.
        let entries = fd_rc.borrow().entries.clone();
        let (bytes, ct) = serialize_multipart(scope, fd_obj, &entries, blob_bytes_and_type);
        if bytes.len() > MAX_FETCH_BODY_BYTES {
            return Err(ParseErr::TypeError(format!(
                "Failed to execute 'fetch': FormData body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
            )));
        }
        // Chrome always overrides any caller-supplied Content-Type for FormData
        // with the generated multipart boundary.
        return Ok((FetchBody::Binary(bytes), Some(ct), true));
    }
    if is_blob_value(scope, val) {
        let (bytes, mime) = blob_bytes_and_type(scope, val).unwrap_or_default();
        if bytes.len() > MAX_FETCH_BODY_BYTES {
            return Err(ParseErr::TypeError(format!(
                "Failed to execute 'fetch': Blob body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
            )));
        }
        let ct = if mime.is_empty() { None } else { Some(mime) };
        return Ok((FetchBody::Binary(bytes), ct, false));
    }
    if WebIdlStore::is_instance(scope, val, InterfaceId::UrlSearchParams) {
        let s = to_rust_string(scope, val).ok_or(ParseErr::JsThrown)?;
        if s.len() > MAX_FETCH_BODY_BYTES {
            return Err(ParseErr::TypeError(format!(
                "Failed to execute 'fetch': Request body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
            )));
        }
        return Ok((
            FetchBody::Text(s),
            Some("application/x-www-form-urlencoded;charset=UTF-8".to_string()),
            false,
        ));
    }
    if WebIdlStore::is_instance(scope, val, InterfaceId::ReadableStream) {
        let stream_obj = v8::Local::<v8::Object>::try_from(val).map_err(|_| ParseErr::JsThrown)?;
        let promise = drain_readable_stream_to_ab(scope, stream_obj)?;
        return Ok((FetchBody::AsyncArrayBuffer(promise), None, false));
    }
    let s = to_rust_string(scope, val).ok_or(ParseErr::JsThrown)?;
    if s.len() > MAX_FETCH_BODY_BYTES {
        return Err(ParseErr::TypeError(format!(
            "Failed to execute 'fetch': Request body exceeds limit of {MAX_FETCH_BODY_BYTES} bytes."
        )));
    }
    Ok((
        FetchBody::Text(s),
        Some("text/plain;charset=UTF-8".to_string()),
        false,
    ))
}

fn is_abort_signal(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    WebIdlStore::is_instance(scope, val, InterfaceId::AbortSignal)
}

/// Parse and validate `fetch(input, init)` arguments per WHATWG Fetch §5.6.
pub(super) fn parse_fetch_args<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Result<ParsedFetchRequest<'s>, ParseErr<'s>> {
    if args.length() < 1 {
        return Err(ParseErr::TypeError(
            "Failed to execute 'fetch' on 'Window': 1 argument required, but only 0 present."
                .to_string(),
        ));
    }

    let input = args.get(0);
    let init_obj: Option<v8::Local<'s, v8::Object>> =
        if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
            match v8::Local::<v8::Object>::try_from(args.get(1)) {
                Ok(o) => Some(o),
                Err(_) => {
                    return Err(ParseErr::TypeError(
                    "Failed to execute 'fetch': The provided value is not of type 'RequestInit'."
                        .to_string(),
                ));
                }
            }
        } else {
            None
        };

    // WebIDL §3.2.2 single-read dictionary extraction (read every `RequestInit`
    // member at most once, propagating throwing getters cleanly).
    let mut init_method: Option<String> = None;
    let mut init_headers: Option<v8::Local<'s, v8::Value>> = None;
    let mut init_body: Option<v8::Local<'s, v8::Value>> = None;
    let mut init_signal: Option<Option<v8::Local<'s, v8::Object>>> = None;

    if let Some(init) = init_obj {
        let body_val = try_get_prop(scope, init, "body").map_err(|_| ParseErr::JsThrown)?;
        if !body_val.is_undefined() {
            init_body = Some(body_val);
        }
        if let Some(c) = read_opt_str_once(scope, init, "cache")? {
            validate_enum(
                &c,
                &[
                    "default",
                    "no-store",
                    "reload",
                    "no-cache",
                    "force-cache",
                    "only-if-cached",
                ],
                "cache",
            )?;
        }
        if let Some(c) = read_opt_str_once(scope, init, "credentials")? {
            validate_enum(&c, &["omit", "same-origin", "include"], "credentials")?;
        }
        let hdr_val = try_get_prop(scope, init, "headers").map_err(|_| ParseErr::JsThrown)?;
        if !hdr_val.is_undefined() {
            init_headers = Some(hdr_val);
        }
        let _ = read_opt_str_once(scope, init, "integrity")?;
        let _ = try_get_prop(scope, init, "keepalive").map_err(|_| ParseErr::JsThrown)?;
        if let Some(m) = read_opt_str_once(scope, init, "method")? {
            let norm = normalize_method(&m)
                .map_err(|msg| ParseErr::TypeError(format!("Failed to execute 'fetch': {msg}")))?;
            init_method = Some(norm);
        }
        if let Some(m) = read_opt_str_once(scope, init, "mode")? {
            validate_enum(&m, &["same-origin", "no-cors", "cors", "navigate"], "mode")?;
        }
        if let Some(r) = read_opt_str_once(scope, init, "redirect")? {
            validate_enum(&r, &["follow", "error", "manual"], "redirect")?;
        }
        let _ = read_opt_str_once(scope, init, "referrer")?;
        let _ = read_opt_str_once(scope, init, "referrerPolicy")?;
        let sig_val = try_get_prop(scope, init, "signal").map_err(|_| ParseErr::JsThrown)?;
        if sig_val.is_null() {
            init_signal = Some(None);
        } else if !sig_val.is_undefined() {
            if !is_abort_signal(scope, sig_val) {
                return Err(ParseErr::TypeError(
                    "Failed to execute 'fetch': Failed to read the 'signal' property from 'RequestInit': Failed to convert value to 'AbortSignal'."
                        .to_string(),
                ));
            }
            init_signal = Some(v8::Local::<v8::Object>::try_from(sig_val).ok());
        }
    }

    // Seed URL, method, headers, signal, and optional body from `input`.
    let (raw_url, mut method, mut headers, mut signal, input_request) =
        if WebIdlStore::is_instance(scope, input, InterfaceId::Request) {
            let req_obj =
                v8::Local::<v8::Object>::try_from(input).map_err(|_| ParseErr::JsThrown)?;
            let req_url = try_get_prop(scope, req_obj, "url")
                .map_err(|_| ParseErr::JsThrown)
                .and_then(|v| to_rust_string(scope, v).ok_or(ParseErr::JsThrown))?;
            let req_method = try_get_prop(scope, req_obj, "method")
                .map_err(|_| ParseErr::JsThrown)
                .and_then(|v| to_rust_string(scope, v).ok_or(ParseErr::JsThrown))?;
            let req_headers = try_get_prop(scope, req_obj, "headers")
                .map_err(|_| ParseErr::JsThrown)
                .ok()
                .and_then(|hv| {
                    WebIdlStore::clone_rc::<HeadersData>(scope, hv, InterfaceId::Headers)
                })
                .map(|rc| rc.borrow().clone())
                .unwrap_or_default();
            let req_signal = try_get_prop(scope, req_obj, "signal")
                .map_err(|_| ParseErr::JsThrown)
                .ok()
                .and_then(|sv| {
                    if is_abort_signal(scope, sv) {
                        v8::Local::<v8::Object>::try_from(sv).ok()
                    } else {
                        None
                    }
                });
            (req_url, req_method, req_headers, req_signal, Some(req_obj))
        } else if let Some(href) = webidl_url::extract_href(scope, input) {
            (href, "GET".to_string(), HeadersData::default(), None, None)
        } else {
            let s = to_rust_string(scope, input).ok_or(ParseErr::JsThrown)?;
            (s, "GET".to_string(), HeadersData::default(), None, None)
        };

    if let Some(m) = init_method {
        method = m;
    }
    if let Some(sig_override) = init_signal {
        signal = sig_override;
    }
    if let Some(hdr_val) = init_headers {
        headers = HeadersData::default();
        if !populate_headers_from_init(scope, &mut headers, hdr_val, "Failed to execute 'fetch'") {
            return Err(ParseErr::JsThrown);
        }
    }

    // Honor pre-aborted `AbortSignal` immediately per Fetch spec.
    if let Some(sig_obj) = signal
        && abort::is_aborted(scope, sig_obj.into())
    {
        let reason = abort_reason_or_default(scope, sig_obj);
        return Err(ParseErr::RejectValue(reason));
    }

    let (url, scheme) = resolve_fetch_url(scope, &raw_url).map_err(ParseErr::TypeError)?;

    // Resolve body (either explicit `init.body` or carried over from `Request`).
    let (body, default_ct, force_ct) = if let Some(body_val) = init_body {
        if !body_val.is_null() && matches!(method.as_str(), "GET" | "HEAD") {
            return Err(ParseErr::TypeError(
                "Failed to execute 'fetch': Request with GET/HEAD method cannot have body."
                    .to_string(),
            ));
        }
        extract_fetch_body(scope, body_val)?
    } else if let Some(req_obj) = input_request {
        let body_used = try_get_prop(scope, req_obj, "bodyUsed")
            .map_err(|_| ParseErr::JsThrown)?
            .boolean_value(scope);
        if body_used {
            return Err(ParseErr::TypeError(
                "Failed to execute 'fetch': Cannot construct a Request with a Request object that has already been used."
                    .to_string(),
            ));
        }
        let req_body = try_get_prop(scope, req_obj, "body").map_err(|_| ParseErr::JsThrown)?;
        if !req_body.is_null() && !req_body.is_undefined() {
            if matches!(method.as_str(), "GET" | "HEAD") {
                return Err(ParseErr::TypeError(
                    "Failed to execute 'fetch': Request with GET/HEAD method cannot have body."
                        .to_string(),
                ));
            }
            let ab_fn_val =
                try_get_prop(scope, req_obj, "arrayBuffer").map_err(|_| ParseErr::JsThrown)?;
            let Ok(ab_fn) = v8::Local::<v8::Function>::try_from(ab_fn_val) else {
                return Err(ParseErr::TypeError(
                    "Failed to execute 'fetch': Request.prototype.arrayBuffer unavailable."
                        .to_string(),
                ));
            };
            let res = ab_fn
                .call(scope, req_obj.into(), &[])
                .ok_or(ParseErr::JsThrown)?;
            let promise = v8::Local::<v8::Promise>::try_from(res).map_err(|_| {
                ParseErr::TypeError(
                    "Failed to execute 'fetch': Failed to read Request body.".to_string(),
                )
            })?;
            (FetchBody::AsyncArrayBuffer(promise), None, false)
        } else {
            (FetchBody::Empty, None, false)
        }
    } else {
        (FetchBody::Empty, None, false)
    };

    if let Some(ct) = default_ct {
        if force_ct {
            let _ = headers.set("content-type", &ct);
        } else {
            headers.set_if_absent("content-type", &ct);
        }
    }

    let has_non_empty_body = match &body {
        FetchBody::Empty => false,
        FetchBody::Text(s) => !s.is_empty(),
        FetchBody::Binary(b) => !b.is_empty(),
        FetchBody::AsyncArrayBuffer(_) => true,
    };
    if has_non_empty_body && matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
        headers.set_if_absent("content-type", "text/plain;charset=UTF-8");
    }

    // Carry the page's origin as `x-chromia-origin` so the Rust net layer
    // computes `Sec-Fetch-Site`, `Origin`, and `Referer` identically to Chrome,
    // and stamp `x-chromia-request-type` authoritatively so page JS cannot spoof
    // it to bypass `block_resource_types`.
    let _ = headers.delete("x-chromia-origin");
    attach_page_origin_header(scope, &mut headers);
    let _ = headers.set("x-chromia-request-type", "fetch");

    Ok(ParsedFetchRequest {
        url,
        scheme,
        method,
        headers,
        body,
        signal,
    })
}

fn attach_page_origin_header(scope: &mut v8::PinScope, headers: &mut HeadersData) {
    let global = scope.get_current_context().global(scope);
    let Some(loc) =
        get_prop(scope, global, "location").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    if let Some(orig) = get_opt_string(scope, loc, "origin")
        && !orig.is_empty()
        && orig != "null"
    {
        let _ = headers.set("x-chromia-origin", &orig);
        return;
    }
    if let Some(href) = get_opt_string(scope, loc, "href")
        && !href.is_empty()
        && href != "about:blank"
        && let Ok(parsed) = url::Url::parse(&href)
    {
        let orig = parsed.origin().ascii_serialization();
        if !orig.is_empty() && orig != "null" {
            let _ = headers.set("x-chromia-origin", &orig);
        }
    }
}
