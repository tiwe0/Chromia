//! Native `BaseAudioContext` and `AudioContext` bindings (W3C Web Audio
//! §1.2–1.3) plus shared `ContextState`.

use super::analyser::new_analyser_node;
use super::biquad::new_biquad_filter_node;
use super::buffer::{new_audio_buffer, validate_audio_buffer_params};
use super::nodes::{new_compressor_node, new_destination_node, new_gain_node, new_generic_node};
use super::read_profile_audio_metrics;
use super::sources::{new_buffer_source_node, new_oscillator_node, new_scheduled_source_node};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise,
    require_construct_call, set_private, throw_dom_exception, throw_type_error, try_get_opt_f64,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_CTX_DESTINATION: &str = "__bo_ac_destination__";
const PRIV_CTX_LISTENER: &str = "__bo_ac_listener__";
const PRIV_CTX_WORKLET: &str = "__bo_ac_worklet__";
const PRIV_CTX_ONSTATECHANGE: &str = "__bo_ac_onstatechange__";
const PRIV_CTX_ONERROR: &str = "__bo_ac_onerror__";
const PRIV_CTX_ONSINKCHANGE: &str = "__bo_ac_onsinkchange__";

pub(crate) struct ContextState {
    pub sample_rate: f64,
    pub base_latency: f64,
    pub output_latency: f64,
    pub state: String,
    pub current_time: f64,
    pub offline_channels: u32,
    pub offline_length: u32,
    pub rendering_started: bool,
    pub osc_type: String,
    pub osc_freq: f64,
    pub comp_threshold: f64,
    pub comp_knee: f64,
    pub comp_ratio: f64,
    pub comp_attack: f64,
    pub comp_release: f64,
}

impl ContextState {
    fn new_realtime(sample_rate: f64, base_latency: f64, output_latency: f64) -> Self {
        Self {
            sample_rate,
            base_latency,
            output_latency,
            state: "running".to_string(),
            current_time: 0.0,
            offline_channels: 2,
            offline_length: 0,
            rendering_started: false,
            osc_type: "triangle".to_string(),
            osc_freq: 10_000.0,
            comp_threshold: -24.0,
            comp_knee: 30.0,
            comp_ratio: 12.0,
            comp_attack: 0.003,
            comp_release: 0.25,
        }
    }

    pub(super) fn new_offline(
        channels: u32,
        length: u32,
        sample_rate: f64,
        base_latency: f64,
        output_latency: f64,
    ) -> Self {
        Self {
            sample_rate,
            base_latency,
            output_latency,
            state: "suspended".to_string(),
            current_time: 0.0,
            offline_channels: channels,
            offline_length: length,
            rendering_started: false,
            osc_type: "triangle".to_string(),
            osc_freq: 10_000.0,
            comp_threshold: -24.0,
            comp_knee: 30.0,
            comp_ratio: 12.0,
            comp_attack: 0.003,
            comp_release: 0.25,
        }
    }
}

pub(super) fn get_context_state(
    scope: &v8::PinScope,
    obj: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<ContextState>>> {
    WebIdlStore::clone_rc::<ContextState>(scope, obj.into(), InterfaceId::BaseAudioContext)
}

pub(super) fn init_context_slots(
    scope: &mut v8::PinScope,
    ctx_obj: v8::Local<v8::Object>,
    channels: u32,
) {
    if let Some(dest) = new_destination_node(scope, ctx_obj, channels) {
        set_private(scope, ctx_obj, PRIV_CTX_DESTINATION, dest.into());
    }
    let listener = v8::Object::new(scope);
    set_private(scope, ctx_obj, PRIV_CTX_LISTENER, listener.into());
    let worklet = v8::Object::new(scope);
    set_private(scope, ctx_obj, PRIV_CTX_WORKLET, worklet.into());
}

/// Register `BaseAudioContext` and `AudioContext`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::BaseAudioContext)
        .inherit(InterfaceId::EventTarget)
        .getter("destination", bac_destination_get)
        .getter("sampleRate", bac_sample_rate_get)
        .getter("currentTime", bac_current_time_get)
        .getter("listener", bac_listener_get)
        .getter("state", bac_state_get)
        .getter_setter(
            "onstatechange",
            bac_onstatechange_get,
            bac_onstatechange_set,
        )
        .getter("audioWorklet", bac_worklet_get)
        .method("createAnalyser", bac_create_analyser_cb, 0)
        .method("createBiquadFilter", bac_create_biquad_cb, 0)
        .method("createBuffer", bac_create_buffer_cb, 3)
        .method("createBufferSource", bac_create_buffer_source_cb, 0)
        .method("createChannelMerger", bac_create_channel_merger_cb, 0)
        .method("createChannelSplitter", bac_create_channel_splitter_cb, 0)
        .method("createConstantSource", bac_create_constant_source_cb, 0)
        .method("createConvolver", bac_create_generic_1_1_cb, 0)
        .method("createDelay", bac_create_generic_1_1_cb, 0)
        .method("createDynamicsCompressor", bac_create_comp_cb, 0)
        .method("createGain", bac_create_gain_cb, 0)
        .method("createIIRFilter", bac_create_iir_cb, 2)
        .method("createOscillator", bac_create_osc_cb, 0)
        .method("createPanner", bac_create_generic_1_1_cb, 0)
        .method("createPeriodicWave", bac_create_periodic_wave_cb, 2)
        .method("createScriptProcessor", bac_create_generic_1_1_cb, 0)
        .method("createStereoPanner", bac_create_generic_1_1_cb, 0)
        .method("createWaveShaper", bac_create_generic_1_1_cb, 0)
        .method("decodeAudioData", bac_decode_audio_data_cb, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::AudioContext, ac_ctor_cb, 0)
        .inherit(InterfaceId::BaseAudioContext)
        .getter("baseLatency", ac_base_latency_get)
        .getter("outputLatency", ac_output_latency_get)
        .getter_setter("onerror", ac_onerror_get, ac_onerror_set)
        .getter("sinkId", ac_sink_id_get)
        .getter_setter("onsinkchange", ac_onsinkchange_get, ac_onsinkchange_set)
        .method("close", ac_close_cb, 0)
        .method("createMediaElementSource", ac_create_media_source_cb, 1)
        .method("createMediaStreamDestination", ac_create_media_dest_cb, 0)
        .method("createMediaStreamSource", ac_create_media_source_cb, 1)
        .method("getOutputTimestamp", ac_get_output_ts_cb, 0)
        .method("resume", ac_resume_cb, 0)
        .method("suspend", ac_suspend_cb, 0)
        .method("setSinkId", ac_set_sink_id_cb, 1)
        .finish();
}

// ============================================================================
// BaseAudioContext getters & factories
// ============================================================================

fn bac_destination_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CTX_DESTINATION) {
        rv.set(v);
    }
}

fn bac_sample_rate_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        rv.set_double(rc.borrow().sample_rate);
    }
}

fn bac_current_time_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        rv.set_double(rc.borrow().current_time);
    }
}

fn bac_listener_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CTX_LISTENER) {
        rv.set(v);
    }
}

fn bac_state_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        let s = rc.borrow().state.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn bac_worklet_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_CTX_WORKLET) {
        rv.set(v);
    }
}

macro_rules! ctx_handler_prop {
    ($get_fn:ident, $set_fn:ident, $key:expr) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            match get_private(scope, args.this(), $key) {
                Some(v) if v.is_function() => rv.set(v),
                _ => rv.set_null(),
            }
        }
        fn $set_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            let val = args.get(0);
            if val.is_function() {
                set_private(scope, args.this(), $key, val);
            } else {
                delete_private(scope, args.this(), $key);
            }
        }
    };
}

ctx_handler_prop!(
    bac_onstatechange_get,
    bac_onstatechange_set,
    PRIV_CTX_ONSTATECHANGE
);
ctx_handler_prop!(ac_onerror_get, ac_onerror_set, PRIV_CTX_ONERROR);
ctx_handler_prop!(
    ac_onsinkchange_get,
    ac_onsinkchange_set,
    PRIV_CTX_ONSINKCHANGE
);

fn bac_create_analyser_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = new_analyser_node(scope, args.this()) {
        rv.set(node.into());
    }
}

fn bac_create_biquad_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        if let Some(node) = new_biquad_filter_node(scope, args.this(), &rc) {
            rv.set(node.into());
        }
    }
}

fn bac_create_buffer_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 3 {
        throw_type_error(
            scope,
            "Failed to execute 'createBuffer' on 'BaseAudioContext': 3 arguments required.",
        );
        return;
    }
    let Some(ch_i) = args.get(0).int32_value(scope) else {
        return;
    };
    let Some(len_i) = args.get(1).int32_value(scope) else {
        return;
    };
    let Some(sr) = args.get(2).number_value(scope) else {
        return;
    };
    let Some((ch, len, sr)) = validate_audio_buffer_params(
        scope,
        ch_i,
        len_i,
        sr,
        "Failed to execute 'createBuffer' on 'BaseAudioContext'",
    ) else {
        return;
    };
    if let Some(buf) = new_audio_buffer(scope, ch, len, sr, None) {
        rv.set(buf.into());
    }
}

fn bac_create_buffer_source_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = new_buffer_source_node(scope, args.this()) {
        rv.set(node.into());
    }
}

fn bac_create_channel_merger_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let inputs = if args.length() >= 1 && !args.get(0).is_undefined() {
        args.get(0).uint32_value(scope).unwrap_or(6).clamp(1, 32)
    } else {
        6
    };
    if let Some(node) = new_generic_node(scope, args.this(), inputs, 1) {
        rv.set(node.into());
    }
}

fn bac_create_channel_splitter_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let outputs = if args.length() >= 1 && !args.get(0).is_undefined() {
        args.get(0).uint32_value(scope).unwrap_or(6).clamp(1, 32)
    } else {
        6
    };
    if let Some(node) = new_generic_node(scope, args.this(), 1, outputs) {
        rv.set(node.into());
    }
}

fn bac_create_constant_source_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = new_scheduled_source_node(scope, args.this()) {
        rv.set(node.into());
    }
}

fn bac_create_generic_1_1_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = new_generic_node(scope, args.this(), 1, 1) {
        rv.set(node.into());
    }
}

fn bac_create_iir_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'createIIRFilter' on 'BaseAudioContext': 2 arguments required.",
        );
        return;
    }
    if let Some(node) = new_generic_node(scope, args.this(), 1, 1) {
        rv.set(node.into());
    }
}

fn bac_create_comp_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        if let Some(node) = new_compressor_node(scope, args.this(), &rc) {
            rv.set(node.into());
        }
    }
}

fn bac_create_gain_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = new_gain_node(scope, args.this()) {
        rv.set(node.into());
    }
}

fn bac_create_osc_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        if let Some(node) = new_oscillator_node(scope, args.this(), &rc) {
            rv.set(node.into());
        }
    }
}

fn bac_create_periodic_wave_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'createPeriodicWave' on 'BaseAudioContext': 2 arguments required.",
        );
        return;
    }
    rv.set(v8::Object::new(scope).into());
}

fn decode_success_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(cb_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    let Some(buf_val) = payload.get_index(scope, 1) else {
        return;
    };
    let undef = v8::undefined(scope);
    v8::tc_scope!(let tc, scope);
    let _ = cb_fn.call(tc, undef.into(), &[buf_val]);
}

fn bac_decode_audio_data_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        if let Some(err_str) = v8_str(
            scope,
            "Failed to execute 'decodeAudioData' on 'BaseAudioContext': 1 argument required.",
        ) {
            let err = v8::Exception::type_error(scope, err_str);
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
        return;
    }
    let sr = get_context_state(scope, args.this())
        .map(|rc| rc.borrow().sample_rate)
        .filter(|&r| r.is_finite() && (3_000.0..=768_000.0).contains(&r))
        .unwrap_or(44_100.0);
    let Some(buf) = new_audio_buffer(scope, 1, 1, sr, None) else {
        return;
    };
    if args.length() >= 2 && args.get(1).is_function() {
        let payload = v8::Array::new(scope, 2);
        payload.set_index(scope, 0, args.get(1));
        payload.set_index(scope, 1, buf.into());
        if let Some(task) = v8::Function::builder(decode_success_microtask_cb)
            .data(payload.into())
            .build(scope)
        {
            scope.enqueue_microtask(task);
        }
    }
    if let Some(p) = make_resolved_promise(scope, buf.into()) {
        rv.set(p.into());
    }
}

// ============================================================================
// AudioContext
// ============================================================================

fn ac_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "AudioContext") {
        return;
    }
    let (mut sample_rate, _, base_latency, output_latency) = read_profile_audio_metrics(scope);
    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to construct 'AudioContext': The provided value is not of type 'AudioContextOptions'.",
            );
            return;
        };
        let Ok(sr_opt) = try_get_opt_f64(scope, opts, "sampleRate") else {
            return;
        };
        if let Some(sr) = sr_opt {
            if !sr.is_finite() || !(3_000.0..=768_000.0).contains(&sr) {
                throw_dom_exception(
                    scope,
                    "Failed to construct 'AudioContext': sampleRate is outside [3000, 768000].",
                    "NotSupportedError",
                );
                return;
            }
            sample_rate = sr;
        }
    }
    let state = Rc::new(RefCell::new(ContextState::new_realtime(
        sample_rate,
        base_latency,
        output_latency,
    )));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::AudioContext, state).is_none() {
        throw_type_error(scope, "Failed to construct 'AudioContext'");
        return;
    }
    init_context_slots(scope, this, 2);
    rv.set(this.into());
}

fn ac_base_latency_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        rv.set_double(rc.borrow().base_latency);
    }
}

fn ac_output_latency_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        rv.set_double(rc.borrow().output_latency);
    }
}

fn ac_sink_id_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn ac_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        rc.borrow_mut().state = "closed".to_string();
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn ac_resume_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        if st.state != "closed" {
            st.state = "running".to_string();
        }
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn ac_suspend_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        let mut st = rc.borrow_mut();
        if st.state != "closed" {
            st.state = "suspended".to_string();
        }
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn ac_set_sink_id_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn ac_create_media_source_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(scope, "1 argument required, but only 0 present.");
        return;
    }
    if let Some(node) = new_generic_node(scope, args.this(), 0, 1) {
        rv.set(node.into());
    }
}

fn ac_create_media_dest_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = new_generic_node(scope, args.this(), 1, 0) {
        rv.set(node.into());
    }
}

fn ac_get_output_ts_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ct = get_context_state(scope, args.this())
        .map(|rc| rc.borrow().current_time)
        .unwrap_or(0.0);
    let obj = v8::Object::new(scope);
    if let Some(k1) = v8_str(scope, "contextTime") {
        let v1 = v8::Number::new(scope, ct);
        obj.set(scope, k1.into(), v1.into());
    }
    if let Some(k2) = v8_str(scope, "performanceTime") {
        let v2 = v8::Number::new(scope, 0.0);
        obj.set(scope, k2.into(), v2.into());
    }
    rv.set(obj.into());
}
