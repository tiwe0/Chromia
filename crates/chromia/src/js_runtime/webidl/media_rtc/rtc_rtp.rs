//! Native V8 Window-only `RTCRtpSender` (`227`), `RTCRtpReceiver` (`228`), and
//! `RTCRtpTransceiver` (`229`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::rtc_events_stats::new_empty_stats_report;
use super::shared::{build_rtp_capabilities, make_rejected_type_error};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_resolved_promise, set_private, throw_type_error,
    to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_SENDER_TRACK: &str = "__bo_rtp_sender_track__";
const PRIV_SENDER_XFORM: &str = "__bo_rtp_sender_xform__";
const PRIV_RECEIVER_TRACK: &str = "__bo_rtp_receiver_track__";
const PRIV_RECEIVER_XFORM: &str = "__bo_rtp_receiver_xform__";
const PRIV_TXCVR_SENDER: &str = "__bo_rtp_txcvr_sender__";
const PRIV_TXCVR_RECEIVER: &str = "__bo_rtp_txcvr_receiver__";

struct RtcRtpSenderState;

struct RtcRtpReceiverState {
    playout_delay_hint: Option<f64>,
    jitter_buffer_target: Option<f64>,
}

struct RtcRtpTransceiverState {
    mid: Option<String>,
    stopped: bool,
    direction: &'static str,
    current_direction: Option<&'static str>,
}

/// Construct a native `RTCRtpSender` wrapping an optional `MediaStreamTrack`.
pub(super) fn new_rtp_sender<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: Option<v8::Local<v8::Value>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::RtcRtpSender, RtcRtpSenderState)?;
    if let Some(t) = track {
        set_private(scope, obj, PRIV_SENDER_TRACK, t);
    }
    Some(obj)
}

/// Construct a native `RTCRtpReceiver` wrapping a `MediaStreamTrack`.
pub(super) fn new_rtp_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    track: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::RtcRtpReceiver,
        Rc::new(RefCell::new(RtcRtpReceiverState {
            playout_delay_hint: None,
            jitter_buffer_target: None,
        })),
    )?;
    set_private(scope, obj, PRIV_RECEIVER_TRACK, track);
    Some(obj)
}

/// Construct a native `RTCRtpTransceiver`.
pub(super) fn new_rtp_transceiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sender: v8::Local<v8::Value>,
    receiver: v8::Local<v8::Value>,
    direction: &'static str,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::RtcRtpTransceiver,
        Rc::new(RefCell::new(RtcRtpTransceiverState {
            mid: None,
            stopped: false,
            direction,
            current_direction: None,
        })),
    )?;
    set_private(scope, obj, PRIV_TXCVR_SENDER, sender);
    set_private(scope, obj, PRIV_TXCVR_RECEIVER, receiver);
    Some(obj)
}

fn rtp_get_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getCapabilities': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(kind) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    rv.set(build_rtp_capabilities(scope, &kind));
}

fn rtp_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
fn rtp_empty_arr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}
fn rtp_encoded_streams<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let out = v8::Object::new(scope);
    let n = v8::null(scope);
    for k in ["readable", "writable"] {
        if let Some(ks) = v8_str(scope, k) {
            let _ = out.create_data_property(scope, ks.into(), n.into());
        }
    }
    rv.set(out.into());
}
fn rtp_params<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let out = v8::Object::new(scope);
    for k in ["codecs", "headerExtensions", "encodings"] {
        if let Some(ks) = v8_str(scope, k) {
            let arr = v8::Array::new(scope, 0);
            let _ = out.create_data_property(scope, ks.into(), arr.into());
        }
    }
    let rtcp = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8_str(scope, "cname"), v8_str(scope, "")) {
        let _ = rtcp.create_data_property(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "reducedSize") {
        let t = v8::Boolean::new(scope, true);
        let _ = rtcp.create_data_property(scope, k.into(), t.into());
    }
    if let Some(k) = v8_str(scope, "rtcp") {
        let _ = out.create_data_property(scope, k.into(), rtcp.into());
    }
    rv.set(out.into());
}
fn rtp_noop<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn sender_get_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_SENDER_TRACK)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn sender_get_stats<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::RtcRtpSender) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(rep) = new_empty_stats_report(scope) {
        if let Some(p) = make_resolved_promise(scope, rep.into()) {
            rv.set(p.into());
        }
    }
}
fn sender_replace_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::RtcRtpSender) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let arg = args.get(0);
    if arg.is_null() || arg.is_undefined() {
        delete_private(scope, this, PRIV_SENDER_TRACK);
    } else if WebIdlStore::is_instance(scope, arg, InterfaceId::MediaStreamTrack) {
        set_private(scope, this, PRIV_SENDER_TRACK, arg);
    } else {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'replaceTrack' on 'RTCRtpSender': parameter 1 is not of type 'MediaStreamTrack'.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}
fn sender_set_parameters<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::RtcRtpSender) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}
fn sender_get_xform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_SENDER_XFORM)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn sender_set_xform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null() || val.is_undefined() {
        delete_private(scope, args.this(), PRIV_SENDER_XFORM);
    } else {
        set_private(scope, args.this(), PRIV_SENDER_XFORM, val);
    }
}

fn receiver_get_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_RECEIVER_TRACK)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn receiver_get_stats<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::RtcRtpReceiver) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if let Some(rep) = new_empty_stats_report(scope) {
        if let Some(p) = make_resolved_promise(scope, rep.into()) {
            rv.set(p.into());
        }
    }
}
fn receiver_get_playout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::clone_rc::<RtcRtpReceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpReceiver,
    )
    .and_then(|rc| rc.borrow().playout_delay_hint)
    {
        Some(v) => rv.set_double(v),
        None => rv.set_null(),
    }
}
fn receiver_set_playout<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    let next = if val.is_null() || val.is_undefined() {
        None
    } else {
        let Some(n) = val.number_value(scope) else {
            return;
        };
        Some(n)
    };
    if let Some(rc) = WebIdlStore::clone_rc::<RtcRtpReceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpReceiver,
    ) {
        rc.borrow_mut().playout_delay_hint = next;
    }
}
fn receiver_get_jitter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::clone_rc::<RtcRtpReceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpReceiver,
    )
    .and_then(|rc| rc.borrow().jitter_buffer_target)
    {
        Some(v) => rv.set_double(v),
        None => rv.set_null(),
    }
}
fn receiver_set_jitter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    let next = if val.is_null() || val.is_undefined() {
        None
    } else {
        let Some(n) = val.number_value(scope) else {
            return;
        };
        Some(n)
    };
    if let Some(rc) = WebIdlStore::clone_rc::<RtcRtpReceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpReceiver,
    ) {
        rc.borrow_mut().jitter_buffer_target = next;
    }
}
fn receiver_get_xform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_RECEIVER_XFORM)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn receiver_set_xform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null() || val.is_undefined() {
        delete_private(scope, args.this(), PRIV_RECEIVER_XFORM);
    } else {
        set_private(scope, args.this(), PRIV_RECEIVER_XFORM, val);
    }
}

fn txcvr_get_mid<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::clone_rc::<RtcRtpTransceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpTransceiver,
    )
    .and_then(|rc| rc.borrow().mid.clone())
    {
        Some(m) => {
            if let Some(s) = v8_str(scope, &m) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}
fn txcvr_get_sender<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_TXCVR_SENDER)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn txcvr_get_receiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_TXCVR_RECEIVER)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn txcvr_get_stopped<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let stopped = WebIdlStore::clone_rc::<RtcRtpTransceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpTransceiver,
    )
    .is_some_and(|rc| rc.borrow().stopped);
    rv.set_bool(stopped);
}
fn txcvr_get_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let dir = WebIdlStore::clone_rc::<RtcRtpTransceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpTransceiver,
    )
    .map(|rc| rc.borrow().direction)
    .unwrap_or("inactive");
    if let Some(s) = v8_str(scope, dir) {
        rv.set(s.into());
    }
}
fn txcvr_set_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let next = match s.as_str() {
        "sendrecv" => "sendrecv",
        "sendonly" => "sendonly",
        "recvonly" => "recvonly",
        "inactive" => "inactive",
        "stopped" => "stopped",
        _ => return,
    };
    if let Some(rc) = WebIdlStore::clone_rc::<RtcRtpTransceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpTransceiver,
    ) {
        rc.borrow_mut().direction = next;
    }
}
fn txcvr_get_curr_dir<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::clone_rc::<RtcRtpTransceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpTransceiver,
    )
    .and_then(|rc| rc.borrow().current_direction)
    {
        Some(d) => {
            if let Some(s) = v8_str(scope, d) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}
fn txcvr_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<RtcRtpTransceiverState>(
        scope,
        args.this().into(),
        InterfaceId::RtcRtpTransceiver,
    ) {
        let mut st = rc.borrow_mut();
        st.stopped = true;
        st.direction = "stopped";
        st.current_direction = Some("stopped");
    }
}

/// Register Window-only `RTCRtpSender`, `RTCRtpReceiver`, and
/// `RTCRtpTransceiver`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcRtpSender)
        .static_method("getCapabilities", rtp_get_capabilities, 1)
        .getter("track", sender_get_track)
        .getter("transport", rtp_null)
        .getter("rtcpTransport", rtp_null)
        .getter("dtmf", rtp_null)
        .method("createEncodedStreams", rtp_encoded_streams, 0)
        .method("getParameters", rtp_params, 0)
        .method_unchecked("getStats", sender_get_stats, 0)
        .method_unchecked("replaceTrack", sender_replace_track, 1)
        .method_unchecked("setParameters", sender_set_parameters, 1)
        .method("setStreams", rtp_noop, 0)
        .getter_setter("transform", sender_get_xform, sender_set_xform)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcRtpReceiver)
        .static_method("getCapabilities", rtp_get_capabilities, 1)
        .getter("track", receiver_get_track)
        .getter("transport", rtp_null)
        .getter("rtcpTransport", rtp_null)
        .getter_setter(
            "playoutDelayHint",
            receiver_get_playout,
            receiver_set_playout,
        )
        .method("createEncodedStreams", rtp_encoded_streams, 0)
        .method("getContributingSources", rtp_empty_arr, 0)
        .method("getParameters", rtp_params, 0)
        .method_unchecked("getStats", receiver_get_stats, 0)
        .method("getSynchronizationSources", rtp_empty_arr, 0)
        .getter_setter(
            "jitterBufferTarget",
            receiver_get_jitter,
            receiver_set_jitter,
        )
        .getter_setter("transform", receiver_get_xform, receiver_set_xform)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcRtpTransceiver)
        .getter("mid", txcvr_get_mid)
        .getter("sender", txcvr_get_sender)
        .getter("receiver", txcvr_get_receiver)
        .getter("stopped", txcvr_get_stopped)
        .getter_setter("direction", txcvr_get_direction, txcvr_set_direction)
        .getter("currentDirection", txcvr_get_curr_dir)
        .method("getHeaderExtensionsToNegotiate", rtp_empty_arr, 0)
        .method("getNegotiatedHeaderExtensions", rtp_empty_arr, 0)
        .method("setCodecPreferences", rtp_noop, 1)
        .method("setHeaderExtensionsToNegotiate", rtp_noop, 1)
        .method("stop", txcvr_stop, 0)
        .finish();
}
