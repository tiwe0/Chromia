//! Native `AnalyserNode` binding calling Rust `audio_ext::analyser_freq_data_f32`
//! directly (V8 158 safe typed-array copies).

use super::buffer::write_f32_array;
use super::nodes::{
    apply_node_options, require_audio_context, try_get_opt_finite_f64, AudioNodeState, NodeExtra,
    PRIV_NODE_CONTEXT,
};
use crate::js_runtime::extensions::audio_ext::analyser_freq_data_f32;
use crate::js_runtime::webidl::builder::{
    require_construct_call, set_private, throw_dom_exception, throw_type_error, try_get_opt_u32,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

/// Register `AnalyserNode`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::AnalyserNode, analyser_ctor_cb, 1)
        .inherit(InterfaceId::AudioNode)
        .getter_setter("fftSize", analyser_fft_size_get, analyser_fft_size_set)
        .getter("frequencyBinCount", analyser_bin_count_get)
        .getter_setter("minDecibels", analyser_min_db_get, analyser_min_db_set)
        .getter_setter("maxDecibels", analyser_max_db_get, analyser_max_db_set)
        .getter_setter(
            "smoothingTimeConstant",
            analyser_smoothing_get,
            analyser_smoothing_set,
        )
        .method("getFloatFrequencyData", analyser_get_float_freq_cb, 1)
        .method("getByteFrequencyData", analyser_get_byte_freq_cb, 1)
        .method("getFloatTimeDomainData", analyser_get_float_td_cb, 1)
        .method("getByteTimeDomainData", analyser_get_byte_td_cb, 1)
        .finish();
}

fn is_valid_fft_size(n: u32) -> bool {
    (32..=32_768).contains(&n) && n.is_power_of_two()
}

pub(super) fn new_analyser_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctx_obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(AudioNodeState::new(
        1,
        1,
        2,
        NodeExtra::Analyser {
            fft_size: 2048,
            min_decibels: -100.0,
            max_decibels: -30.0,
            smoothing: 0.8,
            time_domain: None,
            prev_mags: None,
        },
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::AnalyserNode, state)?;
    set_private(scope, obj, PRIV_NODE_CONTEXT, ctx_obj.into());
    Some(obj)
}

fn analyser_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "AnalyserNode") {
        return;
    }
    let Some((ctx_obj, _)) = require_audio_context(scope, &args, "AnalyserNode") else {
        return;
    };
    let mut fft_size = 2048_u32;
    let mut min_db = -100.0_f64;
    let mut max_db = -30.0_f64;
    let mut smoothing = 0.8_f64;
    let mut node_state = AudioNodeState::new(
        1,
        1,
        2,
        NodeExtra::Analyser {
            fft_size,
            min_decibels: min_db,
            max_decibels: max_db,
            smoothing,
            time_domain: None,
            prev_mags: None,
        },
    );
    if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        if !apply_node_options(scope, args.get(1), &mut node_state, "AnalyserNode") {
            return;
        }
        if let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) {
            let Ok(fs) = try_get_opt_u32(scope, opts, "fftSize") else {
                return;
            };
            let Some(mn) = try_get_opt_finite_f64(scope, opts, "minDecibels", "AnalyserNode")
            else {
                return;
            };
            let Some(mx) = try_get_opt_finite_f64(scope, opts, "maxDecibels", "AnalyserNode")
            else {
                return;
            };
            let Some(sm) =
                try_get_opt_finite_f64(scope, opts, "smoothingTimeConstant", "AnalyserNode")
            else {
                return;
            };
            if let Some(v) = fs {
                if !is_valid_fft_size(v) {
                    throw_dom_exception(
                        scope,
                        "The value provided is not a power of two in [32, 32768].",
                        "IndexSizeError",
                    );
                    return;
                }
                fft_size = v;
            }
            if let Some(v) = mn {
                min_db = v;
            }
            if let Some(v) = mx {
                max_db = v;
            }
            if !(min_db.is_finite() && max_db.is_finite() && min_db < max_db) {
                throw_dom_exception(
                    scope,
                    "minDecibels must be strictly less than maxDecibels.",
                    "IndexSizeError",
                );
                return;
            }
            if let Some(v) = sm {
                if !v.is_finite() || !(0.0..=1.0).contains(&v) {
                    throw_dom_exception(
                        scope,
                        "smoothingTimeConstant must be in [0, 1].",
                        "IndexSizeError",
                    );
                    return;
                }
                smoothing = v;
            }
        }
    }
    node_state.extra = NodeExtra::Analyser {
        fft_size,
        min_decibels: min_db,
        max_decibels: max_db,
        smoothing,
        time_domain: None,
        prev_mags: None,
    };
    let this = args.this();
    if WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::AnalyserNode,
        Rc::new(RefCell::new(node_state)),
    )
    .is_none()
    {
        return;
    }
    set_private(scope, this, PRIV_NODE_CONTEXT, ctx_obj.into());
    rv.set(this.into());
}

fn analyser_fft_size_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser { fft_size, .. } = rc.borrow().extra {
            rv.set_uint32(fft_size);
        }
    }
}

fn analyser_fft_size_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    if !is_valid_fft_size(n) {
        throw_dom_exception(
            scope,
            "Failed to set 'fftSize' on 'AnalyserNode': must be a power of two in [32, 32768].",
            "IndexSizeError",
        );
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser {
            ref mut fft_size,
            ref mut prev_mags,
            ..
        } = rc.borrow_mut().extra
        {
            *fft_size = n;
            *prev_mags = None;
        }
    }
}

fn analyser_bin_count_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser { fft_size, .. } = rc.borrow().extra {
            rv.set_uint32(fft_size / 2);
        }
    }
}

fn analyser_min_db_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser { min_decibels, .. } = rc.borrow().extra {
            rv.set_double(min_decibels);
        }
    }
}

fn analyser_min_db_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(scope, "Failed to set 'minDecibels': value is non-finite.");
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        let ok = {
            let mut st = rc.borrow_mut();
            if let NodeExtra::Analyser {
                ref mut min_decibels,
                max_decibels,
                ..
            } = st.extra
            {
                if n < max_decibels {
                    *min_decibels = n;
                    true
                } else {
                    false
                }
            } else {
                true
            }
        };
        if !ok {
            throw_dom_exception(
                scope,
                "Failed to set 'minDecibels': value must be strictly less than maxDecibels.",
                "IndexSizeError",
            );
        }
    }
}

fn analyser_max_db_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser { max_decibels, .. } = rc.borrow().extra {
            rv.set_double(max_decibels);
        }
    }
}

fn analyser_max_db_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(scope, "Failed to set 'maxDecibels': value is non-finite.");
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        let ok = {
            let mut st = rc.borrow_mut();
            if let NodeExtra::Analyser {
                min_decibels,
                ref mut max_decibels,
                ..
            } = st.extra
            {
                if n > min_decibels {
                    *max_decibels = n;
                    true
                } else {
                    false
                }
            } else {
                true
            }
        };
        if !ok {
            throw_dom_exception(
                scope,
                "Failed to set 'maxDecibels': value must be strictly greater than minDecibels.",
                "IndexSizeError",
            );
        }
    }
}

fn analyser_smoothing_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser { smoothing, .. } = rc.borrow().extra {
            rv.set_double(smoothing);
        }
    }
}

fn analyser_smoothing_set<'s>(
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
            "Failed to set 'smoothingTimeConstant': value is non-finite.",
        );
        return;
    }
    if !(0.0..=1.0).contains(&n) {
        throw_dom_exception(
            scope,
            "Failed to set 'smoothingTimeConstant': value must be in [0, 1].",
            "IndexSizeError",
        );
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        if let NodeExtra::Analyser {
            ref mut smoothing, ..
        } = rc.borrow_mut().extra
        {
            *smoothing = n;
        }
    }
}

fn compute_analyser_float_freq(rc: &Rc<RefCell<AudioNodeState>>) -> (Vec<f32>, f64, f64) {
    let mut st = rc.borrow_mut();
    let NodeExtra::Analyser {
        fft_size,
        min_decibels,
        max_decibels,
        smoothing,
        ref time_domain,
        ref mut prev_mags,
    } = st.extra
    else {
        return (Vec::new(), -100.0, -30.0);
    };
    let bins = (fft_size / 2) as usize;
    if let Some(td) = time_domain {
        if td.len() >= fft_size as usize {
            let (mags, db) = analyser_freq_data_f32(
                td,
                fft_size as usize,
                smoothing as f32,
                prev_mags.as_deref(),
                min_decibels as f32,
                max_decibels as f32,
            );
            *prev_mags = Some(mags);
            return (db, min_decibels, max_decibels);
        }
    }
    (vec![min_decibels as f32; bins], min_decibels, max_decibels)
}

fn analyser_get_float_freq_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getFloatFrequencyData' on 'AnalyserNode': 1 argument required.",
        );
        return;
    }
    let Ok(dst) = v8::Local::<v8::Float32Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getFloatFrequencyData' on 'AnalyserNode': parameter 1 is not of type 'Float32Array'.",
        );
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        let (db, min_db, _) = compute_analyser_float_freq(&rc);
        let dst_len = dst.length();
        write_f32_array(scope, dst, 0, &db);
        if dst_len > db.len() {
            let fill = vec![min_db as f32; dst_len - db.len()];
            write_f32_array(scope, dst, db.len(), &fill);
        }
    }
}

fn analyser_get_byte_freq_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getByteFrequencyData' on 'AnalyserNode': 1 argument required.",
        );
        return;
    }
    let Ok(dst) = v8::Local::<v8::Uint8Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getByteFrequencyData' on 'AnalyserNode': parameter 1 is not of type 'Uint8Array'.",
        );
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        let (db, min_db, max_db) = compute_analyser_float_freq(&rc);
        let range = (max_db - min_db).max(1e-6);
        let len = dst.length().min(db.len());
        for (i, &v) in db[..len].iter().enumerate() {
            let norm = (f64::from(v) - min_db) / range;
            let byte = (norm * 255.0).round().clamp(0.0, 255.0) as u32;
            let num = v8::Integer::new_from_unsigned(scope, byte);
            dst.set_index(scope, i as u32, num.into());
        }
    }
}

fn analyser_get_float_td_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getFloatTimeDomainData' on 'AnalyserNode': 1 argument required.",
        );
        return;
    }
    let Ok(dst) = v8::Local::<v8::Float32Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getFloatTimeDomainData' on 'AnalyserNode': parameter 1 is not of type 'Float32Array'.",
        );
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        let td_opt = match rc.borrow().extra {
            NodeExtra::Analyser {
                ref time_domain, ..
            } => time_domain.clone(),
            _ => None,
        };
        if let Some(td) = td_opt {
            write_f32_array(scope, dst, 0, &td);
        } else {
            let zeros = vec![0.0_f32; dst.length()];
            write_f32_array(scope, dst, 0, &zeros);
        }
    }
}

fn analyser_get_byte_td_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getByteTimeDomainData' on 'AnalyserNode': 1 argument required.",
        );
        return;
    }
    let Ok(dst) = v8::Local::<v8::Uint8Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'getByteTimeDomainData' on 'AnalyserNode': parameter 1 is not of type 'Uint8Array'.",
        );
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<AudioNodeState>(
        scope,
        args.this().into(),
        InterfaceId::AnalyserNode,
    ) {
        let td_opt = match rc.borrow().extra {
            NodeExtra::Analyser {
                ref time_domain, ..
            } => time_domain.clone(),
            _ => None,
        };
        let len = dst.length();
        for i in 0..len {
            let byte = match &td_opt {
                Some(td) if i < td.len() => {
                    ((f64::from(td[i]) + 1.0) * 127.5).round().clamp(0.0, 255.0) as u32
                }
                _ => 128,
            };
            let num = v8::Integer::new_from_unsigned(scope, byte);
            dst.set_index(scope, i as u32, num.into());
        }
    }
}
