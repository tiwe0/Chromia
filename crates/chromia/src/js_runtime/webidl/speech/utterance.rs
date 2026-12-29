//! Native `SpeechSynthesisVoice`, `SpeechSynthesisUtterance`, and
//! `SpeechSynthesisEvent` bindings.

use crate::js_runtime::webidl::builder::{
    delete_private, get_private, require_construct_call, set_private, throw_type_error,
    to_rust_string, try_get_opt_f64, try_get_opt_string, try_get_opt_u32, try_get_prop, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{
    current_timestamp, parse_event_init, EventExtra, EventState,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_UTT_VOICE: &str = "__bo_utt_voice__";
const PRIV_UTT_ONSTART: &str = "__bo_utt_onstart__";
const PRIV_UTT_ONEND: &str = "__bo_utt_onend__";
const PRIV_UTT_ONERROR: &str = "__bo_utt_onerror__";
const PRIV_UTT_ONPAUSE: &str = "__bo_utt_onpause__";
const PRIV_UTT_ONRESUME: &str = "__bo_utt_onresume__";
const PRIV_UTT_ONMARK: &str = "__bo_utt_onmark__";
const PRIV_UTT_ONBOUNDARY: &str = "__bo_utt_onboundary__";
const PRIV_SSE_UTTERANCE: &str = "__bo_sse_utterance__";

#[derive(Debug, Clone)]
struct VoiceData {
    voice_uri: String,
    name: String,
    lang: String,
    local_service: bool,
    is_default: bool,
}

struct UtteranceState {
    text: String,
    lang: String,
    volume: f32,
    rate: f32,
    pitch: f32,
}

#[derive(Debug, Clone)]
struct SpeechEventExtra {
    char_index: u32,
    char_length: u32,
    elapsed_time: f32,
    name: String,
}

/// Register `SpeechSynthesisVoice`, `SpeechSynthesisUtterance`, and
/// `SpeechSynthesisEvent`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::SpeechSynthesisVoice)
        .getter("voiceURI", voice_uri_get)
        .getter("name", voice_name_get)
        .getter("lang", voice_lang_get)
        .getter("localService", voice_local_service_get)
        .getter("default", voice_default_get)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::SpeechSynthesisUtterance, utt_ctor_cb, 0)
        .inherit(InterfaceId::EventTarget)
        .getter_setter("text", utt_text_get, utt_text_set)
        .getter_setter("lang", utt_lang_get, utt_lang_set)
        .getter_setter("voice", utt_voice_get, utt_voice_set)
        .getter_setter("volume", utt_volume_get, utt_volume_set)
        .getter_setter("rate", utt_rate_get, utt_rate_set)
        .getter_setter("pitch", utt_pitch_get, utt_pitch_set)
        .getter_setter("onstart", utt_onstart_get, utt_onstart_set)
        .getter_setter("onend", utt_onend_get, utt_onend_set)
        .getter_setter("onerror", utt_onerror_get, utt_onerror_set)
        .getter_setter("onpause", utt_onpause_get, utt_onpause_set)
        .getter_setter("onresume", utt_onresume_get, utt_onresume_set)
        .getter_setter("onmark", utt_onmark_get, utt_onmark_set)
        .getter_setter("onboundary", utt_onboundary_get, utt_onboundary_set)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::SpeechSynthesisEvent, sse_ctor_cb, 2)
        .inherit(InterfaceId::Event)
        .getter("utterance", sse_utterance_get)
        .getter("charIndex", sse_char_index_get)
        .getter("charLength", sse_char_length_get)
        .getter("elapsedTime", sse_elapsed_time_get)
        .getter("name", sse_name_get)
        .finish();
}

/// Construct a native `SpeechSynthesisVoice` instance.
pub(super) fn new_voice<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    voice_uri: &str,
    name: &str,
    lang: &str,
    local_service: bool,
    is_default: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let data = VoiceData {
        voice_uri: voice_uri.to_string(),
        name: name.to_string(),
        lang: lang.to_string(),
        local_service,
        is_default,
    };
    WebIdlStore::new_instance(scope, InterfaceId::SpeechSynthesisVoice, data)
}

// ============================================================================
// SpeechSynthesisVoice getters
// ============================================================================

fn voice_uri_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = WebIdlStore::with_state::<VoiceData, _>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisVoice,
        |d| d.voice_uri.clone(),
    ) {
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn voice_name_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = WebIdlStore::with_state::<VoiceData, _>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisVoice,
        |d| d.name.clone(),
    ) {
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn voice_lang_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = WebIdlStore::with_state::<VoiceData, _>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisVoice,
        |d| d.lang.clone(),
    ) {
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn voice_local_service_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<VoiceData, _>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisVoice,
        |d| d.local_service,
    )
    .unwrap_or(false);
    rv.set_bool(v);
}

fn voice_default_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<VoiceData, _>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisVoice,
        |d| d.is_default,
    )
    .unwrap_or(false);
    rv.set_bool(v);
}

// ============================================================================
// SpeechSynthesisUtterance
// ============================================================================

fn utt_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "SpeechSynthesisUtterance") {
        return;
    }
    let text = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let state = Rc::new(RefCell::new(UtteranceState {
        text,
        lang: String::new(),
        volume: 1.0,
        rate: 1.0,
        pitch: 1.0,
    }));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::SpeechSynthesisUtterance, state).is_none() {
        throw_type_error(scope, "Failed to construct 'SpeechSynthesisUtterance'");
        return;
    }
    rv.set(this.into());
}

fn utt_text_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<UtteranceState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisUtterance,
    ) {
        let s = rc.borrow().text.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn utt_text_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<UtteranceState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisUtterance,
    ) {
        rc.borrow_mut().text = s;
    }
}

fn utt_lang_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<UtteranceState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisUtterance,
    ) {
        let s = rc.borrow().lang.clone();
        if let Some(v) = v8_str(scope, &s) {
            rv.set(v.into());
        }
    }
}

fn utt_lang_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<UtteranceState>(
        scope,
        args.this().into(),
        InterfaceId::SpeechSynthesisUtterance,
    ) {
        rc.borrow_mut().lang = s;
    }
}

fn utt_voice_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_UTT_VOICE) {
        Some(v) if WebIdlStore::is_instance(scope, v, InterfaceId::SpeechSynthesisVoice) => {
            rv.set(v);
        }
        _ => rv.set_null(),
    }
}

fn utt_voice_set<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null() {
        delete_private(scope, args.this(), PRIV_UTT_VOICE);
        return;
    }
    if WebIdlStore::is_instance(scope, val, InterfaceId::SpeechSynthesisVoice) {
        set_private(scope, args.this(), PRIV_UTT_VOICE, val);
    } else {
        throw_type_error(
            scope,
            "Failed to set the 'voice' property on 'SpeechSynthesisUtterance': Failed to convert value to 'SpeechSynthesisVoice'.",
        );
    }
}

macro_rules! utt_f32_prop {
    ($get_fn:ident, $set_fn:ident, $field:ident, $prop_name:literal, $lo:expr, $hi:expr) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            if let Some(rc) = WebIdlStore::clone_rc::<UtteranceState>(
                scope,
                args.this().into(),
                InterfaceId::SpeechSynthesisUtterance,
            ) {
                rv.set_double(f64::from(rc.borrow().$field));
            }
        }
        fn $set_fn<'s>(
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
                    concat!(
                        "Failed to set the '",
                        $prop_name,
                        "' property on 'SpeechSynthesisUtterance': The provided float value is non-finite."
                    ),
                );
                return;
            }
            if let Some(rc) = WebIdlStore::clone_rc::<UtteranceState>(
                scope,
                args.this().into(),
                InterfaceId::SpeechSynthesisUtterance,
            ) {
                rc.borrow_mut().$field = (n as f32).clamp($lo, $hi);
            }
        }
    };
}

utt_f32_prop!(utt_volume_get, utt_volume_set, volume, "volume", 0.0, 1.0);
utt_f32_prop!(utt_rate_get, utt_rate_set, rate, "rate", 0.1, 10.0);
utt_f32_prop!(utt_pitch_get, utt_pitch_set, pitch, "pitch", 0.0, 2.0);

macro_rules! utt_handler_prop {
    ($get_fn:ident, $set_fn:ident, $priv_key:expr) => {
        fn $get_fn<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            match get_private(scope, args.this(), $priv_key) {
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
                set_private(scope, args.this(), $priv_key, val);
            } else {
                delete_private(scope, args.this(), $priv_key);
            }
        }
    };
}

utt_handler_prop!(utt_onstart_get, utt_onstart_set, PRIV_UTT_ONSTART);
utt_handler_prop!(utt_onend_get, utt_onend_set, PRIV_UTT_ONEND);
utt_handler_prop!(utt_onerror_get, utt_onerror_set, PRIV_UTT_ONERROR);
utt_handler_prop!(utt_onpause_get, utt_onpause_set, PRIV_UTT_ONPAUSE);
utt_handler_prop!(utt_onresume_get, utt_onresume_set, PRIV_UTT_ONRESUME);
utt_handler_prop!(utt_onmark_get, utt_onmark_set, PRIV_UTT_ONMARK);
utt_handler_prop!(utt_onboundary_get, utt_onboundary_set, PRIV_UTT_ONBOUNDARY);

// ============================================================================
// SpeechSynthesisEvent (inherits Event)
// ============================================================================

const PRIV_SSE_META: &str = "__bo_sse_meta__";

fn sse_ctor_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "SpeechSynthesisEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'SpeechSynthesisEvent': 2 arguments required, but only {} present.",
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
            "Failed to construct 'SpeechSynthesisEvent': Failed to read the 'utterance' property from 'SpeechSynthesisEventInit': Required member is undefined.",
        );
        return;
    };
    let Ok(utt_val) = try_get_prop(scope, d, "utterance") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, utt_val, InterfaceId::SpeechSynthesisUtterance) {
        throw_type_error(
            scope,
            "Failed to construct 'SpeechSynthesisEvent': Failed to read the 'utterance' property from 'SpeechSynthesisEventInit': Failed to convert value to 'SpeechSynthesisUtterance'.",
        );
        return;
    }
    let Ok(char_index) = try_get_opt_u32(scope, d, "charIndex") else {
        return;
    };
    let Ok(char_length) = try_get_opt_u32(scope, d, "charLength") else {
        return;
    };
    let Ok(elapsed_opt) = try_get_opt_f64(scope, d, "elapsedTime") else {
        return;
    };
    let elapsed_time = match elapsed_opt {
        Some(n) if !n.is_finite() => {
            throw_type_error(
                scope,
                "Failed to construct 'SpeechSynthesisEvent': The provided float value is non-finite.",
            );
            return;
        }
        Some(n) => n as f32,
        None => 0.0,
    };
    let Ok(name_opt) = try_get_opt_string(scope, d, "name") else {
        return;
    };

    let state = Rc::new(RefCell::new(EventState::new(
        ev_type,
        bubbles,
        cancelable,
        composed,
        current_timestamp(scope),
        EventExtra::Base,
    )));
    let this = args.this();
    if WebIdlStore::wrap(scope, this, InterfaceId::SpeechSynthesisEvent, state).is_none() {
        throw_type_error(scope, "Failed to construct 'SpeechSynthesisEvent'");
        return;
    }
    set_private(scope, this, PRIV_SSE_UTTERANCE, utt_val);
    let extra = SpeechEventExtra {
        char_index: char_index.unwrap_or(0),
        char_length: char_length.unwrap_or(0),
        elapsed_time,
        name: name_opt.unwrap_or_default(),
    };
    store_sse_extra(scope, this, &extra);
    rv.set(this.into());
}

fn store_sse_extra(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, e: &SpeechEventExtra) {
    let arr = v8::Array::new(scope, 4);
    let v0 = v8::Integer::new_from_unsigned(scope, e.char_index);
    let v1 = v8::Integer::new_from_unsigned(scope, e.char_length);
    let v2 = v8::Number::new(scope, f64::from(e.elapsed_time));
    arr.set_index(scope, 0, v0.into());
    arr.set_index(scope, 1, v1.into());
    arr.set_index(scope, 2, v2.into());
    if let Some(v3) = v8_str(scope, &e.name) {
        arr.set_index(scope, 3, v3.into());
    }
    set_private(scope, obj, PRIV_SSE_META, arr.into());
}

fn read_sse_meta<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    idx: u32,
) -> Option<v8::Local<'s, v8::Value>> {
    let raw = get_private(scope, obj, PRIV_SSE_META)?;
    let arr = v8::Local::<v8::Array>::try_from(raw).ok()?;
    arr.get_index(scope, idx)
}

fn sse_utterance_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_SSE_UTTERANCE) {
        Some(v) => rv.set(v),
        None => rv.set_null(),
    }
}

fn sse_char_index_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = read_sse_meta(scope, args.this(), 0)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    rv.set_uint32(v);
}

fn sse_char_length_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = read_sse_meta(scope, args.this(), 1)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    rv.set_uint32(v);
}

fn sse_elapsed_time_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = read_sse_meta(scope, args.this(), 2)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    rv.set_double(v);
}

fn sse_name_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = read_sse_meta(scope, args.this(), 3) {
        rv.set(v);
    } else if let Some(empty) = v8_str(scope, "") {
        rv.set(empty.into());
    }
}
