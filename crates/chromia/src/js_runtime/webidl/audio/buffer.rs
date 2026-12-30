//! Native `AudioBuffer` (W3C Web Audio §1.8) and `OfflineAudioCompletionEvent`
//! bindings.
//!
//! Channel `Float32Array`s live strictly in a `v8::Private` `v8::Array` on the
//! `AudioBuffer` object (zero `v8::Global` cycles), and all typed-array copies
//! use safe V8 element / `copy_contents` APIs (V8 158 resizable-buffer safe).

use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, require_construct_call, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, try_get_opt_f64, try_get_opt_i32, try_get_prop,
};
use crate::js_runtime::webidl::events::{
    EventExtra, EventState, current_timestamp, parse_event_init,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_AB_CHANNELS: &str = "__bo_ab_channels__";
const PRIV_OACE_BUFFER: &str = "__bo_oace_rendered_buffer__";

#[derive(Debug, Clone, Copy)]
struct AudioBufferMeta {
    number_of_channels: u32,
    length: u32,
    sample_rate: f64,
}

/// Register `AudioBuffer` and `OfflineAudioCompletionEvent`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::AudioBuffer, ab_ctor_cb, 1)
        .getter("length", ab_length_get)
        .getter("duration", ab_duration_get)
        .getter("sampleRate", ab_sample_rate_get)
        .getter("numberOfChannels", ab_channels_get)
        .method("getChannelData", ab_get_channel_data_cb, 1)
        .method("copyFromChannel", ab_copy_from_channel_cb, 2)
        .method("copyToChannel", ab_copy_to_channel_cb, 2)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::OfflineAudioCompletionEvent,
        oace_ctor_cb,
        2,
    )
    .inherit(InterfaceId::Event)
    .getter("renderedBuffer", oace_rendered_buffer_get)
    .finish();
}

/// Validate `(channels, length, sample_rate)` per W3C Web Audio §1.8.
pub(crate) fn validate_audio_buffer_params(
    scope: &mut v8::PinScope,
    channels: i32,
    length: i32,
    sample_rate: f64,
    ctx_msg: &str,
) -> Option<(u32, u32, f64)> {
    if length <= 0 {
        throw_dom_exception(
            scope,
            &format!(
                "{ctx_msg}: The number of frames provided ({length}) is less than or equal to the minimum bound (0)."
            ),
            "NotSupportedError",
        );
        return None;
    }
    if !(1..=32).contains(&channels) {
        throw_dom_exception(
            scope,
            &format!(
                "{ctx_msg}: The number of channels provided ({channels}) is outside the range [1, 32]."
            ),
            "NotSupportedError",
        );
        return None;
    }
    if !sample_rate.is_finite() || !(3_000.0..=768_000.0).contains(&sample_rate) {
        throw_dom_exception(
            scope,
            &format!(
                "{ctx_msg}: The sample rate provided ({sample_rate}) is outside the range [3000, 768000]."
            ),
            "NotSupportedError",
        );
        return None;
    }
    Some((channels as u32, length as u32, sample_rate))
}

fn make_f32_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    len: usize,
    init: Option<&[f32]>,
) -> Option<v8::Local<'s, v8::Float32Array>> {
    let byte_len = len.checked_mul(4)?;
    let ab = if let Some(samples) = init {
        let mut bytes = vec![0u8; byte_len];
        let count = samples.len().min(len);
        for (i, &s) in samples[..count].iter().enumerate() {
            let b = s.to_le_bytes();
            bytes[i * 4..i * 4 + 4].copy_from_slice(&b);
        }
        let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
        v8::ArrayBuffer::with_backing_store(scope, &store)
    } else {
        v8::ArrayBuffer::new(scope, byte_len)
    };
    v8::Float32Array::new(scope, ab, 0, len)
}

/// Construct a genuine native `AudioBuffer`, optionally seeding channel 0 with
/// `ch0_samples`.
pub(crate) fn new_audio_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    channels: u32,
    length: u32,
    sample_rate: f64,
    ch0_samples: Option<&[f32]>,
) -> Option<v8::Local<'s, v8::Object>> {
    let meta = AudioBufferMeta {
        number_of_channels: channels,
        length,
        sample_rate,
    };
    let obj = WebIdlStore::new_instance(scope, InterfaceId::AudioBuffer, meta)?;
    let ch_arr = v8::Array::new(scope, channels as i32);
    for c in 0..channels {
        let init = if c == 0 { ch0_samples } else { None };
        let f32_arr = make_f32_array(scope, length as usize, init)?;
        ch_arr.set_index(scope, c, f32_arr.into());
    }
    set_private(scope, obj, PRIV_AB_CHANNELS, ch_arr.into());
    Some(obj)
}

/// Construct a genuine native `OfflineAudioCompletionEvent("complete", buf)`.
pub(crate) fn new_offline_completion_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rendered_buffer: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(EventState::new(
        "complete".to_string(),
        false,
        false,
        false,
        current_timestamp(scope),
        EventExtra::Base,
    )));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::OfflineAudioCompletionEvent, state)?;
    set_private(scope, obj, PRIV_OACE_BUFFER, rendered_buffer.into());
    Some(obj)
}

fn ab_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "AudioBuffer") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'AudioBuffer': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to construct 'AudioBuffer': The provided value is not of type 'AudioBufferOptions'.",
        );
        return;
    };
    let Ok(len_opt) = try_get_opt_i32(scope, opts, "length") else {
        return;
    };
    let Some(length_i) = len_opt else {
        throw_type_error(
            scope,
            "Failed to construct 'AudioBuffer': Failed to read the 'length' property from 'AudioBufferOptions': Required member is undefined.",
        );
        return;
    };
    let Ok(sr_opt) = try_get_opt_f64(scope, opts, "sampleRate") else {
        return;
    };
    let Some(sample_rate) = sr_opt else {
        throw_type_error(
            scope,
            "Failed to construct 'AudioBuffer': Failed to read the 'sampleRate' property from 'AudioBufferOptions': Required member is undefined.",
        );
        return;
    };
    let Ok(ch_opt) = try_get_opt_i32(scope, opts, "numberOfChannels") else {
        return;
    };
    let channels_i = ch_opt.unwrap_or(1);

    let Some((channels, length, sample_rate)) = validate_audio_buffer_params(
        scope,
        channels_i,
        length_i,
        sample_rate,
        "Failed to construct 'AudioBuffer'",
    ) else {
        return;
    };

    let meta = AudioBufferMeta {
        number_of_channels: channels,
        length,
        sample_rate,
    };
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::AudioBuffer, meta).is_none() {
        throw_type_error(scope, "Failed to construct 'AudioBuffer'");
        return;
    }
    let ch_arr = v8::Array::new(scope, channels as i32);
    for c in 0..channels {
        let Some(f32_arr) = make_f32_array(scope, length as usize, None) else {
            return;
        };
        ch_arr.set_index(scope, c, f32_arr.into());
    }
    set_private(scope, this, PRIV_AB_CHANNELS, ch_arr.into());
    rv.set(this.into());
}

fn ab_meta(scope: &v8::PinScope, this: v8::Local<v8::Object>) -> Option<AudioBufferMeta> {
    WebIdlStore::with_state::<AudioBufferMeta, _>(
        scope,
        this.into(),
        InterfaceId::AudioBuffer,
        |m| *m,
    )
}

fn ab_length_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = ab_meta(scope, args.this()) {
        rv.set_uint32(m.length);
    }
}

fn ab_duration_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = ab_meta(scope, args.this()) {
        rv.set_double(f64::from(m.length) / m.sample_rate);
    }
}

fn ab_sample_rate_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = ab_meta(scope, args.this()) {
        rv.set_double(m.sample_rate);
    }
}

fn ab_channels_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(m) = ab_meta(scope, args.this()) {
        rv.set_uint32(m.number_of_channels);
    }
}

fn get_channel_f32<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    buf_obj: v8::Local<v8::Object>,
    channel_idx: i32,
    method_name: &str,
) -> Option<v8::Local<'s, v8::Float32Array>> {
    let raw = get_private(scope, buf_obj, PRIV_AB_CHANNELS)?;
    let arr = v8::Local::<v8::Array>::try_from(raw).ok()?;
    if channel_idx < 0 || (channel_idx as u32) >= arr.length() {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method_name}' on 'AudioBuffer': channel index ({channel_idx}) exceeds number of channels ({}).",
                arr.length()
            ),
            "IndexSizeError",
        );
        return None;
    }
    let val = arr.get_index(scope, channel_idx as u32)?;
    v8::Local::<v8::Float32Array>::try_from(val).ok()
}

fn ab_get_channel_data_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getChannelData' on 'AudioBuffer': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).int32_value(scope) else {
        return;
    };
    if let Some(f32_arr) = get_channel_f32(scope, args.this(), idx, "getChannelData") {
        rv.set(f32_arr.into());
    }
}

/// Safely read `f32` samples from a `Float32Array` via `copy_contents` (V8 158
/// resizable-ArrayBuffer safe).
pub(crate) fn read_f32_array(arr: v8::Local<v8::Float32Array>) -> Vec<f32> {
    let byte_len = arr.byte_length();
    if byte_len == 0 {
        return Vec::new();
    }
    let mut bytes = vec![0u8; byte_len];
    arr.copy_contents(&mut bytes);
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&c| f32::from_le_bytes(c))
        .collect()
}

/// Safely write `f32` samples into a `Float32Array` starting at element index
/// `dst_offset` via V8 element sets (V8 158 resizable-ArrayBuffer safe).
pub(crate) fn write_f32_array(
    scope: &mut v8::PinScope,
    dst: v8::Local<v8::Float32Array>,
    dst_offset: usize,
    samples: &[f32],
) {
    let dst_len = dst.length();
    if dst_offset >= dst_len {
        return;
    }
    let count = samples.len().min(dst_len - dst_offset);
    for (i, &s) in samples[..count].iter().enumerate() {
        let num = v8::Number::new(scope, f64::from(s));
        dst.set_index(scope, (dst_offset + i) as u32, num.into());
    }
}

fn ab_copy_from_channel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'copyFromChannel' on 'AudioBuffer': 2 arguments required.",
        );
        return;
    }
    let Ok(dst) = v8::Local::<v8::Float32Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'copyFromChannel' on 'AudioBuffer': parameter 1 is not of type 'Float32Array'.",
        );
        return;
    };
    let Some(ch_idx) = args.get(1).int32_value(scope) else {
        return;
    };
    let offset = if args.length() >= 3 && !args.get(2).is_undefined() {
        let Some(v) = args.get(2).uint32_value(scope) else {
            return;
        };
        v as usize
    } else {
        0
    };
    let Some(src) = get_channel_f32(scope, args.this(), ch_idx, "copyFromChannel") else {
        return;
    };
    let src_data = read_f32_array(src);
    if offset < src_data.len() {
        write_f32_array(scope, dst, 0, &src_data[offset..]);
    }
}

fn ab_copy_to_channel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'copyToChannel' on 'AudioBuffer': 2 arguments required.",
        );
        return;
    }
    let Ok(src) = v8::Local::<v8::Float32Array>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'copyToChannel' on 'AudioBuffer': parameter 1 is not of type 'Float32Array'.",
        );
        return;
    };
    let Some(ch_idx) = args.get(1).int32_value(scope) else {
        return;
    };
    let offset = if args.length() >= 3 && !args.get(2).is_undefined() {
        let Some(v) = args.get(2).uint32_value(scope) else {
            return;
        };
        v as usize
    } else {
        0
    };
    let Some(dst) = get_channel_f32(scope, args.this(), ch_idx, "copyToChannel") else {
        return;
    };
    let src_data = read_f32_array(src);
    write_f32_array(scope, dst, offset, &src_data);
}

fn oace_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "OfflineAudioCompletionEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'OfflineAudioCompletionEvent': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some((bubbles, cancelable, composed, dict)) = parse_event_init(scope, args.get(1)) else {
        return;
    };
    let Some(d) = dict else {
        throw_type_error(
            scope,
            "Failed to construct 'OfflineAudioCompletionEvent': Failed to read the 'renderedBuffer' property from 'OfflineAudioCompletionEventInit': Required member is undefined.",
        );
        return;
    };
    let Ok(buf_val) = try_get_prop(scope, d, "renderedBuffer") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, buf_val, InterfaceId::AudioBuffer) {
        throw_type_error(
            scope,
            "Failed to construct 'OfflineAudioCompletionEvent': Failed to read the 'renderedBuffer' property from 'OfflineAudioCompletionEventInit': Failed to convert value to 'AudioBuffer'.",
        );
        return;
    }
    let state = Rc::new(RefCell::new(EventState::new(
        ev_type,
        bubbles,
        cancelable,
        composed,
        current_timestamp(scope),
        EventExtra::Base,
    )));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::OfflineAudioCompletionEvent, state).is_none() {
        throw_type_error(scope, "Failed to construct 'OfflineAudioCompletionEvent'");
        return;
    }
    set_private(scope, this, PRIV_OACE_BUFFER, buf_val);
    rv.set(this.into());
}

fn oace_rendered_buffer_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_OACE_BUFFER) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}
