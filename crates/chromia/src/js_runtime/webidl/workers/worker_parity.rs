//! Dedicated & Shared Worker global prototype placement parity.
//!
//! Moves `WindowOrWorkerGlobalScope` mixin members (`fetch`, `setTimeout`,
//! `clearTimeout`, `setInterval`, `clearInterval`, `queueMicrotask`, `atob`,
//! `btoa`, `structuredClone`, `createImageBitmap`, `performance`, `caches`,
//! `crypto`, `indexedDB`) from own keys on `self` onto
//! `WorkerGlobalScope.prototype`, and removes redundant own `EventTarget`
//! methods and own `navigator` on `self` so Worker prototype chains match
//! Chrome 160.
//!
//! Profile locale isolation for `Intl.{DisplayNames, ListFormat, Segmenter,
//! DurationFormat, DateTimeFormat, NumberFormat}` and `{Number, BigInt, Array,
//! %TypedArray%}.prototype.toLocaleString` is applied automatically in every
//! Worker realm by `intl_date::install(scope, true)` during `install_wave9`
//! (backed by the profile seeded onto `StealthState` in `create_worker_runtime`).

use crate::js_runtime::webidl::builder::{get_prop, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// `WindowOrWorkerGlobalScope` mixin properties exposed on
/// `WorkerGlobalScope.prototype` in Chrome rather than as own keys of `self`.
const WGS_PROTO_PROPS: &[&str] = &[
    "fetch",
    "setTimeout",
    "clearTimeout",
    "setInterval",
    "clearInterval",
    "queueMicrotask",
    "atob",
    "btoa",
    "structuredClone",
    "createImageBitmap",
    "performance",
    "caches",
    "crypto",
    "indexedDB",
];

/// `EventTarget.prototype` methods that should not be shadowed as own keys on `self`.
const EVENT_TARGET_PROTO_PROPS: &[&str] =
    &["addEventListener", "removeEventListener", "dispatchEvent"];

/// Move `WindowOrWorkerGlobalScope` own keys onto `WorkerGlobalScope.prototype`
/// and remove redundant own `EventTarget` methods / `navigator` on `self`.
pub(super) fn normalize_worker_global_properties(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(wgs_proto) = WebIdlStore::get_prototype(scope, InterfaceId::WorkerGlobalScope) else {
        return;
    };

    let obj_ctor =
        get_prop(scope, global, "Object").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let get_desc = obj_ctor
        .and_then(|o| get_prop(scope, o, "getOwnPropertyDescriptor"))
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let def_prop = obj_ctor
        .and_then(|o| get_prop(scope, o, "defineProperty"))
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());

    if let (Some(obj_o), Some(get_d), Some(def_p)) = (obj_ctor, get_desc, def_prop) {
        for &prop in WGS_PROTO_PROPS {
            let Some(k) = v8_str(scope, prop) else {
                continue;
            };
            if global.has_own_property(scope, k.into()) != Some(true) {
                continue;
            }
            v8::tc_scope!(let tc, scope);
            if let Some(desc) = get_d.call(tc, obj_o.into(), &[global.into(), k.into()])
                && desc.is_object()
            {
                let _ = def_p.call(tc, obj_o.into(), &[wgs_proto.into(), k.into(), desc]);
                let _ = global.delete(tc, k.into());
            }
        }
    }

    for &prop in EVENT_TARGET_PROTO_PROPS.iter().chain(["navigator"].iter()) {
        if let Some(k) = v8_str(scope, prop)
            && global.has_own_property(scope, k.into()) == Some(true)
        {
            let _ = global.delete(scope, k.into());
        }
    }
}
