//! `_browser_oxide` fetch/resource telemetry logging and `op_cookie_get` ->
//! `globalThis.__jsCookies` synchronization after HTTP `fetch()` responses.
//!
//! Zero `unsafe`, zero `#[allow(`, zero `v8::Global` cycles.

use super::{resolve_deferred, PRIV_OP_COOKIE_GET};
use crate::js_runtime::webidl::builder::{get_opt_string, get_prop, v8_str};
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::v8;

/// Read `performance.now()` on a best-effort basis without throwing.
pub(super) fn perf_now(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    get_prop(tc, global, "performance")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|p| {
            let now_fn =
                get_prop(tc, p, "now").and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
            now_fn.call(tc, p.into(), &[])?.number_value(tc)
        })
        .unwrap_or(0.0)
}

/// Record a completed or failed `fetch()` into `_browser_oxide.__fetchLog` and
/// `_browser_oxide.__perfResourceEntries` if those host arrays are present.
pub(super) fn record_fetch_telemetry(
    scope: &mut v8::PinScope,
    method: &str,
    url: &str,
    status: u16,
    error: Option<&str>,
    start_ms: f64,
    body_len: usize,
) {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let Some(bo_obj) = get_prop(tc, global, "_browser_oxide")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };

    if let Some(log_arr) =
        get_prop(tc, bo_obj, "__fetchLog").and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        let entry = v8::Object::new(tc);
        if let (Some(k), Some(v)) = (v8_str(tc, "method"), v8_str(tc, method)) {
            let _ = entry.set(tc, k.into(), v.into());
        }
        if let (Some(k), Some(v)) = (v8_str(tc, "url"), v8_str(tc, url)) {
            let _ = entry.set(tc, k.into(), v.into());
        }
        if let Some(k) = v8_str(tc, "status") {
            let _ = entry.set(
                tc,
                k.into(),
                v8::Integer::new_from_unsigned(tc, u32::from(status)).into(),
            );
        }
        if let Some(err_str) = error {
            if let (Some(k), Some(v)) = (v8_str(tc, "error"), v8_str(tc, err_str)) {
                let _ = entry.set(tc, k.into(), v.into());
            }
        }
        let idx = log_arr.length();
        let _ = log_arr.set_index(tc, idx, entry.into());
    }

    if error.is_none() {
        if let Some(perf_arr) = get_prop(tc, bo_obj, "__perfResourceEntries")
            .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
        {
            let duration = (perf_now(tc) - start_ms).max(0.0);
            let entry = v8::Object::new(tc);
            if let (Some(k), Some(v)) = (v8_str(tc, "url"), v8_str(tc, url)) {
                let _ = entry.set(tc, k.into(), v.into());
            }
            if let (Some(k), Some(v)) = (v8_str(tc, "type"), v8_str(tc, "fetch")) {
                let _ = entry.set(tc, k.into(), v.into());
            }
            if let Some(k) = v8_str(tc, "startTime") {
                let _ = entry.set(tc, k.into(), v8::Number::new(tc, start_ms).into());
            }
            if let Some(k) = v8_str(tc, "duration") {
                let _ = entry.set(tc, k.into(), v8::Number::new(tc, duration).into());
            }
            if let Some(k) = v8_str(tc, "size") {
                let _ = entry.set(tc, k.into(), v8::Number::new(tc, body_len as f64).into());
            }
            let idx = perf_arr.length();
            let _ = perf_arr.set_index(tc, idx, entry.into());
        }
    }
}

fn current_http_document_url(scope: &mut v8::PinScope) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let loc =
        get_prop(tc, global, "location").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    let href = get_opt_string(tc, loc, "href")?;
    if href.starts_with("http://") || href.starts_with("https://") {
        Some(href)
    } else {
        None
    }
}

/// Sync JS-visible cookies for the current HTTP(S) document URL from the
/// active Rust HTTP client's jar into `globalThis.__jsCookies`, then resolve
/// `deferred` with `response`.
///
/// Always queries the document's `location.href` (never the fetched target
/// URL) so cross-origin `fetch()` `Set-Cookie` headers stay isolated from
/// `document.cookie` while same-origin/parent-domain cookies still sync.
pub(super) fn sync_cookies_then_resolve(
    scope: &mut v8::PinScope,
    deferred: v8::Local<v8::Array>,
    response: v8::Local<v8::Object>,
) {
    let Some(doc_url) = current_http_document_url(scope) else {
        resolve_deferred(scope, deferred, response.into());
        return;
    };
    let Some(cookie_op) = WebIdlStore::get_captured_fn(scope, PRIV_OP_COOKIE_GET) else {
        resolve_deferred(scope, deferred, response.into());
        return;
    };
    let Some(url_v8) = v8_str(scope, &doc_url) else {
        resolve_deferred(scope, deferred, response.into());
        return;
    };
    let global = scope.get_current_context().global(scope);
    let op_res = {
        v8::tc_scope!(let tc, scope);
        cookie_op.call(tc, global.into(), &[url_v8.into()])
    };
    let Some(Ok(cookie_promise)) = op_res.map(v8::Local::<v8::Promise>::try_from) else {
        resolve_deferred(scope, deferred, response.into());
        return;
    };

    let data = v8::Array::new_with_elements(scope, &[deferred.into(), response.into()]);
    let Some(on_cookies) = v8::Function::builder(on_cookie_sync_ok_cb)
        .length(1)
        .data(data.into())
        .build(scope)
    else {
        resolve_deferred(scope, deferred, response.into());
        return;
    };
    let Some(on_err) = v8::Function::builder(on_cookie_sync_err_cb)
        .length(1)
        .data(data.into())
        .build(scope)
    else {
        resolve_deferred(scope, deferred, response.into());
        return;
    };
    let _ = cookie_promise.then2(scope, on_cookies, on_err);
}

fn on_cookie_sync_ok_cb<'s>(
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
    let Some(response) = data.get_index(scope, 1) else {
        return;
    };

    if args.get(0).is_string() {
        let cookie_str = args.get(0).to_rust_string_lossy(scope);
        if !cookie_str.is_empty() {
            merge_cookies_into_js_jar(scope, &cookie_str);
        }
    }
    resolve_deferred(scope, deferred, response);
}

fn on_cookie_sync_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let (Some(Ok(deferred)), Some(response)) = (
        data.get_index(scope, 0)
            .map(v8::Local::<v8::Array>::try_from),
        data.get_index(scope, 1),
    ) {
        resolve_deferred(scope, deferred, response);
    }
}

fn merge_cookies_into_js_jar(scope: &mut v8::PinScope, cookie_str: &str) {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let jar = match get_prop(tc, global, "__jsCookies")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        Some(obj) => obj,
        None => {
            let fresh =
                v8::Object::with_prototype_and_properties(tc, v8::null(tc).into(), &[], &[]);
            if let Some(k) = v8_str(tc, "__jsCookies") {
                let _ = global.define_own_property(
                    tc,
                    k.into(),
                    fresh.into(),
                    v8::PropertyAttribute::DONT_ENUM,
                );
            }
            fresh
        }
    };
    for pair in cookie_str.split(';') {
        let Some((raw_k, raw_v)) = pair.split_once('=') else {
            continue;
        };
        let k = raw_k.trim();
        let v = raw_v.trim();
        if k.is_empty() {
            continue;
        }
        if let (Some(ks), Some(vs)) = (v8_str(tc, k), v8_str(tc, v)) {
            let _ = jar.set(tc, ks.into(), vs.into());
        }
    }
}
