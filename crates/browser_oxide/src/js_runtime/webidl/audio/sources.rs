//! Native `AudioScheduledSourceNode`, `OscillatorNode`, and
//! `AudioBufferSourceNode` bindings.

use super::context::ContextState;
use super::nodes::{
    apply_node_options, require_audio_context, try_get_opt_finite_f64, AudioNodeState, NodeExtra,
    PRIV_NODE_CONTEXT,
};
use super::param::{new_audio_param, set_param_value_direct, ParamHook};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_ASSN_ONENDED: &str = "__bo_assn_onended__";
const PRIV_OSC_FREQ: &str = "__bo_osc_freq__";
const PRIV_OSC_DETUNE: &str = "__bo_osc_detune__";
const PRIV_ABS_BUFFER: &str = "__bo_abs_buffer__";
const PRIV_ABS_RATE: &str = "__bo_abs_rate__";
const PRIV_ABS_DETUNE: &str = "__bo_abs_detune__";

/// Register `AudioScheduledSourceNode`, `OscillatorNode`, and
/// `AudioBufferSourceNode`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::AudioScheduledSourceNode)
        .inherit(InterfaceId::AudioNode)
        .getter_setter("onended", assn_onended_get, assn_onended_set)
        .method("start", assn_start_cb, 0)
        .method("stop", assn_stop_cb, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::OscillatorNode, osc_ctor_cb, 1)
        .inherit(InterfaceId::AudioScheduledSourceNode)
        .getter_setter("type", osc_type_get, osc_type_set)
        .getter("frequency", osc_freq_get)
        .getter("detune", osc_detune_get)
        .method("setPeriodicWave", osc_set_periodic_wave_cb, 1)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::AudioBufferSourceNode, abs_ctor_cb, 1)
        .inherit(InterfaceId::AudioScheduledSourceNode)
        .getter_setter("buffer", abs_buffer_get, abs_buffer_set)
        .getter("playbackRate", abs_rate_get)
        .getter("detune", abs_detune_get)
        .getter_setter("loop", abs_loop_get, abs_loop_set)
        .getter_setter("loopStart", abs_loop_start_get, abs_loop_start_set)
        .getter_setter("loopEnd", abs_loop_end_get, abs_loop_end_set)
        .method("start", abs_start_cb, 0)
        .finish();
}

pub(super) fn new_scheduled_source_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        0,
        1,
        2,
        NodeExtra::Generic,
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::AudioScheduledSourceNode, state)?;
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    Some(obj)
}

fn init_osc_node(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    ctx_obj: v8::Local<v8::Object>,
    ctx_rc: &Rc<RefCell<ContextState>>,
    freq_opt: Option<f64>,
    detune_opt: Option<f64>,
) -> bool {
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    let nyquist = (ctx_rc.borrow().sample_rate * 0.5) as f32;
    let Some(fp) = new_audio_param(
        scope,
        440.0,
        -nyquist,
        nyquist,
        ParamHook::OscFreq(ctx_rc.clone()),
    ) else {
        return false;
    };
    if let Some(f) = freq_opt {
        set_param_value_direct(scope, fp.into(), f);
    }
    let Some(dp) = new_audio_param(scope, 0.0, -153_600.0, 153_600.0, ParamHook::None) else {
        return false;
    };
    if let Some(d) = detune_opt {
        set_param_value_direct(scope, dp.into(), d);
    }
    set_private(scope, obj, PRIV_OSC_FREQ, fp.into());
    set_private(scope, obj, PRIV_OSC_DETUNE, dp.into());
    true
}

pub(super) fn new_oscillator_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
    ctx_rc: &Rc<RefCell<ContextState>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        0,
        1,
        2,
        NodeExtra::Oscillator {
            osc_type: "sine".to_string(),
            ctx: ctx_rc.clone(),
        },
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::OscillatorNode, state)?;
    init_osc_node(scope, obj, ctx_obj, ctx_rc, None, None).then_some(obj)
}

fn init_buffer_source_node(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    ctx_obj: v8::Local<v8::Object>,
    rate_opt: Option<f64>,
    detune_opt: Option<f64>,
    buf_opt: Option<v8::Local<v8::Value>>,
) -> bool {
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    let Some(rp) = new_audio_param(scope, 1.0, -f32::MAX, f32::MAX, ParamHook::None) else {
        return false;
    };
    if let Some(r) = rate_opt {
        set_param_value_direct(scope, rp.into(), r);
    }
    let Some(dp) = new_audio_param(scope, 0.0, -f32::MAX, f32::MAX, ParamHook::None) else {
        return false;
    };
    if let Some(d) = detune_opt {
        set_param_value_direct(scope, dp.into(), d);
    }
    set_private(scope, obj, PRIV_ABS_RATE, rp.into());
    set_private(scope, obj, PRIV_ABS_DETUNE, dp.into());
    if let Some(b) = buf_opt {
        set_private(scope, obj, PRIV_ABS_BUFFER, b);
    }
    true
}

pub(super) fn new_buffer_source_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        0,
        1,
        2,
        NodeExtra::BufferSource {
            loop_flag: false,
            loop_start: 0.0,
            loop_end: 0.0,
        },
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::AudioBufferSourceNode, state)?;
    init_buffer_source_node(scope, obj, ctx_obj, None, None, None).then_some(obj)
}

fn assn_onended_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_ASSN_ONENDED) {
        Some(v) if v.is_function() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn assn_onended_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_function() {
        set_private(scope, args.this(), PRIV_ASSN_ONENDED, val);
    } else {
        delete_private(scope, args.this(), PRIV_ASSN_ONENDED);
    }
}

fn assn_start_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn assn_stop_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn osc_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "OscillatorNode") {
        return;
    }
    let Some((ctx_obj, ctx_rc)) = require_audio_context(scope, &args, "OscillatorNode") else {
        return;
    };
    let mut osc_type = "sine".to_string();
    let mut osc_type_changed = false;
    let mut freq_opt = None;
    let mut detune_opt = None;
    let mut node_state = AudioNodeState::new(
        0,
        1,
        2,
        NodeExtra::Oscillator {
            osc_type: osc_type.clone(),
            ctx: ctx_rc.clone(),
        },
    );
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        if !apply_node_options(scope, args.get(1), &mut node_state, "OscillatorNode") {
            return;
        }
        if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) {
            let Ok(t_opt) = try_get_opt_string(scope, opts, "type") else {
                return;
            };
            if let Some(t) = t_opt {
                if matches!(t.as_str(), "sine" | "square" | "sawtooth" | "triangle") {
                    osc_type = t;
                    osc_type_changed = true;
                }
            }
            let Some(f) = try_get_opt_finite_f64(scope, opts, "frequency", "OscillatorNode") else {
                return;
            };
            let Some(d) = try_get_opt_finite_f64(scope, opts, "detune", "OscillatorNode") else {
                return;
            };
            freq_opt = f;
            detune_opt = d;
        }
    }
    if osc_type_changed {
        ctx_rc.borrow_mut().osc_type = osc_type.clone();
    }
    if let NodeExtra::Oscillator {
        osc_type: ref mut ot,
        ..
    } = node_state.extra
    {
        *ot = osc_type;
    }
    let this = args.this();
    if WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::OscillatorNode,
        Rc::new(RefCell::new(node_state)),
    )
    .is_none()
    {
        return;
    }
    if init_osc_node(scope, this, ctx_obj, &ctx_rc, freq_opt, detune_opt) {
        rv.set(this.into());
    }
}

fn osc_type_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::OscillatorNode,
    ) {
        if let NodeExtra::Oscillator { ref osc_type, .. } = rc.borrow().extra {
            if let Some(s) = v8_str(scope, osc_type) {
                rv.set(s.into());
            }
        }
    }
}

fn osc_type_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if s == "custom" {
        throw_dom_exception(
            scope,
            "Failed to set 'type' on 'OscillatorNode': 'custom' cannot be set directly.",
            "InvalidStateError",
        );
        return;
    }
    if !matches!(s.as_str(), "sine" | "square" | "sawtooth" | "triangle") {
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::OscillatorNode,
    ) {
        let ctx_opt = {
            let mut st = rc.borrow_mut();
            if let NodeExtra::Oscillator {
                ref mut osc_type,
                ref ctx,
            } = st.extra
            {
                *osc_type = s.clone();
                Some(ctx.clone())
            } else {
                None
            }
        };
        if let Some(ctx) = ctx_opt {
            ctx.borrow_mut().osc_type = s;
        }
    }
}

fn osc_freq_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_OSC_FREQ) {
        rv.set(v);
    }
}

fn osc_detune_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_OSC_DETUNE) {
        rv.set(v);
    }
}

fn osc_set_periodic_wave_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setPeriodicWave' on 'OscillatorNode': 1 argument required.",
        );
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::OscillatorNode,
    ) {
        if let NodeExtra::Oscillator {
            ref mut osc_type, ..
        } = rc.borrow_mut().extra
        {
            *osc_type = "custom".to_string();
        }
    }
}

fn abs_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "AudioBufferSourceNode") {
        return;
    }
    let Some((ctx_obj, _)) = require_audio_context(scope, &args, "AudioBufferSourceNode") else {
        return;
    };
    let mut loop_flag = false;
    let mut loop_start = 0.0;
    let mut loop_end = 0.0;
    let mut rate_opt = None;
    let mut detune_opt = None;
    let mut buf_opt = None;
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to construct 'AudioBufferSourceNode': options is not an object.",
            );
            return;
        };
        let Ok(lf) = try_get_opt_bool(scope, opts, "loop") else {
            return;
        };
        let Some(ls) = try_get_opt_finite_f64(scope, opts, "loopStart", "AudioBufferSourceNode")
        else {
            return;
        };
        let Some(le) = try_get_opt_finite_f64(scope, opts, "loopEnd", "AudioBufferSourceNode")
        else {
            return;
        };
        let Some(pr) = try_get_opt_finite_f64(scope, opts, "playbackRate", "AudioBufferSourceNode")
        else {
            return;
        };
        let Some(dt) = try_get_opt_finite_f64(scope, opts, "detune", "AudioBufferSourceNode")
        else {
            return;
        };
        let Ok(bv) = try_get_prop(scope, opts, "buffer") else {
            return;
        };
        if !bv.is_undefined() && !bv.is_null() {
            if !WebIdlStore::is_instance(scope, bv, InterfaceId::AudioBuffer) {
                throw_type_error(
                    scope,
                    "Failed to construct 'AudioBufferSourceNode': buffer is not an 'AudioBuffer'.",
                );
                return;
            }
            buf_opt = Some(bv);
        }
        loop_flag = lf.unwrap_or(false);
        loop_start = ls.unwrap_or(0.0);
        loop_end = le.unwrap_or(0.0);
        rate_opt = pr;
        detune_opt = dt;
    }
    let node_state = AudioNodeState::new(
        0,
        1,
        2,
        NodeExtra::BufferSource {
            loop_flag,
            loop_start,
            loop_end,
        },
    );
    let this = args.this();
    if WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::AudioBufferSourceNode,
        Rc::new(RefCell::new(node_state)),
    )
    .is_none()
    {
        return;
    }
    if init_buffer_source_node(scope, this, ctx_obj, rate_opt, detune_opt, buf_opt) {
        rv.set(this.into());
    }
}

fn abs_buffer_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_ABS_BUFFER) {
        Some(v) if WebIdlStore::is_instance(scope, v, InterfaceId::AudioBuffer) => rv.set(v),
        _ => rv.set_null(),
    }
}

fn abs_buffer_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null() {
        delete_private(scope, args.this(), PRIV_ABS_BUFFER);
    } else if WebIdlStore::is_instance(scope, val, InterfaceId::AudioBuffer) {
        set_private(scope, args.this(), PRIV_ABS_BUFFER, val);
    } else {
        throw_type_error(
            scope,
            "Failed to set 'buffer' on 'AudioBufferSourceNode': value is not an 'AudioBuffer'.",
        );
    }
}

fn abs_rate_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ABS_RATE) {
        rv.set(v);
    }
}

fn abs_detune_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ABS_DETUNE) {
        rv.set(v);
    }
}

fn abs_loop_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioBufferSourceNode,
    )
    .map(|rc| match rc.borrow().extra {
        NodeExtra::BufferSource { loop_flag, .. } => loop_flag,
        _ => false,
    })
    .unwrap_or(false);
    rv.set_bool(v);
}

fn abs_loop_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let b = args.get(0).boolean_value(scope);
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioBufferSourceNode,
    ) {
        if let NodeExtra::BufferSource {
            ref mut loop_flag, ..
        } = rc.borrow_mut().extra
        {
            *loop_flag = b;
        }
    }
}

fn abs_loop_start_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioBufferSourceNode,
    )
    .map(|rc| match rc.borrow().extra {
        NodeExtra::BufferSource { loop_start, .. } => loop_start,
        _ => 0.0,
    })
    .unwrap_or(0.0);
    rv.set_double(v);
}

fn abs_loop_start_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(scope, "Failed to set 'loopStart': value is non-finite.");
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioBufferSourceNode,
    ) {
        if let NodeExtra::BufferSource {
            ref mut loop_start, ..
        } = rc.borrow_mut().extra
        {
            *loop_start = n;
        }
    }
}

fn abs_loop_end_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioBufferSourceNode,
    )
    .map(|rc| match rc.borrow().extra {
        NodeExtra::BufferSource { loop_end, .. } => loop_end,
        _ => 0.0,
    })
    .unwrap_or(0.0);
    rv.set_double(v);
}

fn abs_loop_end_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(scope, "Failed to set 'loopEnd': value is non-finite.");
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AudioBufferSourceNode,
    ) {
        if let NodeExtra::BufferSource {
            ref mut loop_end, ..
        } = rc.borrow_mut().extra
        {
            *loop_end = n;
        }
    }
}

fn abs_start_cb<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}
