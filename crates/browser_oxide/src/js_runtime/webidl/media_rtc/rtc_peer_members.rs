//! Track, stream, transceiver, configuration, stats, and lifecycle methods for
//! native `RTCPeerConnection` (`InterfaceId::RtcPeerConnection`).

use deno_core::v8;

use super::media_stream_track::{new_media_stream_track, MediaStreamTrackState};
use super::rtc_events_stats::new_empty_stats_report;
use super::rtc_peer::{
    clone_array, priv_array, RtcPeerConnectionState, PRIV_PC_CONFIG, PRIV_PC_LOCAL_STREAMS,
    PRIV_PC_RECEIVERS, PRIV_PC_SENDERS, PRIV_PC_TXCVRS,
};
use super::rtc_rtp::{new_rtp_receiver, new_rtp_sender, new_rtp_transceiver};
use super::shared::make_rejected_type_error;
use crate::js_runtime::webidl::builder::{
    get_private, make_resolved_promise, set_private, throw_dom_exception, throw_type_error,
    to_rust_string,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) fn pc_add_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addTrack' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let track = args.get(0);
    if !WebIdlStore::is_instance(scope, track, InterfaceId::MediaStreamTrack) {
        throw_type_error(
            scope,
            "Failed to execute 'addTrack' on 'RTCPeerConnection': parameter 1 is not of type 'MediaStreamTrack'.",
        );
        return;
    }
    let this = args.this();
    let Some(sender) = new_rtp_sender(scope, Some(track)) else {
        return;
    };
    let senders = priv_array(scope, this, PRIV_PC_SENDERS);
    senders.set_index(scope, senders.length(), sender.into());
    rv.set(sender.into());
}

pub(super) fn pc_add_transceiver<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addTransceiver' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let arg0 = args.get(0);
    let (sender_track, kind) = if WebIdlStore::is_instance(
        scope,
        arg0,
        InterfaceId::MediaStreamTrack,
    ) {
        let track_kind = WebIdlStore::clone_rc::<MediaStreamTrackState>(
            scope,
            arg0,
            InterfaceId::MediaStreamTrack,
        )
        .map(|rc| rc.borrow().kind.clone())
        .unwrap_or_else(|| "audio".to_string());
        (Some(arg0), track_kind)
    } else {
        let Some(k) = to_rust_string(scope, arg0) else {
            return;
        };
        if k != "audio" && k != "video" {
            throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute 'addTransceiver' on 'RTCPeerConnection': Invalid kind '{k}'."
                    ),
                );
            return;
        }
        (None, k)
    };
    let this = args.this();
    let Some(rx_track) = new_media_stream_track(scope, &kind) else {
        return;
    };
    let Some(sender) = new_rtp_sender(scope, sender_track) else {
        return;
    };
    let Some(receiver) = new_rtp_receiver(scope, rx_track.into()) else {
        return;
    };
    let Some(txcvr) = new_rtp_transceiver(scope, sender.into(), receiver.into(), "sendrecv") else {
        return;
    };
    let senders = priv_array(scope, this, PRIV_PC_SENDERS);
    senders.set_index(scope, senders.length(), sender.into());
    let receivers = priv_array(scope, this, PRIV_PC_RECEIVERS);
    receivers.set_index(scope, receivers.length(), receiver.into());
    let txcvrs = priv_array(scope, this, PRIV_PC_TXCVRS);
    txcvrs.set_index(scope, txcvrs.length(), txcvr.into());
    rv.set(txcvr.into());
}

pub(super) fn pc_remove_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeTrack' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    if !WebIdlStore::is_instance(scope, args.get(0), InterfaceId::RtcRtpSender) {
        throw_type_error(
            scope,
            "Failed to execute 'removeTrack' on 'RTCPeerConnection': parameter 1 is not of type 'RTCRtpSender'.",
        );
    }
}

pub(super) fn pc_add_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addStream' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let arr = priv_array(scope, args.this(), PRIV_PC_LOCAL_STREAMS);
    arr.set_index(scope, arr.length(), args.get(0));
}

pub(super) fn pc_remove_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeStream' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let target = args.get(0);
    let arr = priv_array(scope, args.this(), PRIV_PC_LOCAL_STREAMS);
    let mut kept = Vec::new();
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            if !el.strict_equals(target) {
                kept.push(el);
            }
        }
    }
    let next = v8::Array::new_with_elements(scope, &kept);
    set_private(scope, args.this(), PRIV_PC_LOCAL_STREAMS, next.into());
}

pub(super) fn pc_get_senders<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = priv_array(scope, args.this(), PRIV_PC_SENDERS);
    rv.set(clone_array(scope, arr).into());
}

pub(super) fn pc_get_receivers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = priv_array(scope, args.this(), PRIV_PC_RECEIVERS);
    rv.set(clone_array(scope, arr).into());
}

pub(super) fn pc_get_transceivers<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = priv_array(scope, args.this(), PRIV_PC_TXCVRS);
    rv.set(clone_array(scope, arr).into());
}

pub(super) fn pc_get_local_streams<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = priv_array(scope, args.this(), PRIV_PC_LOCAL_STREAMS);
    rv.set(clone_array(scope, arr).into());
}

pub(super) fn pc_get_remote_streams<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

pub(super) fn pc_get_configuration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_PC_CONFIG)
            .unwrap_or_else(|| v8::Object::new(scope).into()),
    );
}

pub(super) fn pc_set_configuration<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() >= 1 && args.get(0).is_object() {
        set_private(scope, args.this(), PRIV_PC_CONFIG, args.get(0));
    }
}

pub(super) fn pc_get_stats<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::RtcPeerConnection) {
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

pub(super) fn pc_create_dtmf_sender<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createDTMFSender' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    throw_dom_exception(
        scope,
        "Failed to execute 'createDTMFSender' on 'RTCPeerConnection': Track is not attached to this peer connection.",
        "InvalidMediaStreamTrackError",
    );
}

pub(super) fn pc_restart_ice<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

pub(super) fn pc_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcPeerConnection,
    ) {
        let mut st = rc.borrow_mut();
        st.signaling_state = "closed";
        st.ice_connection_state = "closed";
        st.connection_state = "closed";
    }
}
