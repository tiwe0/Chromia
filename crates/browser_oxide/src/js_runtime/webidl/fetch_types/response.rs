//! Native V8 WHATWG Fetch §5.5 `Response` interface
//! (`v8::FunctionTemplate` + `v8::Signature`).
//!
//! All referenced JS objects (`Headers`, `ReadableStream`) are stored in
//! `v8::Private` slots on the `Response` JS wrapper (zero `v8::Global` roots)
//! so cyclic JS references are always collected by V8 GC.

use super::response_statics::{
    bind_internal_response_factory, response_static_error, response_static_json,
    response_static_redirect,
};
use super::{
    clone_wrapper_headers, consume_body_as, content_type_from_wrapper,
    create_and_cache_body_stream, extract_body, get_private_obj, is_stream_locked, require_rc,
    set_private_obj, tee_body_stream, BodyState, ConsumeKind, ExtractedBody, PreparedBody,
    HEADERS_PRIVATE_KEY, STREAM_PRIVATE_KEY,
};
use crate::js_runtime::webidl::builder::{
    get_opt_string, get_prop, require_construct_call, throw_range_error, throw_type_error, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::headers::{
    new_headers_object, populate_headers_from_init, HeadersData,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

/// Internal POD Rust backing state for a native `Response` instance.
pub(crate) struct ResponseData {
    pub resp_type: String,
    pub url: String,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    pub body: BodyState,
}

fn validate_status_text(raw: &str) -> Result<(), &'static str> {
    if raw.chars().any(|c| (c as u32) > 0xFF) {
        return Err("Invalid statusText: non ISO-8859-1 code point.");
    }
    if raw
        .bytes()
        .any(|b| !matches!(b, b'\t' | b' '..=b'~' | 0x80..=0xFF))
    {
        return Err("Invalid statusText.");
    }
    Ok(())
}

pub(super) fn parse_response_init(
    scope: &mut v8::PinScope,
    init_val: Option<v8::Local<v8::Value>>,
    context_label: &str,
) -> Option<(u16, String, HeadersData)> {
    let mut status: u16 = 200;
    let mut status_text = String::new();
    let mut headers_data = HeadersData::default();

    let Some(val) = init_val else {
        return Some((status, status_text, headers_data));
    };
    if val.is_undefined() || val.is_null() {
        return Some((status, status_text, headers_data));
    }
    let Ok(init) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            &format!("{context_label}: The provided value is not of type 'ResponseInit'."),
        );
        return None;
    };

    if let Some(status_prop) = get_prop(scope, init, "status") {
        if !status_prop.is_undefined() {
            let num = status_prop.number_value(scope).unwrap_or(f64::NAN);
            if !num.is_finite() || !(200.0..=599.0).contains(&num) {
                throw_range_error(
                    scope,
                    &format!(
                        "{context_label}: The status provided ({num}) is outside the range [200, 599]."
                    ),
                );
                return None;
            }
            status = num.trunc() as u16;
        }
    }
    if let Some(st) = get_opt_string(scope, init, "statusText") {
        if let Err(msg) = validate_status_text(&st) {
            throw_type_error(scope, &format!("{context_label}: {msg}"));
            return None;
        }
        status_text = st;
    }
    if let Some(hdr_val) = get_prop(scope, init, "headers") {
        if !hdr_val.is_undefined()
            && !populate_headers_from_init(scope, &mut headers_data, hdr_val, context_label)
        {
            return None;
        }
    }
    Some((status, status_text, headers_data))
}

pub(super) fn is_null_body_status(status: u16) -> bool {
    matches!(status, 101 | 204 | 205 | 304)
}

fn response_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Response") {
        return;
    }
    let body_arg = if args.length() >= 1 {
        Some(args.get(0))
    } else {
        None
    };
    let init_arg = if args.length() >= 2 {
        Some(args.get(1))
    } else {
        None
    };

    let Some((status, status_text, mut headers_data)) =
        parse_response_init(scope, init_arg, "Failed to construct 'Response'")
    else {
        return;
    };

    let extracted = if let Some(bval) = body_arg {
        let Ok(extracted) = extract_body(scope, bval) else {
            return;
        };
        extracted
    } else {
        ExtractedBody {
            bytes: None,
            content_type: None,
            stream: None,
        }
    };

    if (extracted.bytes.is_some() || extracted.stream.is_some()) && is_null_body_status(status) {
        throw_type_error(
            scope,
            "Failed to construct 'Response': Response with null body status cannot have body",
        );
        return;
    }
    if let Some(ct) = extracted.content_type {
        headers_data.set_if_absent("content-type", &ct);
    }
    let Some(headers_local) = new_headers_object(scope, headers_data) else {
        return;
    };

    let this = args.this();
    set_private_obj(scope, this, HEADERS_PRIVATE_KEY, headers_local);
    let has_stream = extracted.stream.is_some();
    if let Some(stream) = extracted.stream {
        set_private_obj(scope, this, STREAM_PRIVATE_KEY, stream);
    }

    let state = ResponseData {
        resp_type: "default".to_string(),
        url: String::new(),
        redirected: false,
        status,
        status_text,
        body: BodyState {
            bytes: extracted.bytes,
            has_stream,
            used: false,
        },
    };
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::Response,
        Rc::new(RefCell::new(state)),
    );
}

fn response_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rc::<ResponseData>(scope, args.this(), InterfaceId::Response) else {
        return;
    };
    let s = rc.borrow().resp_type.clone();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn response_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rc::<ResponseData>(scope, args.this(), InterfaceId::Response) else {
        return;
    };
    let s = rc.borrow().url.clone();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn response_get_redirected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rc::<ResponseData>(scope, args.this(), InterfaceId::Response) else {
        return;
    };
    let redirected = rc.borrow().redirected;
    rv.set(v8::Boolean::new(scope, redirected).into());
}

fn response_get_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rc::<ResponseData>(scope, args.this(), InterfaceId::Response) else {
        return;
    };
    let status = u32::from(rc.borrow().status);
    rv.set(v8::Integer::new_from_unsigned(scope, status).into());
}

fn response_get_ok<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rc::<ResponseData>(scope, args.this(), InterfaceId::Response) else {
        return;
    };
    let ok = (200..=299).contains(&rc.borrow().status);
    rv.set(v8::Boolean::new(scope, ok).into());
}

fn response_get_status_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rc::<ResponseData>(scope, args.this(), InterfaceId::Response) else {
        return;
    };
    let s = rc.borrow().status_text.clone();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn response_get_headers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(_rc) = require_rc::<ResponseData>(scope, this, InterfaceId::Response) else {
        return;
    };
    if let Some(h) = get_private_obj(scope, this, HEADERS_PRIVATE_KEY) {
        rv.set(h.into());
    }
}

fn response_get_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rc::<ResponseData>(scope, this, InterfaceId::Response) else {
        return;
    };
    if let Some(existing) = get_private_obj(scope, this, STREAM_PRIVATE_KEY) {
        rv.set(existing.into());
        return;
    }
    // Clone payload bytes and drop the RefCell borrow BEFORE invoking JS
    // `new ReadableStream(...)`.
    let bytes = rc.borrow().body.bytes.clone();
    let val = create_and_cache_body_stream(scope, this, bytes);
    rv.set(val);
}

fn response_get_body_used<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rc::<ResponseData>(scope, this, InterfaceId::Response) else {
        return;
    };
    let used_flag = rc.borrow().body.used;
    let used = used_flag || is_stream_locked(scope, this);
    rv.set(v8::Boolean::new(scope, used).into());
}

fn response_clone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rc::<ResponseData>(scope, this, InterfaceId::Response) else {
        return;
    };
    // Read JS `.locked` and snapshot all POD fields with zero RefCell borrow
    // held across `clone_wrapper_headers` or `tee_body_stream`.
    let stream_locked = is_stream_locked(scope, this);
    let (used_flag, is_stream_only, mut cloned_state) = {
        let borrowed = rc.borrow();
        let is_stream_only = borrowed.body.bytes.is_none() && borrowed.body.has_stream;
        let state = ResponseData {
            resp_type: borrowed.resp_type.clone(),
            url: borrowed.url.clone(),
            redirected: borrowed.redirected,
            status: borrowed.status,
            status_text: borrowed.status_text.clone(),
            body: BodyState {
                bytes: borrowed.body.bytes.clone(),
                has_stream: false,
                used: false,
            },
        };
        (borrowed.body.used, is_stream_only, state)
    };
    if used_flag || stream_locked {
        throw_type_error(
            scope,
            "Failed to execute 'clone' on 'Response': Response body is already used",
        );
        return;
    }
    let Some(cloned_headers) = clone_wrapper_headers(scope, this) else {
        return;
    };
    let cloned_stream = if is_stream_only {
        let Some((b1, b2)) = tee_body_stream(scope, this) else {
            throw_type_error(
                scope,
                "Failed to execute 'clone' on 'Response': Failed to tee ReadableStream body",
            );
            return;
        };
        set_private_obj(scope, this, STREAM_PRIVATE_KEY, b1);
        cloned_state.body.has_stream = true;
        Some(b2)
    } else {
        None
    };

    if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::Response,
        Rc::new(RefCell::new(cloned_state)),
    ) {
        set_private_obj(scope, obj, HEADERS_PRIVATE_KEY, cloned_headers);
        if let Some(stream) = cloned_stream {
            set_private_obj(scope, obj, STREAM_PRIVATE_KEY, stream);
        }
        rv.set(obj.into());
    }
}

macro_rules! response_consume_method {
    ($fn_name:ident, $kind:expr) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let this = args.this();
            let Some(rc) = require_rc::<ResponseData>(scope, this, InterfaceId::Response) else {
                return;
            };
            let locked = is_stream_locked(scope, this);
            let ct = content_type_from_wrapper(scope, this);
            // Update `body.used` and extract payload in a tight scope so ZERO
            // `RefCell` borrows are held while `drain_stream_to_promise` or
            // `decode_body_value` executes user JS.
            let prepared = {
                let mut st = rc.borrow_mut();
                if st.body.used || locked {
                    PreparedBody::AlreadyUsed
                } else {
                    st.body.used = true;
                    if st.body.bytes.is_none() && st.body.has_stream {
                        PreparedBody::Stream
                    } else {
                        PreparedBody::Bytes(st.body.bytes.clone().unwrap_or_default())
                    }
                }
            };
            if let Some(p) = consume_body_as(scope, this, prepared, $kind, &ct) {
                rv.set(p.into());
            }
        }
    };
}

response_consume_method!(response_text, ConsumeKind::Text);
response_consume_method!(response_json, ConsumeKind::Json);
response_consume_method!(response_array_buffer, ConsumeKind::ArrayBuffer);
response_consume_method!(response_bytes, ConsumeKind::Bytes);
response_consume_method!(response_blob, ConsumeKind::Blob);
response_consume_method!(response_form_data, ConsumeKind::FormData);

/// Register the native `Response` interface on the current isolate & context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Response, response_ctor, 0)
        .static_method("error", response_static_error, 0)
        .static_method("json", response_static_json, 1)
        .static_method("redirect", response_static_redirect, 1)
        .getter("type", response_get_type)
        .getter("url", response_get_url)
        .getter("redirected", response_get_redirected)
        .getter("status", response_get_status)
        .getter("ok", response_get_ok)
        .getter("statusText", response_get_status_text)
        .getter("headers", response_get_headers)
        .getter("body", response_get_body)
        .getter("bodyUsed", response_get_body_used)
        .method("arrayBuffer", response_array_buffer, 0)
        .method("blob", response_blob, 0)
        .method("bytes", response_bytes, 0)
        .method("clone", response_clone, 0)
        .method("formData", response_form_data, 0)
        .method("json", response_json, 0)
        .method("text", response_text, 0)
        .finish();
    bind_internal_response_factory(scope);
}
