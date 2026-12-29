//! Native `BiquadFilterNode` binding calling Rust
//! `audio_ext::biquad_frequency_response` directly (V8 158 safe typed-array
//! copies).

use super::buffer::{read_f32_array, write_f32_array};
use super::context::ContextState;
use super::nodes::{
    apply_node_options, require_audio_context, try_get_opt_finite_f64, AudioNodeState, NodeExtra,
    PRIV_NODE_CONTEXT,
};
use super::param::{new_audio_param, read_param_value, set_param_value_direct, ParamHook};
use crate::js_runtime::extensions::audio_ext::biquad_frequency_response;
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_BQ_FREQ: &str = "__bo_bq_freq__";
const PRIV_BQ_DETUNE: &str = "__bo_bq_detune__";
const PRIV_BQ_Q: &str = "__bo_bq_q__";
const PRIV_BQ_GAIN: &str = "__bo_bq_gain__";

/// Register `BiquadFilterNode`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::BiquadFilterNode, bq_ctor_cb, 1)
        .inherit(InterfaceId::AudioNode)
        .getter_setter("type", bq_type_get, bq_type_set)
        .getter("frequency", bq_freq_get)
        .getter("detune", bq_detune_get)
        .getter("Q", bq_q_get)
        .getter("gain", bq_gain_get)
        .method("getFrequencyResponse", bq_get_freq_response_cb, 3)
        .finish();
}

fn biquad_type_id(t: &str) -> Option<u32> {
    match t {
        "lowpass" => Some(0),
        "highpass" => Some(1),
        "bandpass" => Some(2),
        "lowshelf" => Some(3),
        "highshelf" => Some(4),
        "peaking" => Some(5),
        "notch" => Some(6),
        "allpass" => Some(7),
        _ => None,
    }
}

fn init_biquad_node(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    ctx_obj: v8::Local<v8::Object>,
    sample_rate: f64,
    init: (Option<f64>, Option<f64>, Option<f64>, Option<f64>),
) -> bool {
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    let nyquist = (sample_rate * 0.5) as f32;
    let specs = [
        (PRIV_BQ_FREQ, 350.0_f32, 0.0_f32, nyquist, init.0),
        (PRIV_BQ_DETUNE, 0.0, -153_600.0, 153_600.0, init.1),
        (PRIV_BQ_Q, 1.0, -f32::MAX, f32::MAX, init.2),
        (PRIV_BQ_GAIN, 0.0, -f32::MAX, f32::MAX, init.3),
    ];
    for (priv_key, def, lo, hi, ov) in specs {
        let Some(p) = new_audio_param(scope, def, lo, hi, ParamHook::None) else {
            return false;
        };
        if let Some(v) = ov {
            set_param_value_direct(scope, p.into(), v);
        }
        set_private(scope, obj, priv_key, p.into());
    }
    true
}

pub(super) fn new_biquad_filter_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
    ctx_rc: &Rc<RefCell<ContextState>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let sr = ctx_rc.borrow().sample_rate;
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        1,
        1,
        2,
        NodeExtra::Biquad {
            filter_type: "lowpass".to_string(),
            sample_rate: sr,
        },
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::BiquadFilterNode, state)?;
    init_biquad_node(scope, obj, ctx_obj, sr, (None, None, None, None)).then_some(obj)
}

fn bq_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "BiquadFilterNode") {
        return;
    }
    let Some((ctx_obj, ctx_rc)) = require_audio_context(scope, &args, "BiquadFilterNode") else {
        return;
    };
    let sr = ctx_rc.borrow().sample_rate;
    let mut filter_type = "lowpass".to_string();
    let mut init = (None, None, None, None);
    let mut node_state = AudioNodeState::new(
        1,
        1,
        2,
        NodeExtra::Biquad {
            filter_type: filter_type.clone(),
            sample_rate: sr,
        },
    );
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        if !apply_node_options(scope, args.get(1), &mut node_state, "BiquadFilterNode") {
            return;
        }
        if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) {
            let Ok(t_opt) = try_get_opt_string(scope, opts, "type") else {
                return;
            };
            if let Some(t) = t_opt {
                if biquad_type_id(&t).is_some() {
                    filter_type = t;
                }
            }
            let Some(f) = try_get_opt_finite_f64(scope, opts, "frequency", "BiquadFilterNode")
            else {
                return;
            };
            let Some(d) = try_get_opt_finite_f64(scope, opts, "detune", "BiquadFilterNode") else {
                return;
            };
            let Some(q) = try_get_opt_finite_f64(scope, opts, "Q", "BiquadFilterNode") else {
                return;
            };
            let Some(g) = try_get_opt_finite_f64(scope, opts, "gain", "BiquadFilterNode") else {
                return;
            };
            init = (f, d, q, g);
        }
    }
    if let NodeExtra::Biquad {
        filter_type: ref mut ft,
        ..
    } = node_state.extra
    {
        *ft = filter_type;
    }
    let this = args.this();
    if WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::BiquadFilterNode,
        Rc::new(RefCell::new(node_state)),
    )
    .is_none()
    {
        return;
    }
    if init_biquad_node(scope, this, ctx_obj, sr, init) {
        rv.set(this.into());
    }
}

fn bq_type_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::BiquadFilterNode,
    ) {
        if let NodeExtra::Biquad {
            ref filter_type, ..
        } = rc.borrow().extra
        {
            if let Some(s) = v8_str(scope, filter_type) {
                rv.set(s.into());
            }
        }
    }
}

fn bq_type_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if biquad_type_id(&s).is_none() {
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::BiquadFilterNode,
    ) {
        if let NodeExtra::Biquad {
            ref mut filter_type,
            ..
        } = rc.borrow_mut().extra
        {
            *filter_type = s;
        }
    }
}

fn bq_freq_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_BQ_FREQ) {
        rv.set(v);
    }
}

fn bq_detune_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_BQ_DETUNE) {
        rv.set(v);
    }
}

fn bq_q_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_BQ_Q) {
        rv.set(v);
    }
}

fn bq_gain_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_BQ_GAIN) {
        rv.set(v);
    }
}

fn bq_get_freq_response_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 3 {
        throw_type_error(
            scope,
            "Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': 3 arguments required.",
        );
        return;
    }
    let Ok(freq_arr) = v8::Local::<v8::Float32Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': parameter 1 is not of type 'Float32Array'.",
        );
        return;
    };
    let Ok(mag_out) = v8::Local::<v8::Float32Array>::try_from(args.get(1)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': parameter 2 is not of type 'Float32Array'.",
        );
        return;
    };
    let Ok(phase_out) = v8::Local::<v8::Float32Array>::try_from(args.get(2)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': parameter 3 is not of type 'Float32Array'.",
        );
        return;
    };
    let n = freq_arr.length();
    if mag_out.length() < n || phase_out.length() < n {
        throw_dom_exception(
            scope,
            "Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': output Float32Array length must be at least frequencyHz.length.",
            "InvalidAccessError",
        );
        return;
    }

    let this = args.this();
    let (tid, sample_rate) =
        WebIdlStore::clone_rc::<AudioNodeState>(scope, this.into(), InterfaceId::BiquadFilterNode)
            .map(|rc| match rc.borrow().extra {
                NodeExtra::Biquad {
                    ref filter_type,
                    sample_rate,
                } => (biquad_type_id(filter_type).unwrap_or(0), sample_rate),
                _ => (0, 44_100.0),
            })
            .unwrap_or((0, 44_100.0));

    let frequency = get_private(scope, this, PRIV_BQ_FREQ)
        .map(|v| read_param_value(scope, v))
        .unwrap_or(350.0);
    let q = get_private(scope, this, PRIV_BQ_Q)
        .map(|v| read_param_value(scope, v))
        .unwrap_or(1.0);
    let gain = get_private(scope, this, PRIV_BQ_GAIN)
        .map(|v| read_param_value(scope, v))
        .unwrap_or(0.0);

    let freqs = read_f32_array(freq_arr);
    let (mags, phases) = biquad_frequency_response(&freqs, tid, frequency, q, gain, sample_rate);
    write_f32_array(scope, mag_out, 0, &mags);
    write_f32_array(scope, phase_out, 0, &phases);
}
