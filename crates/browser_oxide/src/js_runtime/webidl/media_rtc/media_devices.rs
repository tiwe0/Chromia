//! Native V8 Window-only `MediaDevices` (`215`, `[SecureContext]`),
//! `MediaDeviceInfo` (`216`, `[SecureContext]`), and `InputDeviceInfo` (`217`,
//! parent `MediaDeviceInfo`, NOT `[SecureContext]`).

use deno_core::v8;

use super::shared::{
    get_event_handler, make_rejected_dom_error, make_rejected_type_error,
    read_profile_media_devices, set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    get_private, make_resolved_promise, set_private, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MD_ONDEVICECHANGE: &str = "__bo_md_ondevicechange__";
pub(super) const PRIV_NAV_MEDIA_DEVICES: &str = "__bo_nav_media_devices__";

const SUPPORTED_CONSTRAINTS: &[&str] = &[
    "aspectRatio",
    "autoGainControl",
    "brightness",
    "channelCount",
    "colorTemperature",
    "contrast",
    "deviceId",
    "displaySurface",
    "echoCancellation",
    "exposureCompensation",
    "exposureMode",
    "exposureTime",
    "facingMode",
    "focusDistance",
    "focusMode",
    "frameRate",
    "groupId",
    "height",
    "iso",
    "latency",
    "noiseSuppression",
    "pan",
    "pointsOfInterest",
    "resizeMode",
    "sampleRate",
    "sampleSize",
    "saturation",
    "sharpness",
    "suppressLocalAudioPlayback",
    "tilt",
    "torch",
    "whiteBalanceMode",
    "width",
    "zoom",
];

struct MediaDevicesState;

struct MediaDeviceInfoState {
    device_id: String,
    kind: String,
    label: String,
    group_id: String,
}

fn mdi_get_device_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<MediaDeviceInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaDeviceInfo,
        |s| s.device_id.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mdi_get_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<MediaDeviceInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaDeviceInfo,
        |s| s.kind.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mdi_get_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<MediaDeviceInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaDeviceInfo,
        |s| s.label.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mdi_get_group_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<MediaDeviceInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaDeviceInfo,
        |s| s.group_id.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mdi_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(st) = WebIdlStore::with_state::<MediaDeviceInfoState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaDeviceInfo,
        |s| {
            (
                s.device_id.clone(),
                s.kind.clone(),
                s.label.clone(),
                s.group_id.clone(),
            )
        },
    ) else {
        return;
    };
    let out = v8::Object::new(scope);
    for (k, v) in [
        ("deviceId", &st.0),
        ("kind", &st.1),
        ("label", &st.2),
        ("groupId", &st.3),
    ] {
        if let (Some(ks), Some(vs)) = (v8_str(scope, k), v8_str(scope, v)) {
            let _ = out.create_data_property(scope, ks.into(), vs.into());
        }
    }
    rv.set(out.into());
}

fn idi_get_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Object::new(scope).into());
}

fn md_get_ondevicechange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(get_event_handler(
        scope,
        args.this(),
        PRIV_MD_ONDEVICECHANGE,
    ));
}
fn md_set_ondevicechange<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_MD_ONDEVICECHANGE, args.get(0));
}

fn md_enumerate_devices<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaDevices) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let devices = read_profile_media_devices(scope);
    let arr = v8::Array::new(scope, devices.len() as i32);
    for (i, d) in devices.into_iter().enumerate() {
        // Pre-permission W3C Media Capture spec: camera & microphone are in
        // "prompt" state by default, so deviceId/groupId/label are blanked.
        let is_perm_gated = matches!(d.kind.as_str(), "videoinput" | "audioinput" | "audiooutput");
        let (device_id, group_id, label) = if is_perm_gated {
            (String::new(), String::new(), String::new())
        } else {
            (d.device_id, d.group_id, d.label)
        };
        let iface = if matches!(d.kind.as_str(), "audioinput" | "videoinput") {
            InterfaceId::InputDeviceInfo
        } else {
            InterfaceId::MediaDeviceInfo
        };
        let state = MediaDeviceInfoState {
            device_id: device_id.clone(),
            kind: d.kind.clone(),
            label: label.clone(),
            group_id: group_id.clone(),
        };
        if let Some(obj) = WebIdlStore::new_instance(scope, iface, state) {
            // Expose read-only camelCase own keys alongside prototype getters
            // so both `instanceof MediaDeviceInfo`, `toJSON()`, and
            // `Object.keys(d)` (tested in `tests/w3c_apis.rs`) match cleanly.
            for (k, v) in [
                ("deviceId", &device_id),
                ("kind", &d.kind),
                ("label", &label),
                ("groupId", &group_id),
            ] {
                if let (Some(ks), Some(vs)) = (v8_str(scope, k), v8_str(scope, v)) {
                    let _ = obj.define_own_property(
                        scope,
                        ks.into(),
                        vs.into(),
                        v8::PropertyAttribute::READ_ONLY,
                    );
                }
            }
            arr.set_index(scope, i as u32, obj.into());
        }
    }
    if let Some(p) = make_resolved_promise(scope, arr.into()) {
        rv.set(p.into());
    }
}

fn md_get_supported_constraints<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let obj = v8::Object::new(scope);
    let t = v8::Boolean::new(scope, true);
    for key in SUPPORTED_CONSTRAINTS {
        if let Some(k) = v8_str(scope, key) {
            let _ = obj.create_data_property(scope, k.into(), t.into());
        }
    }
    rv.set(obj.into());
}

fn md_reject_permission<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaDevices) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = make_rejected_dom_error(scope, "Permission denied", "NotAllowedError") {
        rv.set(p.into());
    }
}

fn md_set_capture_handle_config<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// Get or lazily construct the realm's singleton `MediaDevices` instance.
pub(super) fn get_or_create_media_devices<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_NAV_MEDIA_DEVICES) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::MediaDevices) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(scope, InterfaceId::MediaDevices, MediaDevicesState)?;
    set_private(scope, global, PRIV_NAV_MEDIA_DEVICES, obj.into());
    Some(obj)
}

/// Register Window-only `MediaDeviceInfo`, `InputDeviceInfo`, and `MediaDevices`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaDeviceInfo)
        .getter("deviceId", mdi_get_device_id)
        .getter("kind", mdi_get_kind)
        .getter("label", mdi_get_label)
        .getter("groupId", mdi_get_group_id)
        .method("toJSON", mdi_to_json, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::InputDeviceInfo)
        .inherit(InterfaceId::MediaDeviceInfo)
        .method("getCapabilities", idi_get_capabilities, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaDevices)
        .inherit(InterfaceId::EventTarget)
        .getter_setter(
            "ondevicechange",
            md_get_ondevicechange,
            md_set_ondevicechange,
        )
        .method_unchecked("enumerateDevices", md_enumerate_devices, 0)
        .method("getSupportedConstraints", md_get_supported_constraints, 0)
        .method_unchecked("getUserMedia", md_reject_permission, 0)
        .method_unchecked("getDisplayMedia", md_reject_permission, 0)
        .method("setCaptureHandleConfig", md_set_capture_handle_config, 0)
        .finish();
}
