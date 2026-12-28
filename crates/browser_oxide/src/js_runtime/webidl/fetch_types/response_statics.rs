//! Static `Response` factories (`Response.error()`, `Response.redirect()`,
//! `Response.json()`) and transient zero-leak binding of the internal
//! `fetch()` native response factory.

use super::response::{is_null_body_status, parse_response_init, ResponseData};
use super::{
    js_symbol_for, read_array_buffer_bytes, read_view_bytes, resolve_url_against_location,
    set_private_obj, BodyState, HEADERS_PRIVATE_KEY,
};
use crate::js_runtime::webidl::builder::{
    get_opt_bool, get_opt_f64, get_opt_string, get_prop, throw_range_error, throw_type_error,
    to_rust_string,
};
use crate::js_runtime::webidl::headers::{
    new_headers_object, populate_headers_from_init, HeadersData,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const CREATE_RESPONSE_SYM_KEY: &str = "__browser_oxide_create_response__";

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

/// Internal native factory captured privately inside `fetch_bootstrap.js` so
/// `fetch()` creates genuine native `Response` objects with exact `url`,
/// `type`, `redirected`, `status` (including `0` for CSP-blocked responses),
/// raw binary bytes (for `blob:` fetches), and `Headers`.
fn create_internal_response_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(scope, "Internal Response factory expects an options object");
        return;
    };
    let status = get_opt_f64(scope, opts, "status")
        .filter(|n| n.is_finite() && (0.0..=599.0).contains(n))
        .map(|n| n.trunc() as u16)
        .unwrap_or(200);
    let status_text = get_opt_string(scope, opts, "statusText").unwrap_or_default();
    let url = get_opt_string(scope, opts, "url").unwrap_or_default();
    let redirected = get_opt_bool(scope, opts, "redirected").unwrap_or(false);
    let resp_type = get_opt_string(scope, opts, "type").unwrap_or_else(|| {
        if status == 0 {
            "opaque".to_string()
        } else {
            "basic".to_string()
        }
    });

    let mut headers_data = HeadersData::default();
    if let Some(hdr_val) = get_prop(scope, opts, "headers") {
        if !hdr_val.is_undefined() && !hdr_val.is_null() {
            let _ = populate_headers_from_init(
                scope,
                &mut headers_data,
                hdr_val,
                "Failed to construct internal Response",
            );
        }
    }

    // Prefer exact binary `rawBytes` when provided (e.g. `blob:` fetch);
    // otherwise convert `body` string to UTF-8 bytes.
    let body_bytes: Option<Vec<u8>> = if let Some(raw_val) = get_prop(scope, opts, "rawBytes") {
        if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(raw_val) {
            Some(read_view_bytes(view))
        } else if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(raw_val) {
            Some(read_array_buffer_bytes(scope, ab))
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        let body_val = get_prop(scope, opts, "body")?;
        if body_val.is_undefined() || body_val.is_null() {
            None
        } else if let Some(s) = to_rust_string(scope, body_val) {
            if s.is_empty() && (status == 0 || is_null_body_status(status)) {
                None
            } else {
                Some(s.into_bytes())
            }
        } else {
            None
        }
    });

    let Some(headers_local) = new_headers_object(scope, headers_data) else {
        return;
    };
    let state = ResponseData {
        resp_type,
        url,
        redirected,
        status,
        status_text,
        body: BodyState {
            bytes: body_bytes,
            has_stream: false,
            used: false,
        },
    };
    if let Some(obj) = build_response_instance(scope, state, headers_local) {
        rv.set(obj.into());
    }
}

/// Bind `create_internal_response_cb` into `fetch_bootstrap.js`'s private
/// closure with ZERO permanent symbols on `window` or `window.fetch`:
/// - **Snapshot mode**: `fetch_bootstrap.js` already ran during snapshot build
///   and left a one-shot binder at `fetch[Symbol.for(...)]`; we invoke it and
///   immediately delete the symbol from `fetch` (never touching `window`).
/// - **Non-snapshot / Worker mode**: `fetch_bootstrap.js` runs next; we expose
///   a configurable `DONT_ENUM` symbol on `globalThis` that `fetch_bootstrap.js`
///   captures and immediately deletes at the top of its IIFE.
pub(super) fn bind_internal_response_factory(scope: &mut v8::PinScope) {
    let Some(sym) = js_symbol_for(scope, CREATE_RESPONSE_SYM_KEY) else {
        return;
    };
    let Some(create_fn) = v8::Function::builder(create_internal_response_cb)
        .length(1)
        .build(scope)
    else {
        return;
    };
    let global = scope.get_current_context().global(scope);

    // Snapshot-restore path: `fetch` already exists with a one-shot binder.
    if let Some(fetch_val) = get_prop(scope, global, "fetch") {
        if let Ok(fetch_obj) = v8::Local::<v8::Object>::try_from(fetch_val) {
            if let Some(binder_val) = fetch_obj.get(scope, sym.into()) {
                if let Ok(binder_fn) = v8::Local::<v8::Function>::try_from(binder_val) {
                    let _ = binder_fn.call(scope, fetch_obj.into(), &[create_fn.into()]);
                    let _ = fetch_obj.delete(scope, sym.into());
                    return;
                }
            }
        }
    }

    // Non-snapshot / Worker path: expose transiently (configurable, no
    // DONT_DELETE) so `fetch_bootstrap.js` captures and deletes it immediately.
    let _ = global.define_own_property(
        scope,
        sym.into(),
        create_fn.into(),
        v8::PropertyAttribute::DONT_ENUM,
    );
}
