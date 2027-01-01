//! Wave 9 Slice B: Native V8 `Navigator`, `WorkerNavigator`, `NavigatorUAData`,
//! `Plugin*`/`MimeType*`, `Permissions*`, `Geolocation*`, `Clipboard`,
//! `BatteryManager`, `NetworkInformation`, `UserActivation`, `Credential*`
//! (WebAuthn/FedCM), `Keyboard*`, and compact capability sub-interfaces
//! (`InterfaceId 454..=500`, 47 native interfaces).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`, zero instance-held `v8::Global` GC-cycle roots.
//! - All `[SameObject]` sub-objects live in `v8::Private` slots on the realm's
//!   `Navigator`/`WorkerNavigator` instance (traced by V8 GC).
//! - Direct Rust wiring to `cache_storage`, `webgpu`, `media_rtc`, and `workers`
//!   (zero `__bo_get_*` JS bridge hooks).
//! - Live `StealthState` reads (snapshot-safe; zero snapshot-time profile baking).

mod clipboard_battery_net_eme;
mod credentials;
mod devices;
mod keyboard;
mod locks_ui;
mod nav_gating;
mod nav_methods;
mod permissions_geo;
mod plugins;
mod shared;
mod uadata;

pub use nav_gating::apply_secure_context;
pub(crate) use nav_gating::attach_storage_bucket_manager_methods;

use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, delete_private, get_private, set_private, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::{cache_storage, media_rtc, webgpu, workers};
use deno_core::v8;
use shared::{
    DEFAULT_USER_AGENT, derive_firefox_oscpu, is_firefox, is_mobile_ios, is_worker_realm,
    read_is_secure_context, reject_type_error, resolve_val, with_profile,
};

const PRIV_GLOBAL_NAVIGATOR: &str = "__bo_global_navigator__";
const PRIV_NAV_LANGUAGES_TAG: &str = "__bo_nav_langs_tag__";
const PRIV_NAV_LANGUAGES: &str = "__bo_nav_langs__";
const PRIV_NAV_UADATA: &str = "__bo_nav_uadata__";
const PRIV_NAV_PLUGINS: &str = "__bo_nav_plugins__";
const PRIV_NAV_MIMES: &str = "__bo_nav_mimes__";
const PRIV_NAV_PERMISSIONS: &str = "__bo_nav_permissions__";
const PRIV_NAV_GEOLOCATION: &str = "__bo_nav_geolocation__";
const PRIV_NAV_CLIPBOARD: &str = "__bo_nav_clipboard__";
const PRIV_NAV_BATTERY: &str = "__bo_nav_battery__";
const PRIV_NAV_CONNECTION: &str = "__bo_nav_connection__";
const PRIV_NAV_USER_ACT: &str = "__bo_nav_user_act__";
const PRIV_NAV_LOCKS: &str = "__bo_nav_locks__";
const PRIV_NAV_WAKELOCK: &str = "__bo_nav_wakelock__";
const PRIV_NAV_CREDENTIALS: &str = "__bo_nav_credentials__";
const PRIV_NAV_KEYBOARD: &str = "__bo_nav_keyboard__";
const PRIV_NAV_VKB: &str = "__bo_nav_vkb__";
const PRIV_NAV_POSTURE: &str = "__bo_nav_posture__";
const PRIV_NAV_WCO: &str = "__bo_nav_wco__";
const PRIV_NAV_SCHEDULING: &str = "__bo_nav_scheduling__";
const PRIV_NAV_MANAGED: &str = "__bo_nav_managed__";
const PRIV_NAV_INK: &str = "__bo_nav_ink__";
const PRIV_NAV_LOGIN: &str = "__bo_nav_login__";
const PRIV_NAV_BLUETOOTH: &str = "__bo_nav_bluetooth__";
const PRIV_NAV_USB: &str = "__bo_nav_usb__";
const PRIV_NAV_HID: &str = "__bo_nav_hid__";
const PRIV_NAV_SERIAL: &str = "__bo_nav_serial__";
const PRIV_NAV_XR: &str = "__bo_nav_xr__";
pub(super) const PRIV_NAV_STORAGE_BUCKETS: &str = "__bo_nav_storage_buckets__";

const ALL_NAV_SUB_SLOTS: &[&str] = &[
    PRIV_NAV_LANGUAGES_TAG,
    PRIV_NAV_LANGUAGES,
    PRIV_NAV_UADATA,
    PRIV_NAV_PLUGINS,
    PRIV_NAV_MIMES,
    PRIV_NAV_PERMISSIONS,
    PRIV_NAV_GEOLOCATION,
    PRIV_NAV_CLIPBOARD,
    PRIV_NAV_BATTERY,
    PRIV_NAV_CONNECTION,
    PRIV_NAV_USER_ACT,
    PRIV_NAV_LOCKS,
    PRIV_NAV_WAKELOCK,
    PRIV_NAV_CREDENTIALS,
    PRIV_NAV_KEYBOARD,
    PRIV_NAV_VKB,
    PRIV_NAV_POSTURE,
    PRIV_NAV_WCO,
    PRIV_NAV_SCHEDULING,
    PRIV_NAV_MANAGED,
    PRIV_NAV_INK,
    PRIV_NAV_LOGIN,
    PRIV_NAV_BLUETOOTH,
    PRIV_NAV_USB,
    PRIV_NAV_HID,
    PRIV_NAV_SERIAL,
    PRIV_NAV_XR,
    PRIV_NAV_STORAGE_BUCKETS,
];

struct NavigatorState;
struct WorkerNavigatorState;

/// Return (or lazily create) the realm's `[SameObject]` native `Navigator` or
/// `WorkerNavigator` singleton.
pub fn get_or_create_navigator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    is_worker: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let id = if is_worker {
        InterfaceId::WorkerNavigator
    } else {
        InterfaceId::Navigator
    };
    if let Some(existing) = get_private(scope, global, PRIV_GLOBAL_NAVIGATOR)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
        && WebIdlStore::is_instance(scope, obj.into(), id)
    {
        return Some(obj);
    }
    let nav = if is_worker {
        WebIdlStore::new_instance(scope, InterfaceId::WorkerNavigator, WorkerNavigatorState)?
    } else {
        WebIdlStore::new_instance(scope, InterfaceId::Navigator, NavigatorState)?
    };
    set_private(scope, global, PRIV_GLOBAL_NAVIGATOR, nav.into());
    Some(nav)
}

fn global_get_navigator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let is_worker = is_worker_realm(scope);
    if let Some(nav) = get_or_create_navigator(scope, is_worker) {
        rv.set(nav.into());
    }
}

fn install_global_navigator_accessor(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(key) = v8_str(scope, "navigator") else {
        return;
    };
    let Some(getter) = v8::Function::builder(global_get_navigator)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, "get navigator") {
        getter.set_name(gname);
    }
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = global.define_property(scope, key.into(), &desc);
}

// ---------------------------------------------------------------------------
// Scalar Identity & Hardware Getters (live from StealthState.profile)
// ---------------------------------------------------------------------------

fn nav_get_user_agent<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ua = with_profile(s, |opt| {
        opt.filter(|p| !p.user_agent.is_empty())
            .map(|p| p.user_agent.clone())
            .unwrap_or_else(|| DEFAULT_USER_AGENT.to_string())
    });
    if let Some(v) = v8_str(s, &ua) {
        rv.set(v.into());
    }
}
fn nav_get_app_version<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ver = with_profile(s, |opt| {
        let ua = opt
            .filter(|p| !p.user_agent.is_empty())
            .map(|p| p.user_agent.as_str())
            .unwrap_or(DEFAULT_USER_AGENT);
        ua.strip_prefix("Mozilla/").unwrap_or(ua).to_string()
    });
    if let Some(v) = v8_str(s, &ver) {
        rv.set(v.into());
    }
}
fn nav_get_app_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(s, "Netscape") {
        rv.set(v.into());
    }
}
fn nav_get_app_code_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(s, "Mozilla") {
        rv.set(v.into());
    }
}
fn nav_get_product<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(s, "Gecko") {
        rv.set(v.into());
    }
}
fn nav_get_product_sub<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = if is_firefox(s) {
        "20100101".to_string()
    } else {
        with_profile(s, |opt| {
            opt.filter(|p| !p.product_sub.is_empty())
                .map(|p| p.product_sub.clone())
                .unwrap_or_else(|| "20030107".to_string())
        })
    };
    if let Some(v) = v8_str(s, &val) {
        rv.set(v.into());
    }
}
fn nav_get_vendor<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = if is_firefox(s) {
        String::new()
    } else {
        with_profile(s, |opt| {
            opt.filter(|p| !p.vendor.is_empty())
                .map(|p| p.vendor.clone())
                .unwrap_or_else(|| "Google Inc.".to_string())
        })
    };
    if let Some(v) = v8_str(s, &val) {
        rv.set(v.into());
    }
}
fn nav_get_vendor_sub<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = with_profile(s, |opt| {
        opt.map(|p| p.vendor_sub.clone()).unwrap_or_default()
    });
    if let Some(v) = v8_str(s, &val) {
        rv.set(v.into());
    }
}
fn nav_get_platform<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = with_profile(s, |opt| {
        opt.filter(|p| !p.platform.is_empty())
            .map(|p| p.platform.clone())
            .unwrap_or_else(|| "Win32".to_string())
    });
    if let Some(v) = v8_str(s, &val) {
        rv.set(v.into());
    }
}
fn nav_get_language<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = with_profile(s, |opt| {
        opt.filter(|p| !p.language.is_empty())
            .map(|p| p.language.clone())
            .unwrap_or_else(|| "en-US".to_string())
    });
    if let Some(v) = v8_str(s, &val) {
        rv.set(v.into());
    }
}
fn nav_get_languages<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let langs: Vec<String> = with_profile(scope, |opt| {
        opt.filter(|p| !p.languages.is_empty())
            .map(|p| p.languages.clone())
            .unwrap_or_else(|| vec!["en-US".to_string(), "en".to_string()])
    });
    let tag = langs.join("\0");
    let cached_tag = get_private(scope, args.this(), PRIV_NAV_LANGUAGES_TAG)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope));
    if cached_tag.as_deref() == Some(tag.as_str())
        && let Some(arr) = get_private(scope, args.this(), PRIV_NAV_LANGUAGES)
        && arr.is_array()
    {
        rv.set(arr);
        return;
    }
    let arr = v8::Array::new(scope, langs.len() as i32);
    for (i, lang) in langs.iter().enumerate() {
        if let Some(s) = v8_str(scope, lang) {
            arr.set_index(scope, i as u32, s.into());
        }
    }
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    if let Some(t) = v8_str(scope, &tag) {
        set_private(scope, args.this(), PRIV_NAV_LANGUAGES_TAG, t.into());
    }
    set_private(scope, args.this(), PRIV_NAV_LANGUAGES, arr.into());
    rv.set(arr.into());
}
fn nav_get_hardware_concurrency<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(with_profile(s, |opt| {
        opt.map(|p| u32::from(p.cpu_cores)).unwrap_or(8).max(1)
    }));
}
pub(super) fn nav_get_device_memory<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !read_is_secure_context(s) || is_firefox(s) || is_mobile_ios(s) {
        rv.set_undefined();
        return;
    }
    let mem = with_profile(s, |opt| {
        opt.map(|p| u32::from(p.device_memory.min(8))).unwrap_or(8)
    });
    rv.set_uint32(mem.max(1));
}
fn nav_get_max_touch_points<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(with_profile(s, |opt| {
        opt.map(|p| u32::from(p.max_touch_points)).unwrap_or(0)
    }));
}
fn nav_get_pdf_viewer_enabled<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if is_mobile_ios(s) {
        rv.set_bool(false);
        return;
    }
    rv.set_bool(with_profile(s, |opt| {
        opt.map(|p| p.pdf_viewer_enabled).unwrap_or(true)
    }));
}
fn nav_get_true<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}
fn nav_get_false<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}
fn nav_get_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
pub(super) fn nav_get_oscpu<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ua = with_profile(s, |opt| {
        opt.map(|p| p.user_agent.clone()).unwrap_or_default()
    });
    if let Some(v) = v8_str(s, &derive_firefox_oscpu(&ua)) {
        rv.set(v.into());
    }
}
pub(super) fn nav_get_build_id<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(s, "20181001000000") {
        rv.set(v.into());
    }
}

// ---------------------------------------------------------------------------
// `[SameObject]` Sub-Object Getters + Direct Cross-Module Wiring
// ---------------------------------------------------------------------------

fn get_or_init_sub<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    holder: v8::Local<v8::Object>,
    priv_key: &str,
    ctor: for<'a> fn(&mut v8::PinScope<'a, '_>) -> Option<v8::Local<'a, v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(v) = get_private(scope, holder, priv_key)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(v)
    {
        return Some(obj);
    }
    let obj = ctor(scope)?;
    set_private(scope, holder, priv_key, obj.into());
    Some(obj)
}

macro_rules! nav_sub_getter {
    ($vis:vis $fn_name:ident, $priv_key:expr, $ctor:path) => {
        $vis fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            if let Some(obj) = get_or_init_sub(scope, args.this(), $priv_key, $ctor) {
                rv.set(obj.into());
            }
        }
    };
}

nav_sub_getter!(pub(super) nav_get_uadata, PRIV_NAV_UADATA, uadata::new_ua_data);
nav_sub_getter!(nav_get_plugins, PRIV_NAV_PLUGINS, plugins::new_plugin_array);
nav_sub_getter!(nav_get_mimes, PRIV_NAV_MIMES, plugins::new_mime_type_array);
nav_sub_getter!(
    nav_get_permissions,
    PRIV_NAV_PERMISSIONS,
    permissions_geo::new_permissions
);
nav_sub_getter!(
    nav_get_geolocation,
    PRIV_NAV_GEOLOCATION,
    permissions_geo::new_geolocation
);
nav_sub_getter!(pub(super) nav_get_clipboard, PRIV_NAV_CLIPBOARD, clipboard_battery_net_eme::new_clipboard);
nav_sub_getter!(pub(super) nav_get_connection, PRIV_NAV_CONNECTION, clipboard_battery_net_eme::new_network_information);
nav_sub_getter!(pub(super) nav_get_user_act, PRIV_NAV_USER_ACT, clipboard_battery_net_eme::new_user_activation);
nav_sub_getter!(pub(super) nav_get_locks, PRIV_NAV_LOCKS, locks_ui::new_lock_manager);
nav_sub_getter!(pub(super) nav_get_wakelock, PRIV_NAV_WAKELOCK, locks_ui::new_wake_lock);
nav_sub_getter!(pub(super) nav_get_credentials, PRIV_NAV_CREDENTIALS, credentials::new_credentials_container);
nav_sub_getter!(pub(super) nav_get_keyboard, PRIV_NAV_KEYBOARD, keyboard::new_keyboard);
nav_sub_getter!(pub(super) nav_get_vkb, PRIV_NAV_VKB, locks_ui::new_virtual_keyboard);
nav_sub_getter!(pub(super) nav_get_posture, PRIV_NAV_POSTURE, locks_ui::new_device_posture);
nav_sub_getter!(
    nav_get_wco,
    PRIV_NAV_WCO,
    locks_ui::new_window_controls_overlay
);
nav_sub_getter!(pub(super) nav_get_scheduling, PRIV_NAV_SCHEDULING, locks_ui::new_scheduling);
nav_sub_getter!(pub(super) nav_get_managed, PRIV_NAV_MANAGED, locks_ui::new_managed_data);
nav_sub_getter!(nav_get_ink, PRIV_NAV_INK, locks_ui::new_ink);
nav_sub_getter!(pub(super) nav_get_login, PRIV_NAV_LOGIN, locks_ui::new_navigator_login);
nav_sub_getter!(pub(super) nav_get_bluetooth, PRIV_NAV_BLUETOOTH, devices::new_bluetooth);
nav_sub_getter!(pub(super) nav_get_usb, PRIV_NAV_USB, devices::new_usb);
nav_sub_getter!(pub(super) nav_get_hid, PRIV_NAV_HID, devices::new_hid);
nav_sub_getter!(pub(super) nav_get_serial, PRIV_NAV_SERIAL, devices::new_serial);
nav_sub_getter!(pub(super) nav_get_xr, PRIV_NAV_XR, devices::new_xr_system);

pub(super) fn nav_get_battery<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::Navigator) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(bat) = get_or_init_sub(
        scope,
        args.this(),
        PRIV_NAV_BATTERY,
        clipboard_battery_net_eme::new_battery_manager,
    ) && let Some(p) = resolve_val(scope, bat.into())
    {
        rv.set(p.into());
    }
}

pub(super) fn nav_get_storage<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match cache_storage::get_or_create_storage_manager(s) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_undefined(),
    }
}
pub(super) fn nav_get_gpu<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match webgpu::get_or_create_gpu(s) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_undefined(),
    }
}
pub(super) fn nav_get_media_devices<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match media_rtc::get_or_create_media_devices(s) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_undefined(),
    }
}
fn nav_get_media_session<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match media_rtc::get_or_create_media_session(s) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_undefined(),
    }
}
pub(super) fn nav_get_media_capabilities<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match media_rtc::get_or_create_media_capabilities(s) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_undefined(),
    }
}
pub(super) fn nav_get_service_worker<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match workers::get_or_create_service_worker_container(s) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_undefined(),
    }
}

fn navigator_context_hook(scope: &mut v8::PinScope) {
    install_global_navigator_accessor(scope);
    let is_secure = read_is_secure_context(scope);
    apply_secure_context(scope, is_secure);
}

/// Materialize all 45 Wave 9 Slice B Navigator capability sub-interface
/// templates on demand (called by `webidl::lazy` for `LazyGroup::NavCapabilities`).
pub(crate) fn install_capabilities_templates(scope: &mut v8::PinScope, is_worker: bool) {
    uadata::install(scope);
    plugins::install(scope, is_worker);
    permissions_geo::install(scope, is_worker);
    clipboard_battery_net_eme::install(scope, is_worker);
    credentials::install(scope, is_worker);
    keyboard::install(scope, is_worker);
    locks_ui::install(scope, is_worker);
    devices::install(scope, is_worker);
}

/// Install ONLY `Navigator` (or `WorkerNavigator`), its gated prototype
/// templates, and the `globalThis.navigator` accessor when the 45 capability
/// sub-interfaces are deferred via `LazyGroup::NavCapabilities`.
pub(crate) fn install_core_only(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    install_navigator_shell(scope, is_worker);
    navigator_context_hook(scope);
    WebIdlStore::register_context_hook(scope, navigator_context_hook);
}

fn install_navigator_shell(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        InterfaceBuilder::illegal_constructor(scope, InterfaceId::WorkerNavigator)
            .getter("hardwareConcurrency", nav_get_hardware_concurrency)
            .getter("appCodeName", nav_get_app_code_name)
            .getter("appName", nav_get_app_name)
            .getter("appVersion", nav_get_app_version)
            .getter("platform", nav_get_platform)
            .getter("product", nav_get_product)
            .getter("userAgent", nav_get_user_agent)
            .getter("language", nav_get_language)
            .getter("languages", nav_get_languages)
            .getter("onLine", nav_get_true)
            .getter("permissions", nav_get_permissions)
            .finish();
        nav_gating::init_worker_gated_templates(scope);
    } else {
        InterfaceBuilder::illegal_constructor(scope, InterfaceId::Navigator)
            .getter("vendorSub", nav_get_vendor_sub)
            .getter("productSub", nav_get_product_sub)
            .getter("vendor", nav_get_vendor)
            .getter("maxTouchPoints", nav_get_max_touch_points)
            .getter("geolocation", nav_get_geolocation)
            .getter("doNotTrack", nav_get_null)
            .getter("hardwareConcurrency", nav_get_hardware_concurrency)
            .getter("cookieEnabled", nav_get_true)
            .getter("appCodeName", nav_get_app_code_name)
            .getter("appName", nav_get_app_name)
            .getter("appVersion", nav_get_app_version)
            .getter("platform", nav_get_platform)
            .getter("product", nav_get_product)
            .getter("userAgent", nav_get_user_agent)
            .getter("language", nav_get_language)
            .getter("languages", nav_get_languages)
            .getter("onLine", nav_get_true)
            .getter("webdriver", nav_get_false)
            .getter("plugins", nav_get_plugins)
            .getter("mimeTypes", nav_get_mimes)
            .getter("pdfViewerEnabled", nav_get_pdf_viewer_enabled)
            .getter("windowControlsOverlay", nav_get_wco)
            .getter("ink", nav_get_ink)
            .getter("permissions", nav_get_permissions)
            .getter("mediaSession", nav_get_media_session)
            .method("getGamepads", nav_methods::nav_get_gamepads, 0)
            .method("javaEnabled", nav_methods::nav_java_enabled, 0)
            .method("sendBeacon", nav_methods::nav_send_beacon, 1)
            .method("vibrate", nav_methods::nav_vibrate, 1)
            .method("canShare", nav_methods::nav_can_share, 0)
            .method_unchecked("share", nav_methods::nav_share, 0)
            .finish();
        nav_gating::init_window_gated_templates(scope);
    }
}

/// Install all 47 Wave 9 Slice B Navigator ecosystem interfaces (`454..=500`)
/// into the current Window or Worker realm.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    WebIdlStore::ensure(scope);
    install_capabilities_templates(scope, is_worker);
    install_navigator_shell(scope, is_worker);

    navigator_context_hook(scope);
    WebIdlStore::register_context_hook(scope, navigator_context_hook);
}

/// Reset transient per-document Wave 9 Slice B state (cached sub-objects,
/// clipboard buffer, battery stats, language/plugin slices) on warm page reuse
/// and re-sync `[SecureContext]` / profile gating for the incoming document.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    plugins::clear_plugin_mime_caches(scope);
    let global = scope.get_current_context().global(scope);
    if let Some(nav_val) = get_private(scope, global, PRIV_GLOBAL_NAVIGATOR)
        && let Ok(nav) = v8::Local::<v8::Object>::try_from(nav_val)
    {
        for &key in ALL_NAV_SUB_SLOTS {
            delete_private(scope, nav, key);
        }
    }
    let is_secure = read_is_secure_context(scope);
    apply_secure_context(scope, is_secure);
}
