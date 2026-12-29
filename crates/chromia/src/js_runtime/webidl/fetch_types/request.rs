//! Native V8 WHATWG Fetch §5.4 `Request` interface
//! (`v8::FunctionTemplate` + `v8::Signature`).
//!
//! All referenced JS objects (`Headers`, `AbortSignal`, `ReadableStream`) are
//! stored in `v8::Private` slots on the `Request` JS wrapper (zero `v8::Global`
//! roots) so cyclic JS references are always collected by V8 GC.

use super::{
    clone_wrapper_headers, consume_body_as, content_type_from_wrapper,
    create_and_cache_body_stream, extract_body, get_private_obj, is_stream_locked, require_rc,
    resolve_url_against_location, set_private_obj, tee_body_stream, BodyState, ConsumeKind,
    PreparedBody, HEADERS_PRIVATE_KEY, SIGNAL_PRIVATE_KEY, STREAM_PRIVATE_KEY,
};
use crate::js_runtime::webidl::builder::{
    get_opt_bool, get_opt_string, get_prop, require_construct_call, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::headers::{
    is_valid_header_name, new_headers_object, populate_headers_from_init, HeadersData,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

/// Internal POD Rust backing state for a native `Request` instance.
pub(crate) struct RequestData {
    pub url: String,
    pub method: String,
    pub destination: String,
    pub referrer: String,
    pub referrer_policy: String,
    pub mode: String,
    pub credentials: String,
    pub cache: String,
    pub redirect: String,
    pub integrity: String,
    pub keepalive: bool,
    pub is_reload_navigation: bool,
    pub is_history_navigation: bool,
    pub target_address_space: String,
    pub body: BodyState,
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

fn is_abort_signal(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    if WebIdlStore::is_instance(scope, val, InterfaceId::AbortSignal) {
        return true;
    }
    let global = scope.get_current_context().global(scope);
    let Some(ctor_val) = get_prop(scope, global, "AbortSignal") else {
        return false;
    };
    let Ok(ctor_obj) = v8::Local::<v8::Object>::try_from(ctor_val) else {
        return false;
    };
    val.instance_of(scope, ctor_obj).unwrap_or(false)
}

fn create_default_abort_signal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ac_ctor =
        WebIdlStore::get_constructor(scope, InterfaceId::AbortController).or_else(|| {
            let global = scope.get_current_context().global(scope);
            get_prop(scope, global, "AbortController")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        })?;
    let controller = ac_ctor.new_instance(scope, &[])?;
    let sig_val = get_prop(scope, controller, "signal")?;
    v8::Local::<v8::Object>::try_from(sig_val).ok()
}

fn request_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Request") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'Request': 1 argument required, but only 0 present.",
        );
        return;
    }

    let input = args.get(0);
    let init_arg = if args.length() >= 2 && !args.get(1).is_undefined() {
        let v = args.get(1);
        if v.is_null() {
            None
        } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(v) {
            Some(obj)
        } else {
            throw_type_error(
                scope,
                "Failed to construct 'Request': The provided value is not of type 'RequestInit'.",
            );
            return;
        }
    } else {
        None
    };

    let init_has_body =
        init_arg.is_some_and(|obj| get_prop(scope, obj, "body").is_some_and(|v| !v.is_undefined()));

    // Step 1: Seed defaults from existing `Request` input or parse URL string.
    let (
        url,
        mut method,
        mut headers_data,
        destination,
        mut referrer,
        mut referrer_policy,
        mut mode,
        mut credentials,
        mut cache,
        mut redirect,
        mut integrity,
        mut keepalive,
        mut signal_local,
        mut stream_local,
        mut body_state,
    ) = if let Some(in_rc) =
        WebIdlStore::clone_rc::<RequestData>(scope, input, InterfaceId::Request)
    {
        let Ok(in_obj) = v8::Local::<v8::Object>::try_from(input) else {
            return;
        };
        // Check JS `.locked` BEFORE borrowing `in_rc` so custom getters cannot
        // re-enter `in_rc` while it is mutably borrowed.
        let in_stream_locked = is_stream_locked(scope, in_obj);
        let snapshot = {
            let mut in_ref = in_rc.borrow_mut();
            let in_has_payload = in_ref.body.bytes.is_some() || in_ref.body.has_stream;
            if !init_has_body && in_has_payload && (in_ref.body.used || in_stream_locked) {
                None
            } else {
                let is_stream_only =
                    !init_has_body && in_ref.body.bytes.is_none() && in_ref.body.has_stream;
                let copied_bytes = if !init_has_body && !is_stream_only {
                    in_ref.body.bytes.clone()
                } else {
                    None
                };
                if !init_has_body && (is_stream_only || copied_bytes.is_some()) {
                    in_ref.body.used = true;
                }
                Some((
                    in_ref.url.clone(),
                    in_ref.method.clone(),
                    in_ref.destination.clone(),
                    in_ref.referrer.clone(),
                    in_ref.referrer_policy.clone(),
                    in_ref.mode.clone(),
                    in_ref.credentials.clone(),
                    in_ref.cache.clone(),
                    in_ref.redirect.clone(),
                    in_ref.integrity.clone(),
                    in_ref.keepalive,
                    is_stream_only,
                    copied_bytes,
                ))
            }
        };
        let Some((
            in_url,
            in_method,
            in_dest,
            in_ref_str,
            in_ref_pol,
            in_mode,
            in_cred,
            in_cache,
            in_redir,
            in_integ,
            in_keepalive,
            is_stream_only,
            copied_bytes,
        )) = snapshot
        else {
            throw_type_error(
                scope,
                "Failed to construct 'Request': Cannot construct a Request with a Request object that has already been used.",
            );
            return;
        };
        let cloned_headers = get_private_obj(scope, in_obj, HEADERS_PRIVATE_KEY)
            .and_then(|h_obj| {
                WebIdlStore::clone_rc::<HeadersData>(scope, h_obj.into(), InterfaceId::Headers)
            })
            .map(|rc| rc.borrow().clone())
            .unwrap_or_default();
        let (copied_stream, copied_body) = if is_stream_only {
            let s = get_private_obj(scope, in_obj, STREAM_PRIVATE_KEY);
            (
                s,
                BodyState {
                    bytes: None,
                    has_stream: s.is_some(),
                    used: false,
                },
            )
        } else {
            (
                None,
                BodyState {
                    bytes: copied_bytes,
                    has_stream: false,
                    used: false,
                },
            )
        };
        let sig = get_private_obj(scope, in_obj, SIGNAL_PRIVATE_KEY);
        (
            in_url,
            in_method,
            cloned_headers,
            in_dest,
            in_ref_str,
            in_ref_pol,
            in_mode,
            in_cred,
            in_cache,
            in_redir,
            in_integ,
            in_keepalive,
            sig,
            copied_stream,
            copied_body,
        )
    } else {
        let Some(raw_url) = to_rust_string(scope, input) else {
            return;
        };
        let parsed = match resolve_url_against_location(scope, &raw_url) {
            Ok(u) => u,
            Err(msg) => {
                throw_type_error(scope, &format!("Failed to construct 'Request': {msg}"));
                return;
            }
        };
        if !parsed.username().is_empty() || parsed.password().is_some() {
            throw_type_error(
                scope,
                "Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials.",
            );
            return;
        }
        (
            parsed.to_string(),
            "GET".to_string(),
            HeadersData::default(),
            String::new(),
            "about:client".to_string(),
            String::new(),
            "cors".to_string(),
            "same-origin".to_string(),
            "default".to_string(),
            "follow".to_string(),
            String::new(),
            false,
            None,
            None,
            BodyState::default(),
        )
    };

    // Step 2: Apply `RequestInit` overrides.
    let mut default_content_type: Option<String> = None;
    if let Some(init) = init_arg {
        if let Some(m) = get_opt_string(scope, init, "method") {
            match normalize_method(&m) {
                Ok(norm) => method = norm,
                Err(msg) => {
                    throw_type_error(scope, &format!("Failed to construct 'Request': {msg}"));
                    return;
                }
            }
        }
        if let Some(r) = get_opt_string(scope, init, "referrer") {
            referrer = r;
        }
        if let Some(rp) = get_opt_string(scope, init, "referrerPolicy") {
            referrer_policy = rp;
        }
        if let Some(m) = get_opt_string(scope, init, "mode") {
            if !matches!(m.as_str(), "same-origin" | "no-cors" | "cors" | "navigate") {
                throw_type_error(
                    scope,
                    &format!("Failed to construct 'Request': Invalid mode '{m}'."),
                );
                return;
            }
            mode = m;
        }
        if let Some(c) = get_opt_string(scope, init, "credentials") {
            if !matches!(c.as_str(), "omit" | "same-origin" | "include") {
                throw_type_error(
                    scope,
                    &format!("Failed to construct 'Request': Invalid credentials '{c}'."),
                );
                return;
            }
            credentials = c;
        }
        if let Some(c) = get_opt_string(scope, init, "cache") {
            if !matches!(
                c.as_str(),
                "default" | "no-store" | "reload" | "no-cache" | "force-cache" | "only-if-cached"
            ) {
                throw_type_error(
                    scope,
                    &format!("Failed to construct 'Request': Invalid cache '{c}'."),
                );
                return;
            }
            cache = c;
        }
        if let Some(r) = get_opt_string(scope, init, "redirect") {
            if !matches!(r.as_str(), "follow" | "error" | "manual") {
                throw_type_error(
                    scope,
                    &format!("Failed to construct 'Request': Invalid redirect '{r}'."),
                );
                return;
            }
            redirect = r;
        }
        if let Some(i) = get_opt_string(scope, init, "integrity") {
            integrity = i;
        }
        if let Some(k) = get_opt_bool(scope, init, "keepalive") {
            keepalive = k;
        }
        if let Some(sig_val) = get_prop(scope, init, "signal") {
            if sig_val.is_null() {
                signal_local = None;
            } else if !sig_val.is_undefined() {
                if !is_abort_signal(scope, sig_val) {
                    throw_type_error(
                        scope,
                        "Failed to construct 'Request': Failed to read the 'signal' property from 'RequestInit': Failed to convert value to 'AbortSignal'.",
                    );
                    return;
                }
                signal_local = v8::Local::<v8::Object>::try_from(sig_val).ok();
            }
        }
        if let Some(hdr_val) = get_prop(scope, init, "headers") {
            if !hdr_val.is_undefined() {
                headers_data = HeadersData::default();
                if !populate_headers_from_init(
                    scope,
                    &mut headers_data,
                    hdr_val,
                    "Failed to construct 'Request'",
                ) {
                    return;
                }
            }
        }
        if let Some(body_val) = get_prop(scope, init, "body") {
            if !body_val.is_undefined() {
                if !body_val.is_null() && matches!(method.as_str(), "GET" | "HEAD") {
                    throw_type_error(
                        scope,
                        "Failed to construct 'Request': Request with GET/HEAD method cannot have body.",
                    );
                    return;
                }
                let Ok(extracted) = extract_body(scope, body_val) else {
                    return;
                };
                default_content_type = extracted.content_type;
                stream_local = extracted.stream;
                body_state = BodyState {
                    bytes: extracted.bytes,
                    has_stream: stream_local.is_some(),
                    used: false,
                };
            }
        }
    }

    if (body_state.bytes.is_some() || body_state.has_stream)
        && matches!(method.as_str(), "GET" | "HEAD")
    {
        throw_type_error(
            scope,
            "Failed to construct 'Request': Request with GET/HEAD method cannot have body.",
        );
        return;
    }

    if let Some(ct) = default_content_type {
        headers_data.set_if_absent("content-type", &ct);
    }

    let Some(headers_local) = new_headers_object(scope, headers_data) else {
        return;
    };
    let final_signal = signal_local.or_else(|| create_default_abort_signal(scope));

    let this = args.this();
    set_private_obj(scope, this, HEADERS_PRIVATE_KEY, headers_local);
    if let Some(sig) = final_signal {
        set_private_obj(scope, this, SIGNAL_PRIVATE_KEY, sig);
    }
    if let Some(stream) = stream_local {
        set_private_obj(scope, this, STREAM_PRIVATE_KEY, stream);
    }

    let state = RequestData {
        url,
        method,
        destination,
        referrer,
        referrer_policy,
        mode,
        credentials,
        cache,
        redirect,
        integrity,
        keepalive,
        is_reload_navigation: false,
        is_history_navigation: false,
        target_address_space: "unknown".to_string(),
        body: body_state,
    };
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::Request,
        Rc::new(RefCell::new(state)),
    );
}

macro_rules! request_str_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let Some(rc) = require_rc::<RequestData>(scope, args.this(), InterfaceId::Request)
            else {
                return;
            };
            let s = rc.borrow().$field.clone();
            if let Some(v) = v8_str(scope, &s) {
                rv.set(v.into());
            }
        }
    };
}

macro_rules! request_bool_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let Some(rc) = require_rc::<RequestData>(scope, args.this(), InterfaceId::Request)
            else {
                return;
            };
            let b = rc.borrow().$field;
            rv.set(v8::Boolean::new(scope, b).into());
        }
    };
}

request_str_getter!(request_get_method, method);
request_str_getter!(request_get_url, url);
request_str_getter!(request_get_destination, destination);
request_str_getter!(request_get_referrer, referrer);
request_str_getter!(request_get_referrer_policy, referrer_policy);
request_str_getter!(request_get_mode, mode);
request_str_getter!(request_get_credentials, credentials);
request_str_getter!(request_get_cache, cache);
request_str_getter!(request_get_redirect, redirect);
request_str_getter!(request_get_integrity, integrity);
request_str_getter!(request_get_target_address_space, target_address_space);
request_bool_getter!(request_get_keepalive, keepalive);
request_bool_getter!(request_get_is_reload_navigation, is_reload_navigation);
request_bool_getter!(request_get_is_history_navigation, is_history_navigation);

fn request_get_headers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(_rc) = require_rc::<RequestData>(scope, this, InterfaceId::Request) else {
        return;
    };
    if let Some(h) = get_private_obj(scope, this, HEADERS_PRIVATE_KEY) {
        rv.set(h.into());
    }
}

fn request_get_signal<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(_rc) = require_rc::<RequestData>(scope, this, InterfaceId::Request) else {
        return;
    };
    if let Some(sig) = get_private_obj(scope, this, SIGNAL_PRIVATE_KEY) {
        rv.set(sig.into());
        return;
    }
    if let Some(sig) = create_default_abort_signal(scope) {
        set_private_obj(scope, this, SIGNAL_PRIVATE_KEY, sig);
        rv.set(sig.into());
    } else {
        rv.set(v8::null(scope).into());
    }
}

fn request_get_body<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rc::<RequestData>(scope, this, InterfaceId::Request) else {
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

fn request_get_body_used<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rc::<RequestData>(scope, this, InterfaceId::Request) else {
        return;
    };
    let used_flag = rc.borrow().body.used;
    let used = used_flag || is_stream_locked(scope, this);
    rv.set(v8::Boolean::new(scope, used).into());
}

fn request_clone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rc::<RequestData>(scope, this, InterfaceId::Request) else {
        return;
    };
    // Read JS `.locked` and snapshot all POD fields with zero RefCell borrow
    // held across `clone_wrapper_headers` or `tee_body_stream`.
    let stream_locked = is_stream_locked(scope, this);
    let (used_flag, is_stream_only, mut cloned_state) = {
        let borrowed = rc.borrow();
        let is_stream_only = borrowed.body.bytes.is_none() && borrowed.body.has_stream;
        let state = RequestData {
            url: borrowed.url.clone(),
            method: borrowed.method.clone(),
            destination: borrowed.destination.clone(),
            referrer: borrowed.referrer.clone(),
            referrer_policy: borrowed.referrer_policy.clone(),
            mode: borrowed.mode.clone(),
            credentials: borrowed.credentials.clone(),
            cache: borrowed.cache.clone(),
            redirect: borrowed.redirect.clone(),
            integrity: borrowed.integrity.clone(),
            keepalive: borrowed.keepalive,
            is_reload_navigation: borrowed.is_reload_navigation,
            is_history_navigation: borrowed.is_history_navigation,
            target_address_space: borrowed.target_address_space.clone(),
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
            "Failed to execute 'clone' on 'Request': Request body is already used",
        );
        return;
    }
    let Some(cloned_headers) = clone_wrapper_headers(scope, this) else {
        return;
    };
    let cloned_signal = get_private_obj(scope, this, SIGNAL_PRIVATE_KEY);
    let cloned_stream = if is_stream_only {
        let Some((b1, b2)) = tee_body_stream(scope, this) else {
            throw_type_error(
                scope,
                "Failed to execute 'clone' on 'Request': Failed to tee ReadableStream body",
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
        InterfaceId::Request,
        Rc::new(RefCell::new(cloned_state)),
    ) {
        set_private_obj(scope, obj, HEADERS_PRIVATE_KEY, cloned_headers);
        if let Some(sig) = cloned_signal {
            set_private_obj(scope, obj, SIGNAL_PRIVATE_KEY, sig);
        }
        if let Some(stream) = cloned_stream {
            set_private_obj(scope, obj, STREAM_PRIVATE_KEY, stream);
        }
        rv.set(obj.into());
    }
}

macro_rules! request_consume_method {
    ($fn_name:ident, $kind:expr) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let this = args.this();
            let Some(rc) = require_rc::<RequestData>(scope, this, InterfaceId::Request) else {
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

request_consume_method!(request_text, ConsumeKind::Text);
request_consume_method!(request_json, ConsumeKind::Json);
request_consume_method!(request_array_buffer, ConsumeKind::ArrayBuffer);
request_consume_method!(request_bytes, ConsumeKind::Bytes);
request_consume_method!(request_blob, ConsumeKind::Blob);
request_consume_method!(request_form_data, ConsumeKind::FormData);

/// Register the native `Request` interface on the current isolate & context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Request, request_ctor, 1)
        .getter("method", request_get_method)
        .getter("url", request_get_url)
        .getter("headers", request_get_headers)
        .getter("destination", request_get_destination)
        .getter("referrer", request_get_referrer)
        .getter("referrerPolicy", request_get_referrer_policy)
        .getter("mode", request_get_mode)
        .getter("credentials", request_get_credentials)
        .getter("cache", request_get_cache)
        .getter("redirect", request_get_redirect)
        .getter("integrity", request_get_integrity)
        .getter("keepalive", request_get_keepalive)
        .getter("isReloadNavigation", request_get_is_reload_navigation)
        .getter("isHistoryNavigation", request_get_is_history_navigation)
        .getter("signal", request_get_signal)
        .getter("targetAddressSpace", request_get_target_address_space)
        .getter("body", request_get_body)
        .getter("bodyUsed", request_get_body_used)
        .method("arrayBuffer", request_array_buffer, 0)
        .method("blob", request_blob, 0)
        .method("bytes", request_bytes, 0)
        .method("clone", request_clone, 0)
        .method("formData", request_form_data, 0)
        .method("json", request_json, 0)
        .method("text", request_text, 0)
        .finish();
}
