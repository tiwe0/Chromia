//! Native V8 Window-only `MediaRecorder` (`211`), `BlobEvent` (`212`),
//! `TimeRanges` (`218`), and `MediaError` (`219`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{get_event_handler, is_media_type_supported, set_event_handler};
use crate::js_runtime::webidl::builder::{
    get_private, require_construct_call, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_opt_f64, try_get_opt_string, try_get_opt_u32,
    try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MR_STREAM: &str = "__bo_mr_stream__";
const PRIV_MR_ONSTART: &str = "__bo_mr_onstart__";
const PRIV_MR_ONSTOP: &str = "__bo_mr_onstop__";
const PRIV_MR_ONDATA: &str = "__bo_mr_ondata__";
const PRIV_MR_ONPAUSE: &str = "__bo_mr_onpause__";
const PRIV_MR_ONRESUME: &str = "__bo_mr_onresume__";
const PRIV_MR_ONERROR: &str = "__bo_mr_onerror__";
const PRIV_BE_DATA: &str = "__bo_be_data__";
const PRIV_BE_TIMECODE: &str = "__bo_be_tc__";
const PRIV_ME_CODE: &str = "__bo_me_code__";
const PRIV_ME_MESSAGE: &str = "__bo_me_message__";

struct MediaRecorderState {
    mime_type: String,
    state: &'static str,
    video_bps: u32,
    audio_bps: u32,
    audio_bitrate_mode: &'static str,
}

struct TimeRangesState {
    ranges: Vec<(f64, f64)>,
}

/// Construct an empty native `TimeRanges` instance (returns `None` in Worker
/// realms where `TimeRanges` is not exposed).
pub(super) fn new_empty_time_ranges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::TimeRanges,
        TimeRangesState { ranges: Vec::new() },
    )
}

macro_rules! mr_eh {
    ($g:ident, $s:ident, $k:expr) => {
        fn $g<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            rv.set(get_event_handler(scope, args.this(), $k));
        }
        fn $s<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            _rv: v8::ReturnValue,
        ) {
            set_event_handler(scope, args.this(), $k, args.get(0));
        }
    };
}

// ============================================================================
// MediaRecorder (`211`, ctor len 1, EventTarget)
// ============================================================================

fn mr_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MediaRecorder") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'MediaRecorder': 1 argument required, but only 0 present.",
        );
        return;
    }
    let stream = args.get(0);
    if !WebIdlStore::is_instance(scope, stream, InterfaceId::MediaStream) {
        throw_type_error(
            scope,
            "Failed to construct 'MediaRecorder': parameter 1 is not of type 'MediaStream'.",
        );
        return;
    }
    let mut mime_type = String::new();
    let mut audio_bps = 0u32;
    let mut video_bps = 0u32;
    let mut audio_bitrate_mode = "variable";
    let opts = args.get(1);
    if !opts.is_undefined() && !opts.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(opts) else {
            throw_type_error(
                scope,
                "Failed to construct 'MediaRecorder': The provided value is not of type 'MediaRecorderOptions'.",
            );
            return;
        };
        let Ok(mt) = try_get_opt_string(scope, dict, "mimeType") else {
            return;
        };
        if let Some(s) = mt {
            if !s.is_empty() && !is_media_type_supported(&s) {
                throw_dom_exception(
                    scope,
                    &format!(
                        "Failed to construct 'MediaRecorder': Failed to initialize native MediaRecorder the type provided ({s}) is not supported."
                    ),
                    "NotSupportedError",
                );
                return;
            }
            mime_type = s;
        }
        let Ok(ab) = try_get_opt_u32(scope, dict, "audioBitsPerSecond") else {
            return;
        };
        let Ok(vb) = try_get_opt_u32(scope, dict, "videoBitsPerSecond") else {
            return;
        };
        let Ok(abm) = try_get_opt_string(scope, dict, "audioBitrateMode") else {
            return;
        };
        audio_bps = ab.unwrap_or(0);
        video_bps = vb.unwrap_or(0);
        if let Some(m) = abm {
            audio_bitrate_mode = match m.as_str() {
                "constant" => "constant",
                "variable" => "variable",
                other => {
                    throw_type_error(
                        scope,
                        &format!(
                            "Failed to construct 'MediaRecorder': Invalid audioBitrateMode '{other}'."
                        ),
                    );
                    return;
                }
            };
        }
    }
    let this = args.this();
    set_private(scope, this, PRIV_MR_STREAM, stream);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::MediaRecorder,
        Rc::new(RefCell::new(MediaRecorderState {
            mime_type,
            state: "inactive",
            video_bps,
            audio_bps,
            audio_bitrate_mode,
        })),
    );
}

fn mr_is_type_supported<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'isTypeSupported' on 'MediaRecorder': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(mime) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    rv.set_bool(is_media_type_supported(&mime));
}
fn mr_get_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MR_STREAM) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}
fn mr_get_mime_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    )
    .map(|rc| rc.borrow().mime_type.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mr_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    )
    .map(|rc| rc.borrow().state)
    .unwrap_or("inactive");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn mr_get_vbps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    )
    .map_or(0, |rc| rc.borrow().video_bps);
    rv.set_uint32(v);
}
fn mr_get_abps<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    )
    .map_or(0, |rc| rc.borrow().audio_bps);
    rv.set_uint32(v);
}
fn mr_get_abm<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    )
    .map(|rc| rc.borrow().audio_bitrate_mode)
    .unwrap_or("variable");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn mr_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    ) {
        let mut st = rc.borrow_mut();
        if st.state != "inactive" {
            drop(st);
            throw_dom_exception(
                scope,
                "Failed to execute 'start' on 'MediaRecorder': The MediaRecorder's state is not 'inactive'.",
                "InvalidStateError",
            );
            return;
        }
        st.state = "recording";
    }
}
fn mr_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    ) {
        rc.borrow_mut().state = "inactive";
    }
}
fn mr_pause<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    ) {
        let mut st = rc.borrow_mut();
        if st.state == "inactive" {
            drop(st);
            throw_dom_exception(
                scope,
                "Failed to execute 'pause' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.",
                "InvalidStateError",
            );
            return;
        }
        st.state = "paused";
    }
}
fn mr_resume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    ) {
        let mut st = rc.borrow_mut();
        if st.state == "inactive" {
            drop(st);
            throw_dom_exception(
                scope,
                "Failed to execute 'resume' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.",
                "InvalidStateError",
            );
            return;
        }
        st.state = "recording";
    }
}
fn mr_request_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let inactive = WebIdlStore::clone_rc::<MediaRecorderState>(
        scope,
        args.this().into(),
        InterfaceId::MediaRecorder,
    )
    .is_none_or(|rc| rc.borrow().state == "inactive");
    if inactive {
        throw_dom_exception(
            scope,
            "Failed to execute 'requestData' on 'MediaRecorder': The MediaRecorder's state is 'inactive'.",
            "InvalidStateError",
        );
    }
}

mr_eh!(mr_get_onstart, mr_set_onstart, PRIV_MR_ONSTART);
mr_eh!(mr_get_onstop, mr_set_onstop, PRIV_MR_ONSTOP);
mr_eh!(mr_get_ondata, mr_set_ondata, PRIV_MR_ONDATA);
mr_eh!(mr_get_onpause, mr_set_onpause, PRIV_MR_ONPAUSE);
mr_eh!(mr_get_onresume, mr_set_onresume, PRIV_MR_ONRESUME);
mr_eh!(mr_get_onerror, mr_set_onerror, PRIV_MR_ONERROR);

// ============================================================================
// BlobEvent (`212`), TimeRanges (`218`), MediaError (`219`)
// ============================================================================

fn be_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "BlobEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'BlobEvent': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
        throw_type_error(
            scope,
            "Failed to construct 'BlobEvent': The provided value is not of type 'BlobEventInit'.",
        );
        return;
    };
    let Ok(b) = try_get_opt_bool(scope, dict, "bubbles") else {
        return;
    };
    let Ok(c) = try_get_opt_bool(scope, dict, "cancelable") else {
        return;
    };
    let Ok(cm) = try_get_opt_bool(scope, dict, "composed") else {
        return;
    };
    let Ok(data_val) = try_get_prop(scope, dict, "data") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, data_val, InterfaceId::Blob) {
        throw_type_error(
            scope,
            "Failed to construct 'BlobEvent': Failed to read the 'data' property from 'BlobEventInit': required member is not of type 'Blob'.",
        );
        return;
    }
    let Ok(tc_opt) = try_get_opt_f64(scope, dict, "timecode") else {
        return;
    };
    let this = args.this();
    set_private(scope, this, PRIV_BE_DATA, data_val);
    let tc_val = v8::Number::new(scope, tc_opt.unwrap_or(f64::NAN));
    set_private(scope, this, PRIV_BE_TIMECODE, tc_val.into());
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::BlobEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type,
            b.unwrap_or(false),
            c.unwrap_or(false),
            cm.unwrap_or(false),
            ts,
            EventExtra::Base,
        ))),
    );
}
fn be_get_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_BE_DATA) {
        rv.set(v);
    } else {
        rv.set_null();
    }
}
fn be_get_timecode<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let tc = get_private(scope, args.this(), PRIV_BE_TIMECODE)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(f64::NAN);
    rv.set_double(tc);
}

fn tr_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = WebIdlStore::with_state::<TimeRangesState, _>(
        scope,
        args.this().into(),
        InterfaceId::TimeRanges,
        |s| s.ranges.len() as u32,
    )
    .unwrap_or(0);
    rv.set_uint32(len);
}
fn tr_bound<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    is_end: bool,
) {
    let name = if is_end { "end" } else { "start" };
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{name}' on 'TimeRanges': 1 argument required, but only 0 present."
            ),
        );
        return;
    }
    let Some(raw_idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let idx = raw_idx as usize;
    let found = WebIdlStore::with_state::<TimeRangesState, _>(
        scope,
        args.this().into(),
        InterfaceId::TimeRanges,
        |s| s.ranges.get(idx).map(|(a, b)| if is_end { *b } else { *a }),
    )
    .flatten();
    match found {
        Some(v) => rv.set_double(v),
        None => throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{name}' on 'TimeRanges': The index provided ({idx}) is out of range."
            ),
            "IndexSizeError",
        ),
    }
}
fn tr_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tr_bound(scope, args, rv, false);
}
fn tr_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    tr_bound(scope, args, rv, true);
}

fn me_get_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let c = get_private(scope, args.this(), PRIV_ME_CODE)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    rv.set_uint32(c);
}
fn me_get_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ME_MESSAGE) {
        if v.is_string() {
            rv.set(v);
            return;
        }
    }
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

/// Register Window-only `MediaRecorder`, `BlobEvent`, `TimeRanges`, and
/// `MediaError`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::MediaRecorder, mr_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .static_method("isTypeSupported", mr_is_type_supported, 1)
        .getter("stream", mr_get_stream)
        .getter("mimeType", mr_get_mime_type)
        .getter("state", mr_get_state)
        .getter_setter("onstart", mr_get_onstart, mr_set_onstart)
        .getter_setter("onstop", mr_get_onstop, mr_set_onstop)
        .getter_setter("ondataavailable", mr_get_ondata, mr_set_ondata)
        .getter_setter("onpause", mr_get_onpause, mr_set_onpause)
        .getter_setter("onresume", mr_get_onresume, mr_set_onresume)
        .getter_setter("onerror", mr_get_onerror, mr_set_onerror)
        .getter("videoBitsPerSecond", mr_get_vbps)
        .getter("audioBitsPerSecond", mr_get_abps)
        .getter("audioBitrateMode", mr_get_abm)
        .method("pause", mr_pause, 0)
        .method("requestData", mr_request_data, 0)
        .method("resume", mr_resume, 0)
        .method("start", mr_start, 0)
        .method("stop", mr_stop, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::BlobEvent, be_ctor, 2)
        .inherit(InterfaceId::Event)
        .getter("data", be_get_data)
        .getter("timecode", be_get_timecode)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::TimeRanges)
        .getter("length", tr_get_length)
        .method("start", tr_start, 1)
        .method("end", tr_end, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaError)
        .getter("code", me_get_code)
        .getter("message", me_get_message)
        .constant_u32("MEDIA_ERR_ABORTED", 1)
        .constant_u32("MEDIA_ERR_NETWORK", 2)
        .constant_u32("MEDIA_ERR_DECODE", 3)
        .constant_u32("MEDIA_ERR_SRC_NOT_SUPPORTED", 4)
        .finish();
}
