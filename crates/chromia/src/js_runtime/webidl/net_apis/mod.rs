//! Native V8 Wave 6 Network APIs (`[Exposed=(Window,Worker)]`):
//! - `XMLHttpRequestEventTarget`, `XMLHttpRequestUpload`, `XMLHttpRequest`
//!   (async via `op_fetch` + `blob:` fast path + sync via `op_net_xhr_sync`,
//!   `responseXML` Window-only matching Chrome 148)
//! - `WebSocket` (backed by `op_ws_connect`/`op_ws_send`/`op_ws_recv`/`op_ws_close`)
//! - `EventSource` (backed by `op_sse_connect`/`op_sse_recv`/`op_sse_close`)
//! - `BroadcastChannel` (same-origin structured-clone async delivery via
//!   `webidl::clone_encoding`, with live cross-tab fan-out when bound to a
//!   [`crate::tab_context::SharedBrowserContext`])
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` cycles.
//! - Pristine `Deno.core.ops` captured into `v8::Private` on `globalThis` and
//!   inherited by child iframe realms via a registered context hook.
//! - Zero install-time timers or async ops.

mod broadcast_channel;
mod event_source;
mod shared;
mod websocket;
mod websocket_io;
mod xhr;
mod xhr_methods;
mod xhr_send;

use deno_core::v8;

use crate::js_runtime::webidl::store::WebIdlStore;
use shared::{NetApisRegistry, capture_net_ops};

fn install_net_apis_context_hook(scope: &mut v8::PinScope) {
    capture_net_ops(scope);
}

/// Capture pristine `Deno.core.ops` for Wave 6 Network APIs ahead of
/// `stealth_cleanup` purging `Deno`, without eagerly building the 6 WebIDL
/// templates (called at boot when `LazyGroup::NetApis` is deferred).
pub(crate) fn capture_ops_eager(scope: &mut v8::PinScope, is_worker: bool) {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, || NetApisRegistry::new(is_worker)) {
        rc.borrow_mut().is_worker = is_worker;
    }
    capture_net_ops(scope);
    WebIdlStore::register_context_hook(scope, install_net_apis_context_hook);
}

/// Install all 6 native Wave 6 Network API interfaces into the current realm
/// (both Window and Worker; `XMLHttpRequest.prototype.responseXML` is installed
/// on Window only, matching Chrome 148).
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    capture_ops_eager(scope, is_worker);

    xhr::install(scope, is_worker);
    websocket::install(scope);
    event_source::install(scope);
    broadcast_channel::install(scope);
}

/// Bump generation, close all active WebSocket & EventSource connections, and
/// clear all BroadcastChannel registrations on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        let mut reg = rc.borrow_mut();
        reg.generation = reg.generation.wrapping_add(1);
    }
    websocket_io::reset_for_reuse(scope);
    event_source::reset_for_reuse(scope);
    broadcast_channel::reset_for_reuse(scope);
}
