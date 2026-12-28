//! Native `AudioParam` binding (W3C Web Audio §1.5) with pure-POD parameter
//! forwarding hooks into `ContextState` (zero `v8::Global` cycles).

use super::context::ContextState;
use crate::js_runtime::webidl::builder::{
    throw_range_error, throw_type_error, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

/// Optional pure-POD link back to the owning `BaseAudioContext`'s offline
/// render parameters (Oscillator frequency, DynamicsCompressor params).
#[derive(Clone)]
pub(crate) enum ParamHook {
    None,
    OscFreq(Rc<RefCell<ContextState>>),
    CompThreshold(Rc<RefCell<ContextState>>),
    CompKnee(Rc<RefCell<ContextState>>),
    CompRatio(Rc<RefCell<ContextState>>),
    CompAttack(Rc<RefCell<ContextState>>),
    CompRelease(Rc<RefCell<ContextState>>),
}

impl ParamHook {
    fn sync(&self, val: f64) {
        match self {
            Self::None => {}
            Self::OscFreq(c) => c.borrow_mut().osc_freq = val,
            Self::CompThreshold(c) => c.borrow_mut().comp_threshold = val,
            Self::CompKnee(c) => c.borrow_mut().comp_knee = val,
            Self::CompRatio(c) => c.borrow_mut().comp_ratio = val,
            Self::CompAttack(c) => c.borrow_mut().comp_attack = val,
            Self::CompRelease(c) => c.borrow_mut().comp_release = val,
        }
    }
}

pub(crate) struct AudioParamState {
    pub value: f32,
    pub default_value: f32,
    pub min_value: f32,
    pub max_value: f32,
    pub automation_rate: String,
    pub hook: ParamHook,
}

/// Register the native `AudioParam` interface (illegal constructor).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AudioParam)
        .getter_setter("value", param_value_get, param_value_set)
        .getter_setter(
            "automationRate",
            param_automation_rate_get,
            param_automation_rate_set,
        )
        .getter("defaultValue", param_default_value_get)
        .getter("minValue", param_min_value_get)
        .getter("maxValue", param_max_value_get)
        .method("setValueAtTime", param_set_value_at_time_cb, 2)
        .method("linearRampToValueAtTime", param_ramp_cb, 2)
        .method("exponentialRampToValueAtTime", param_ramp_cb, 2)
        .method("setTargetAtTime", param_set_target_cb, 3)
        .method("setValueCurveAtTime", param_set_curve_cb, 3)
        .method("cancelScheduledValues", param_cancel_cb, 1)
        .method("cancelAndHoldAtTime", param_cancel_cb, 1)
        .finish();
}

/// Construct a native `AudioParam` instance with bounds and optional hook.
pub(crate) fn new_audio_param<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    default_value: f32,
    min_value: f32,
    max_value: f32,
    hook: ParamHook,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioParamState {
        value: default_value,
        default_value,
        min_value,
        max_value,
        automation_rate: "a-rate".to_string(),
        hook,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::AudioParam, state)
}

/// Read the current `f64` value of a native `AudioParam` object.
pub(crate) fn read_param_value(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> f64 {
    WebIdlStore::clone_rc::<AudioParamState>(scope, val, InterfaceId::AudioParam)
        .map(|rc| f64::from(rc.borrow().value))
        .unwrap_or(0.0)
}

/// Update an `AudioParam`'s value programmatically (clamped to `[min, max]`)
/// and propagate the clamped value through its hook. Non-finite inputs are
/// ignored as defense-in-depth (callers validate finiteness up front).
pub(crate) fn set_param_value_direct(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
    new_val: f64,
) {
    if !new_val.is_finite() {
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioParamState>(scope, val, InterfaceId::AudioParam)
    {
        let (clamped, hook) = {
            let mut st = rc.borrow_mut();
            let clamped = (new_val as f32).clamp(st.min_value, st.max_value);
            st.value = clamped;
            (clamped, st.hook.clone())
        };
        hook.sync(f64::from(clamped));
    }
}

fn param_value_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioParamState>(scope, args.this().into(), InterfaceId::AudioParam)
    {
        rv.set_double(f64::from(rc.borrow().value));
    }
}

fn param_value_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(
            scope,
            "Failed to set the 'value' property on 'AudioParam': The provided float value is non-finite.",
        );
        return;
    }
    set_param_value_direct(scope, args.this().into(), n);
}

fn param_automation_rate_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioParamState>(scope, args.this().into(), InterfaceId::AudioParam)
    {
        let s = rc.borrow().automation_rate.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn param_automation_rate_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if s == "a-rate" || s == "k-rate" {
        if let Some(rc) = WebIdlStore::clone_rc::<AudioParamState>(
            scope,
            args.this().into(),
            InterfaceId::AudioParam,
        ) {
            rc.borrow_mut().automation_rate = s;
        }
    }
}

fn param_default_value_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioParamState>(scope, args.this().into(), InterfaceId::AudioParam)
    {
        rv.set_double(f64::from(rc.borrow().default_value));
    }
}

fn param_min_value_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioParamState>(scope, args.this().into(), InterfaceId::AudioParam)
    {
        rv.set_double(f64::from(rc.borrow().min_value));
    }
}

fn param_max_value_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioParamState>(scope, args.this().into(), InterfaceId::AudioParam)
    {
        rv.set_double(f64::from(rc.borrow().max_value));
    }
}

fn param_set_value_at_time_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'setValueAtTime' on 'AudioParam': 2 arguments required.",
        );
        return;
    }
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(t) = args.get(1).number_value(scope) else {
        return;
    };
    if !v.is_finite() || !t.is_finite() || t < 0.0 {
        throw_type_error(
            scope,
            "Failed to execute 'setValueAtTime' on 'AudioParam': Invalid value or startTime.",
        );
        return;
    }
    set_param_value_direct(scope, args.this().into(), v);
    rv.set(args.this().into());
}

fn param_ramp_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute ramp on 'AudioParam': 2 arguments required.",
        );
        return;
    }
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(t) = args.get(1).number_value(scope) else {
        return;
    };
    if !v.is_finite() || !t.is_finite() || t < 0.0 {
        throw_type_error(
            scope,
            "Failed to execute ramp on 'AudioParam': Invalid argument.",
        );
        return;
    }
    set_param_value_direct(scope, args.this().into(), v);
    rv.set(args.this().into());
}

fn param_set_target_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 3 {
        throw_type_error(
            scope,
            "Failed to execute 'setTargetAtTime' on 'AudioParam': 3 arguments required.",
        );
        return;
    }
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    let Some(t) = args.get(1).number_value(scope) else {
        return;
    };
    let Some(tc) = args.get(2).number_value(scope) else {
        return;
    };
    if !v.is_finite() || !t.is_finite() || !tc.is_finite() {
        throw_type_error(
            scope,
            "Failed to execute 'setTargetAtTime' on 'AudioParam': arguments must be finite.",
        );
        return;
    }
    if t < 0.0 || tc < 0.0 {
        throw_range_error(
            scope,
            "Failed to execute 'setTargetAtTime' on 'AudioParam': startTime and timeConstant must be non-negative.",
        );
        return;
    }
    set_param_value_direct(scope, args.this().into(), v);
    rv.set(args.this().into());
}

fn param_set_curve_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 3 {
        throw_type_error(
            scope,
            "Failed to execute 'setValueCurveAtTime' on 'AudioParam': 3 arguments required.",
        );
        return;
    }
    rv.set(args.this().into());
}

fn param_cancel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute cancel method on 'AudioParam': 1 argument required.",
        );
        return;
    }
    rv.set(args.this().into());
}
