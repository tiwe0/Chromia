//! Static `Response` factories (`Response.error()`, `Response.redirect()`,
//! `Response.json()`) and direct Rust `WebIdlStore` hooks for constructing and
//! inspecting native `Response` objects from Wave 6 `fetch()` and `Cache`.

use super::response::{ResponseData, is_null_body_status, parse_response_init};
use super::{BodyState, HEADERS_PRIVATE_KEY, resolve_url_against_location, set_private_obj};
use crate::js_runtime::webidl::builder::{
    get_prop, throw_range_error, throw_type_error, to_rust_string,
};
use crate::js_runtime::webidl::headers::{HeadersData, new_headers_object};
use crate::js_runtime::webidl::store::{
    InterfaceId, NativeResponseSnapshot, NativeResponseSpec, WebIdlStore,
};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

fn build_response_instance<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    state: ResponseData,
    headers_local: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj =
        WebIdlStore::new_instance(scope, InterfaceId::Response, Rc::new(RefCell::new(state)))?;
    set_private_obj(scope, obj, HEADERS_PRIVATE_KEY, headers_local);
    Some(obj)
}

pub(super) fn response_static_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(headers_local) = new_headers_object(scope, HeadersData::default()) else {
        return;
    };
    let state = ResponseData {
        resp_type: "error".to_string(),
        url: String::new(),
        redirected: false,
        status: 0,
        status_text: String::new(),
        body: BodyState::default(),
    };
    if let Some(obj) = build_response_instance(scope, state, headers_local) {
        rv.set(obj.into());
    }
}

pub(super) fn response_static_redirect<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'redirect' on 'Response': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let parsed = match resolve_url_against_location(scope, &raw_url) {
        Ok(u) => u,
        Err(msg) => {
            throw_type_error(
                scope,
                &format!("Failed to execute 'redirect' on 'Response': {msg}"),
            );
            return;
        }
    };

    let status: u16 = if args.length() >= 2 && !args.get(1).is_undefined() {
        let num = args.get(1).number_value(scope).unwrap_or(f64::NAN);
        let code = if num.is_finite() {
            num.trunc() as i64
        } else {
            -1
        };
        if !matches!(code, 301 | 302 | 303 | 307 | 308) {
            throw_range_error(
                scope,
                "Failed to execute 'redirect' on 'Response': Invalid status code",
            );
            return;
        }
        code as u16
    } else {
        302
    };

    let mut headers_data = HeadersData::default();
    let _ = headers_data.append("location", parsed.as_str());
    let Some(headers_local) = new_headers_object(scope, headers_data) else {
        return;
    };
    let state = ResponseData {
        resp_type: "default".to_string(),
        url: String::new(),
        redirected: false,
        status,
        status_text: String::new(),
        body: BodyState::default(),
    };
    if let Some(obj) = build_response_instance(scope, state, headers_local) {
        rv.set(obj.into());
    }
}

pub(super) fn response_static_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'json' on 'Response': 1 argument required, but only 0 present.",
        );
        return;
    }
    let data = args.get(0);
    let json_bytes = {
        let global = scope.get_current_context().global(scope);
        let Some(json_obj_val) = get_prop(scope, global, "JSON") else {
            return;
        };
        let Ok(json_obj) = v8::Local::<v8::Object>::try_from(json_obj_val) else {
            return;
        };
        let Some(stringify_val) = get_prop(scope, json_obj, "stringify") else {
            return;
        };
        let Ok(stringify_fn) = v8::Local::<v8::Function>::try_from(stringify_val) else {
            return;
        };
        let Some(val) = stringify_fn.call(scope, json_obj.into(), &[data]) else {
            return;
        };
        if !val.is_string() {
            throw_type_error(
                scope,
                "Failed to execute 'json' on 'Response': Value is not JSON serializable",
            );
            return;
        }
        val.to_rust_string_lossy(scope).into_bytes()
    };

    let init_arg = if args.length() >= 2 {
        Some(args.get(1))
    } else {
        None
    };
    let Some((status, status_text, mut headers_data)) =
        parse_response_init(scope, init_arg, "Failed to execute 'json' on 'Response'")
    else {
        return;
    };
    if is_null_body_status(status) {
        throw_type_error(
            scope,
            "Failed to execute 'json' on 'Response': Response with null body status cannot have body",
        );
        return;
    }
    headers_data.set_if_absent("content-type", "application/json");
    let Some(headers_local) = new_headers_object(scope, headers_data) else {
        return;
    };
    let state = ResponseData {
        resp_type: "default".to_string(),
        url: String::new(),
        redirected: false,
        status,
        status_text,
        body: BodyState {
            bytes: Some(json_bytes),
            has_stream: false,
            used: false,
        },
    };
    if let Some(obj) = build_response_instance(scope, state, headers_local) {
        rv.set(obj.into());
    }
}

fn create_native_response_from_spec<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    spec: NativeResponseSpec,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut headers_data = HeadersData::default();
    for (k, v) in spec.headers {
        let _ = headers_data.append(&k, &v);
    }
    let headers_local = new_headers_object(scope, headers_data)?;
    let state = ResponseData {
        resp_type: spec.resp_type,
        url: spec.url,
        redirected: spec.redirected,
        status: spec.status,
        status_text: spec.status_text,
        body: BodyState {
            bytes: spec.body,
            has_stream: false,
            used: false,
        },
    };
    build_response_instance(scope, state, headers_local)
}

fn inspect_native_response_val(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<NativeResponseSnapshot> {
    let obj = v8::Local::<v8::Object>::try_from(val).ok()?;
    let rc = WebIdlStore::clone_rc::<ResponseData>(scope, val, InterfaceId::Response)?;
    let headers = super::get_private_obj(scope, obj, HEADERS_PRIVATE_KEY)
        .and_then(|h_obj| {
            WebIdlStore::clone_rc::<HeadersData>(scope, h_obj.into(), InterfaceId::Headers)
        })
        .map(|h_rc| h_rc.borrow().entries.clone())
        .unwrap_or_default();
    let st = rc.borrow();
    Some(NativeResponseSnapshot {
        resp_type: st.resp_type.clone(),
        url: st.url.clone(),
        redirected: st.redirected,
        status: st.status,
        status_text: st.status_text.clone(),
        headers,
        body: st.body.bytes.clone(),
        has_stream: st.body.has_stream,
        body_used: st.body.used,
    })
}

/// Register direct Rust `Response` creation and inspection hooks in
/// [`WebIdlStore`] for Wave 6 native `fetch()` and `Cache` / `CacheStorage`
/// (zero JS bridge symbols).
pub(super) fn bind_internal_response_factory(scope: &mut v8::PinScope) {
    WebIdlStore::register_response_hooks(
        scope,
        create_native_response_from_spec,
        inspect_native_response_val,
    );
}
