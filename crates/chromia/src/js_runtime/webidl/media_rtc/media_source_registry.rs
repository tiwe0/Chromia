//! Isolate-scoped `MediaSource` `blob:` object-URL registry and shared MSE
//! internal macrotask / trusted-event helpers.
//!
//! Strong GC-traced ownership of registered `MediaSource` objects lives in the
//! creating realm's `v8::Private` `v8::Map` (`PRIV_MS_BLOB_URLS`) until
//! `URL.revokeObjectURL` or warm reuse, while [`MediaSourceUrlRegistry`]
//! provides O(1) isolate-wide lookup and authoritative revocation.
//!
//! **V8 158.1.0 safety**: [`MediaSourceUrlRegistry`] holds `v8::Weak<v8::Object>`
//! handles and MUST be removed inside
//! [`crate::js_runtime::webidl::dispose_isolate_weak_slots`] before
//! `v8::OwnedIsolate::drop` nulls `isolate_handle`.

use std::collections::HashMap;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    clear_global_private_map, get_or_create_global_private_map, get_private, v8_str,
};
use crate::js_runtime::webidl::events::{dispatch_event_on, mark_event_trusted, new_event};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MS_BLOB_URLS: &str = "__bo_ms_blob_urls__";

/// Per-isolate weak registry mapping `blob:<origin>/<uuid>` object URLs to
/// their live `MediaSource` objects.
#[derive(Default)]
pub struct MediaSourceUrlRegistry {
    entries: HashMap<String, v8::Weak<v8::Object>>,
}

impl MediaSourceUrlRegistry {
    /// Ensure the isolate slot exists.
    pub(super) fn ensure(scope: &mut v8::PinScope) {
        if scope.get_slot::<Self>().is_none() {
            scope.set_slot(Self::default());
        }
    }
}

/// Register a `blob:` object URL pointing to `ms_obj` (`MediaSource`).
pub fn register_media_source_url(
    scope: &mut v8::PinScope,
    url: &str,
    ms_obj: v8::Local<v8::Object>,
) {
    MediaSourceUrlRegistry::ensure(scope);
    let weak = v8::Weak::new(scope, ms_obj);
    if let Some(reg) = scope.get_slot_mut::<MediaSourceUrlRegistry>() {
        reg.entries.insert(url.to_string(), weak);
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_MS_BLOB_URLS)
        && let Some(k) = v8_str(scope, url)
    {
        let _ = map.set(scope, k.into(), ms_obj.into());
    }
}

/// Resolve a `blob:` object URL back to its live `MediaSource` instance, if
/// registered and unrevoked.
pub fn lookup_media_source_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    url: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let found = scope
        .get_slot::<MediaSourceUrlRegistry>()
        .and_then(|reg| reg.entries.get(url))
        .map(|w| w.to_local(scope));
    match found {
        Some(Some(local))
            if WebIdlStore::is_instance(scope, local.into(), InterfaceId::MediaSource) =>
        {
            Some(local)
        }
        Some(_) => {
            if let Some(reg) = scope.get_slot_mut::<MediaSourceUrlRegistry>() {
                reg.entries.remove(url);
            }
            None
        }
        None => None,
    }
}

/// Revoke a `blob:` object URL from the `MediaSource` registry (silent no-op
/// if unknown; does not detach any `MediaSource` already attached to a media
/// element).
pub fn revoke_media_source_url(scope: &mut v8::PinScope, url: &str) {
    if let Some(reg) = scope.get_slot_mut::<MediaSourceUrlRegistry>() {
        reg.entries.remove(url);
    }
    let global = scope.get_current_context().global(scope);
    if let Some(v) = get_private(scope, global, PRIV_MS_BLOB_URLS)
        && let Ok(map) = v8::Local::<v8::Map>::try_from(v)
        && let Some(k) = v8_str(scope, url)
    {
        let _ = map.delete(scope, k.into());
    }
}

/// Clear all registered `MediaSource` object URLs on warm page reuse.
pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(reg) = scope.get_slot_mut::<MediaSourceUrlRegistry>() {
        reg.entries.clear();
    }
    clear_global_private_map(scope, PRIV_MS_BLOB_URLS);
}

/// Schedule a ref'd 0ms internal macrotask (falling back to a microtask only
/// in bare unit-test isolates without timers installed).
pub(super) fn schedule_mse_macrotask(
    scope: &mut v8::PinScope,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<v8::Value>,
) {
    if let Some(func) = v8::Function::builder(cb)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        && !crate::js_runtime::webidl::timers::schedule_macrotask(scope, func)
    {
        scope.enqueue_microtask(func);
    }
}

/// Construct and dispatch a trusted, non-bubbling MSE `Event(event_type)` on
/// `target` (invoking both `on<type>` handlers and `addEventListener` listeners).
pub(super) fn dispatch_trusted_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_type: &str,
) {
    if let Some(ev) = new_event(scope, event_type, false, false) {
        mark_event_trusted(scope, ev.into());
        let _ = dispatch_event_on(scope, target, ev);
    }
}
