//! Pure-Rust `fetch()` telemetry logging and `op_cookie_get` ->
//! `InternalPageState.js_cookies` synchronization after HTTP `fetch()` responses.
//!
//! Zero JS-visible globals (`_chromia`, `__jsCookies`), zero `unsafe`,
//! zero `#[allow(`, zero `v8::Global` cycles.

use std::collections::HashMap;

use super::{PRIV_OP_COOKIE_GET, resolve_deferred};
use crate::js_runtime::internal_state::{
    InternalFetchLogEntry, PerfResourceEntry, merge_js_cookies_str, push_fetch_log,
    push_perf_resource_entry,
};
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

/// Structured payload passed to [`record_fetch_telemetry`].
pub(super) struct FetchTelemetryRecord<'a> {
    pub(super) method: &'a str,
    pub(super) url: &'a str,
    pub(super) status: u16,
    pub(super) has_body: bool,
    pub(super) error: Option<&'a str>,
    pub(super) start_ms: f64,
    pub(super) body_len: usize,
    pub(super) resp_headers: &'a [(String, String)],
}

/// Record a completed or failed `fetch()` into Rust `InternalPageState`
/// (`fetch_log` and `perf_resource_entries`).
pub(super) fn record_fetch_telemetry(scope: &mut v8::PinScope, rec: FetchTelemetryRecord<'_>) {
    let duration = if rec.error.is_none() {
        Some(((perf_now(scope) - rec.start_ms).max(0.0) * 100.0).round() / 100.0)
    } else {
        None
    };
    let status_opt = (rec.status > 0).then_some(rec.status);
    let ok = match status_opt {
        Some(s) => Some((200..300).contains(&s)),
        None => rec.error.map(|_| false),
    };
    let mut header_map = HashMap::new();
    for (k, v) in rec.resp_headers {
        let lk = k.to_ascii_lowercase();
        let val: String = v.chars().take(300).collect();
        header_map.insert(lk, val);
    }

    push_fetch_log(
        scope,
        InternalFetchLogEntry {
            method: rec.method.to_ascii_uppercase(),
            url: rec.url.to_string(),
            status: status_opt,
            ok,
            has_body: rec.has_body,
            duration_ms: duration,
            error: rec.error.map(|e| e.chars().take(200).collect()),
            source: "fetch".to_string(),
            response_headers: header_map,
        },
    );

    if let Some(dur) = duration {
        push_perf_resource_entry(
            scope,
            PerfResourceEntry {
                url: rec.url.to_string(),
                entry_type: "fetch".to_string(),
                start_time: rec.start_ms,
                duration: dur,
                size: rec.body_len as f64,
            },
        );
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
/// active Rust HTTP client's jar into `InternalPageState.js_cookies`, then
/// resolve `deferred` with `response`.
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
            merge_js_cookies_str(scope, &cookie_str);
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
