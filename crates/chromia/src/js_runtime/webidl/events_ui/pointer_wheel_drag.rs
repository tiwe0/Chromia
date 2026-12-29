//! Native V8 `[Exposed=Window]` `MouseEvent` subclasses:
//! - `PointerEvent` (W3C Pointer Events Level 3)
//! - `WheelEvent` (W3C UI Events)
//! - `DragEvent` (WHATWG HTML §6.11)

use super::shared::{
    clone_priv_array, get_priv_bool, get_priv_f64, get_priv_i32, get_priv_nullable, get_priv_str,
    get_priv_u32, parse_ctor_args, parse_event_init_flags, read_webidl_sequence, set_priv_bool,
    set_priv_f64, set_priv_i32, set_priv_str, set_priv_u32, try_get_opt_finite_f64,
    validate_object_opt, wrap_event_state,
};
use super::ui_mouse::init_mouse_event_fields;
use crate::js_runtime::webidl::builder::{
    set_private, throw_type_error, try_get_opt_bool, try_get_opt_i32, try_get_opt_string,
    try_get_opt_u32, try_get_prop, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::f64::consts::{FRAC_PI_2, TAU};

// PointerEvent private slots
const PRIV_PTR_ID: &str = "__bo_ptr_id__";
const PRIV_PTR_WIDTH: &str = "__bo_ptr_width__";
const PRIV_PTR_HEIGHT: &str = "__bo_ptr_height__";
const PRIV_PTR_PRESSURE: &str = "__bo_ptr_pressure__";
const PRIV_PTR_TANGENTIAL: &str = "__bo_ptr_tangential__";
const PRIV_PTR_TILT_X: &str = "__bo_ptr_tilt_x__";
const PRIV_PTR_TILT_Y: &str = "__bo_ptr_tilt_y__";
const PRIV_PTR_AZIMUTH: &str = "__bo_ptr_azimuth__";
const PRIV_PTR_ALTITUDE: &str = "__bo_ptr_altitude__";
const PRIV_PTR_TWIST: &str = "__bo_ptr_twist__";
const PRIV_PTR_TYPE: &str = "__bo_ptr_type__";
const PRIV_PTR_PRIMARY: &str = "__bo_ptr_primary__";
const PRIV_PTR_PERSISTENT_DEV_ID: &str = "__bo_ptr_persistent_dev_id__";
const PRIV_PTR_COALESCED: &str = "__bo_ptr_coalesced__";
const PRIV_PTR_PREDICTED: &str = "__bo_ptr_predicted__";

// WheelEvent private slots
const PRIV_WH_DELTA_X: &str = "__bo_wh_delta_x__";
const PRIV_WH_DELTA_Y: &str = "__bo_wh_delta_y__";
const PRIV_WH_DELTA_Z: &str = "__bo_wh_delta_z__";
const PRIV_WH_DELTA_MODE: &str = "__bo_wh_delta_mode__";
const PRIV_WH_WHEEL_DELTA_X: &str = "__bo_wh_wheel_delta_x__";
const PRIV_WH_WHEEL_DELTA_Y: &str = "__bo_wh_wheel_delta_y__";

// DragEvent private slots
const PRIV_DRAG_DT: &str = "__bo_drag_dt__";

// ---------------------------------------------------------------------------
// PointerEvent (inherits MouseEvent)
// ---------------------------------------------------------------------------

/// Convert an already-fetched JS value to a finite WebIDL `double` without
/// re-reading the dictionary property (WebIDL §3.2.2 single-read rule).
fn parse_finite_f64_val(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    default: f64,
    err_ctx: &str,
) -> Result<f64, ()> {
    if val.is_undefined() {
        return Ok(default);
    }
    let n = val.number_value(scope).ok_or(())?;
    if !n.is_finite() {
        throw_type_error(
            scope,
            &format!("{err_ctx}: The provided double value is non-finite."),
        );
        return Err(());
    }
    Ok(n)
}

/// W3C Pointer Events L3 §10.1 conversion from `(tiltX, tiltY)` in degrees to
/// `(altitudeAngle, azimuthAngle)` in radians.
fn tilt_to_spherical(tilt_x: i32, tilt_y: i32) -> (f64, f64) {
    if tilt_x == 0 && tilt_y == 0 {
        return (FRAC_PI_2, 0.0);
    }
    let tx = f64::from(tilt_x.clamp(-90, 90)).to_radians();
    let ty = f64::from(tilt_y.clamp(-90, 90)).to_radians();
    let (tan_x, tan_y) = (tx.tan(), ty.tan());
    let altitude = if tilt_x.abs() >= 90 || tilt_y.abs() >= 90 {
        0.0
    } else {
        (1.0 / (tan_x * tan_x + tan_y * tan_y).sqrt()).atan()
    };
    let mut azimuth = tan_y.atan2(tan_x);
    if azimuth < 0.0 {
        azimuth += TAU;
    }
    (altitude, azimuth)
}

fn parse_pointer_event_seq<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    dict: v8::Local<v8::Object>,
    field: &str,
) -> Result<v8::Local<'s, v8::Array>, ()> {
    let raw = try_get_prop(scope, dict, field)?;
    if raw.is_undefined() {
        return Ok(v8::Array::new(scope, 0));
    }
    let ctx = format!(
        "Failed to construct 'PointerEvent': Failed to read the '{field}' property from 'PointerEventInit'"
    );
    let items = read_webidl_sequence(scope, raw, &ctx)?;
    for &item in &items {
        if !WebIdlStore::is_instance(scope, item, InterfaceId::PointerEvent) {
            throw_type_error(
                scope,
                &format!("{ctx}: Failed to convert value to 'PointerEvent'."),
            );
            return Err(());
        }
    }
    Ok(v8::Array::new_with_elements(scope, &items))
}

fn pointer_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "PointerEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_mouse_event_fields(scope, this, dict, "PointerEvent").is_err() {
        return;
    }

    let mut pointer_id = 0i32;
    let mut width = 1.0f64;
    let mut height = 1.0f64;
    let mut pressure = 0.0f64;
    let mut tangential_pressure = 0.0f64;
    let mut tilt_x = 0i32;
    let mut tilt_y = 0i32;
    let mut azimuth_angle = 0.0f64;
    let mut altitude_angle = FRAC_PI_2;
    let mut twist = 0i32;
    let mut pointer_type = String::new();
    let mut is_primary = false;
    let mut persistent_device_id = 0i32;
    let mut coalesced = v8::Array::new(scope, 0);
    let mut predicted = v8::Array::new(scope, 0);

    if let Some(d) = dict {
        let ctx =
            "Failed to construct 'PointerEvent': Failed to read property from 'PointerEventInit'";
        let Ok(v) = try_get_opt_i32(scope, d, "pointerId") else {
            return;
        };
        pointer_id = v.unwrap_or(0);
        let Ok(v) = try_get_opt_finite_f64(scope, d, "width", 1.0, ctx) else {
            return;
        };
        width = v;
        let Ok(v) = try_get_opt_finite_f64(scope, d, "height", 1.0, ctx) else {
            return;
        };
        height = v;
        let Ok(v) = try_get_opt_finite_f64(scope, d, "pressure", 0.0, ctx) else {
            return;
        };
        pressure = f64::from(v as f32);
        let Ok(v) = try_get_opt_finite_f64(scope, d, "tangentialPressure", 0.0, ctx) else {
            return;
        };
        tangential_pressure = f64::from(v as f32);
        let Ok(tx_opt) = try_get_opt_i32(scope, d, "tiltX") else {
            return;
        };
        let Ok(ty_opt) = try_get_opt_i32(scope, d, "tiltY") else {
            return;
        };
        tilt_x = tx_opt.unwrap_or(0);
        tilt_y = ty_opt.unwrap_or(0);
        let Ok(raw_alt) = try_get_prop(scope, d, "altitudeAngle") else {
            return;
        };
        let Ok(raw_az) = try_get_prop(scope, d, "azimuthAngle") else {
            return;
        };
        if raw_alt.is_undefined() && raw_az.is_undefined() {
            let (alt, az) = tilt_to_spherical(tilt_x, tilt_y);
            altitude_angle = alt;
            azimuth_angle = az;
        } else {
            let Ok(alt) = parse_finite_f64_val(scope, raw_alt, FRAC_PI_2, ctx) else {
                return;
            };
            let Ok(az) = parse_finite_f64_val(scope, raw_az, 0.0, ctx) else {
                return;
            };
            altitude_angle = alt;
            azimuth_angle = az;
        }
        let Ok(v) = try_get_opt_i32(scope, d, "twist") else {
            return;
        };
        twist = v.unwrap_or(0);
        let Ok(v) = try_get_opt_string(scope, d, "pointerType") else {
            return;
        };
        if let Some(s) = v {
            pointer_type = s;
        }
        let Ok(v) = try_get_opt_bool(scope, d, "isPrimary") else {
            return;
        };
        is_primary = v.unwrap_or(false);
        let Ok(v) = try_get_opt_i32(scope, d, "persistentDeviceId") else {
            return;
        };
        persistent_device_id = v.unwrap_or(0);
        let Ok(c) = parse_pointer_event_seq(scope, d, "coalescedEvents") else {
            return;
        };
        coalesced = c;
        let Ok(p) = parse_pointer_event_seq(scope, d, "predictedEvents") else {
            return;
        };
        predicted = p;
    }

    set_priv_i32(scope, this, PRIV_PTR_ID, pointer_id);
    set_priv_f64(scope, this, PRIV_PTR_WIDTH, width);
    set_priv_f64(scope, this, PRIV_PTR_HEIGHT, height);
    set_priv_f64(scope, this, PRIV_PTR_PRESSURE, pressure);
    set_priv_f64(scope, this, PRIV_PTR_TANGENTIAL, tangential_pressure);
    set_priv_i32(scope, this, PRIV_PTR_TILT_X, tilt_x);
    set_priv_i32(scope, this, PRIV_PTR_TILT_Y, tilt_y);
    set_priv_f64(scope, this, PRIV_PTR_AZIMUTH, azimuth_angle);
    set_priv_f64(scope, this, PRIV_PTR_ALTITUDE, altitude_angle);
    set_priv_i32(scope, this, PRIV_PTR_TWIST, twist);
    set_priv_str(scope, this, PRIV_PTR_TYPE, &pointer_type);
    set_priv_bool(scope, this, PRIV_PTR_PRIMARY, is_primary);
    set_priv_i32(
        scope,
        this,
        PRIV_PTR_PERSISTENT_DEV_ID,
        persistent_device_id,
    );
    set_private(scope, this, PRIV_PTR_COALESCED, coalesced.into());
    set_private(scope, this, PRIV_PTR_PREDICTED, predicted.into());

    wrap_event_state(
        scope,
        this,
        InterfaceId::PointerEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn ptr_get_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_PTR_ID, 0));
}

fn ptr_get_width<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PTR_WIDTH, 1.0));
}

fn ptr_get_height<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PTR_HEIGHT, 1.0));
}

fn ptr_get_pressure<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PTR_PRESSURE, 0.0));
}

fn ptr_get_tangential<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PTR_TANGENTIAL, 0.0));
}

fn ptr_get_tilt_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_PTR_TILT_X, 0));
}

fn ptr_get_tilt_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_PTR_TILT_Y, 0));
}

fn ptr_get_azimuth<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_PTR_AZIMUTH, 0.0));
}

fn ptr_get_altitude<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(
        scope,
        args.this(),
        PRIV_PTR_ALTITUDE,
        FRAC_PI_2,
    ));
}

fn ptr_get_twist<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_PTR_TWIST, 0));
}

fn ptr_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_str(scope, args.this(), PRIV_PTR_TYPE, "");
    rv.set(val);
}

fn ptr_get_primary<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_PTR_PRIMARY, false));
}

fn ptr_get_persistent_dev_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(
        scope,
        args.this(),
        PRIV_PTR_PERSISTENT_DEV_ID,
        0,
    ));
}

fn ptr_get_coalesced<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(clone_priv_array(scope, args.this(), PRIV_PTR_COALESCED).into());
}

fn ptr_get_predicted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(clone_priv_array(scope, args.this(), PRIV_PTR_PREDICTED).into());
}

// ---------------------------------------------------------------------------
// WheelEvent (inherits MouseEvent)
// ---------------------------------------------------------------------------

fn wheel_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "WheelEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_mouse_event_fields(scope, this, dict, "WheelEvent").is_err() {
        return;
    }

    let mut delta_x = 0.0f64;
    let mut delta_y = 0.0f64;
    let mut delta_z = 0.0f64;
    let mut delta_mode = 0u32;
    let mut wheel_delta_x = 0i32;
    let mut wheel_delta_y = 0i32;

    if let Some(d) = dict {
        let ctx = "Failed to construct 'WheelEvent': Failed to read property from 'WheelEventInit'";
        let Ok(raw_dx) = try_get_prop(scope, d, "deltaX") else {
            return;
        };
        let has_dx = !raw_dx.is_undefined();
        let Ok(dx) = parse_finite_f64_val(scope, raw_dx, 0.0, ctx) else {
            return;
        };
        let Ok(raw_dy) = try_get_prop(scope, d, "deltaY") else {
            return;
        };
        let has_dy = !raw_dy.is_undefined();
        let Ok(dy) = parse_finite_f64_val(scope, raw_dy, 0.0, ctx) else {
            return;
        };
        let Ok(dz) = try_get_opt_finite_f64(scope, d, "deltaZ", 0.0, ctx) else {
            return;
        };
        let Ok(dm) = try_get_opt_u32(scope, d, "deltaMode") else {
            return;
        };
        let Ok(wdx_opt) = try_get_opt_i32(scope, d, "wheelDeltaX") else {
            return;
        };
        let Ok(wdy_opt) = try_get_opt_i32(scope, d, "wheelDeltaY") else {
            return;
        };
        delta_x = if has_dx {
            dx
        } else {
            -f64::from(wdx_opt.unwrap_or(0))
        };
        delta_y = if has_dy {
            dy
        } else {
            -f64::from(wdy_opt.unwrap_or(0))
        };
        delta_z = dz;
        delta_mode = dm.unwrap_or(0);
        wheel_delta_x = wdx_opt.unwrap_or(delta_x as i32);
        wheel_delta_y = wdy_opt.unwrap_or(delta_y as i32);
    }

    set_priv_f64(scope, this, PRIV_WH_DELTA_X, delta_x);
    set_priv_f64(scope, this, PRIV_WH_DELTA_Y, delta_y);
    set_priv_f64(scope, this, PRIV_WH_DELTA_Z, delta_z);
    set_priv_u32(scope, this, PRIV_WH_DELTA_MODE, delta_mode);
    set_priv_i32(scope, this, PRIV_WH_WHEEL_DELTA_X, wheel_delta_x);
    set_priv_i32(scope, this, PRIV_WH_WHEEL_DELTA_Y, wheel_delta_y);

    wrap_event_state(
        scope,
        this,
        InterfaceId::WheelEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn wh_get_delta_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_WH_DELTA_X, 0.0));
}

fn wh_get_delta_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_WH_DELTA_Y, 0.0));
}

fn wh_get_delta_z<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_WH_DELTA_Z, 0.0));
}

fn wh_get_delta_mode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(get_priv_u32(scope, args.this(), PRIV_WH_DELTA_MODE, 0));
}

fn wh_get_wheel_delta_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_WH_WHEEL_DELTA_X, 0));
}

fn wh_get_wheel_delta_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_int32(get_priv_i32(scope, args.this(), PRIV_WH_WHEEL_DELTA_Y, 0));
}

fn wh_get_wheel_delta<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let wdy = get_priv_i32(scope, args.this(), PRIV_WH_WHEEL_DELTA_Y, 0);
    if wdy != 0 {
        rv.set_int32(wdy);
    } else {
        rv.set_int32(get_priv_i32(scope, args.this(), PRIV_WH_WHEEL_DELTA_X, 0));
    }
}

// ---------------------------------------------------------------------------
// DragEvent (inherits MouseEvent)
// ---------------------------------------------------------------------------

fn drag_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "DragEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let this = args.this();
    if init_mouse_event_fields(scope, this, dict, "DragEvent").is_err() {
        return;
    }
    let dt: v8::Local<v8::Value> = if let Some(d) = dict {
        let Ok(raw) = try_get_prop(scope, d, "dataTransfer") else {
            return;
        };
        let Ok(v) = validate_object_opt(
            scope,
            raw,
            "DataTransfer",
            "Failed to construct 'DragEvent': Failed to read the 'dataTransfer' property from 'DragEventInit'",
        ) else {
            return;
        };
        v
    } else {
        v8::null(scope).into()
    };
    set_private(scope, this, PRIV_DRAG_DT, dt);
    wrap_event_state(
        scope,
        this,
        InterfaceId::DragEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn drag_get_data_transfer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DRAG_DT);
    rv.set(val);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::PointerEvent, pointer_event_ctor, 1)
        .inherit(InterfaceId::MouseEvent)
        .getter("pointerId", ptr_get_id)
        .getter("width", ptr_get_width)
        .getter("height", ptr_get_height)
        .getter("pressure", ptr_get_pressure)
        .getter("tiltX", ptr_get_tilt_x)
        .getter("tiltY", ptr_get_tilt_y)
        .getter("azimuthAngle", ptr_get_azimuth)
        .getter("altitudeAngle", ptr_get_altitude)
        .getter("tangentialPressure", ptr_get_tangential)
        .getter("twist", ptr_get_twist)
        .getter("pointerType", ptr_get_type)
        .getter("isPrimary", ptr_get_primary)
        .getter("persistentDeviceId", ptr_get_persistent_dev_id)
        .method("getCoalescedEvents", ptr_get_coalesced, 0)
        .method("getPredictedEvents", ptr_get_predicted, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::WheelEvent, wheel_event_ctor, 1)
        .inherit(InterfaceId::MouseEvent)
        .getter("deltaX", wh_get_delta_x)
        .getter("deltaY", wh_get_delta_y)
        .getter("deltaZ", wh_get_delta_z)
        .getter("deltaMode", wh_get_delta_mode)
        .getter("wheelDeltaX", wh_get_wheel_delta_x)
        .getter("wheelDeltaY", wh_get_wheel_delta_y)
        .getter("wheelDelta", wh_get_wheel_delta)
        .constant_u32("DOM_DELTA_PIXEL", 0)
        .constant_u32("DOM_DELTA_LINE", 1)
        .constant_u32("DOM_DELTA_PAGE", 2)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DragEvent, drag_event_ctor, 1)
        .inherit(InterfaceId::MouseEvent)
        .getter("dataTransfer", drag_get_data_transfer)
        .finish();
}
