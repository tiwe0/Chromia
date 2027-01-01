//! Dynamic `[SecureContext]`, Firefox/Gecko, and MobileIOS gating for all 47
//! Navigator ecosystem globals and `Navigator.prototype` /
//! `WorkerNavigator.prototype` members.
//!
//! Uses isolate-cached `v8::FunctionTemplate`s inside [`NavigatorGatingStore`]
//! so toggling between insecure and secure contexts on warm page reuse cleanly
//! deletes and restores the exact signature-checked native descriptors with
//! zero per-realm template leaks and zero `v8::Global` GC cycles.

use super::nav_methods;
use super::shared::{
    NavPropTemplate, NavigatorGatingStore, is_firefox, is_mobile_ios, is_worker_realm,
    reject_type_error, resolve_val, sync_gated_proto_prop,
};
use super::{
    PRIV_NAV_STORAGE_BUCKETS, nav_get_battery, nav_get_bluetooth, nav_get_build_id,
    nav_get_clipboard, nav_get_connection, nav_get_credentials, nav_get_device_memory, nav_get_gpu,
    nav_get_hid, nav_get_keyboard, nav_get_locks, nav_get_login, nav_get_managed,
    nav_get_media_capabilities, nav_get_media_devices, nav_get_oscpu, nav_get_posture,
    nav_get_scheduling, nav_get_serial, nav_get_service_worker, nav_get_storage, nav_get_uadata,
    nav_get_usb, nav_get_user_act, nav_get_vkb, nav_get_wakelock, nav_get_xr,
};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, install_template_on_global, set_private, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

fn register_gated_getter(
    scope: &mut v8::PinScope,
    sig: v8::Local<v8::Signature>,
    is_worker: bool,
    name: &'static str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let tmpl = v8::FunctionTemplate::builder(cb)
        .length(0)
        .signature(sig)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope);
    if let Some(gname) = v8_str(scope, &format!("get {name}")) {
        tmpl.set_class_name(gname);
    }
    let global_tmpl = v8::Global::new(scope, tmpl);
    if let Some(rc) =
        WebIdlStore::clone_module_rc::<NavigatorGatingStore>(scope, NavigatorGatingStore::default)
    {
        let mut st = rc.borrow_mut();
        let map = if is_worker {
            &mut st.wrk_props
        } else {
            &mut st.win_props
        };
        map.insert(name, NavPropTemplate::Getter(global_tmpl));
    }
}

fn register_gated_method(
    scope: &mut v8::PinScope,
    sig: Option<v8::Local<v8::Signature>>,
    is_worker: bool,
    name: &'static str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let builder = v8::FunctionTemplate::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw);
    let tmpl = if let Some(s) = sig {
        builder.signature(s).build(scope)
    } else {
        builder.build(scope)
    };
    if let Some(mname) = v8_str(scope, name) {
        tmpl.set_class_name(mname);
    }
    let global_tmpl = v8::Global::new(scope, tmpl);
    if let Some(rc) =
        WebIdlStore::clone_module_rc::<NavigatorGatingStore>(scope, NavigatorGatingStore::default)
    {
        let mut st = rc.borrow_mut();
        let map = if is_worker {
            &mut st.wrk_props
        } else {
            &mut st.win_props
        };
        map.insert(name, NavPropTemplate::Method(global_tmpl));
    }
}

pub(super) fn init_window_gated_templates(scope: &mut v8::PinScope) {
    let Some(nav_tmpl) = WebIdlStore::get_template(scope, InterfaceId::Navigator) else {
        return;
    };
    let sig = v8::Signature::new(scope, nav_tmpl);
    register_gated_getter(scope, sig, false, "clipboard", nav_get_clipboard);
    register_gated_getter(scope, sig, false, "credentials", nav_get_credentials);
    register_gated_getter(scope, sig, false, "keyboard", nav_get_keyboard);
    register_gated_getter(scope, sig, false, "locks", nav_get_locks);
    register_gated_getter(scope, sig, false, "managed", nav_get_managed);
    register_gated_getter(scope, sig, false, "mediaDevices", nav_get_media_devices);
    register_gated_getter(
        scope,
        sig,
        false,
        "mediaCapabilities",
        nav_get_media_capabilities,
    );
    register_gated_getter(scope, sig, false, "serviceWorker", nav_get_service_worker);
    register_gated_getter(scope, sig, false, "storage", nav_get_storage);
    register_gated_getter(scope, sig, false, "storageBuckets", nav_get_storage_buckets);
    register_gated_getter(scope, sig, false, "virtualKeyboard", nav_get_vkb);
    register_gated_getter(scope, sig, false, "wakeLock", nav_get_wakelock);
    register_gated_getter(scope, sig, false, "devicePosture", nav_get_posture);
    register_gated_getter(scope, sig, false, "login", nav_get_login);
    register_gated_getter(scope, sig, false, "xr", nav_get_xr);
    register_gated_getter(scope, sig, false, "bluetooth", nav_get_bluetooth);
    register_gated_getter(scope, sig, false, "usb", nav_get_usb);
    register_gated_getter(scope, sig, false, "hid", nav_get_hid);
    register_gated_getter(scope, sig, false, "serial", nav_get_serial);
    register_gated_getter(scope, sig, false, "gpu", nav_get_gpu);
    register_gated_getter(scope, sig, false, "deviceMemory", nav_get_device_memory);
    register_gated_getter(scope, sig, false, "userAgentData", nav_get_uadata);
    register_gated_getter(scope, sig, false, "connection", nav_get_connection);
    register_gated_getter(scope, sig, false, "scheduling", nav_get_scheduling);
    register_gated_getter(scope, sig, false, "userActivation", nav_get_user_act);
    register_gated_getter(scope, sig, false, "oscpu", nav_get_oscpu);
    register_gated_getter(scope, sig, false, "buildID", nav_get_build_id);
    register_gated_method(scope, None, false, "getBattery", 0, nav_get_battery);
    register_gated_method(
        scope,
        None,
        false,
        "getInstalledRelatedApps",
        0,
        nav_methods::nav_get_installed_related_apps,
    );
    register_gated_method(
        scope,
        None,
        false,
        "requestMIDIAccess",
        0,
        nav_methods::nav_request_midi_access,
    );
    register_gated_method(
        scope,
        None,
        false,
        "requestMediaKeySystemAccess",
        2,
        nav_methods::nav_request_media_key_system_access,
    );
    register_gated_method(
        scope,
        Some(sig),
        false,
        "registerProtocolHandler",
        2,
        nav_methods::nav_protocol_handler_noop,
    );
    register_gated_method(
        scope,
        Some(sig),
        false,
        "unregisterProtocolHandler",
        2,
        nav_methods::nav_protocol_handler_noop,
    );
    register_gated_method(
        scope,
        Some(sig),
        false,
        "getUserMedia",
        3,
        nav_methods::nav_get_user_media,
    );
    register_gated_method(
        scope,
        Some(sig),
        false,
        "webkitGetUserMedia",
        3,
        nav_methods::nav_get_user_media,
    );
    register_gated_method(
        scope,
        None,
        false,
        "clearAppBadge",
        0,
        nav_methods::nav_resolve_undef,
    );
    register_gated_method(
        scope,
        None,
        false,
        "setAppBadge",
        0,
        nav_methods::nav_resolve_undef,
    );
}

pub(super) fn init_worker_gated_templates(scope: &mut v8::PinScope) {
    let Some(wrk_tmpl) = WebIdlStore::get_template(scope, InterfaceId::WorkerNavigator) else {
        return;
    };
    let sig = v8::Signature::new(scope, wrk_tmpl);
    register_gated_getter(scope, sig, true, "locks", nav_get_locks);
    register_gated_getter(scope, sig, true, "storage", nav_get_storage);
    register_gated_getter(scope, sig, true, "storageBuckets", nav_get_storage_buckets);
    register_gated_getter(scope, sig, true, "usb", nav_get_usb);
    register_gated_getter(scope, sig, true, "hid", nav_get_hid);
    register_gated_getter(scope, sig, true, "serial", nav_get_serial);
    register_gated_getter(scope, sig, true, "gpu", nav_get_gpu);
    register_gated_getter(scope, sig, true, "deviceMemory", nav_get_device_memory);
    register_gated_getter(scope, sig, true, "userAgentData", nav_get_uadata);
    register_gated_getter(scope, sig, true, "connection", nav_get_connection);
    register_gated_getter(
        scope,
        sig,
        true,
        "mediaCapabilities",
        nav_get_media_capabilities,
    );
}

fn sync_global_iface(scope: &mut v8::PinScope, id: InterfaceId, expose: bool) {
    let global = scope.get_current_context().global(scope);
    if expose {
        let _ = install_template_on_global(scope, id);
    } else if let Some(k) = v8_str(scope, id.name()) {
        let _ = global.delete(scope, k.into());
    }
}

/// Apply `[SecureContext]`, Firefox/Gecko, and MobileIOS gating for all 47
/// Navigator ecosystem globals and `Navigator.prototype` /
/// `WorkerNavigator.prototype` members.
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    let is_worker = is_worker_realm(scope);
    let is_ff = is_firefox(scope);
    let is_ios = is_mobile_ios(scope);
    let caps_lazy = crate::js_runtime::webidl::lazy::is_group_managed(
        scope,
        crate::js_runtime::webidl::lazy::LazyGroup::NavCapabilities,
    );

    if !caps_lazy {
        // 1. Shared [Exposed=(Window,Worker)] globals
        sync_global_iface(scope, InterfaceId::NavigatorUaData, !is_ff && !is_ios);
        sync_global_iface(scope, InterfaceId::NetworkInformation, !is_ff && !is_ios);
        sync_global_iface(scope, InterfaceId::UserActivation, !is_ios);
        for id in [InterfaceId::LockManager, InterfaceId::Lock] {
            sync_global_iface(scope, id, is_secure);
        }
        for id in [InterfaceId::Usb, InterfaceId::Hid, InterfaceId::Serial] {
            sync_global_iface(scope, id, is_secure && !is_ios);
        }
    }

    if is_worker {
        if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::WorkerNavigator) {
            for prop in ["locks", "storage"] {
                sync_gated_proto_prop(scope, proto, true, prop, is_secure);
            }
            for prop in ["usb", "hid", "serial", "gpu"] {
                sync_gated_proto_prop(scope, proto, true, prop, is_secure && !is_ios);
            }
            for prop in ["deviceMemory", "userAgentData", "storageBuckets"] {
                sync_gated_proto_prop(scope, proto, true, prop, is_secure && !is_ff && !is_ios);
            }
            if !caps_lazy && is_secure && !is_ff && !is_ios {
                ensure_storage_bucket_manager_proto(scope);
            }
            sync_gated_proto_prop(scope, proto, true, "connection", !is_ff && !is_ios);
            sync_gated_proto_prop(scope, proto, true, "mediaCapabilities", !is_ff);
        }
        return;
    }

    if !caps_lazy {
        // 2. Window-only globals
        sync_global_iface(scope, InterfaceId::Scheduling, !is_ios);
        for id in [
            InterfaceId::Clipboard,
            InterfaceId::WakeLock,
            InterfaceId::WakeLockSentinel,
            InterfaceId::Credential,
            InterfaceId::CredentialsContainer,
            InterfaceId::PublicKeyCredential,
            InterfaceId::AuthenticatorResponse,
            InterfaceId::AuthenticatorAttestationResponse,
            InterfaceId::AuthenticatorAssertionResponse,
            InterfaceId::IdentityCredential,
            InterfaceId::IdentityProvider,
            InterfaceId::Keyboard,
            InterfaceId::KeyboardLayoutMap,
            InterfaceId::VirtualKeyboard,
            InterfaceId::DevicePosture,
            InterfaceId::NavigatorManagedData,
            InterfaceId::NavigatorLogin,
            InterfaceId::XrSystem,
            InterfaceId::MediaKeySystemAccess,
            InterfaceId::MediaKeys,
            InterfaceId::MediaKeySession,
        ] {
            sync_global_iface(scope, id, is_secure);
        }
        for id in [InterfaceId::BatteryManager, InterfaceId::Bluetooth] {
            sync_global_iface(scope, id, is_secure && !is_ios);
        }
    }

    // 3. Navigator.prototype gated properties & methods
    if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::Navigator) {
        for prop in [
            "clipboard",
            "credentials",
            "keyboard",
            "locks",
            "managed",
            "mediaDevices",
            "serviceWorker",
            "storage",
            "virtualKeyboard",
            "wakeLock",
            "devicePosture",
            "login",
            "xr",
            "getUserMedia",
            "webkitGetUserMedia",
            "requestMediaKeySystemAccess",
            "registerProtocolHandler",
            "unregisterProtocolHandler",
            "clearAppBadge",
            "setAppBadge",
        ] {
            sync_gated_proto_prop(scope, proto, false, prop, is_secure);
        }
        for prop in [
            "bluetooth",
            "usb",
            "hid",
            "serial",
            "getBattery",
            "getInstalledRelatedApps",
            "requestMIDIAccess",
            "gpu",
        ] {
            sync_gated_proto_prop(scope, proto, false, prop, is_secure && !is_ios);
        }
        for prop in ["deviceMemory", "userAgentData", "storageBuckets"] {
            sync_gated_proto_prop(scope, proto, false, prop, is_secure && !is_ff && !is_ios);
        }
        if !caps_lazy && is_secure && !is_ff && !is_ios {
            ensure_storage_bucket_manager_proto(scope);
        }
        sync_gated_proto_prop(scope, proto, false, "connection", !is_ff && !is_ios);
        for prop in ["scheduling", "userActivation"] {
            sync_gated_proto_prop(scope, proto, false, prop, !is_ios);
        }
        sync_gated_proto_prop(scope, proto, false, "mediaCapabilities", !is_ff);
        for prop in ["oscpu", "buildID"] {
            sync_gated_proto_prop(scope, proto, false, prop, is_ff);
        }
    }
}

// ---------------------------------------------------------------------------
// `[SameObject]` `navigator.storageBuckets` (`StorageBucketManager`)
// ---------------------------------------------------------------------------

fn convert_sbm_name_or_reject<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    method: &str,
    args: &v8::FunctionCallbackArguments<'s>,
    rv: &mut v8::ReturnValue,
) -> Option<String> {
    if args.length() < 1 || args.get(0).is_undefined() {
        if let Some(p) = reject_type_error(
            scope,
            &format!(
                "Failed to execute '{method}' on 'StorageBucketManager': 1 argument required, but only 0 present."
            ),
        ) {
            rv.set(p.into());
        }
        return None;
    }
    v8::tc_scope!(let tc, scope);
    let Some(str_val) = args.get(0).to_string(tc) else {
        let err = tc.exception().or_else(|| {
            v8_str(tc, "Cannot convert bucket name to string")
                .map(|msg| v8::Exception::type_error(tc, msg))
        });
        if let (Some(err), Some(resolver)) = (err, v8::PromiseResolver::new(tc)) {
            let _ = resolver.reject(tc, err);
            rv.set(resolver.get_promise(tc).into());
        }
        return None;
    };
    Some(str_val.to_rust_string_lossy(tc))
}

fn sbm_open_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(name_s) = convert_sbm_name_or_reject(scope, "open", &args, &mut rv) else {
        return;
    };
    let bucket = v8::Object::new(scope);
    let global = scope.get_current_context().global(scope);
    if let Some(sb_proto) = get_prop(scope, global, "StorageBucket")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let _ = bucket.set_prototype(scope, sb_proto.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "name"), v8_str(scope, &name_s)) {
        let _ = bucket.set(scope, k.into(), v.into());
    }
    if let Some(p) = resolve_val(scope, bucket.into()) {
        rv.set(p.into());
    }
}

fn sbm_keys_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let empty = v8::Array::new(scope, 0);
    if let Some(p) = resolve_val(scope, empty.into()) {
        rv.set(p.into());
    }
}

fn sbm_delete_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if convert_sbm_name_or_reject(scope, "delete", &args, &mut rv).is_none() {
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = resolve_val(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn define_sbm_method(
    scope: &mut v8::PinScope,
    proto: v8::Local<v8::Object>,
    name: &str,
    len: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let Some(k) = v8_str(scope, name)
        && proto.has_own_property(scope, k.into()) != Some(true)
        && let Some(f) = v8::Function::builder(cb)
            .length(len)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
    {
        f.set_name(k);
        let _ = proto.define_own_property(scope, k.into(), f.into(), v8::PropertyAttribute::NONE);
    }
}

/// Attach `open`, `keys`, and `delete` onto `StorageBucketManager.prototype`
/// (invoked lazily by `surface_stubs` when `StorageBucketManager` is first
/// materialized, and defensively by `navigator.storageBuckets`).
pub(crate) fn attach_storage_bucket_manager_methods(
    scope: &mut v8::PinScope,
    proto: v8::Local<v8::Object>,
) {
    define_sbm_method(scope, proto, "open", 1, sbm_open_cb);
    define_sbm_method(scope, proto, "keys", 0, sbm_keys_cb);
    define_sbm_method(scope, proto, "delete", 1, sbm_delete_cb);
}

fn ensure_storage_bucket_manager_proto(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(sbm_proto) = get_prop(scope, global, "StorageBucketManager")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        attach_storage_bucket_manager_methods(scope, sbm_proto);
    }
}

fn nav_get_storage_buckets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_NAV_STORAGE_BUCKETS)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    ensure_storage_bucket_manager_proto(scope);
    let mgr = v8::Object::new(scope);
    let global = scope.get_current_context().global(scope);
    if let Some(sbm_proto) = get_prop(scope, global, "StorageBucketManager")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|c| get_prop(scope, c, "prototype"))
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        let _ = mgr.set_prototype(scope, sbm_proto.into());
    }
    set_private(scope, this, PRIV_NAV_STORAGE_BUCKETS, mgr.into());
    rv.set(mgr.into());
}
