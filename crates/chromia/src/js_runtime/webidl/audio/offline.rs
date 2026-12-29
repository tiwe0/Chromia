//! Native `OfflineAudioContext` binding (W3C Web Audio §1.4).
//!
//! Calls Rust `audio_ext::offline_audio_render_samples` directly with the exact
//! profile `audio_seed` (preserving `seed=0` baseline `124.04347527516074` and
//! per-seed stealth variance), dispatches a genuine
//! `OfflineAudioCompletionEvent("complete", buf)` via a native Promise
//! microtask continuation, and resolves with `buf` (zero `v8::Global` roots).

use super::buffer::{new_audio_buffer, new_offline_completion_event, validate_audio_buffer_params};
use super::context::{get_context_state, init_context_slots, ContextState};
use super::{read_profile_audio_metrics, read_profile_audio_seed_i32};
use crate::js_runtime::extensions::audio_ext::{offline_audio_render_samples, OfflineRenderParams};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, make_resolved_promise,
    require_construct_call, set_private, throw_type_error, try_get_opt_f64, try_get_opt_i32,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::events::dispatch_event_on;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_OAC_ONCOMPLETE: &str = "__bo_oac_oncomplete__";

/// Register `OfflineAudioContext`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::OfflineAudioContext, oac_ctor_cb, 1)
        .inherit(InterfaceId::BaseAudioContext)
        .getter_setter("oncomplete", oac_oncomplete_get, oac_oncomplete_set)
        .getter("length", oac_length_get)
        .method("resume", oac_resume_cb, 0)
        .method("startRendering", oac_start_rendering_cb, 0)
        .method("suspend", oac_suspend_cb, 1)
        .finish();
}

fn oac_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "OfflineAudioContext") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'OfflineAudioContext': 1 argument required, but only 0 present.",
        );
        return;
    }
    let (channels_i, length_i, sample_rate) = if let Ok(opts) =
        v8::Local::<v8::Object>::try_from(args.get(0))
    {
        let Ok(ch_opt) = try_get_opt_i32(scope, opts, "numberOfChannels") else {
            return;
        };
        let Ok(len_opt) = try_get_opt_i32(scope, opts, "length") else {
            return;
        };
        let Some(len_i) = len_opt else {
            throw_type_error(
                scope,
                "Failed to construct 'OfflineAudioContext': Required member 'length' is undefined.",
            );
            return;
        };
        let Ok(sr_opt) = try_get_opt_f64(scope, opts, "sampleRate") else {
            return;
        };
        let Some(sr) = sr_opt else {
            throw_type_error(
                    scope,
                    "Failed to construct 'OfflineAudioContext': Required member 'sampleRate' is undefined.",
                );
            return;
        };
        (ch_opt.unwrap_or(1), len_i, sr)
    } else {
        if args.length() < 3 {
            throw_type_error(
                    scope,
                    "Failed to construct 'OfflineAudioContext': 3 arguments required for positional overload.",
                );
            return;
        }
        let Some(ch) = args.get(0).int32_value(scope) else {
            return;
        };
        let Some(len) = args.get(1).int32_value(scope) else {
            return;
        };
        let Some(sr) = args.get(2).number_value(scope) else {
            return;
        };
        (ch, len, sr)
    };

    let Some((channels, length, sample_rate)) = validate_audio_buffer_params(
        scope,
        channels_i,
        length_i,
        sample_rate,
        "Failed to construct 'OfflineAudioContext'",
    ) else {
        return;
    };

    let (_, _, base_latency, output_latency) = read_profile_audio_metrics(scope);
    let state = Rc::new(RefCell::new(ContextState::new_offline(
        channels,
        length,
        sample_rate,
        base_latency,
        output_latency,
    )));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::OfflineAudioContext, state).is_none() {
        throw_type_error(scope, "Failed to construct 'OfflineAudioContext'");
        return;
    }
    init_context_slots(scope, this, channels);
    rv.set(this.into());
}

fn oac_oncomplete_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_OAC_ONCOMPLETE) {
        Some(v) if v.is_function() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn oac_oncomplete_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_function() {
        set_private(scope, args.this(), PRIV_OAC_ONCOMPLETE, val);
    } else {
        delete_private(scope, args.this(), PRIV_OAC_ONCOMPLETE);
    }
}

fn oac_length_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = get_context_state(scope, args.this()) {
        rv.set_uint32(rc.borrow().offline_length);
    }
}

fn oac_resume_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn oac_suspend_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        if let Some(s) = v8_str(
            scope,
            "Failed to execute 'suspend' on 'OfflineAudioContext': 1 argument required.",
        ) {
            let err = v8::Exception::type_error(scope, s);
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn finish_offline_render_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(ctx_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(ctx_obj) = v8::Local::<v8::Object>::try_from(ctx_val) else {
        return;
    };
    let Some(buf_val) = payload.get_index(scope, 1) else {
        return;
    };
    let Ok(buf_obj) = v8::Local::<v8::Object>::try_from(buf_val) else {
        return;
    };

    if let Some(rc) = get_context_state(scope, ctx_obj) {
        let mut st = rc.borrow_mut();
        st.state = "closed".to_string();
        st.current_time = f64::from(st.offline_length) / st.sample_rate;
    }
    if let Some(ev_obj) = new_offline_completion_event(scope, buf_obj) {
        let _ = dispatch_event_on(scope, ctx_obj, ev_obj);
    }
    rv.set(buf_obj.into());
}

fn oac_start_rendering_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = get_context_state(scope, this) else {
        return;
    };
    let seed = read_profile_audio_seed_i32(scope);
    let render_setup = {
        let mut st = rc.borrow_mut();
        if st.rendering_started {
            None
        } else {
            st.rendering_started = true;
            st.state = "running".to_string();
            let wave_type_id = match st.osc_type.as_str() {
                "sine" => 0,
                "square" => 2,
                "sawtooth" => 3,
                _ => 1, // triangle
            };
            let p = OfflineRenderParams {
                seed,
                sample_rate: st.sample_rate.round() as u32,
                length: st.offline_length,
                frequency: st.osc_freq,
                wave_type_id,
                threshold_db: st.comp_threshold,
                knee_db: st.comp_knee,
                ratio: st.comp_ratio,
                attack_seconds: st.comp_attack,
                release_seconds: st.comp_release,
            };
            Some((p, st.offline_channels, st.offline_length, st.sample_rate))
        }
    };
    let Some((params, channels, length, sample_rate)) = render_setup else {
        if let Some(ex) = new_dom_exception(
            scope,
            "Failed to execute 'startRendering' on 'OfflineAudioContext': cannot call startRendering more than once.",
            "InvalidStateError",
        ) {
            if let Some(p) = make_rejected_promise(scope, ex.into()) {
                rv.set(p.into());
            }
        }
        return;
    };

    let samples = offline_audio_render_samples(params);
    let Some(buf_obj) = new_audio_buffer(scope, channels, length, sample_rate, Some(&samples))
    else {
        return;
    };
    let undef = v8::undefined(scope);
    let Some(seed_promise) = make_resolved_promise(scope, undef.into()) else {
        return;
    };

    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, this.into());
    payload.set_index(scope, 1, buf_obj.into());

    if let Some(on_fulfilled) = v8::Function::builder(finish_offline_render_cb)
        .data(payload.into())
        .build(scope)
    {
        if let Some(chained) = seed_promise.then(scope, on_fulfilled) {
            rv.set(chained.into());
            return;
        }
    }
    if let Some(p) = make_resolved_promise(scope, buf_obj.into()) {
        rv.set(p.into());
    }
}
