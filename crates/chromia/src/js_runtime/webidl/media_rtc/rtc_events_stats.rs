//! Native V8 Window-only WebRTC events (`RTCPeerConnectionIceEvent` `224`,
//! `RTCDataChannelEvent` `225`, `RTCTrackEvent` `226`) and Map-like iterable
//! `RTCStatsReport` (`230`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    get_private, make_array_iterator, require_construct_call, set_private,
    set_symbol_iterator_alias, throw_type_error, to_rust_string, try_get_opt_bool, try_get_prop,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_ICE_EV_CAND: &str = "__bo_rtc_ice_ev_cand__";
const PRIV_DC_EV_CHAN: &str = "__bo_rtc_dc_ev_chan__";
const PRIV_TRK_EV_RX: &str = "__bo_rtc_trk_ev_rx__";
const PRIV_TRK_EV_TRK: &str = "__bo_rtc_trk_ev_trk__";
const PRIV_TRK_EV_STREAMS: &str = "__bo_rtc_trk_ev_streams__";
const PRIV_TRK_EV_TXCVR: &str = "__bo_rtc_trk_ev_txcvr__";
const PRIV_STATS_MAP: &str = "__bo_rtc_stats_map__";

struct RtcStatsReportState;

/// Construct a native `RTCPeerConnectionIceEvent` from Rust.
pub(super) fn new_ice_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ev_type: &str,
    candidate: Option<v8::Local<v8::Value>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let ts = current_timestamp(scope);
    let ev = WebIdlStore::new_instance(
        scope,
        InterfaceId::RtcPeerConnectionIceEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type.to_string(),
            false,
            false,
            false,
            ts,
            EventExtra::Base,
        ))),
    )?;
    if let Some(c) = candidate {
        set_private(scope, ev, PRIV_ICE_EV_CAND, c);
    }
    Some(ev)
}

/// Construct an empty Map-like `RTCStatsReport`.
pub(super) fn new_empty_stats_report<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(scope, InterfaceId::RtcStatsReport, RtcStatsReportState)?;
    let map = v8::Map::new(scope);
    set_private(scope, obj, PRIV_STATS_MAP, map.into());
    Some(obj)
}

fn read_event_init_flags(
    scope: &mut v8::PinScope,
    dict: v8::Local<v8::Object>,
) -> Result<(bool, bool, bool), ()> {
    let b = try_get_opt_bool(scope, dict, "bubbles")?.unwrap_or(false);
    let c = try_get_opt_bool(scope, dict, "cancelable")?.unwrap_or(false);
    let cm = try_get_opt_bool(scope, dict, "composed")?.unwrap_or(false);
    Ok((b, c, cm))
}

fn ice_ev_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCPeerConnectionIceEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'RTCPeerConnectionIceEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let (mut b, mut c, mut cm) = (false, false, false);
    let this = args.this();
    let init = args.get(1);
    if !init.is_undefined() && !init.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init) else {
            throw_type_error(
                scope,
                "Failed to construct 'RTCPeerConnectionIceEvent': The provided value is not of type 'RTCPeerConnectionIceEventInit'.",
            );
            return;
        };
        let Ok(flags) = read_event_init_flags(scope, dict) else {
            return;
        };
        (b, c, cm) = flags;
        let Ok(cand) = try_get_prop(scope, dict, "candidate") else {
            return;
        };
        if !cand.is_undefined() && !cand.is_null() {
            if !WebIdlStore::is_instance(scope, cand, InterfaceId::RtcIceCandidate) {
                throw_type_error(
                    scope,
                    "Failed to construct 'RTCPeerConnectionIceEvent': 'candidate' is not an RTCIceCandidate.",
                );
                return;
            }
            set_private(scope, this, PRIV_ICE_EV_CAND, cand);
        }
    }
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::RtcPeerConnectionIceEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type,
            b,
            c,
            cm,
            ts,
            EventExtra::Base,
        ))),
    );
}
fn ice_ev_get_candidate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_ICE_EV_CAND) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

fn dc_ev_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCDataChannelEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'RTCDataChannelEvent': 2 arguments required, but only {} present.",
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
            "Failed to construct 'RTCDataChannelEvent': The provided value is not of type 'RTCDataChannelEventInit'.",
        );
        return;
    };
    let Ok((b, c, cm)) = read_event_init_flags(scope, dict) else {
        return;
    };
    let Ok(ch) = try_get_prop(scope, dict, "channel") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, ch, InterfaceId::RtcDataChannel) {
        throw_type_error(
            scope,
            "Failed to construct 'RTCDataChannelEvent': required member 'channel' is not of type 'RTCDataChannel'.",
        );
        return;
    }
    let this = args.this();
    set_private(scope, this, PRIV_DC_EV_CHAN, ch);
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::RtcDataChannelEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type,
            b,
            c,
            cm,
            ts,
            EventExtra::Base,
        ))),
    );
}
fn dc_ev_get_channel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_DC_EV_CHAN).unwrap_or_else(|| v8::null(scope).into()),
    );
}

fn trk_ev_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCTrackEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'RTCTrackEvent': 2 arguments required, but only {} present.",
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
            "Failed to construct 'RTCTrackEvent': The provided value is not of type 'RTCTrackEventInit'.",
        );
        return;
    };
    let Ok((b, c, cm)) = read_event_init_flags(scope, dict) else {
        return;
    };
    let Ok(rx) = try_get_prop(scope, dict, "receiver") else {
        return;
    };
    let Ok(trk) = try_get_prop(scope, dict, "track") else {
        return;
    };
    let Ok(txcvr) = try_get_prop(scope, dict, "transceiver") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, rx, InterfaceId::RtcRtpReceiver)
        || !WebIdlStore::is_instance(scope, trk, InterfaceId::MediaStreamTrack)
        || !WebIdlStore::is_instance(scope, txcvr, InterfaceId::RtcRtpTransceiver)
    {
        throw_type_error(
            scope,
            "Failed to construct 'RTCTrackEvent': required receiver, track, and transceiver members must match WebRTC interfaces.",
        );
        return;
    }
    let Ok(streams_raw) = try_get_prop(scope, dict, "streams") else {
        return;
    };
    let streams =
        v8::Local::<v8::Array>::try_from(streams_raw).unwrap_or_else(|_| v8::Array::new(scope, 0));
    let this = args.this();
    set_private(scope, this, PRIV_TRK_EV_RX, rx);
    set_private(scope, this, PRIV_TRK_EV_TRK, trk);
    set_private(scope, this, PRIV_TRK_EV_STREAMS, streams.into());
    set_private(scope, this, PRIV_TRK_EV_TXCVR, txcvr);
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::RtcTrackEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type,
            b,
            c,
            cm,
            ts,
            EventExtra::Base,
        ))),
    );
}
fn trk_ev_get_rx<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_TRK_EV_RX).unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn trk_ev_get_trk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_TRK_EV_TRK).unwrap_or_else(|| v8::null(scope).into()),
    );
}
fn trk_ev_get_streams<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_TRK_EV_STREAMS)
            .unwrap_or_else(|| v8::Array::new(scope, 0).into()),
    );
}
fn trk_ev_get_txcvr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_TRK_EV_TXCVR)
            .unwrap_or_else(|| v8::null(scope).into()),
    );
}

// ============================================================================
// RTCStatsReport (`230`)
// ============================================================================

fn stats_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Map> {
    if let Some(v) = get_private(scope, this, PRIV_STATS_MAP) {
        if let Ok(m) = v8::Local::<v8::Map>::try_from(v) {
            return m;
        }
    }
    let m = v8::Map::new(scope);
    set_private(scope, this, PRIV_STATS_MAP, m.into());
    m
}
fn stats_get_size<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(stats_map(scope, args.this()).size() as u32);
}
fn stats_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = stats_map(scope, args.this()).get(scope, args.get(0)) {
        rv.set(v);
    }
}
fn stats_has<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(
        stats_map(scope, args.this())
            .has(scope, args.get(0))
            .unwrap_or(false),
    );
}
fn stats_iter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    mode: u8,
) {
    let flat = stats_map(scope, args.this()).as_array(scope);
    let pairs = flat.length() / 2;
    let mut out: Vec<v8::Local<v8::Value>> = Vec::with_capacity(pairs as usize);
    for i in 0..pairs {
        let (Some(k), Some(v)) = (
            flat.get_index(scope, i * 2),
            flat.get_index(scope, i * 2 + 1),
        ) else {
            continue;
        };
        match mode {
            0 => out.push(v8::Array::new_with_elements(scope, &[k, v]).into()),
            1 => out.push(k),
            _ => out.push(v),
        }
    }
    if let Some(iter) = make_array_iterator(scope, &out) {
        rv.set(iter);
    }
}
fn stats_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    stats_iter(scope, args, rv, 0);
}
fn stats_keys<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    stats_iter(scope, args, rv, 1);
}
fn stats_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    stats_iter(scope, args, rv, 2);
}
fn stats_for_each<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'forEach' on 'RTCStatsReport': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    let this = args.this();
    let this_arg = if args.length() >= 2 {
        args.get(1)
    } else {
        v8::undefined(scope).into()
    };
    let flat = stats_map(scope, this).as_array(scope);
    for i in 0..(flat.length() / 2) {
        let (Some(k), Some(v)) = (
            flat.get_index(scope, i * 2),
            flat.get_index(scope, i * 2 + 1),
        ) else {
            continue;
        };
        if cb.call(scope, this_arg, &[v, k, this.into()]).is_none() {
            return;
        }
    }
}

/// Register Window-only WebRTC events and `RTCStatsReport`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(
        scope,
        InterfaceId::RtcPeerConnectionIceEvent,
        ice_ev_ctor,
        1,
    )
    .inherit(InterfaceId::Event)
    .getter("candidate", ice_ev_get_candidate)
    .finish();

    InterfaceBuilder::new(scope, InterfaceId::RtcDataChannelEvent, dc_ev_ctor, 2)
        .inherit(InterfaceId::Event)
        .getter("channel", dc_ev_get_channel)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::RtcTrackEvent, trk_ev_ctor, 2)
        .inherit(InterfaceId::Event)
        .getter("receiver", trk_ev_get_rx)
        .getter("track", trk_ev_get_trk)
        .getter("streams", trk_ev_get_streams)
        .getter("transceiver", trk_ev_get_txcvr)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcStatsReport)
        .getter("size", stats_get_size)
        .method("entries", stats_entries, 0)
        .method("forEach", stats_for_each, 1)
        .method("get", stats_get, 1)
        .method("has", stats_has, 1)
        .method("keys", stats_keys, 0)
        .method("values", stats_values, 0)
        .finish();
    set_symbol_iterator_alias(scope, InterfaceId::RtcStatsReport, "entries");
}

/// Wire `[Symbol.iterator]` on `RTCStatsReport` in child Window realms too.
pub(super) fn context_hook(scope: &mut v8::PinScope) {
    set_symbol_iterator_alias(scope, InterfaceId::RtcStatsReport, "entries");
}
