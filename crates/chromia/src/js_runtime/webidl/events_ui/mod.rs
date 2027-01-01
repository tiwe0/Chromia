//! Native V8 UI & DOM `Event` subclasses (Wave 5, retiring `event_bootstrap.js`).
//!
//! Decomposed into cohesive submodules (all strictly ≤ 800 lines, zero `unsafe`,
//! zero `#[allow(`, zero instance-held `v8::Global` GC-cycle roots):
//! - `shared.rs`: V8 private-slot helpers, exception-preserving `EventInit` and
//!   `EventModifierInit` parsers, WebIDL target/sequence validators.
//! - `worker_events.rs`: `[Exposed=(Window,Worker)]` events (`ProgressEvent`,
//!   `CloseEvent`, `SecurityPolicyViolationEvent`).
//! - `ui_mouse.rs`: `[Exposed=Window]` `UIEvent`, `MouseEvent`.
//! - `pointer_wheel_drag.rs`: `[Exposed=Window]` `PointerEvent`, `WheelEvent`,
//!   `DragEvent`.
//! - `keyboard_input.rs`: `[Exposed=Window]` `KeyboardEvent`, `InputEvent`,
//!   `FocusEvent`, `CompositionEvent`.
//! - `touch.rs`: `[Exposed=Window]` `Touch`, `TouchList`, `TouchEvent`.
//! - `dom_events.rs`: `[Exposed=Window]` `AnimationEvent`, `TransitionEvent`,
//!   `ClipboardEvent`, `HashChangeEvent`, `PopStateEvent`, `PageTransitionEvent`,
//!   `SubmitEvent`, `FormDataEvent`, `ToggleEvent`, `BeforeUnloadEvent`.
//! - `device_events.rs`: `[Exposed=Window]` `DeviceMotionEventAcceleration`,
//!   `DeviceMotionEventRotationRate`, `DeviceMotionEvent`,
//!   `DeviceOrientationEvent`.

mod device_events;
mod dom_events;
mod keyboard_input;
mod pointer_wheel_drag;
mod shared;
mod touch;
mod ui_mouse;
mod worker_events;

pub(crate) use dom_events::{new_hash_change_event, new_pop_state_event};

use crate::js_runtime::webidl::builder::{install_template_on_global, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const SECURE_DEVICE_EVENT_IDS: &[InterfaceId] = &[
    InterfaceId::DeviceMotionEvent,
    InterfaceId::DeviceMotionEventAcceleration,
    InterfaceId::DeviceMotionEventRotationRate,
    InterfaceId::DeviceOrientationEvent,
];

/// Install native Wave 5 UI & DOM `Event` subclasses into the current realm.
///
/// `[Exposed=(Window,Worker)]` interfaces (`ProgressEvent`, `CloseEvent`,
/// `SecurityPolicyViolationEvent`) are installed in both Window and Worker
/// realms. All `[Exposed=Window]`-only interfaces are skipped when `is_worker`
/// is `true` so they never leak into `DedicatedWorkerGlobalScope`.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    worker_events::install(scope);
    if is_worker {
        return;
    }
    ui_mouse::install(scope);
    pointer_wheel_drag::install(scope);
    keyboard_input::install(scope);
    touch::install(scope);
    dom_events::install(scope);
    device_events::install(scope);
}

/// Apply `[SecureContext]` gating for the 4 Window-only device sensor event
/// interfaces (`DeviceMotionEvent`, `DeviceMotionEventAcceleration`,
/// `DeviceMotionEventRotationRate`, `DeviceOrientationEvent`) per Chrome 148.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    if !WebIdlStore::is_registered(scope, InterfaceId::DeviceMotionEvent) {
        return;
    }
    if is_secure {
        for &id in SECURE_DEVICE_EVENT_IDS {
            install_template_on_global(scope, id);
        }
        return;
    }
    let global = scope.get_current_context().global(scope);
    for &id in SECURE_DEVICE_EVENT_IDS {
        if let Some(k) = v8_str(scope, id.name()) {
            let _ = global.delete(scope, k.into());
        }
    }
}
