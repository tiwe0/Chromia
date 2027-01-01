//! Wave 9 Slice A: Native V8 `Window`, `WindowProperties`, `Screen`,
//! `ScreenOrientation`, `VisualViewport`, `BarProp`, `External`, `chrome`,
//! Window globals/metrics/scroll/dialogs, `Error.prepareStackTrace`,
//! `CSS.supports`, `EventCounts`, and Window-level Web APIs (`425..=453`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC cycles.
//! - All per-realm singletons (`screen`, `visualViewport`, `barprops`,
//!   `external`, `trustedTypes`, `scheduler`, `documentPictureInPicture`) and
//!   scroll/event-handler state live in `v8::Private` slots traced by V8 GC.
//! - All profile-dependent values read `StealthState` lazily at call time so
//!   V8 startup snapshots never bake stale defaults.

mod apis;
mod globals;
mod notifications;
mod payments;
mod screen_viewport;
mod trusted_types;
mod window_apis;
mod window_chrome;
mod window_props;
mod window_proxy;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, define_on_global, delete_private, get_private, get_prop,
    install_template_on_global, set_private, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::{DeviceClass, StealthProfile};
use deno_core::{JsRuntime, v8};

pub use apis::new_pressure_record;
pub use window_apis::new_event_counts;

pub(crate) const PRIV_WIN_TOP: &str = "__chromia_win_top__";
pub(crate) const PRIV_WIN_PARENT: &str = "__chromia_win_parent__";
pub(crate) const PRIV_WIN_FRAME_ELEMENT: &str = "__chromia_win_frame_el__";
const PRIV_WIN_SCROLL_X: &str = "__chromia_win_scroll_x__";
const PRIV_WIN_SCROLL_Y: &str = "__chromia_win_scroll_y__";
const PRIV_WIN_NAME: &str = "__chromia_win_name__";
const PRIV_WIN_STATUS: &str = "__chromia_win_status__";

/// Snapshot of stealth/context flags read directly from `OpState` (`StealthState`).
#[derive(Debug, Clone, Copy)]
pub(super) struct StealthFlags {
    pub is_secure: bool,
    pub cross_origin_isolated: bool,
    pub is_ios: bool,
    pub is_firefox: bool,
    pub is_macos: bool,
}

pub(super) fn read_stealth_flags(scope: &v8::PinScope) -> StealthFlags {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    if let Some(st) = op_state.try_borrow::<StealthState>() {
        let (is_ios, is_firefox, is_macos) = match &st.profile {
            Some(p) => (
                matches!(p.device_class, DeviceClass::MobileIOS),
                p.user_agent.contains("Firefox/"),
                p.os_name == "macOS",
            ),
            None => (false, false, false),
        };
        StealthFlags {
            is_secure: st.is_secure_context,
            cross_origin_isolated: st.cross_origin_isolated,
            is_ios,
            is_firefox,
            is_macos,
        }
    } else {
        StealthFlags {
            is_secure: true,
            cross_origin_isolated: false,
            is_ios: false,
            is_firefox: false,
            is_macos: false,
        }
    }
}

pub(super) fn read_profile_i32(
    scope: &v8::PinScope,
    f: impl FnOnce(&StealthProfile) -> i32,
    default: i32,
) -> i32 {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(f)
        .unwrap_or(default)
}

pub(super) fn read_profile_f64(
    scope: &v8::PinScope,
    f: impl FnOnce(&StealthProfile) -> f64,
    default: f64,
) -> f64 {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(f)
        .unwrap_or(default)
}

pub(super) fn is_worker_realm(scope: &v8::PinScope) -> bool {
    WebIdlStore::get_template(scope, InterfaceId::Window).is_none()
}

pub(super) fn define_global_fn(
    scope: &mut v8::PinScope,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let global = scope.get_current_context().global(scope);
    let Some(func) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(key) = v8_str(scope, name) else {
        return;
    };
    func.set_name(key);
    let _ = global.define_own_property(scope, key.into(), func.into(), v8::PropertyAttribute::NONE);
}

pub(super) fn define_global_getter(
    scope: &mut v8::PinScope,
    prop_name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    configurable: bool,
) {
    let Some(getter) = v8::Function::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, &format!("get {prop_name}")) {
        getter.set_name(gname);
    }
    let Some(key) = v8_str(scope, prop_name) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(configurable);
    let _ = global.define_property(scope, key.into(), &desc);
}

pub(super) fn define_global_accessor(
    scope: &mut v8::PinScope,
    prop_name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    set_cb: impl v8::MapFnTo<v8::FunctionCallback>,
    enumerable: bool,
) {
    let Some(getter) = v8::Function::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(setter) = v8::Function::builder(set_cb)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, &format!("get {prop_name}")) {
        getter.set_name(gname);
    }
    if let Some(sname) = v8_str(scope, &format!("set {prop_name}")) {
        setter.set_name(sname);
    }
    let Some(key) = v8_str(scope, prop_name) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let mut desc = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
    desc.set_enumerable(enumerable);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
}

pub(super) fn set_method(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let (Some(k), Some(f)) = (
        v8_str(scope, name),
        v8::Function::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        f.set_name(k);
        let _ = obj.set(scope, k.into(), f.into());
    }
}

pub(super) fn make_resolved<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.resolve(scope, val);
    Some(resolver.get_promise(scope))
}

pub(super) fn make_rejected_dom_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let err: v8::Local<v8::Value> = if let Some(ex) = new_dom_exception(scope, msg, name) {
        ex.into()
    } else {
        let s = v8_str(scope, &format!("{name}: {msg}"))?;
        v8::Exception::error(scope, s)
    };
    let resolver = v8::PromiseResolver::new(scope)?;
    let _ = resolver.reject(scope, err);
    Some(resolver.get_promise(scope))
}

pub(super) fn get_handler_slot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    slot: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(val) = get_private(scope, this, slot)
        && val.is_function()
    {
        return val;
    }
    v8::null(scope).into()
}

pub(super) fn set_handler_slot(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    slot: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_function() {
        set_private(scope, this, slot, val);
    } else {
        delete_private(scope, this, slot);
    }
}

pub(crate) fn get_scroll_xy(scope: &mut v8::PinScope) -> (f64, f64) {
    let global = scope.get_current_context().global(scope);
    let x = get_private(scope, global, PRIV_WIN_SCROLL_X)
        .filter(|v| v.is_number())
        .and_then(|v| v.number_value(scope))
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    let y = get_private(scope, global, PRIV_WIN_SCROLL_Y)
        .filter(|v| v.is_number())
        .and_then(|v| v.number_value(scope))
        .filter(|n| n.is_finite())
        .unwrap_or(0.0);
    (x, y)
}

pub(crate) fn set_scroll_xy(scope: &mut v8::PinScope, x: f64, y: f64) {
    let global = scope.get_current_context().global(scope);
    let vx = v8::Number::new(scope, if x.is_finite() { x.max(0.0) } else { 0.0 });
    let vy = v8::Number::new(scope, if y.is_finite() { y.max(0.0) } else { 0.0 });
    set_private(scope, global, PRIV_WIN_SCROLL_X, vx.into());
    set_private(scope, global, PRIV_WIN_SCROLL_Y, vy.into());
}

/// Wire the Chrome-148 `Window` prototype chain in the current realm:
/// `window -> Window.prototype -> WindowProperties -> EventTarget.prototype -> Object.prototype`.
pub(super) fn wire_window_prototype_chain(scope: &mut v8::PinScope) {
    let Some(win_proto) = WebIdlStore::get_prototype(scope, InterfaceId::Window) else {
        return;
    };
    let Some(et_proto) = WebIdlStore::get_prototype(scope, InterfaceId::EventTarget) else {
        return;
    };
    let current_parent = win_proto
        .get_prototype(scope)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    let already_wired = current_parent.is_some_and(|p| {
        let sym = v8::Symbol::get_to_string_tag(scope);
        p.get(scope, sym.into())
            .filter(|v| v.is_string())
            .is_some_and(|v| v.to_rust_string_lossy(scope) == "WindowProperties")
    });
    if !already_wired {
        if let Some(win_props) = window_chrome::create_window_properties_object(scope, et_proto) {
            let _ = win_proto.set_prototype(scope, win_props.into());
        } else {
            let win_props =
                v8::Object::with_prototype_and_properties(scope, et_proto.into(), &[], &[]);
            let tag_sym = v8::Symbol::get_to_string_tag(scope);
            if let Some(tag_val) = v8_str(scope, "WindowProperties") {
                let _ = win_props.define_own_property(
                    scope,
                    tag_sym.into(),
                    tag_val.into(),
                    v8::PropertyAttribute::READ_ONLY | v8::PropertyAttribute::DONT_ENUM,
                );
            }
            let _ = win_proto.set_prototype(scope, win_props.into());
        }
    }

    let global = scope.get_current_context().global(scope);
    let _ = global.set_prototype(scope, win_proto.into());

    // Chrome exposes `addEventListener`, `removeEventListener`, and
    // `dispatchEvent` via `EventTarget.prototype` inheritance rather than as
    // own properties on `window`.
    for method in ["addEventListener", "removeEventListener", "dispatchEvent"] {
        if let Some(k) = v8_str(scope, method)
            && global.has_own_property(scope, k.into()) == Some(true)
        {
            let _ = global.delete(scope, k.into());
        }
    }
}

fn install_window_interface(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Window)
        .inherit(InterfaceId::EventTarget)
        .constant_u32("TEMPORARY", 0)
        .constant_u32("PERSISTENT", 1)
        .finish();
    wire_window_prototype_chain(scope);
}

fn window_env_context_hook(scope: &mut v8::PinScope) {
    let is_worker = is_worker_realm(scope);
    globals::install_shared_context(scope);
    apis::install_shared_context(scope);
    trusted_types::install_context(scope);
    if !is_worker {
        wire_window_prototype_chain(scope);
        screen_viewport::install_window_singletons(scope);
        window_apis::install_doc_pip_singleton(scope);
        globals::install_window_context(scope);
        window_props::install_window_context(scope);
        window_proxy::install_window_proxy_context(scope);
    }
    let flags = read_stealth_flags(scope);
    apply_secure_context(scope, flags.is_secure);
}

/// Install ONLY the core Wave 9 Slice A interfaces (`Window`, `Screen`,
/// `ScreenOrientation`, `VisualViewport`, `BarProp`, `External`) and context
/// globals/accessors when `LazyGroup::WindowExtras` defers the 20 auxiliary
/// Window API templates (`Notification`, `PaymentRequest*`, `Trusted*`,
/// `Scheduler`, `ReportingObserver`, `Pressure*`, `IdleDetector`,
/// `DocumentPictureInPicture`, `InputDeviceCapabilities`, `EventCounts`,
/// `EyeDropper`, `ViewTransition`).
pub(crate) fn install_core_only(scope: &mut v8::PinScope, is_worker: bool) {
    if !is_worker {
        install_window_interface(scope);
        screen_viewport::install_templates(scope);
        crate::js_runtime::webidl::register_cross_tab_window_msg_handler(
            scope,
            window_proxy::deliver_cross_tab_window_message,
        );
    }

    window_env_context_hook(scope);
    WebIdlStore::register_context_hook(scope, window_env_context_hook);
}

/// Materialize the deferred Wave 9 Slice A auxiliary templates on demand.
pub(crate) fn install_extras_templates(scope: &mut v8::PinScope, is_worker: bool) {
    apis::install_shared_templates(scope);
    trusted_types::install_templates(scope);
    notifications::install_templates(scope, is_worker);
    if !is_worker {
        window_apis::install_templates(scope);
        payments::install_templates(scope);
    }
}

/// Apply iOS `PaymentRequest.prototype.hasEnrolledInstrument` pruning once
/// `WindowExtras` templates exist in the current context.
pub(crate) fn apply_ios_payment_request_pruning(scope: &mut v8::PinScope) {
    let flags = read_stealth_flags(scope);
    if flags.is_ios
        && flags.is_secure
        && let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::PaymentRequest)
        && let Some(k) = v8_str(scope, "hasEnrolledInstrument")
    {
        let _ = proto.delete(scope, k.into());
    }
}

/// Install Wave 9 Slice A interfaces (`425..=453`) & globals into the current realm.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    apis::install_shared_templates(scope);
    trusted_types::install_templates(scope);
    notifications::install_templates(scope, is_worker);
    if !is_worker {
        install_window_interface(scope);
        screen_viewport::install_templates(scope);
        window_apis::install_templates(scope);
        payments::install_templates(scope);
        crate::js_runtime::webidl::register_cross_tab_window_msg_handler(
            scope,
            window_proxy::deliver_cross_tab_window_message,
        );
    }

    window_env_context_hook(scope);
    WebIdlStore::register_context_hook(scope, window_env_context_hook);
}

/// Apply `[SecureContext]`, COI, Firefox, macOS, and MobileIOS gating for all
/// Wave 9 Slice A interfaces and globals.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    let is_worker = is_worker_realm(scope);
    let flags = read_stealth_flags(scope);
    let global = scope.get_current_context().global(scope);
    let extras_lazy = crate::js_runtime::webidl::lazy::is_group_managed(
        scope,
        crate::js_runtime::webidl::lazy::LazyGroup::WindowExtras,
    );

    if !extras_lazy {
        for id in [
            InterfaceId::PressureObserver,
            InterfaceId::PressureRecord,
            InterfaceId::IdleDetector,
        ] {
            let expose = is_secure && !(id == InterfaceId::IdleDetector && flags.is_ios);
            if expose {
                let _ = install_template_on_global(scope, id);
            } else if let Some(k) = v8_str(scope, id.name()) {
                let _ = global.delete(scope, k.into());
            }
        }
    }

    globals::apply_sab_coi_gate(scope, flags.cross_origin_isolated);
    if is_worker {
        return;
    }

    if !extras_lazy {
        for id in [
            InterfaceId::DocumentPictureInPicture,
            InterfaceId::EyeDropper,
            InterfaceId::PaymentRequest,
            InterfaceId::PaymentResponse,
            InterfaceId::PaymentRequestUpdateEvent,
            InterfaceId::PaymentMethodChangeEvent,
        ] {
            let expose = is_secure && !(id == InterfaceId::EyeDropper && flags.is_ios);
            if expose {
                let _ = install_template_on_global(scope, id);
            } else if let Some(k) = v8_str(scope, id.name()) {
                let _ = global.delete(scope, k.into());
            }
        }
    }
    if is_secure {
        window_apis::install_doc_pip_singleton(scope);
        if flags.is_ios
            && (!extras_lazy
                || WebIdlStore::get_template(scope, InterfaceId::PaymentRequest).is_some())
            && let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::PaymentRequest)
            && let Some(k) = v8_str(scope, "hasEnrolledInstrument")
        {
            let _ = proto.delete(scope, k.into());
        }
    } else if let Some(k) = v8_str(scope, "documentPictureInPicture") {
        let _ = global.delete(scope, k.into());
    }

    window_props::apply_profile_globals(scope, flags, is_secure);
}

/// Reset transient per-document Wave 9 Slice A state on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_WIN_SCROLL_X);
    delete_private(scope, global, PRIV_WIN_SCROLL_Y);
    delete_private(scope, global, PRIV_WIN_NAME);
    delete_private(scope, global, PRIV_WIN_STATUS);

    window_apis::reset_for_reuse(scope);
    trusted_types::reset_for_reuse(scope);
    screen_viewport::reset_for_reuse(scope);
    window_proxy::reset_for_reuse(scope);
    window_chrome::reset_for_reuse(scope);

    let flags = read_stealth_flags(scope);
    apply_secure_context(scope, flags.is_secure);

    if !is_worker_realm(scope)
        && let Some(ctor) = WebIdlStore::get_constructor(scope, InterfaceId::Window)
        && get_prop(scope, global, "Window").is_none_or(|v| v.is_undefined())
    {
        define_on_global(scope, "Window", ctor.into());
    }
}
