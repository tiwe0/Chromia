//! Native V8 implementations of Web Locks, Screen Wake Lock, and Window/UI
//! capability interfaces (`471..=474`, `485..=491`):
//! `LockManager`, `Lock`, `WakeLock`, `WakeLockSentinel`, `VirtualKeyboard`,
//! `DevicePosture`, `WindowControlsOverlay`, `Scheduling`,
//! `NavigatorManagedData`, `Ink`, and `NavigatorLogin`.

use super::shared::{
    event_handler_cbs, reject_dom_error, reject_type_error, resolve_undef, resolve_val,
};
use crate::js_runtime::webidl::builder::{
    make_rejected_promise, to_rust_string, try_get_opt_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::geometry::new_dom_rect;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::Cell;

const PRIV_WLS_ONRELEASE: &str = "__bo_wls_onrelease__";
const PRIV_VKB_ONGEOM: &str = "__bo_vkb_ongeom__";
const PRIV_DP_ONCHANGE: &str = "__bo_dp_onchange__";
const PRIV_WCO_ONGEOM: &str = "__bo_wco_ongeom__";
const PRIV_NMD_ONCHANGE: &str = "__bo_nmd_onchange__";

struct LockManagerState;
struct LockState {
    name: String,
    mode: String,
}
struct WakeLockState;
struct WakeLockSentinelState {
    released: Cell<bool>,
}
struct VirtualKeyboardState {
    overlays_content: Cell<bool>,
}
struct DevicePostureState;
struct WindowControlsOverlayState;
struct SchedulingState;
struct NavigatorManagedDataState;
struct InkState;
struct NavigatorLoginState;

pub(super) fn new_lock_manager<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::LockManager, LockManagerState)
}
pub(super) fn new_wake_lock<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::WakeLock, WakeLockState)
}
pub(super) fn new_virtual_keyboard<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::VirtualKeyboard,
        VirtualKeyboardState {
            overlays_content: Cell::new(false),
        },
    )
}
pub(super) fn new_device_posture<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::DevicePosture, DevicePostureState)
}
pub(super) fn new_window_controls_overlay<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::WindowControlsOverlay,
        WindowControlsOverlayState,
    )
}
pub(super) fn new_scheduling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Scheduling, SchedulingState)
}
pub(super) fn new_managed_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::NavigatorManagedData,
        NavigatorManagedDataState,
    )
}
pub(super) fn new_ink<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Ink, InkState)
}
pub(super) fn new_navigator_login<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::NavigatorLogin, NavigatorLoginState)
}

// ---------------------------------------------------------------------------
// LockManager (471) & Lock (472)
// ---------------------------------------------------------------------------

fn lm_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::LockManager) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let out = v8::Object::new(scope);
    for k in ["held", "pending"] {
        if let Some(ks) = v8_str(scope, k) {
            let a = v8::Array::new(scope, 0);
            let _ = out.set(scope, ks.into(), a.into());
        }
    }
    if let Some(p) = resolve_val(scope, out.into()) {
        rv.set(p.into());
    }
}

fn lm_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::LockManager) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 2 {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'request' on 'LockManager': 2 arguments required.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let name = {
        v8::tc_scope!(let tc, scope);
        let s = to_rust_string(tc, args.get(0));
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        s.unwrap_or_default()
    };
    let (mode, cb_val) = if args.length() >= 3 {
        let opt_val = args.get(1);
        let m = if opt_val.is_null_or_undefined() {
            "exclusive".to_string()
        } else if let Ok(opts) = v8::Local::<v8::Object>::try_from(opt_val) {
            v8::tc_scope!(let tc, scope);
            let mv = try_get_opt_string(tc, opts, "mode");
            if tc.has_caught() {
                if let Some(exc) = tc.exception() {
                    if let Some(p) = make_rejected_promise(tc, exc) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            mv.ok().flatten().unwrap_or_else(|| "exclusive".to_string())
        } else {
            if let Some(p) = reject_type_error(
                scope,
                "Failed to execute 'request' on 'LockManager': parameter 2 is not of type 'LockOptions'.",
            ) {
                rv.set(p.into());
            }
            return;
        };
        (m, args.get(2))
    } else {
        ("exclusive".to_string(), args.get(1))
    };
    if mode != "exclusive" && mode != "shared" {
        if let Some(p) = reject_type_error(
            scope,
            &format!("Failed to execute 'request' on 'LockManager': Invalid LockMode '{mode}'."),
        ) {
            rv.set(p.into());
        }
        return;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(cb_val) else {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'request' on 'LockManager': callback is not a function.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    let Some(lock) = WebIdlStore::new_instance(scope, InterfaceId::Lock, LockState { name, mode })
    else {
        return;
    };
    let Some(resolver) = v8::PromiseResolver::new(scope) else {
        return;
    };
    let promise = resolver.get_promise(scope);
    let undef = v8::undefined(scope);
    v8::tc_scope!(let tc, scope);
    match cb.call(tc, undef.into(), &[lock.into()]) {
        Some(res) => {
            let _ = resolver.resolve(tc, res);
        }
        None => {
            let exc = tc.exception().unwrap_or_else(|| v8::undefined(tc).into());
            let _ = resolver.reject(tc, exc);
        }
    }
    rv.set(promise.into());
}

fn lock_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<LockState, _>(
        scope,
        args.this().into(),
        InterfaceId::Lock,
        |st| st.name.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn lock_get_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = WebIdlStore::with_state::<LockState, _>(
        scope,
        args.this().into(),
        InterfaceId::Lock,
        |st| st.mode.clone(),
    )
    .unwrap_or_else(|| "exclusive".to_string());
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

// ---------------------------------------------------------------------------
// WakeLock (473), WakeLockSentinel (474), and Window/UI sub-interfaces
// ---------------------------------------------------------------------------

fn wl_request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::WakeLock) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() >= 1 && !args.get(0).is_undefined() {
        let kind = {
            v8::tc_scope!(let tc, scope);
            let s = to_rust_string(tc, args.get(0));
            if tc.has_caught() {
                if let Some(exc) = tc.exception() {
                    if let Some(p) = make_rejected_promise(tc, exc) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            s.unwrap_or_default()
        };
        if kind != "screen" {
            if let Some(p) = reject_type_error(
                scope,
                &format!(
                    "Failed to execute 'request' on 'WakeLock': Invalid WakeLockType '{kind}'."
                ),
            ) {
                rv.set(p.into());
            }
            return;
        }
    }
    if let Some(sentinel) = WebIdlStore::new_instance(
        scope,
        InterfaceId::WakeLockSentinel,
        WakeLockSentinelState {
            released: Cell::new(false),
        },
    ) {
        if let Some(p) = resolve_val(scope, sentinel.into()) {
            rv.set(p.into());
        }
    }
}

fn wls_get_released<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(
        WebIdlStore::with_state::<WakeLockSentinelState, _>(
            scope,
            args.this().into(),
            InterfaceId::WakeLockSentinel,
            |st| st.released.get(),
        )
        .unwrap_or(true),
    );
}
fn wls_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "screen") {
        rv.set(s.into());
    }
}
fn wls_release<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::WakeLockSentinel) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    WebIdlStore::with_state::<WakeLockSentinelState, _>(
        scope,
        args.this().into(),
        InterfaceId::WakeLockSentinel,
        |st| st.released.set(true),
    );
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

fn zero_dom_rect_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(r) = new_dom_rect(scope, 0.0, 0.0, 0.0, 0.0) {
        rv.set(r.into());
    } else {
        let obj = v8::Object::new(scope);
        for k in [
            "x", "y", "width", "height", "top", "right", "bottom", "left",
        ] {
            if let Some(ks) = v8_str(scope, k) {
                let z = v8::Number::new(scope, 0.0);
                let _ = obj.set(scope, ks.into(), z.into());
            }
        }
        rv.set(obj.into());
    }
}

fn vkb_get_overlays<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(
        WebIdlStore::with_state::<VirtualKeyboardState, _>(
            scope,
            args.this().into(),
            InterfaceId::VirtualKeyboard,
            |st| st.overlays_content.get(),
        )
        .unwrap_or(false),
    );
}
fn vkb_set_overlays<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let v = args.get(0).boolean_value(scope);
    WebIdlStore::with_state::<VirtualKeyboardState, _>(
        scope,
        args.this().into(),
        InterfaceId::VirtualKeyboard,
        |st| st.overlays_content.set(v),
    );
}
fn noop_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}
fn false_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}
fn dp_get_type<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(s, "continuous") {
        rv.set(v.into());
    }
}

fn nmd_get_managed_config<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::NavigatorManagedData) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = reject_dom_error(
        scope,
        "Managed configuration is not available.",
        "NotAllowedError",
    ) {
        rv.set(p.into());
    }
}

fn ink_request_presenter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Ink) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let obj = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "presentationArea") {
        let n = v8::null(scope);
        let _ = obj.set(scope, k.into(), n.into());
    }
    if let Some(k) = v8_str(scope, "expectedImprovement") {
        let z = v8::Integer::new(scope, 0);
        let _ = obj.set(scope, k.into(), z.into());
    }
    if let Some(p) = resolve_val(scope, obj.into()) {
        rv.set(p.into());
    }
}

fn login_set_status<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::NavigatorLogin) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'setStatus' on 'NavigatorLogin': 1 argument required.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let status = {
        v8::tc_scope!(let tc, scope);
        let s = to_rust_string(tc, args.get(0));
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        s.unwrap_or_default()
    };
    if status != "logged-in" && status != "logged-out" {
        if let Some(p) = reject_type_error(
            scope,
            &format!("Failed to execute 'setStatus' on 'NavigatorLogin': Invalid LoginStatus '{status}'."),
        ) {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = resolve_undef(scope) {
        rv.set(p.into());
    }
}

event_handler_cbs!(wls_get_onrelease, wls_set_onrelease, PRIV_WLS_ONRELEASE);
event_handler_cbs!(vkb_get_ongeom, vkb_set_ongeom, PRIV_VKB_ONGEOM);
event_handler_cbs!(dp_get_onchange, dp_set_onchange, PRIV_DP_ONCHANGE);
event_handler_cbs!(wco_get_ongeom, wco_set_ongeom, PRIV_WCO_ONGEOM);
event_handler_cbs!(nmd_get_onchange, nmd_set_onchange, PRIV_NMD_ONCHANGE);

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::LockManager)
        .method_unchecked("query", lm_query, 0)
        .method_unchecked("request", lm_request, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Lock)
        .getter("name", lock_get_name)
        .getter("mode", lock_get_mode)
        .finish();

    if is_worker {
        return;
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WakeLock)
        .method_unchecked("request", wl_request, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WakeLockSentinel)
        .inherit(InterfaceId::EventTarget)
        .getter("released", wls_get_released)
        .getter("type", wls_get_type)
        .getter_setter("onrelease", wls_get_onrelease, wls_set_onrelease)
        .method_unchecked("release", wls_release, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::VirtualKeyboard)
        .inherit(InterfaceId::EventTarget)
        .getter("boundingRect", zero_dom_rect_cb)
        .getter_setter("overlaysContent", vkb_get_overlays, vkb_set_overlays)
        .getter_setter("ongeometrychange", vkb_get_ongeom, vkb_set_ongeom)
        .method("hide", noop_cb, 0)
        .method("show", noop_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DevicePosture)
        .inherit(InterfaceId::EventTarget)
        .getter("type", dp_get_type)
        .getter_setter("onchange", dp_get_onchange, dp_set_onchange)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::WindowControlsOverlay)
        .inherit(InterfaceId::EventTarget)
        .getter("visible", false_cb)
        .getter_setter("ongeometrychange", wco_get_ongeom, wco_set_ongeom)
        .method("getTitlebarAreaRect", zero_dom_rect_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Scheduling)
        .method("isInputPending", false_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NavigatorManagedData)
        .inherit(InterfaceId::EventTarget)
        .getter_setter(
            "onmanagedconfigurationchange",
            nmd_get_onchange,
            nmd_set_onchange,
        )
        .method_unchecked("getManagedConfiguration", nmd_get_managed_config, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Ink)
        .method_unchecked("requestPresenter", ink_request_presenter, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NavigatorLogin)
        .method_unchecked("setStatus", login_set_status, 1)
        .finish();
}
