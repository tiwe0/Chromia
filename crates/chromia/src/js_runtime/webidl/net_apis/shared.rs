//! Shared helpers, captured `Deno.core.ops` bridge, per-isolate pure-POD
//! registry, native event dispatchers, URL/origin resolution, and XHR body
//! serialization for Wave 6 `webidl::net_apis`.
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Pristine `Deno.core.ops.op_*` are captured into `v8::Private` slots on
//!   `globalThis` during `install` (before `cleanup_bootstrap.js` deletes `Deno`)
//!   and inherited into child iframe realms from the entered context.
//! - Every `get_private` call filters out `undefined`.

use std::collections::HashMap;

use deno_core::v8;

use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_dom_exception, v8_str,
};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::form_data::{self, FormDataData};
use crate::js_runtime::webidl::navigation;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Hard cap for serialized XHR request bodies (64 MiB).
pub(super) const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;

/// Hard cap for incoming/outgoing WebSocket frames & SSE events (16 MiB).
pub(super) const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

// Captured `Deno.core` private-slot keys on `globalThis`.
pub(super) const PRIV_OP_WS_SEND: &str = "__bo_net_op_ws_send__";
pub(super) const PRIV_OP_WS_CLOSE: &str = "__bo_net_op_ws_close__";

const CAPTURED_OPS: &[(&str, &str)] = &[
    ("op_ws_send", PRIV_OP_WS_SEND),
    ("op_ws_close", PRIV_OP_WS_CLOSE),
];

/// Entry for a live `BroadcastChannel` held via non-owning `v8::Weak` (zero
/// GC cycles; dead entries are pruned lazily and cleared on warm reuse).
pub(super) struct BroadcastPeerEntry {
    pub origin: String,
    pub name: String,
    pub weak: v8::Weak<v8::Object>,
}

/// Per-isolate registry for Wave 6 network APIs (generation plus non-owning
/// `v8::Weak` BroadcastChannel peer handles).
pub(super) struct NetApisRegistry {
    pub generation: u64,
    pub is_worker: bool,
    pub next_bc_id: u64,
    pub bc_peers: HashMap<u64, BroadcastPeerEntry>,
}

impl NetApisRegistry {
    pub(super) fn new(is_worker: bool) -> Self {
        Self {
            generation: 0,
            is_worker,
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

/// Capture pristine `Deno.core.ops.op_*` into `v8::Private` slots on
/// `globalThis`, or inherit them from the entered context in child iframe realms
/// created after `cleanup_bootstrap.js`.
pub(super) fn capture_net_ops(scope: &mut v8::PinScope) {
    for &(op_name, priv_key) in CAPTURED_OPS {
        WebIdlStore::capture_deno_op(scope, priv_key, op_name);
    }
}

pub(super) fn get_net_op<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    priv_key: &str,
) -> Option<v8::Local<'s, v8::Function>> {
    WebIdlStore::get_captured_fn(scope, priv_key)
}

/// Call `cb` as a task (as a microtask in bare runtimes).
pub(super) fn schedule_macrotask(scope: &mut v8::PinScope, cb: v8::Local<v8::Function>) {
    if !crate::js_runtime::webidl::timers::schedule_macrotask(scope, cb) {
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
        events::fire(scope, target, ev);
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
        events::fire(tc, target, ev_obj);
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
    if !last_event_id.is_empty()
        && let (Some(k), Some(v)) = (v8_str(scope, "lastEventId"), v8_str(scope, last_event_id))
    {
        let _ = init.set(scope, k.into(), v.into());
    }
    v8::tc_scope!(let tc, scope);
    if let Some(ev_obj) = ctor.new_instance(tc, &[et.into(), init.into()]) {
        events::fire(tc, target, ev_obj);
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
        events::fire(tc, target, ev_obj);
    }
}

// ---------------------------------------------------------------------------
// Location / URL / Origin helpers
// ---------------------------------------------------------------------------

/// The origin of the document or worker, `""` if it has none.
pub(super) fn current_origin(scope: &mut v8::PinScope) -> String {
    let origin = navigation::origin(scope);
    if origin.is_tuple() {
        origin.ascii_serialization()
    } else {
        String::new()
    }
}

pub(super) fn url_origin_string(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) => {
            let o = u.origin().ascii_serialization();
            if o == "null" { String::new() } else { o }
        }
        Err(_) => String::new(),
    }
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

/// The `Content-Type` of a body, and whether it counts more than one that the script
/// has set (true only for `FormData`).
type BodyType = (String, bool);

/// Serialize an XHR `send(body)` argument, plus its type if it has one.
pub(super) fn serialize_xhr_body(
    scope: &mut v8::PinScope,
    body_val: v8::Local<v8::Value>,
) -> Result<(Vec<u8>, Option<BodyType>), ()> {
    if body_val.is_undefined() || body_val.is_null() {
        return Ok((Vec::new(), None));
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
            s.into_bytes(),
            Some(("text/plain;charset=UTF-8".to_string(), false)),
        ));
    }
    if let Some(bytes) = copy_buffer_source_bytes(scope, body_val, MAX_BODY_BYTES)? {
        return Ok((bytes, None));
    }
    if WebIdlStore::is_instance(scope, body_val, InterfaceId::FormData)
        && let Ok(fd_obj) = v8::Local::<v8::Object>::try_from(body_val)
    {
        let entries = WebIdlStore::clone_rc::<FormDataData>(scope, body_val, InterfaceId::FormData)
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
        return Ok((bytes, Some((content_type, true))));
    }
    if WebIdlStore::is_instance(scope, body_val, InterfaceId::UrlSearchParams) {
        let s = body_val
            .to_string(scope)
            .ok_or(())?
            .to_rust_string_lossy(scope);
        return Ok((
            s.into_bytes(),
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
        let ct = if mime.is_empty() {
            None
        } else {
            Some((mime, false))
        };
        return Ok((bytes, ct));
    }
    if WebIdlStore::is_instance(scope, body_val, InterfaceId::Document)
        && let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(body_val)
    {
        let html = get_prop(scope, doc_obj, "documentElement")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|el| get_prop(scope, el, "outerHTML"))
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        return Ok((
            html.into_bytes(),
            Some(("text/html;charset=UTF-8".to_string(), false)),
        ));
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
        rs.into_bytes(),
        Some(("text/plain;charset=UTF-8".to_string(), false)),
    ))
}
