//! Native `AudioNode`, `AudioDestinationNode`, `GainNode`, and
//! `DynamicsCompressorNode` bindings plus shared `AudioNodeState`.
//!
//! All JS-referenced links (`context`, `[SameObject]` `AudioParam`s) live
//! strictly in `v8::Private` slots on the wrapper object so V8 GC traces
//! cyclic graphs cleanly with zero `v8::Global` roots.

use super::context::{get_context_state, ContextState};
use super::param::{new_audio_param, set_param_value_direct, ParamHook};
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_f64, try_get_opt_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) const PRIV_NODE_CONTEXT: &str = "__bo_an_context__";
const PRIV_GAIN_PARAM: &str = "__bo_gn_gain__";
const PRIV_COMP_THRESHOLD: &str = "__bo_dc_threshold__";
const PRIV_COMP_KNEE: &str = "__bo_dc_knee__";
const PRIV_COMP_RATIO: &str = "__bo_dc_ratio__";
const PRIV_COMP_ATTACK: &str = "__bo_dc_attack__";
const PRIV_COMP_RELEASE: &str = "__bo_dc_release__";

pub(super) enum NodeExtra {
    Generic,
    Destination {
        max_channel_count: u32,
    },
    Oscillator {
        osc_type: String,
        ctx: Rc<RefCell<ContextState>>,
    },
    BufferSource {
        loop_flag: bool,
        loop_start: f64,
        loop_end: f64,
    },
    Biquad {
        filter_type: String,
        sample_rate: f64,
    },
    Analyser {
        fft_size: u32,
        min_decibels: f64,
        max_decibels: f64,
        smoothing: f64,
        time_domain: Option<Vec<f32>>,
        prev_mags: Option<Vec<f32>>,
    },
}

#[derive(Default)]
struct CompInit {
    threshold: Option<f64>,
    knee: Option<f64>,
    ratio: Option<f64>,
    attack: Option<f64>,
    release: Option<f64>,
}

pub(super) struct AudioNodeState {
    pub number_of_inputs: u32,
    pub number_of_outputs: u32,
    pub channel_count: u32,
    pub channel_count_mode: String,
    pub channel_interpretation: String,
    pub extra: NodeExtra,
}

impl AudioNodeState {
    pub(super) fn new(inputs: u32, outputs: u32, channels: u32, extra: NodeExtra) -> Self {
        Self {
            number_of_inputs: inputs,
            number_of_outputs: outputs,
            channel_count: channels,
            channel_count_mode: "max".to_string(),
            channel_interpretation: "speakers".to_string(),
            extra,
        }
    }
}

/// Register `AudioNode`, `AudioDestinationNode`, `GainNode`, and
/// `DynamicsCompressorNode`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AudioNode)
        .inherit(InterfaceId::EventTarget)
        .getter("context", an_context_get)
        .getter("numberOfInputs", an_inputs_get)
        .getter("numberOfOutputs", an_outputs_get)
        .getter_setter("channelCount", an_ch_count_get, an_ch_count_set)
        .getter_setter("channelCountMode", an_ch_mode_get, an_ch_mode_set)
        .getter_setter("channelInterpretation", an_ch_interp_get, an_ch_interp_set)
        .method("connect", an_connect_cb, 1)
        .method("disconnect", an_disconnect_cb, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AudioDestinationNode)
        .inherit(InterfaceId::AudioNode)
        .getter("maxChannelCount", dest_max_ch_get)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::GainNode, gain_ctor_cb, 1)
        .inherit(InterfaceId::AudioNode)
        .getter("gain", gain_param_get)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DynamicsCompressorNode, comp_ctor_cb, 1)
        .inherit(InterfaceId::AudioNode)
        .getter("threshold", comp_threshold_get)
        .getter("knee", comp_knee_get)
        .getter("ratio", comp_ratio_get)
        .getter("reduction", comp_reduction_get)
        .getter("attack", comp_attack_get)
        .getter("release", comp_release_get)
        .finish();
}

/// Validate arg 0 of a constructable `AudioNode` subclass is a `BaseAudioContext`.
pub(super) fn require_audio_context<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    iface_name: &str,
) -> Option<(v8::Local<'s, v8::Object>, Rc<RefCell<ContextState>>)> {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let Ok(ctx_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': parameter 1 is not of type 'BaseAudioContext'."
            ),
        );
        return None;
    };
    let Some(ctx_rc) = get_context_state(scope, ctx_obj) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct '{iface_name}': parameter 1 is not of type 'BaseAudioContext'."
            ),
        );
        return None;
    };
    Some((ctx_obj, ctx_rc))
}

/// Read an optional finite `f64` dictionary member (WebIDL `float`/`double`),
/// throwing `TypeError` on `NaN`/`±Infinity` and returning `None` if an
/// exception was thrown.
pub(super) fn try_get_opt_finite_f64(
    scope: &mut v8::PinScope,
    opts: v8::Local<v8::Object>,
    key: &str,
    iface_name: &str,
) -> Option<Option<f64>> {
    match try_get_opt_f64(scope, opts, key) {
        Ok(Some(v)) if !v.is_finite() => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to construct '{iface_name}': Failed to read the '{key}' property: The provided float value is non-finite."
                ),
            );
            None
        }
        Ok(opt) => Some(opt),
        Err(_) => None,
    }
}

/// Apply optional base `AudioNodeOptions` (`channelCount`, `channelCountMode`,
/// `channelInterpretation`) from `opts_val`. Returns `false` if an exception was thrown.
pub(super) fn apply_node_options(
    scope: &mut v8::PinScope,
    opts_val: v8::Local<v8::Value>,
    st: &mut AudioNodeState,
    iface_name: &str,
) -> bool {
    if opts_val.is_undefined() || opts_val.is_null() {
        return true;
    }
    let Ok(opts) = v8::Local::<v8::Object>::try_from(opts_val) else {
        throw_type_error(
            scope,
            &format!("Failed to construct '{iface_name}': options is not an object."),
        );
        return false;
    };
    match try_get_opt_f64(scope, opts, "channelCount") {
        Ok(Some(cc)) => {
            if !cc.is_finite() {
                throw_dom_exception(
                    scope,
                    "The channelCount provided is outside the range [1, 32].",
                    "NotSupportedError",
                );
                return false;
            }
            let cc_i = cc as i32;
            if !(1..=32).contains(&cc_i) {
                throw_dom_exception(
                    scope,
                    "The channelCount provided is outside the range [1, 32].",
                    "NotSupportedError",
                );
                return false;
            }
            st.channel_count = cc_i as u32;
        }
        Ok(None) => {}
        Err(_) => return false,
    }
    match try_get_opt_string(scope, opts, "channelCountMode") {
        Ok(Some(mode)) => {
            if matches!(mode.as_str(), "max" | "clamped-max" | "explicit") {
                st.channel_count_mode = mode;
            }
        }
        Ok(None) => {}
        Err(_) => return false,
    }
    match try_get_opt_string(scope, opts, "channelInterpretation") {
        Ok(Some(interp)) => {
            if matches!(interp.as_str(), "speakers" | "discrete") {
                st.channel_interpretation = interp;
            }
        }
        Ok(None) => {}
        Err(_) => return false,
    }
    true
}

// ============================================================================
// Factory helpers used by BaseAudioContext.create*()
// ============================================================================

pub(super) fn new_generic_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
    inputs: u32,
    outputs: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        inputs,
        outputs,
        2,
        NodeExtra::Generic,
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::AudioNode, state)?;
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    Some(obj)
}

pub(super) fn new_destination_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
    channels: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        1,
        0,
        channels,
        NodeExtra::Destination {
            max_channel_count: 2.max(channels),
        },
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::AudioDestinationNode, state)?;
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    Some(obj)
}

fn init_gain_node(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    ctx_obj: v8::Local<v8::Object>,
    gain_val: f32,
) -> bool {
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    let Some(gp) = new_audio_param(scope, 1.0, -f32::MAX, f32::MAX, ParamHook::None) else {
        return false;
    };
    if (gain_val - 1.0).abs() > f32::EPSILON {
        set_param_value_direct(scope, gp.into(), f64::from(gain_val));
    }
    set_private(scope, obj, PRIV_GAIN_PARAM, gp.into());
    true
}

pub(super) fn new_gain_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        1,
        1,
        2,
        NodeExtra::Generic,
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::GainNode, state)?;
    init_gain_node(scope, obj, ctx_obj, 1.0).then_some(obj)
}

fn init_comp_node(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    ctx_obj: v8::Local<v8::Object>,
    ctx_rc: &Rc<RefCell<ContextState>>,
    init: CompInit,
) -> bool {
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    let specs = [
        (
            PRIV_COMP_THRESHOLD,
            -24.0_f32,
            -100.0_f32,
            0.0_f32,
            ParamHook::CompThreshold(ctx_rc.clone()),
            init.threshold,
        ),
        (
            PRIV_COMP_KNEE,
            30.0,
            0.0,
            40.0,
            ParamHook::CompKnee(ctx_rc.clone()),
            init.knee,
        ),
        (
            PRIV_COMP_RATIO,
            12.0,
            1.0,
            20.0,
            ParamHook::CompRatio(ctx_rc.clone()),
            init.ratio,
        ),
        (
            PRIV_COMP_ATTACK,
            0.003,
            0.0,
            1.0,
            ParamHook::CompAttack(ctx_rc.clone()),
            init.attack,
        ),
        (
            PRIV_COMP_RELEASE,
            0.25,
            0.0,
            1.0,
            ParamHook::CompRelease(ctx_rc.clone()),
            init.release,
        ),
    ];
    for (priv_key, def, min_v, max_v, hook, override_v) in specs {
        let Some(p) = new_audio_param(scope, def, min_v, max_v, hook) else {
            return false;
        };
        if let Some(v) = override_v {
            set_param_value_direct(scope, p.into(), v);
        }
        set_private(scope, obj, priv_key, p.into());
    }
    true
}

pub(super) fn new_compressor_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
    ctx_rc: &Rc<RefCell<ContextState>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        1,
        1,
        2,
        NodeExtra::Generic,
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::DynamicsCompressorNode, state)?;
    init_comp_node(scope, obj, ctx_obj, ctx_rc, CompInit::default()).then_some(obj)
}

// ============================================================================
// AudioNode, AudioDestinationNode, GainNode, DynamicsCompressorNode callbacks
// ============================================================================

fn an_context_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_NODE_CONTEXT) {
        rv.set(v);
    }
}

fn an_inputs_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, args.this().into(), InterfaceId::AudioNode)
    {
        rv.set_uint32(rc.borrow().number_of_inputs);
    }
}

fn an_outputs_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, args.this().into(), InterfaceId::AudioNode)
    {
        rv.set_uint32(rc.borrow().number_of_outputs);
    }
}

fn an_ch_count_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, args.this().into(), InterfaceId::AudioNode)
    {
        rv.set_uint32(rc.borrow().channel_count);
    }
}

fn an_ch_count_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    if !(1..=32).contains(&n) {
        throw_dom_exception(
            scope,
            "Failed to set 'channelCount' on 'AudioNode': must be in [1, 32].",
            "NotSupportedError",
        );
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, args.this().into(), InterfaceId::AudioNode)
    {
        rc.borrow_mut().channel_count = n as u32;
    }
}

fn an_ch_mode_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, args.this().into(), InterfaceId::AudioNode)
    {
        let s = rc.borrow().channel_count_mode.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn an_ch_mode_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if matches!(s.as_str(), "max" | "clamped-max" | "explicit") {
        if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
            scope,
            args.this().into(),
            InterfaceId::AudioNode,
        ) {
            rc.borrow_mut().channel_count_mode = s;
        }
    }
}

fn an_ch_interp_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, args.this().into(), InterfaceId::AudioNode)
    {
        let s = rc.borrow().channel_interpretation.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn an_ch_interp_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if matches!(s.as_str(), "speakers" | "discrete") {
        if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
            scope,
            args.this().into(),
            InterfaceId::AudioNode,
        ) {
            rc.borrow_mut().channel_interpretation = s;
        }
    }
}

fn an_connect_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'connect' on 'AudioNode': 1 argument required, but only 0 present.",
        );
        return;
    }
    let dst = args.get(0);
    if WebIdlStore::is_instance(scope, dst, InterfaceId::AudioNode) {
        rv.set(dst);
    } else if WebIdlStore::is_instance(scope, dst, InterfaceId::AudioParam) {
        rv.set_undefined();
    } else {
        throw_type_error(
            scope,
            "Failed to execute 'connect' on 'AudioNode': Overload resolution failed.",
        );
    }
}

fn an_disconnect_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn dest_max_ch_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioDestinationNode,
    ) {
        if let NodeExtra::Destination { max_channel_count } = rc.borrow().extra {
            rv.set_uint32(max_channel_count);
            return;
        }
    }
    rv.set_uint32(2);
}

fn gain_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "GainNode") {
        return;
    }
    let Some((ctx_obj, _)) = require_audio_context(scope, &args, "GainNode") else {
        return;
    };
    let mut node_state = AudioNodeState::new(1, 1, 2, NodeExtra::Generic);
    let mut gain_val = 1.0_f32;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        if !apply_node_options(scope, args.get(1), &mut node_state, "GainNode") {
            return;
        }
        if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) {
            let Some(g_opt) = try_get_opt_finite_f64(scope, opts, "gain", "GainNode") else {
                return;
            };
            if let Some(v) = g_opt {
                gain_val = v as f32;
            }
        }
    }
    let this = args.this();
    if WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::GainNode,
        Rc::new(RefCell::new(node_state)),
    )
    .is_none()
    {
        return;
    }
    if init_gain_node(scope, this, ctx_obj, gain_val) {
        rv.set(this.into());
    }
}

fn comp_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "DynamicsCompressorNode") {
        return;
    }
    let Some((ctx_obj, ctx_rc)) = require_audio_context(scope, &args, "DynamicsCompressorNode")
    else {
        return;
    };
    let mut node_state = AudioNodeState::new(1, 1, 2, NodeExtra::Generic);
    let mut init = CompInit::default();
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        if !apply_node_options(
            scope,
            args.get(1),
            &mut node_state,
            "DynamicsCompressorNode",
        ) {
            return;
        }
        if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) {
            let Some(threshold) =
                try_get_opt_finite_f64(scope, opts, "threshold", "DynamicsCompressorNode")
            else {
                return;
            };
            let Some(knee) = try_get_opt_finite_f64(scope, opts, "knee", "DynamicsCompressorNode")
            else {
                return;
            };
            let Some(ratio) =
                try_get_opt_finite_f64(scope, opts, "ratio", "DynamicsCompressorNode")
            else {
                return;
            };
            let Some(attack) =
                try_get_opt_finite_f64(scope, opts, "attack", "DynamicsCompressorNode")
            else {
                return;
            };
            let Some(release) =
                try_get_opt_finite_f64(scope, opts, "release", "DynamicsCompressorNode")
            else {
                return;
            };
            init = CompInit {
                threshold,
                knee,
                ratio,
                attack,
                release,
            };
        }
    }
    let this = args.this();
    if WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::DynamicsCompressorNode,
        Rc::new(RefCell::new(node_state)),
    )
    .is_none()
    {
        return;
    }
    if init_comp_node(scope, this, ctx_obj, &ctx_rc, init) {
        rv.set(this.into());
    }
}

macro_rules! priv_getter {
    ($fn_name:ident, $key:expr) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            if let Some(v) = get_private(scope, args.this(), $key) {
                rv.set(v);
            }
        }
    };
}

priv_getter!(gain_param_get, PRIV_GAIN_PARAM);
priv_getter!(comp_threshold_get, PRIV_COMP_THRESHOLD);
priv_getter!(comp_knee_get, PRIV_COMP_KNEE);
priv_getter!(comp_ratio_get, PRIV_COMP_RATIO);
priv_getter!(comp_attack_get, PRIV_COMP_ATTACK);
priv_getter!(comp_release_get, PRIV_COMP_RELEASE);

fn comp_reduction_get<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(0.0);
}
