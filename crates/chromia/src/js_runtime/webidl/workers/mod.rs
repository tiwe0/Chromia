//! Wave 9 Slice D: Native V8 `Worker`, `SharedWorker`, `WorkerGlobalScope`,
//! `DedicatedWorkerGlobalScope`, `SharedWorkerGlobalScope`, `WorkerLocation`,
//! `ServiceWorker`, `ServiceWorkerContainer`, and `ServiceWorkerRegistration`
//! (`InterfaceId 501..=509`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Captured pristine `Deno.core` ops (`WebIdlStore::capture_deno_op` /
//!   `capture_deno_core_fn`) allow full Worker / SharedWorker / `importScripts`
//!   operation after `cleanup_bootstrap.js` removes `globalThis.Deno`.
//! - Wire serialization delegates directly to
//!   `clone_encoding::{serialize_wire_envelope, deserialize_wire_envelope}` —
//!   zero JS `_chromia.serializeForWire` or `__bo_wire_*` bridge hooks.
//! - Zero ref'ed timers at `install()` time; worker message pumps start only
//!   when a real worker thread executes `install_worker_realm()` or a parent
//!   spawns a `Worker`/`SharedWorker` (with 250ms idle grace-unref and
//!   warm-reuse generation guards).

mod parent_pump;
mod parent_workers;
mod service_worker;
mod worker_location;
mod worker_scope;

use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, install_template_on_global, set_private,
    throw_type_error, v8_str,
};
use crate::js_runtime::webidl::clone_encoding::{
    deserialize_wire_envelope, serialize_wire_envelope,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) const OP_BLOB_FETCH_TEXT: &str = "__chromia_op_blob_fetch_text__";
pub(super) const OP_WORKER_SYNC_FETCH: &str = "__chromia_op_worker_sync_fetch__";
pub(super) const OP_WORKER_SPAWN: &str = "__chromia_op_worker_spawn__";
pub(super) const OP_WORKER_AWAIT_MSG: &str = "__chromia_op_worker_await_msg__";
pub(super) const OP_WORKER_POST: &str = "__chromia_op_worker_post__";
pub(super) const OP_WORKER_TERMINATE: &str = "__chromia_op_worker_terminate__";
pub(super) const OP_WORKER_SELF_POST: &str = "__chromia_op_worker_self_post__";
pub(super) const OP_WORKER_SELF_RECV: &str = "__chromia_op_worker_self_recv__";
pub(super) const OP_WORKER_SELF_URL: &str = "__chromia_op_worker_self_url__";
pub(super) const CORE_UNREF_OP_PROMISE: &str = "__chromia_core_unref_op_promise__";

/// Pure-POD per-isolate state tracking warm-reuse generation (so stale in-flight
/// `op_worker_await_message` continuations drop silently after page reuse) and
/// whether this isolate is a Worker realm.
#[derive(Default)]
pub(super) struct WorkerPumpState {
    pub(super) generation: u64,
    pub(super) is_worker: bool,
}

fn is_worker_realm(scope: &v8::PinScope) -> bool {
    WebIdlStore::try_clone_module_rc::<WorkerPumpState>(scope)
        .map(|rc| rc.borrow().is_worker)
        .unwrap_or_else(|| {
            WebIdlStore::get_template(scope, InterfaceId::WorkerGlobalScope).is_some()
        })
}

fn read_is_secure_context(scope: &v8::PinScope) -> bool {
    let op_state_rc = deno_core::JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<crate::js_runtime::extensions::stealth_ext::StealthState>()
        .is_none_or(|s| s.is_secure_context)
}

pub(super) fn current_pump_generation(scope: &v8::PinScope) -> u64 {
    WebIdlStore::try_clone_module_rc::<WorkerPumpState>(scope)
        .map(|rc| rc.borrow().generation)
        .unwrap_or(0)
}

pub(super) fn is_current_pump_generation(scope: &v8::PinScope, captured: f64) -> bool {
    (current_pump_generation(scope) as f64) == captured
}

// ---------------------------------------------------------------------------
// Shared event-handler slot, URL resolution, script fetch, & wire helpers
// ---------------------------------------------------------------------------

pub(super) fn get_handler_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    priv_key: &str,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, obj, priv_key).filter(|v| v.is_function()) {
        Some(f) => rv.set(f),
        None => rv.set_null(),
    }
}

pub(super) fn set_handler_slot(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    priv_key: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_function() {
        set_private(scope, obj, priv_key, val);
    } else {
        delete_private(scope, obj, priv_key);
    }
}

pub(super) fn current_location_href(scope: &mut v8::PinScope) -> String {
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    get_prop(tc, global, "location")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|l| get_prop(tc, l, "href"))
        .and_then(|v| v.to_string(tc))
        .map(|s| s.to_rust_string_lossy(tc))
        .unwrap_or_default()
}

pub(super) fn resolve_worker_url(scope: &mut v8::PinScope, raw: &str) -> String {
    if raw.starts_with("blob:") || raw.starts_with("data:") {
        return raw.to_string();
    }
    let base = current_location_href(scope);
    if !base.is_empty() && base != "about:blank" {
        if let Ok(b) = url::Url::parse(&base) {
            if let Ok(u) = b.join(raw) {
                return u.into();
            }
        }
    }
    url::Url::parse(raw)
        .map(String::from)
        .unwrap_or_else(|_| raw.to_string())
}

fn percent_decode(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn decode_base64_utf8(input: &str) -> Option<String> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        if chunk.len() >= 2 {
            out.push((chunk[0] << 2) | (chunk[1] >> 4));
        }
        if chunk.len() >= 3 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if chunk.len() == 4 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

pub(super) fn resolve_worker_script(scope: &mut v8::PinScope, url_str: &str) -> String {
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    if url_str.starts_with("blob:") {
        if let (Some(op), Some(u)) = (
            WebIdlStore::get_captured_fn(scope, OP_BLOB_FETCH_TEXT),
            v8_str(scope, url_str),
        ) {
            v8::tc_scope!(let tc, scope);
            return op
                .call(tc, recv, &[u.into()])
                .filter(|v| v.is_string())
                .map(|v| v.to_rust_string_lossy(tc))
                .unwrap_or_default();
        }
        return String::new();
    }
    if let Some(rest) = url_str.strip_prefix("data:") {
        let Some((meta, body)) = rest.split_once(',') else {
            return String::new();
        };
        let decoded = String::from_utf8_lossy(&percent_decode(body)).into_owned();
        if meta.ends_with(";base64") {
            return decode_base64_utf8(&decoded).unwrap_or_default();
        }
        return decoded;
    }
    if url_str.starts_with("http://") || url_str.starts_with("https://") {
        if let (Some(op), Some(u)) = (
            WebIdlStore::get_captured_fn(scope, OP_WORKER_SYNC_FETCH),
            v8_str(scope, url_str),
        ) {
            v8::tc_scope!(let tc, scope);
            return op
                .call(tc, recv, &[u.into()])
                .filter(|v| v.is_string())
                .map(|v| v.to_rust_string_lossy(tc))
                .unwrap_or_default();
        }
    }
    String::new()
}

/// Validate `postMessage(msg, transferOrOptions)` transferable array.
/// Returns `false` if a JS `TypeError` was thrown.
pub(super) fn validate_transfer_arg(
    scope: &mut v8::PinScope,
    transfer_arg: v8::Local<v8::Value>,
) -> bool {
    if transfer_arg.is_null_or_undefined() {
        return true;
    }
    let arr_opt: Option<v8::Local<v8::Array>> = if let Ok(a) =
        v8::Local::<v8::Array>::try_from(transfer_arg)
    {
        Some(a)
    } else if let Ok(opts) = v8::Local::<v8::Object>::try_from(transfer_arg) {
        let Ok(tv) = crate::js_runtime::webidl::builder::try_get_prop(scope, opts, "transfer")
        else {
            return false;
        };
        if tv.is_undefined() {
            None
        } else if let Ok(a) = v8::Local::<v8::Array>::try_from(tv) {
            Some(a)
        } else {
            throw_type_error(
                    scope,
                    "Failed to execute 'postMessage': Failed to read the 'transfer' property: The provided value cannot be converted to a sequence.",
                );
            return false;
        }
    } else {
        None
    };

    let Some(arr) = arr_opt else {
        return true;
    };
    for i in 0..arr.length() {
        let Some(t) = arr.get_index(scope, i) else {
            return false;
        };
        if !t.is_null() && !t.is_array_buffer() && !t.is_array_buffer_view() {
            throw_type_error(
                scope,
                "postMessage: transferable must be an ArrayBuffer or view",
            );
            return false;
        }
    }
    true
}

/// Encode `val` into `{"data":{"__bo_v8s":"<base64>"}}` for cross-thread Worker
/// IPC, propagating `DataCloneError` on non-cloneable values (`None`).
pub(super) fn serialize_wire_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<String> {
    let env = serialize_wire_envelope(scope, val)?;
    let wrapper = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "data") {
        let _ = wrapper.set(scope, k.into(), env.into());
    }
    v8::tc_scope!(let tc, scope);
    Some(
        v8::json::stringify(tc, wrapper.into())
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "{\"data\":null}".to_string()),
    )
}

/// Parse a cross-thread Worker JSON payload `{"data": ...}` and unwrap any
/// `{ __bo_v8s: "<base64>" }` wire envelope into a live V8 value.
pub(super) fn deserialize_wire_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw_json: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let rs = v8_str(scope, raw_json)?;
    let parsed = {
        v8::tc_scope!(let tc, scope);
        v8::json::parse(tc, rs)
    }?;
    let raw_data = v8::Local::<v8::Object>::try_from(parsed)
        .ok()
        .and_then(|o| get_prop(scope, o, "data"))
        .unwrap_or_else(|| v8::undefined(scope).into());
    Some(deserialize_wire_envelope(scope, raw_data))
}

fn capture_worker_ops(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::capture_deno_op(scope, OP_BLOB_FETCH_TEXT, "op_blob_fetch_text");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_SYNC_FETCH, "op_worker_sync_fetch");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_SPAWN, "op_worker_spawn");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_AWAIT_MSG, "op_worker_await_message");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_POST, "op_worker_post_to_worker");
    WebIdlStore::capture_deno_op(scope, OP_WORKER_TERMINATE, "op_worker_terminate");
    WebIdlStore::capture_deno_core_fn(scope, CORE_UNREF_OP_PROMISE, "unrefOpPromise");
    if is_worker {
        WebIdlStore::capture_deno_op(scope, OP_WORKER_SELF_POST, "op_worker_self_post");
        WebIdlStore::capture_deno_op(scope, OP_WORKER_SELF_RECV, "op_worker_self_recv");
        WebIdlStore::capture_deno_op(scope, OP_WORKER_SELF_URL, "op_worker_self_url");
    }
}

// ---------------------------------------------------------------------------
// Public Wave 9 Slice D Entry Points
// ---------------------------------------------------------------------------

/// Return (or lazily create) the realm's `[SameObject]` native
/// `ServiceWorkerContainer` singleton for `navigator.serviceWorker`.
pub fn get_or_create_service_worker_container<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    service_worker::get_or_create_service_worker_container(scope)
}

/// Install Wave 9 Slice D Worker & ServiceWorker interfaces into the current realm.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, WorkerPumpState::default) {
        rc.borrow_mut().is_worker = is_worker;
    }
    capture_worker_ops(scope, is_worker);
    parent_workers::install(scope, is_worker);
    service_worker::install(scope, is_worker);
    if is_worker {
        worker_scope::install(scope);
    }
}

/// Configure a Worker thread's global scope (`DedicatedWorkerGlobalScope` or
/// `SharedWorkerGlobalScope`), `self.location`, message pump, and (for
/// SharedWorker) `MessagePort` bridge natively in Rust — zero inline JS.
pub fn install_worker_realm(scope: &mut v8::PinScope, worker_name: &str, is_shared: bool) {
    worker_scope::install_worker_realm(scope, worker_name, is_shared);
}

/// Dispatch the initial `connect` `MessageEvent` on a `SharedWorkerGlobalScope`
/// after its user script has executed.
pub fn dispatch_shared_worker_connect(scope: &mut v8::PinScope) {
    worker_scope::dispatch_shared_worker_connect(scope);
}

/// Apply `[SecureContext]` gating for Wave 9 Slice D interfaces (`ServiceWorker`,
/// `ServiceWorkerContainer`, `ServiceWorkerRegistration`), restoring them cleanly
/// on `insecure -> secure` warm-reuse transitions.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    let is_worker = is_worker_realm(scope);
    if is_secure {
        install_template_on_global(scope, InterfaceId::ServiceWorkerRegistration);
        if !is_worker {
            install_template_on_global(scope, InterfaceId::ServiceWorker);
            install_template_on_global(scope, InterfaceId::ServiceWorkerContainer);
        }
        return;
    }
    let global = scope.get_current_context().global(scope);
    for id in [
        InterfaceId::ServiceWorker,
        InterfaceId::ServiceWorkerContainer,
        InterfaceId::ServiceWorkerRegistration,
    ] {
        if let Some(k) = v8_str(scope, id.name()) {
            let _ = global.delete(scope, k.into());
        }
    }
}

/// Reset transient per-document Wave 9 Slice D state on warm page reuse:
/// advance pump generation, drop the cached `ServiceWorkerContainer` singleton
/// (preventing cross-navigation handler/`ready` Promise leaks), and re-apply
/// `[SecureContext]` gating for the incoming navigation.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<WorkerPumpState>(scope) {
        let mut st = rc.borrow_mut();
        st.generation = st.generation.wrapping_add(1);
    }
    service_worker::clear_service_worker_container(scope);
    apply_secure_context(scope, read_is_secure_context(scope));
}
