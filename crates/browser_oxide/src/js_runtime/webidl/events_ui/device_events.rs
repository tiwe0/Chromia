//! Native V8 `[Exposed=Window]` W3C Device Orientation & Motion Events:
//! - `DeviceMotionEventAcceleration` (illegal constructor)
//! - `DeviceMotionEventRotationRate` (illegal constructor)
//! - `DeviceMotionEvent`
//! - `DeviceOrientationEvent`

use super::shared::{
    get_priv_bool, get_priv_f64, get_priv_nullable, parse_ctor_args, parse_event_init_flags,
    set_priv_bool, set_priv_f64, try_get_opt_finite_f64, try_get_opt_nullable_finite_f64,
    wrap_event_state,
};
use crate::js_runtime::webidl::builder::{
    set_private, throw_type_error, try_get_opt_bool, try_get_prop, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_DM_ACCEL: &str = "__bo_dm_accel__";
const PRIV_DM_ACCEL_G: &str = "__bo_dm_accel_g__";
const PRIV_DM_ROT: &str = "__bo_dm_rot__";
const PRIV_DM_INTERVAL: &str = "__bo_dm_interval__";

const PRIV_DO_ALPHA: &str = "__bo_do_alpha__";
const PRIV_DO_BETA: &str = "__bo_do_beta__";
const PRIV_DO_GAMMA: &str = "__bo_do_gamma__";
const PRIV_DO_ABSOLUTE: &str = "__bo_do_absolute__";

/// Pure-POD backing state for `DeviceMotionEventAcceleration`.
struct AccelState {
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
}

/// Pure-POD backing state for `DeviceMotionEventRotationRate`.
struct RotRateState {
    alpha: Option<f64>,
    beta: Option<f64>,
    gamma: Option<f64>,
}

fn parse_accel_dict<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw: v8::Local<'s, v8::Value>,
    field: &str,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    if raw.is_undefined() {
        return Ok(v8::null(scope).into());
    }
    let (x, y, z) = if raw.is_null() {
        (None, None, None)
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(raw) {
        let ctx = format!(
            "Failed to construct 'DeviceMotionEvent': Failed to read the '{field}' property from 'DeviceMotionEventInit'"
        );
        let x = try_get_opt_nullable_finite_f64(scope, obj, "x", &ctx)?;
        let y = try_get_opt_nullable_finite_f64(scope, obj, "y", &ctx)?;
        let z = try_get_opt_nullable_finite_f64(scope, obj, "z", &ctx)?;
        (x, y, z)
    } else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'DeviceMotionEvent': Failed to read the '{field}' property \
                 from 'DeviceMotionEventInit': The provided value is not of type \
                 'DeviceMotionEventAccelerationInit'."
            ),
        );
        return Err(());
    };
    let inst = WebIdlStore::new_instance(
        scope,
        InterfaceId::DeviceMotionEventAcceleration,
        AccelState { x, y, z },
    )
    .ok_or(())?;
    Ok(inst.into())
}

fn parse_rot_rate_dict<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw: v8::Local<'s, v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, ()> {
    if raw.is_undefined() {
        return Ok(v8::null(scope).into());
    }
    let (alpha, beta, gamma) = if raw.is_null() {
        (None, None, None)
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(raw) {
        let ctx = "Failed to construct 'DeviceMotionEvent': Failed to read the 'rotationRate' property from 'DeviceMotionEventInit'";
        let alpha = try_get_opt_nullable_finite_f64(scope, obj, "alpha", ctx)?;
        let beta = try_get_opt_nullable_finite_f64(scope, obj, "beta", ctx)?;
        let gamma = try_get_opt_nullable_finite_f64(scope, obj, "gamma", ctx)?;
        (alpha, beta, gamma)
    } else {
        throw_type_error(
            scope,
            "Failed to construct 'DeviceMotionEvent': Failed to read the 'rotationRate' property \
             from 'DeviceMotionEventInit': The provided value is not of type \
             'DeviceMotionEventRotationRateInit'.",
        );
        return Err(());
    };
    let inst = WebIdlStore::new_instance(
        scope,
        InterfaceId::DeviceMotionEventRotationRate,
        RotRateState { alpha, beta, gamma },
    )
    .ok_or(())?;
    Ok(inst.into())
}

// ---------------------------------------------------------------------------
// DeviceMotionEventAcceleration getters
// ---------------------------------------------------------------------------

fn set_opt_f64(mut rv: v8::ReturnValue, v: Option<f64>) {
    match v {
        Some(n) => rv.set_double(n),
        None => rv.set_null(),
    }
}

fn accel_get_x<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<AccelState, _>(
        scope,
        args.this().into(),
        InterfaceId::DeviceMotionEventAcceleration,
        |s| s.x,
    )
    .flatten();
    set_opt_f64(rv, v);
}

fn accel_get_y<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<AccelState, _>(
        scope,
        args.this().into(),
        InterfaceId::DeviceMotionEventAcceleration,
        |s| s.y,
    )
    .flatten();
    set_opt_f64(rv, v);
}

fn accel_get_z<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<AccelState, _>(
        scope,
        args.this().into(),
        InterfaceId::DeviceMotionEventAcceleration,
        |s| s.z,
    )
    .flatten();
    set_opt_f64(rv, v);
}

// ---------------------------------------------------------------------------
// DeviceMotionEventRotationRate getters
// ---------------------------------------------------------------------------

fn rot_get_alpha<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<RotRateState, _>(
        scope,
        args.this().into(),
        InterfaceId::DeviceMotionEventRotationRate,
        |s| s.alpha,
    )
    .flatten();
    set_opt_f64(rv, v);
}

fn rot_get_beta<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<RotRateState, _>(
        scope,
        args.this().into(),
        InterfaceId::DeviceMotionEventRotationRate,
        |s| s.beta,
    )
    .flatten();
    set_opt_f64(rv, v);
}

fn rot_get_gamma<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<RotRateState, _>(
        scope,
        args.this().into(),
        InterfaceId::DeviceMotionEventRotationRate,
        |s| s.gamma,
    )
    .flatten();
    set_opt_f64(rv, v);
}

// ---------------------------------------------------------------------------
// DeviceMotionEvent
// ---------------------------------------------------------------------------

fn device_motion_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "DeviceMotionEvent", 1) else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut accel: v8::Local<v8::Value> = v8::null(scope).into();
    let mut accel_g: v8::Local<v8::Value> = v8::null(scope).into();
    let mut rot: v8::Local<v8::Value> = v8::null(scope).into();
    let mut interval = 0.0f64;

    if let Some(d) = dict {
        let Ok(raw_a) = try_get_prop(scope, d, "acceleration") else {
            return;
        };
        let Ok(a) = parse_accel_dict(scope, raw_a, "acceleration") else {
            return;
        };
        accel = a;

        let Ok(raw_ag) = try_get_prop(scope, d, "accelerationIncludingGravity") else {
            return;
        };
        let Ok(ag) = parse_accel_dict(scope, raw_ag, "accelerationIncludingGravity") else {
            return;
        };
        accel_g = ag;

        let Ok(raw_r) = try_get_prop(scope, d, "rotationRate") else {
            return;
        };
        let Ok(r) = parse_rot_rate_dict(scope, raw_r) else {
            return;
        };
        rot = r;

        let Ok(iv) = try_get_opt_finite_f64(
            scope,
            d,
            "interval",
            0.0,
            "Failed to construct 'DeviceMotionEvent': Failed to read the 'interval' property from 'DeviceMotionEventInit'",
        ) else {
            return;
        };
        interval = iv;
    }

    let this = args.this();
    set_private(scope, this, PRIV_DM_ACCEL, accel);
    set_private(scope, this, PRIV_DM_ACCEL_G, accel_g);
    set_private(scope, this, PRIV_DM_ROT, rot);
    set_priv_f64(scope, this, PRIV_DM_INTERVAL, interval);
    wrap_event_state(
        scope,
        this,
        InterfaceId::DeviceMotionEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn dm_get_accel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DM_ACCEL);
    rv.set(val);
}

fn dm_get_accel_g<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DM_ACCEL_G);
    rv.set(val);
}

fn dm_get_rot<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DM_ROT);
    rv.set(val);
}

fn dm_get_interval<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(get_priv_f64(scope, args.this(), PRIV_DM_INTERVAL, 0.0));
}

// ---------------------------------------------------------------------------
// DeviceOrientationEvent
// ---------------------------------------------------------------------------

fn set_opt_priv_f64(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: Option<f64>,
) {
    let v: v8::Local<v8::Value> = match val {
        Some(n) => v8::Number::new(scope, n).into(),
        None => v8::null(scope).into(),
    };
    set_private(scope, this, key, v);
}

fn device_orientation_event_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some((event_type, dict)) = parse_ctor_args(scope, &args, "DeviceOrientationEvent", 1)
    else {
        return;
    };
    let Ok((bubbles, cancelable, composed)) = parse_event_init_flags(scope, dict) else {
        return;
    };
    let mut alpha = None;
    let mut beta = None;
    let mut gamma = None;
    let mut absolute = false;

    if let Some(d) = dict {
        let ctx = "Failed to construct 'DeviceOrientationEvent': Failed to read property from 'DeviceOrientationEventInit'";
        let Ok(a) = try_get_opt_nullable_finite_f64(scope, d, "alpha", ctx) else {
            return;
        };
        alpha = a;
        let Ok(b) = try_get_opt_nullable_finite_f64(scope, d, "beta", ctx) else {
            return;
        };
        beta = b;
        let Ok(g) = try_get_opt_nullable_finite_f64(scope, d, "gamma", ctx) else {
            return;
        };
        gamma = g;
        let Ok(abs) = try_get_opt_bool(scope, d, "absolute") else {
            return;
        };
        absolute = abs.unwrap_or(false);
    }

    let this = args.this();
    set_opt_priv_f64(scope, this, PRIV_DO_ALPHA, alpha);
    set_opt_priv_f64(scope, this, PRIV_DO_BETA, beta);
    set_opt_priv_f64(scope, this, PRIV_DO_GAMMA, gamma);
    set_priv_bool(scope, this, PRIV_DO_ABSOLUTE, absolute);
    wrap_event_state(
        scope,
        this,
        InterfaceId::DeviceOrientationEvent,
        event_type,
        bubbles,
        cancelable,
        composed,
    );
}

fn do_get_alpha<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DO_ALPHA);
    rv.set(val);
}

fn do_get_beta<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DO_BETA);
    rv.set(val);
}

fn do_get_gamma<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let val = get_priv_nullable(scope, args.this(), PRIV_DO_GAMMA);
    rv.set(val);
}

fn do_get_absolute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(get_priv_bool(scope, args.this(), PRIV_DO_ABSOLUTE, false));
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DeviceMotionEventAcceleration)
        .getter("x", accel_get_x)
        .getter("y", accel_get_y)
        .getter("z", accel_get_z)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::DeviceMotionEventRotationRate)
        .getter("alpha", rot_get_alpha)
        .getter("beta", rot_get_beta)
        .getter("gamma", rot_get_gamma)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::DeviceMotionEvent,
        device_motion_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("acceleration", dm_get_accel)
    .getter("accelerationIncludingGravity", dm_get_accel_g)
    .getter("rotationRate", dm_get_rot)
    .getter("interval", dm_get_interval)
    .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::DeviceOrientationEvent,
        device_orientation_event_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("alpha", do_get_alpha)
    .getter("beta", do_get_beta)
    .getter("gamma", do_get_gamma)
    .getter("absolute", do_get_absolute)
    .finish();
}
