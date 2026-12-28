//! Shared helpers, captured `Deno.core.ops` bridge, per-isolate pure-POD
//! registry, native event dispatchers, URL/origin resolution, and XHR body
//! serialization for Wave 6 `webidl::net_apis`.
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Pristine `Deno.core.ops.op_*` and `Deno.core.unrefOpPromise` are captured
//!   into `v8::Private` slots on `globalThis` during `install` (before
//!   `cleanup_bootstrap.js` deletes `Deno`) and inherited into child iframe
//!   realms from the entered context.
//! - Every `get_private` call filters out `undefined`.

use std::collections::{HashMap, HashSet};

use base64::Engine as _;
use deno_core::v8;

use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_dom_exception, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::form_data::{self, FormDataData};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Hard cap for serialized XHR request bodies (64 MiB).
pub(super) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Hard cap for incoming/outgoing WebSocket frames & SSE events (16 MiB).
pub(super) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Grace window (ms) before idle `op_ws_recv` / `op_sse_recv` / connect ops
/// are unref'ed so live tests settle while idle background connections never
/// pin `run_until_idle`.
pub(super) const IDLE_UNREF_GRACE_MS: i32 = 250;

// Captured `Deno.core` private-slot keys on `globalThis`.
pub(super) const PRIV_OP_FETCH: &str = "__bo_net_op_fetch__";
pub(super) const PRIV_OP_XHR_SYNC: &str = "__bo_net_op_xhr_sync__";
pub(super) const PRIV_OP_BLOB_FETCH: &str = "__bo_net_op_blob_fetch__";
pub(super) const PRIV_OP_COOKIE_GET: &str = "__bo_net_op_cookie_get__";
pub(super) const PRIV_OP_WS_CONNECT: &str = "__bo_net_op_ws_connect__";
pub(super) const PRIV_OP_WS_SEND: &str = "__bo_net_op_ws_send__";
pub(super) const PRIV_OP_WS_RECV: &str = "__bo_net_op_ws_recv__";
pub(super) const PRIV_OP_WS_CLOSE: &str = "__bo_net_op_ws_close__";
pub(super) const PRIV_OP_SSE_CONNECT: &str = "__bo_net_op_sse_connect__";
pub(super) const PRIV_OP_SSE_RECV: &str = "__bo_net_op_sse_recv__";
pub(super) const PRIV_OP_SSE_CLOSE: &str = "__bo_net_op_sse_close__";
pub(super) const PRIV_UNREF_OP: &str = "__bo_net_unref_op__";

const CAPTURED_OPS: &[(&str, &str)] = &[
    ("op_fetch", PRIV_OP_FETCH),
    ("op_net_xhr_sync", PRIV_OP_XHR_SYNC),
    ("op_blob_fetch_bytes", PRIV_OP_BLOB_FETCH),
    ("op_cookie_get", PRIV_OP_COOKIE_GET),
    ("op_ws_connect", PRIV_OP_WS_CONNECT),
    ("op_ws_send", PRIV_OP_WS_SEND),
    ("op_ws_recv", PRIV_OP_WS_RECV),
    ("op_ws_close", PRIV_OP_WS_CLOSE),
    ("op_sse_connect", PRIV_OP_SSE_CONNECT),
    ("op_sse_recv", PRIV_OP_SSE_RECV),
    ("op_sse_close", PRIV_OP_SSE_CLOSE),
];

/// Entry for a live `BroadcastChannel` held via non-owning `v8::Weak` (zero
/// GC cycles; dead entries are pruned lazily and cleared on warm reuse).
pub(super) struct BroadcastPeerEntry {
    pub origin: String,
    pub name: String,
    pub weak: v8::Weak<v8::Object>,
}

/// Per-isolate registry for Wave 6 network APIs (pure-POD IDs/generation plus
/// non-owning `v8::Weak` BroadcastChannel peer handles).
pub(super) struct NetApisRegistry {
    pub generation: u64,
    pub is_worker: bool,
    pub active_ws_ids: HashSet<i32>,
    pub active_sse_ids: HashSet<i32>,
    pub next_bc_id: u64,
    pub bc_peers: HashMap<u64, BroadcastPeerEntry>,
}

impl NetApisRegistry {
    pub(super) fn new(is_worker: bool) -> Self {
        Self {
            generation: 0,
            is_worker,
            active_ws_ids: HashSet::new(),
            active_sse_ids: HashSet::new(),
            next_bc_id: 1,
            bc_peers: HashMap::new(),
        }
    }
}

pub(super) fn current_generation(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope)
        .map(|rc| rc.borrow().generation)
        .unwrap_or(0)
}

pub(super) fn is_worker_isolate(scope: &v8::PinScope) -> bool {
    WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope)
        .map(|rc| rc.borrow().is_worker)
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Pristine Deno.core.ops capture & child-realm inheritance
// ---------------------------------------------------------------------------

/// Capture pristine `Deno.core.ops.op_*` and `Deno.core.unrefOpPromise` into
/// `v8::Private` slots on `globalThis`, or inherit them from the entered
/// context in child iframe realms created after `cleanup_bootstrap.js`.
pub(super) fn capture_net_ops(scope: &mut v8::PinScope) {
    for &(op_name, priv_key) in CAPTURED_OPS {
        WebIdlStore::capture_deno_op(scope, priv_key, op_name);
    }
    WebIdlStore::capture_deno_core_fn(scope, PRIV_UNREF_OP, "unrefOpPromise");
}

pub(super) fn get_net_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    WebIdlStore::get_captured_fn(scope, priv_key)
}

/// Unref a raw `deno_core` op Promise via captured `Deno.core.unrefOpPromise`.
pub(super) fn unref_op_promise(scope: &mut v8::PinScope, promise: v8::Local<v8::Value>) {
    if let Some(unref_fn) = get_net_op(scope, PRIV_UNREF_OP) {
        let global = scope.get_current_context().global(scope);
        v8::tc_scope!(let tc, scope);
        let _ = unref_fn.call(tc, global.into(), &[promise]);
    }
}

fn delayed_unref_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let settled = arr
        .get_index(scope, 1)
        .is_some_and(|v| v.boolean_value(scope));
    if settled {
        return;
    }
    if let Some(p) = arr.get_index(scope, 0) {
        unref_op_promise(scope, p);
    }
}

/// Schedule an unref'd background timeout via `globalThis.__bgSetTimeout`
/// (falling back to `setTimeout` if unavailable). Never keeps the event loop
/// alive on its own — ideal for grace-unref timers and XHR timeout watchdogs.
pub(super) fn schedule_bg_timeout(
    scope: &mut v8::PinScope,
    cb: v8::Local<v8::Function>,
    delay_ms: i32,
) {
    let global = scope.get_current_context().global(scope);
    let sched = get_prop(scope, global, "__bgSetTimeout")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .or_else(|| {
            get_prop(scope, global, "setTimeout")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        });
    if let Some(sched_fn) = sched {
        let ms = v8::Integer::new(scope, delay_ms);
        v8::tc_scope!(let tc, scope);
        let _ = sched_fn.call(tc, global.into(), &[cb.into(), ms.into()]);
    }
}

/// Schedule a background grace timer (`IDLE_UNREF_GRACE_MS`) that unrefs `raw_p`
/// unless `state_arr[1]` has been set to `true` (settled). Returns `state_arr`
/// so the promise settlement handler can mark `state_arr[1] = true`.
pub(super) fn arm_grace_unref<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw_p: v8::Local<'s, v8::Value>,
) -> v8::Local<'s, v8::Array> {
    let false_v = v8::Boolean::new(scope, false);
    let state_arr = v8::Array::new_with_elements(scope, &[raw_p, false_v.into()]);
    if let Some(cb) = v8::Function::builder(delayed_unref_cb)
        .length(0)
        .data(state_arr.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        schedule_bg_timeout(scope, cb, IDLE_UNREF_GRACE_MS);
    }
    state_arr
}

/// Mark a grace-unref state pair returned by [`arm_grace_unref`] as settled.
pub(super) fn mark_grace_settled(scope: &mut v8::PinScope, state_arr: v8::Local<v8::Array>) {
    let true_v = v8::Boolean::new(scope, true);
    state_arr.set_index(scope, 1, true_v.into());
}

/// Schedule a ref'd user-visible macrotask via `globalThis.setTimeout`
/// (falling back to `__bgSetTimeout` or `enqueue_microtask` in bare runtimes).
/// Using `setTimeout` ensures pending deliveries (`ws.close()` -> `onclose`,
/// `BroadcastChannel.postMessage()` -> `onmessage`, `blob:` XHR) keep the
/// event loop alive until dispatched.
pub(super) fn schedule_macrotask(
    scope: &mut v8::PinScope,
    cb: v8::Local<v8::Function>,
    delay_ms: i32,
) {
    let global = scope.get_current_context().global(scope);
    let sched = get_prop(scope, global, "setTimeout")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        .or_else(|| {
            get_prop(scope, global, "__bgSetTimeout")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        });
    if let Some(sched_fn) = sched {
        let ms = v8::Integer::new(scope, delay_ms);
        v8::tc_scope!(let tc, scope);
        let _ = sched_fn.call(tc, global.into(), &[cb.into(), ms.into()]);
    } else {
        scope.enqueue_microtask(cb);
    }
}

// ---------------------------------------------------------------------------
// Event-handler IDL attribute helpers (zero `v8::Global` cycles)
// ---------------------------------------------------------------------------

pub(super) fn get_event_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    slot: &str,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, this, slot).filter(|v| !v.is_undefined()) {
        Some(v) if v.is_object() => rv.set(v),
        _ => rv.set_null(),
    }
}

pub(super) fn set_event_handler(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    slot: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_object() {
        set_private(scope, this, slot, val);
    } else {
        delete_private(scope, this, slot);
    }
}

// ---------------------------------------------------------------------------
// Native Event / ProgressEvent / MessageEvent / CloseEvent dispatchers
// ---------------------------------------------------------------------------

pub(super) fn fire_simple_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_type: &str,
) {
    if let Some(ev) = events::new_event(scope, event_type, false, false) {
        let _ = events::dispatch_event_on(scope, target, ev);
    }
}

pub(super) fn fire_progress_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_type: &str,
    loaded: f64,
    total: f64,
    length_computable: bool,
) {
    let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::ProgressEvent) else {
        fire_simple_event(scope, target, event_type);
        return;
    };
    let Some(et) = v8_str(scope, event_type) else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "lengthComputable") {
        let b = v8::Boolean::new(scope, length_computable);
        let _ = init.set(scope, k.into(), b.into());
    }
    if let Some(k) = v8_str(scope, "loaded") {
        let n = v8::Number::new(scope, loaded);
        let _ = init.set(scope, k.into(), n.into());
    }
    if let Some(k) = v8_str(scope, "total") {
        let n = v8::Number::new(scope, total);
        let _ = init.set(scope, k.into(), n.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev_obj) = ctor.new_instance(tc, &[et.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, target, ev_obj);
    }
}

pub(super) fn fire_message_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_type: &str,
    data: v8::Local<v8::Value>,
    origin: &str,
    last_event_id: &str,
) {
    let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent) else {
        return;
    };
    let Some(et) = v8_str(scope, event_type) else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "data") {
        let _ = init.set(scope, k.into(), data);
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "origin"), v8_str(scope, origin)) {
        let _ = init.set(scope, k.into(), v.into());
    }
    if !last_event_id.is_empty() {
        if let (Some(k), Some(v)) = (v8_str(scope, "lastEventId"), v8_str(scope, last_event_id)) {
            let _ = init.set(scope, k.into(), v.into());
        }
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev_obj) = ctor.new_instance(tc, &[et.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, target, ev_obj);
    }
}

pub(super) fn fire_close_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    was_clean: bool,
    code: u16,
    reason: &str,
) {
    let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::CloseEvent) else {
        fire_simple_event(scope, target, "close");
        return;
    };
    let Some(et) = v8_str(scope, "close") else {
        return;
    };
    let init = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "wasClean") {
        let b = v8::Boolean::new(scope, was_clean);
        let _ = init.set(scope, k.into(), b.into());
    }
    if let Some(k) = v8_str(scope, "code") {
        let n = v8::Integer::new_from_unsigned(scope, u32::from(code));
        let _ = init.set(scope, k.into(), n.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "reason"), v8_str(scope, reason)) {
        let _ = init.set(scope, k.into(), v.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev_obj) = ctor.new_instance(tc, &[et.into(), init.into()]) {
        let _ = events::dispatch_event_on(tc, target, ev_obj);
    }
}

// ---------------------------------------------------------------------------
// Location / URL / Origin helpers
// ---------------------------------------------------------------------------

pub(super) fn current_location_href(scope: &mut v8::PinScope) -> Option<String> {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let loc_val = get_prop(tc, global, "location")?;
    let loc_obj = v8::Local::<v8::Object>::try_from(loc_val).ok()?;
    let href_val = get_prop(tc, loc_obj, "href")?;
    if href_val.is_undefined() || href_val.is_null() {
        return None;
    }
    let href = href_val.to_string(tc)?.to_rust_string_lossy(tc);
    if href.is_empty() || href == "about:blank" || href == "javascript:;" {
        return None;
    }
    Some(href)
}

pub(super) fn current_origin(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    if let Some(loc_val) = get_prop(tc, global, "location") {
        if let Ok(loc_obj) = v8::Local::<v8::Object>::try_from(loc_val) {
            if let Some(orig_val) = get_prop(tc, loc_obj, "origin") {
                if let Some(s) = orig_val.to_string(tc) {
                    let orig = s.to_rust_string_lossy(tc);
                    if !orig.is_empty() && orig != "null" && orig != "undefined" {
                        return orig;
                    }
                }
            }
        }
    }
    if let Some(href) = current_location_href(tc) {
        if let Ok(parsed) = url::Url::parse(&href) {
            let orig = parsed.origin().ascii_serialization();
            if orig != "null" {
                return orig;
            }
        }
    }
    String::new()
}

pub(super) fn url_origin_string(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) => {
            let o = u.origin().ascii_serialization();
            if o == "null" {
                String::new()
            } else {
                o
            }
        }
        Err(_) => String::new(),
    }
}

/// Resolve `raw_url` against the current realm's `location.href`.
pub(super) fn resolve_url_against_location(
    scope: &mut v8::PinScope,
    raw_url: &str,
) -> Result<String, String> {
    if let Ok(abs) = url::Url::parse(raw_url) {
        return Ok(abs.to_string());
    }
    if let Some(base_str) = current_location_href(scope) {
        if raw_url.is_empty() {
            return Ok(base_str);
        }
        if let Ok(base) = url::Url::parse(&base_str) {
            if let Ok(joined) = base.join(raw_url) {
                return Ok(joined.to_string());
            }
        }
    }
    Err(format!("Invalid URL '{raw_url}'"))
}

// ---------------------------------------------------------------------------
// Safe V8 buffer copying & XHR body serialization
// ---------------------------------------------------------------------------

/// Copy bytes from an `ArrayBuffer` or `ArrayBufferView` using V8 158's safe
/// `copy_contents` API.
pub(super) fn copy_buffer_source_bytes(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, ()> {
    if let Ok(ab) = v8::Local::<v8::ArrayBuffer>::try_from(val) {
        let len = ab.byte_length();
        if len > max_bytes {
            throw_dom_exception(
                scope,
                "Buffer payload exceeds maximum allowed size.",
                "QuotaExceededError",
            );
            return Err(());
        }
        let mut buf = vec![0u8; len];
        if len > 0 {
            if let Some(u8_view) = v8::Uint8Array::new(scope, ab, 0, len) {
                let copied = u8_view.copy_contents(&mut buf);
                buf.truncate(copied);
            } else {
                buf.clear();
            }
        }
        return Ok(Some(buf));
    }
    if let Ok(view) = v8::Local::<v8::ArrayBufferView>::try_from(val) {
        let len = view.byte_length();
        if len > max_bytes {
            throw_dom_exception(
                scope,
                "Buffer payload exceeds maximum allowed size.",
                "QuotaExceededError",
            );
            return Err(());
        }
        let mut buf = vec![0u8; len];
        if len > 0 {
            let copied = view.copy_contents(&mut buf);
            buf.truncate(copied);
        }
        return Ok(Some(buf));
    }
    Ok(None)
}

/// Serialize an XHR `send(body)` argument into `op_fetch`/`op_net_xhr_sync`
/// marker-prefixed wire format (`""`, `"s:<utf8>"`, or `"b:<base64>"`), plus
/// an optional auto-inferred `Content-Type` header and whether it overrides
/// user-set `Content-Type` (true only for `FormData`).
pub(super) fn serialize_xhr_body(
    scope: &mut v8::PinScope,
    body_val: v8::Local<v8::Value>,
) -> Result<(String, Option<(String, bool)>), ()> {
    if body_val.is_undefined() || body_val.is_null() {
        return Ok((String::new(), None));
    }
    if body_val.is_string() {
        let s = body_val
            .to_string(scope)
            .ok_or(())?
            .to_rust_string_lossy(scope);
        if s.len() > MAX_BODY_BYTES {
            throw_dom_exception(
                scope,
                "Request body exceeds maximum size.",
                "QuotaExceededError",
            );
            return Err(());
        }
        return Ok((
            format!("s:{s}"),
            Some(("text/plain;charset=UTF-8".to_string(), false)),
        ));
    }
    if let Some(bytes) = copy_buffer_source_bytes(scope, body_val, MAX_BODY_BYTES)? {
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        return Ok((format!("b:{b64}"), None));
    }
    if WebIdlStore::is_instance(scope, body_val, InterfaceId::FormData) {
        if let Ok(fd_obj) = v8::Local::<v8::Object>::try_from(body_val) {
            let entries =
                WebIdlStore::clone_rc::<FormDataData>(scope, body_val, InterfaceId::FormData)
                    .map(|rc| rc.borrow().entries.clone())
                    .unwrap_or_default();
            let (bytes, content_type) =
                form_data::serialize_multipart(scope, fd_obj, &entries, |s, v| {
                    blob::blob_bytes_and_type(s, v)
                });
            if bytes.len() > MAX_BODY_BYTES {
                throw_dom_exception(
                    scope,
                    "FormData body exceeds maximum size.",
                    "QuotaExceededError",
                );
                return Err(());
            }
            let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
            return Ok((format!("b:{b64}"), Some((content_type, true))));
        }
    }
    if WebIdlStore::is_instance(scope, body_val, InterfaceId::UrlSearchParams) {
        let s = body_val
            .to_string(scope)
            .ok_or(())?
            .to_rust_string_lossy(scope);
        return Ok((
            format!("s:{s}"),
            Some((
                "application/x-www-form-urlencoded;charset=UTF-8".to_string(),
                false,
            )),
        ));
    }
    if let Some((bytes, mime)) = blob::blob_bytes_and_type(scope, body_val) {
        if bytes.len() > MAX_BODY_BYTES {
            throw_dom_exception(
                scope,
                "Blob body exceeds maximum size.",
                "QuotaExceededError",
            );
            return Err(());
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let ct = if mime.is_empty() {
            None
        } else {
            Some((mime, false))
        };
        return Ok((format!("b:{b64}"), ct));
    }
    if WebIdlStore::is_instance(scope, body_val, InterfaceId::Document) {
        if let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(body_val) {
            let html = get_prop(scope, doc_obj, "documentElement")
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .and_then(|el| get_prop(scope, el, "outerHTML"))
                .and_then(|v| v.to_string(scope))
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_default();
            return Ok((
                format!("s:{html}"),
                Some(("text/html;charset=UTF-8".to_string(), false)),
            ));
        }
    }
    let Some(s) = body_val.to_string(scope) else {
        return Err(());
    };
    let rs = s.to_rust_string_lossy(scope);
    if rs.len() > MAX_BODY_BYTES {
        throw_dom_exception(
            scope,
            "Request body exceeds maximum size.",
            "QuotaExceededError",
        );
        return Err(());
    }
    Ok((
        format!("s:{rs}"),
        Some(("text/plain;charset=UTF-8".to_string(), false)),
    ))
}

/// Current high-resolution timestamp via `performance.now()`, fallback `0.0`.
pub(super) fn perf_now(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let Some(perf_val) = get_prop(tc, global, "performance") else {
        return 0.0;
    };
    let Ok(perf) = v8::Local::<v8::Object>::try_from(perf_val) else {
        return 0.0;
    };
    let Some(now_val) = get_prop(tc, perf, "now") else {
        return 0.0;
    };
    let Ok(now_fn) = v8::Local::<v8::Function>::try_from(now_val) else {
        return 0.0;
    };
    now_fn
        .call(tc, perf.into(), &[])
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0)
}

/// Record an XHR audit entry onto `globalThis._browser_oxide.__fetchLog`
/// if present (maintaining parity with `page.rs` network instrumentation).
pub(super) fn record_fetch_log(scope: &mut v8::PinScope, method: &str, url: &str, status: u16) {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let Some(bo_val) = get_prop(tc, global, "_browser_oxide") else {
        return;
    };
    let Ok(bo) = v8::Local::<v8::Object>::try_from(bo_val) else {
        return;
    };
    let Some(log_val) = get_prop(tc, bo, "__fetchLog") else {
        return;
    };
    let Ok(arr) = v8::Local::<v8::Array>::try_from(log_val) else {
        return;
    };
    let entry = v8::Object::new(tc);
    if let (Some(k), Some(v)) = (v8_str(tc, "method"), v8_str(tc, method)) {
        let _ = entry.set(tc, k.into(), v.into());
    }
    if let (Some(k), Some(v)) = (v8_str(tc, "url"), v8_str(tc, url)) {
        let _ = entry.set(tc, k.into(), v.into());
    }
    if let Some(k) = v8_str(tc, "status") {
        let n = v8::Integer::new_from_unsigned(tc, u32::from(status));
        let _ = entry.set(tc, k.into(), n.into());
    }
    let idx = arr.length();
    arr.set_index(tc, idx, entry.into());
}

/// Record an XHR timing entry onto `globalThis._browser_oxide.__perfResourceEntries`
/// if present (consumed by PerformanceResourceTiming tests and telemetry).
pub(super) fn record_perf_entry(scope: &mut v8::PinScope, url: &str, start_time: f64, size: usize) {
    let duration = (perf_now(scope) - start_time).max(0.0);
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    let Some(bo_val) = get_prop(tc, global, "_browser_oxide") else {
        return;
    };
    let Ok(bo) = v8::Local::<v8::Object>::try_from(bo_val) else {
        return;
    };
    let Some(entries_val) = get_prop(tc, bo, "__perfResourceEntries") else {
        return;
    };
    let Ok(arr) = v8::Local::<v8::Array>::try_from(entries_val) else {
        return;
    };
    let entry = v8::Object::new(tc);
    if let (Some(k), Some(v)) = (v8_str(tc, "url"), v8_str(tc, url)) {
        let _ = entry.set(tc, k.into(), v.into());
    }
    if let (Some(k), Some(v)) = (v8_str(tc, "type"), v8_str(tc, "xmlhttprequest")) {
        let _ = entry.set(tc, k.into(), v.into());
    }
    if let Some(k) = v8_str(tc, "startTime") {
        let n = v8::Number::new(tc, start_time);
        let _ = entry.set(tc, k.into(), n.into());
    }
    if let Some(k) = v8_str(tc, "duration") {
        let n = v8::Number::new(tc, duration);
        let _ = entry.set(tc, k.into(), n.into());
    }
    if let Some(k) = v8_str(tc, "size") {
        let n = v8::Number::new(tc, size as f64);
        let _ = entry.set(tc, k.into(), n.into());
    }
    let idx = arr.length();
    arr.set_index(tc, idx, entry.into());
}
