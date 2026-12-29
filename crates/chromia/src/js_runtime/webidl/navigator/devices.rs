//! Native V8 implementations of hardware / device Navigator interfaces
//! (`492..=497`): `Bluetooth`, `USB`, `HID`, `Serial`, `XRSystem`, and
//! `Gamepad`.

use super::shared::{event_handler_cbs, reject_dom_error, reject_type_error, resolve_val};
use crate::js_runtime::webidl::builder::{InterfaceBuilder, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_BT_ONAVAIL: &str = "__bo_bt_onavail__";
const PRIV_USB_ONCONN: &str = "__bo_usb_onconn__";
const PRIV_USB_ONDISC: &str = "__bo_usb_ondisc__";
const PRIV_HID_ONCONN: &str = "__bo_hid_onconn__";
const PRIV_HID_ONDISC: &str = "__bo_hid_ondisc__";
const PRIV_SER_ONCONN: &str = "__bo_ser_onconn__";
const PRIV_SER_ONDISC: &str = "__bo_ser_ondisc__";
const PRIV_XR_ONDEV: &str = "__bo_xr_ondev__";

struct BluetoothState;
struct UsbState;
struct HidState;
struct SerialState;
struct XrSystemState;
struct GamepadState;

pub(super) fn new_bluetooth<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Bluetooth, BluetoothState)
}
pub(super) fn new_usb<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Usb, UsbState)
}
pub(super) fn new_hid<'s>(scope: &mut v8::PinScope<'s, '_>) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Hid, HidState)
}
pub(super) fn new_serial<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::Serial, SerialState)
}
pub(super) fn new_xr_system<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::XrSystem, XrSystemState)
}

fn resolve_empty_array_if<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    expected: InterfaceId,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), expected) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let arr = v8::Array::new(scope, 0);
    if let Some(p) = resolve_val(scope, arr.into()) {
        rv.set(p.into());
    }
}

fn reject_device_if<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    expected: InterfaceId,
    msg: &str,
    dom_name: &str,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), expected) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(p) = reject_dom_error(scope, msg, dom_name) {
        rv.set(p.into());
    }
}

fn resolve_false_if<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    expected: InterfaceId,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), expected) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let f = v8::Boolean::new(scope, false);
    if let Some(p) = resolve_val(scope, f.into()) {
        rv.set(p.into());
    }
}

fn bt_avail<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    resolve_false_if(s, &a, rv, InterfaceId::Bluetooth);
}
fn bt_devs<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    resolve_empty_array_if(s, &a, rv, InterfaceId::Bluetooth);
}
fn bt_req<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    reject_device_if(
        s,
        &a,
        rv,
        InterfaceId::Bluetooth,
        "User denied",
        "NotFoundError",
    );
}
fn usb_devs<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    resolve_empty_array_if(s, &a, rv, InterfaceId::Usb);
}
fn usb_req<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    reject_device_if(
        s,
        &a,
        rv,
        InterfaceId::Usb,
        "No device selected.",
        "NotFoundError",
    );
}
fn hid_devs<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    resolve_empty_array_if(s, &a, rv, InterfaceId::Hid);
}
fn hid_req<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    reject_device_if(
        s,
        &a,
        rv,
        InterfaceId::Hid,
        "No device selected.",
        "NotFoundError",
    );
}
fn ser_ports<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    resolve_empty_array_if(s, &a, rv, InterfaceId::Serial);
}
fn ser_req<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    reject_device_if(
        s,
        &a,
        rv,
        InterfaceId::Serial,
        "No port selected.",
        "NotFoundError",
    );
}
fn xr_supp<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    resolve_false_if(s, &a, rv, InterfaceId::XrSystem);
}
fn xr_req<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    reject_device_if(
        s,
        &a,
        rv,
        InterfaceId::XrSystem,
        "The specified session configuration is not supported.",
        "NotSupportedError",
    );
}

event_handler_cbs!(bt_get_onavail, bt_set_onavail, PRIV_BT_ONAVAIL);
event_handler_cbs!(usb_get_onconn, usb_set_onconn, PRIV_USB_ONCONN);
event_handler_cbs!(usb_get_ondisc, usb_set_ondisc, PRIV_USB_ONDISC);
event_handler_cbs!(hid_get_onconn, hid_set_onconn, PRIV_HID_ONCONN);
event_handler_cbs!(hid_get_ondisc, hid_set_ondisc, PRIV_HID_ONDISC);
event_handler_cbs!(ser_get_onconn, ser_set_onconn, PRIV_SER_ONCONN);
event_handler_cbs!(ser_get_ondisc, ser_set_ondisc, PRIV_SER_ONDISC);
event_handler_cbs!(xr_get_ondev, xr_set_ondev, PRIV_XR_ONDEV);

fn gp_empty_str<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = v8_str(s, "") {
        rv.set(v.into());
    }
}
fn gp_false<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}
fn gp_zero_i32<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(0);
}
fn gp_zero_f64<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(0.0);
}
fn gp_empty_arr<'s>(
    s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let a = v8::Array::new(s, 0);
    rv.set(a.into());
}
fn gp_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

pub(super) fn install(scope: &mut v8::PinScope, is_worker: bool) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Usb)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onconnect", usb_get_onconn, usb_set_onconn)
        .getter_setter("ondisconnect", usb_get_ondisc, usb_set_ondisc)
        .method_unchecked("getDevices", usb_devs, 0)
        .method_unchecked("requestDevice", usb_req, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Hid)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onconnect", hid_get_onconn, hid_set_onconn)
        .getter_setter("ondisconnect", hid_get_ondisc, hid_set_ondisc)
        .method_unchecked("getDevices", hid_devs, 0)
        .method_unchecked("requestDevice", hid_req, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Serial)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onconnect", ser_get_onconn, ser_set_onconn)
        .getter_setter("ondisconnect", ser_get_ondisc, ser_set_ondisc)
        .method_unchecked("getPorts", ser_ports, 0)
        .method_unchecked("requestPort", ser_req, 0)
        .finish();

    if is_worker {
        return;
    }

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Bluetooth)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("onavailabilitychanged", bt_get_onavail, bt_set_onavail)
        .method_unchecked("getAvailability", bt_avail, 0)
        .method_unchecked("getDevices", bt_devs, 0)
        .method_unchecked("requestDevice", bt_req, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::XrSystem)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("ondevicechange", xr_get_ondev, xr_set_ondev)
        .method_unchecked("isSessionSupported", xr_supp, 1)
        .method_unchecked("requestSession", xr_req, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Gamepad)
        .getter("id", gp_empty_str)
        .getter("index", gp_zero_i32)
        .getter("connected", gp_false)
        .getter("timestamp", gp_zero_f64)
        .getter("mapping", gp_empty_str)
        .getter("axes", gp_empty_arr)
        .getter("buttons", gp_empty_arr)
        .getter("vibrationActuator", gp_null)
        .finish();

    let _ = std::mem::size_of::<GamepadState>();
}
