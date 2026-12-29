//! Native V8 Window-only `RTCPeerConnection` (`221`, ctor len 0, parent
//! `EventTarget`) + legacy alias `webkitRTCPeerConnection`.
//!
//! Preserves privacy-preserving mDNS `<uuid>.local` host ICE candidate
//! gathering via microtasks (zero ref'ed timers) so real LAN IPs are never
//! leaked while passing WebRTC detection probes.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use deno_core::v8;

use super::rtc_data_channel::{new_rtc_data_channel, DataChannelInit};
use super::rtc_desc_ice::{new_ice_candidate, new_session_description};
use super::rtc_events_stats::new_ice_event;
use super::rtc_peer_members::{
    pc_add_stream, pc_add_track, pc_add_transceiver, pc_close, pc_create_dtmf_sender,
    pc_get_configuration, pc_get_local_streams, pc_get_receivers, pc_get_remote_streams,
    pc_get_senders, pc_get_stats, pc_get_transceivers, pc_remove_stream, pc_remove_track,
    pc_restart_ice, pc_set_configuration,
};
use super::rtc_transports::new_rtc_certificate;
use super::shared::{
    generate_uuid_v4, get_event_handler, make_rejected_type_error, schedule_microtask,
    set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    define_alias_on_global, delete_private, get_private, get_prop, make_rejected_promise,
    make_resolved_promise, require_construct_call, set_private, throw_type_error, to_rust_string,
    try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_PC_LOCAL_DESC: &str = "__bo_pc_local_desc__";
const PRIV_PC_CUR_LOCAL: &str = "__bo_pc_cur_local__";
const PRIV_PC_PEND_LOCAL: &str = "__bo_pc_pend_local__";
const PRIV_PC_REMOTE_DESC: &str = "__bo_pc_remote_desc__";
const PRIV_PC_CUR_REMOTE: &str = "__bo_pc_cur_remote__";
const PRIV_PC_PEND_REMOTE: &str = "__bo_pc_pend_remote__";
pub(super) const PRIV_PC_CONFIG: &str = "__bo_pc_config__";
pub(super) const PRIV_PC_SENDERS: &str = "__bo_pc_senders__";
pub(super) const PRIV_PC_RECEIVERS: &str = "__bo_pc_receivers__";
pub(super) const PRIV_PC_TXCVRS: &str = "__bo_pc_txcvrs__";
pub(super) const PRIV_PC_LOCAL_STREAMS: &str = "__bo_pc_local_streams__";

const PRIV_PC_ONNEG: &str = "__bo_pc_onneg__";
const PRIV_PC_ONICE: &str = "__bo_pc_onice__";
const PRIV_PC_ONSIG: &str = "__bo_pc_onsig__";
const PRIV_PC_ONICECONN: &str = "__bo_pc_oniceconn__";
const PRIV_PC_ONCONN: &str = "__bo_pc_onconn__";
const PRIV_PC_ONICEGATH: &str = "__bo_pc_onicegath__";
const PRIV_PC_ONICEERR: &str = "__bo_pc_oniceerr__";
const PRIV_PC_ONTRACK: &str = "__bo_pc_ontrack__";
const PRIV_PC_ONDC: &str = "__bo_pc_ondc__";
const PRIV_PC_ONADDSTREAM: &str = "__bo_pc_onaddstream__";
const PRIV_PC_ONREMSTREAM: &str = "__bo_pc_onremstream__";

pub(super) struct RtcPeerConnectionState {
    pub(super) signaling_state: &'static str,
    pub(super) ice_gathering_state: &'static str,
    pub(super) ice_connection_state: &'static str,
    pub(super) connection_state: &'static str,
    pub(super) next_dc_id: u16,
}

pub(super) fn priv_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    key: &str,
) -> v8::Local<'s, v8::Array> {
    if let Some(v) = get_private(scope, this, key) {
        if let Ok(a) = v8::Local::<v8::Array>::try_from(v) {
            return a;
        }
    }
    let a = v8::Array::new(scope, 0);
    set_private(scope, this, key, a.into());
    a
}

pub(super) fn clone_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    src: v8::Local<v8::Array>,
) -> v8::Local<'s, v8::Array> {
    let mut elems = Vec::with_capacity(src.length() as usize);
    for i in 0..src.length() {
        if let Some(e) = src.get_index(scope, i) {
            elems.push(e);
        }
    }
    v8::Array::new_with_elements(scope, &elems)
}

fn dispatch_event_on(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    ev: v8::Local<v8::Object>,
) {
    let ev_val: v8::Local<v8::Value> = ev.into();
    if let Some(disp) = get_prop(scope, target, "dispatchEvent") {
        if let Ok(func) = v8::Local::<v8::Function>::try_from(disp) {
            v8::tc_scope!(let tc, scope);
            let _ = func.call(tc, target.into(), &[ev_val]);
        }
    }
}

fn generate_sdp(sdp_type: &str) -> String {
    let ufrag: String = generate_uuid_v4()
        .chars()
        .filter(|c| *c != '-')
        .take(8)
        .collect();
    let pwd: String = generate_uuid_v4()
        .chars()
        .filter(|c| *c != '-')
        .take(24)
        .collect();
    let setup = if sdp_type == "answer" {
        "active"
    } else {
        "actpass"
    };
    format!(
        "v=0\r\no=- 4611731400430051336 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
         a=group:BUNDLE 0\r\na=extmap-allow-mixed\r\na=msid-semantic: WMS\r\n\
         m=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\nc=IN IP4 0.0.0.0\r\n\
         a=ice-ufrag:{ufrag}\r\na=ice-pwd:{pwd}\r\na=ice-options:trickle\r\n\
         a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF\r\n\
         a=setup:{setup}\r\na=mid:0\r\na=sctp-port:5000\r\na=max-message-size:262144\r\n"
    )
}

fn pc_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCPeerConnection") {
        return;
    }
    let this = args.this();
    let cfg = if args.length() >= 1 && args.get(0).is_object() {
        args.get(0)
    } else {
        let obj = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "iceServers") {
            let empty = v8::Array::new(scope, 0);
            let _ = obj.create_data_property(scope, k.into(), empty.into());
        }
        obj.into()
    };
    set_private(scope, this, PRIV_PC_CONFIG, cfg);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::RtcPeerConnection,
        Rc::new(RefCell::new(RtcPeerConnectionState {
            signaling_state: "stable",
            ice_gathering_state: "new",
            ice_connection_state: "new",
            connection_state: "new",
            next_dc_id: 0,
        })),
    );
}

fn pc_generate_certificate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'generateCertificate' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(1_700_000_000_000.0);
    let expires = now_ms + 30.0 * 24.0 * 60.0 * 60.0 * 1000.0;
    if let Some(cert) = new_rtc_certificate(scope, expires) {
        if let Some(p) = make_resolved_promise(scope, cert.into()) {
            rv.set(p.into());
        }
    }
}

macro_rules! pc_priv_get {
    ($fn_name:ident, $key:expr) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            rv.set(get_private(scope, args.this(), $key).unwrap_or_else(|| v8::null(scope).into()));
        }
    };
}

macro_rules! pc_eh {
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

pc_priv_get!(pc_get_local_desc, PRIV_PC_LOCAL_DESC);
pc_priv_get!(pc_get_cur_local, PRIV_PC_CUR_LOCAL);
pc_priv_get!(pc_get_pend_local, PRIV_PC_PEND_LOCAL);
pc_priv_get!(pc_get_remote_desc, PRIV_PC_REMOTE_DESC);
pc_priv_get!(pc_get_cur_remote, PRIV_PC_CUR_REMOTE);
pc_priv_get!(pc_get_pend_remote, PRIV_PC_PEND_REMOTE);

pc_eh!(pc_get_onneg, pc_set_onneg, PRIV_PC_ONNEG);
pc_eh!(pc_get_onice, pc_set_onice, PRIV_PC_ONICE);
pc_eh!(pc_get_onsig, pc_set_onsig, PRIV_PC_ONSIG);
pc_eh!(pc_get_oniceconn, pc_set_oniceconn, PRIV_PC_ONICECONN);
pc_eh!(pc_get_onconn, pc_set_onconn, PRIV_PC_ONCONN);
pc_eh!(pc_get_onicegath, pc_set_onicegath, PRIV_PC_ONICEGATH);
pc_eh!(pc_get_oniceerr, pc_set_oniceerr, PRIV_PC_ONICEERR);
pc_eh!(pc_get_ontrack, pc_set_ontrack, PRIV_PC_ONTRACK);
pc_eh!(pc_get_ondc, pc_set_ondc, PRIV_PC_ONDC);
pc_eh!(pc_get_onaddstream, pc_set_onaddstream, PRIV_PC_ONADDSTREAM);
pc_eh!(pc_get_onremstream, pc_set_onremstream, PRIV_PC_ONREMSTREAM);

fn pc_get_sig_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcPeerConnection,
    )
    .map(|rc| rc.borrow().signaling_state)
    .unwrap_or("closed");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn pc_get_ice_gath<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcPeerConnection,
    )
    .map(|rc| rc.borrow().ice_gathering_state)
    .unwrap_or("new");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn pc_get_ice_conn<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcPeerConnection,
    )
    .map(|rc| rc.borrow().ice_connection_state)
    .unwrap_or("closed");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn pc_get_conn_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcPeerConnection,
    )
    .map(|rc| rc.borrow().connection_state)
    .unwrap_or("closed");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn pc_get_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn pc_create_sdp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    sdp_type: &'static str,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::RtcPeerConnection) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let out = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8_str(scope, "type"), v8_str(scope, sdp_type)) {
        let _ = out.create_data_property(scope, k.into(), v.into());
    }
    let sdp = generate_sdp(sdp_type);
    if let (Some(k), Some(v)) = (v8_str(scope, "sdp"), v8_str(scope, &sdp)) {
        let _ = out.create_data_property(scope, k.into(), v.into());
    }
    if let Some(p) = make_resolved_promise(scope, out.into()) {
        rv.set(p.into());
    }
}
fn pc_create_offer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    pc_create_sdp(scope, args, rv, "offer");
}
fn pc_create_answer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    pc_create_sdp(scope, args, rv, "answer");
}

fn ice_gather_microtask<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(pc_obj) = v8::Local::<v8::Object>::try_from(args.data()) else {
        return;
    };
    let Some(rc) = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        pc_obj.into(),
        InterfaceId::RtcPeerConnection,
    ) else {
        return;
    };
    if rc.borrow().signaling_state == "closed" {
        return;
    }

    let mdns_host = format!("{}.local", generate_uuid_v4());
    let cand_str = format!("candidate:1 1 udp 2122260223 {mdns_host} 54321 typ host generation 0");
    if let Some(cand) = new_ice_candidate(scope, &cand_str, Some("0"), Some(0), None) {
        if let Some(ev) = new_ice_event(scope, "icecandidate", Some(cand.into())) {
            dispatch_event_on(scope, pc_obj, ev);
        }
    }

    if rc.borrow().signaling_state == "closed" {
        return;
    }
    rc.borrow_mut().ice_gathering_state = "complete";
    if let Some(end_ev) = new_ice_event(scope, "icecandidate", None) {
        dispatch_event_on(scope, pc_obj, end_ev);
    }
    let ts = current_timestamp(scope);
    if let Some(gath_ev) = WebIdlStore::new_instance(
        scope,
        InterfaceId::Event,
        Rc::new(RefCell::new(EventState::new(
            "icegatheringstatechange".to_string(),
            false,
            false,
            false,
            ts,
            EventExtra::Base,
        ))),
    ) {
        dispatch_event_on(scope, pc_obj, gath_ev);
    }
}

fn pc_set_local_desc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        this.into(),
        InterfaceId::RtcPeerConnection,
    ) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    let (sdp_type, sdp) = if args.length() >= 1
        && !args.get(0).is_undefined()
        && !args.get(0).is_null()
    {
        let Ok(obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            if let Some(p) = make_rejected_type_error(
                scope,
                "Failed to execute 'setLocalDescription' on 'RTCPeerConnection': The provided value is not of type 'RTCLocalSessionDescriptionInit'.",
            ) {
                rv.set(p.into());
            }
            return;
        };
        v8::tc_scope!(let tc, scope);
        let t_res = try_get_opt_string(tc, obj, "type");
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        let s_res = try_get_opt_string(tc, obj, "sdp");
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        let t = t_res.ok().flatten().unwrap_or_else(|| "offer".to_string());
        let s = s_res.ok().flatten().unwrap_or_else(|| generate_sdp(&t));
        (t, s)
    } else {
        ("offer".to_string(), generate_sdp("offer"))
    };
    if let Some(desc) = new_session_description(scope, &sdp_type, &sdp) {
        set_private(scope, this, PRIV_PC_LOCAL_DESC, desc.into());
        if sdp_type == "offer" {
            set_private(scope, this, PRIV_PC_PEND_LOCAL, desc.into());
            rc.borrow_mut().signaling_state = "have-local-offer";
        } else {
            set_private(scope, this, PRIV_PC_CUR_LOCAL, desc.into());
            delete_private(scope, this, PRIV_PC_PEND_LOCAL);
            rc.borrow_mut().signaling_state = "stable";
        }
    }
    rc.borrow_mut().ice_gathering_state = "gathering";
    schedule_microtask(scope, ice_gather_microtask, this.into());
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn pc_set_remote_desc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = WebIdlStore::clone_rc::<RtcPeerConnectionState>(
        scope,
        this.into(),
        InterfaceId::RtcPeerConnection,
    ) else {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    };
    let Ok(obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute 'setRemoteDescription' on 'RTCPeerConnection': 1 argument required.",
        ) {
            rv.set(p.into());
        }
        return;
    };
    let (t, s) = {
        v8::tc_scope!(let tc, scope);
        let t_res = try_get_opt_string(tc, obj, "type");
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        let s_res = try_get_opt_string(tc, obj, "sdp");
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        (
            t_res.ok().flatten().unwrap_or_else(|| "answer".to_string()),
            s_res.ok().flatten().unwrap_or_default(),
        )
    };
    if let Some(desc) = new_session_description(scope, &t, &s) {
        set_private(scope, this, PRIV_PC_REMOTE_DESC, desc.into());
        if t == "offer" {
            set_private(scope, this, PRIV_PC_PEND_REMOTE, desc.into());
            rc.borrow_mut().signaling_state = "have-remote-offer";
        } else {
            set_private(scope, this, PRIV_PC_CUR_REMOTE, desc.into());
            delete_private(scope, this, PRIV_PC_PEND_REMOTE);
            rc.borrow_mut().signaling_state = "stable";
        }
    }
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn pc_add_ice_candidate<'s>(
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
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn pc_create_data_channel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'createDataChannel' on 'RTCPeerConnection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(label) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let (mut ordered, mut max_pkt_life, mut max_retransmits) = (true, None, None);
    let (mut protocol, mut negotiated, mut explicit_id) = (String::new(), false, None);
    let opts = args.get(1);
    if !opts.is_undefined() && !opts.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(opts) else {
            throw_type_error(
                scope,
                "Failed to execute 'createDataChannel' on 'RTCPeerConnection': The provided value is not of type 'RTCDataChannelInit'.",
            );
            return;
        };
        let Ok(b_opt) = try_get_opt_bool(scope, dict, "ordered") else {
            return;
        };
        if let Some(b) = b_opt {
            ordered = b;
        }
        let Ok(p_opt) = try_get_opt_string(scope, dict, "protocol") else {
            return;
        };
        if let Some(p) = p_opt {
            protocol = p;
        }
        let Ok(n_opt) = try_get_opt_bool(scope, dict, "negotiated") else {
            return;
        };
        if let Some(n) = n_opt {
            negotiated = n;
        }
        let Ok(v) = try_get_prop(scope, dict, "maxPacketLifeTime") else {
            return;
        };
        if !v.is_undefined() && !v.is_null() {
            let Some(x) = v.uint32_value(scope) else {
                return;
            };
            max_pkt_life = Some(x as u16);
        }
        let Ok(v) = try_get_prop(scope, dict, "maxRetransmits") else {
            return;
        };
        if !v.is_undefined() && !v.is_null() {
            let Some(x) = v.uint32_value(scope) else {
                return;
            };
            max_retransmits = Some(x as u16);
        }
        let Ok(v) = try_get_prop(scope, dict, "id") else {
            return;
        };
        if !v.is_undefined() && !v.is_null() {
            let Some(x) = v.uint32_value(scope) else {
                return;
            };
            explicit_id = Some(x as u16);
        }
    }
    let id = if explicit_id.is_some() {
        explicit_id
    } else if negotiated {
        None
    } else {
        WebIdlStore::clone_rc::<RtcPeerConnectionState>(
            scope,
            args.this().into(),
            InterfaceId::RtcPeerConnection,
        )
        .map(|rc| {
            let mut st = rc.borrow_mut();
            let cur = st.next_dc_id;
            st.next_dc_id = cur.saturating_add(1);
            cur
        })
    };
    if let Some(dc) = new_rtc_data_channel(
        scope,
        DataChannelInit {
            label,
            ordered,
            max_packet_life_time: max_pkt_life,
            max_retransmits,
            protocol,
            negotiated,
            id,
        },
    ) {
        rv.set(dc.into());
    }
}

/// Register Window-only `RTCPeerConnection` and legacy alias
/// `webkitRTCPeerConnection`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::RtcPeerConnection, pc_ctor, 0)
        .inherit(InterfaceId::EventTarget)
        .static_method("generateCertificate", pc_generate_certificate, 1)
        .getter("localDescription", pc_get_local_desc)
        .getter("currentLocalDescription", pc_get_cur_local)
        .getter("pendingLocalDescription", pc_get_pend_local)
        .getter("remoteDescription", pc_get_remote_desc)
        .getter("currentRemoteDescription", pc_get_cur_remote)
        .getter("pendingRemoteDescription", pc_get_pend_remote)
        .getter("signalingState", pc_get_sig_state)
        .getter("iceGatheringState", pc_get_ice_gath)
        .getter("iceConnectionState", pc_get_ice_conn)
        .getter("connectionState", pc_get_conn_state)
        .getter("canTrickleIceCandidates", pc_get_null)
        .getter_setter("onnegotiationneeded", pc_get_onneg, pc_set_onneg)
        .getter_setter("onicecandidate", pc_get_onice, pc_set_onice)
        .getter_setter("onsignalingstatechange", pc_get_onsig, pc_set_onsig)
        .getter_setter(
            "oniceconnectionstatechange",
            pc_get_oniceconn,
            pc_set_oniceconn,
        )
        .getter_setter("onconnectionstatechange", pc_get_onconn, pc_set_onconn)
        .getter_setter(
            "onicegatheringstatechange",
            pc_get_onicegath,
            pc_set_onicegath,
        )
        .getter_setter("onicecandidateerror", pc_get_oniceerr, pc_set_oniceerr)
        .getter_setter("ontrack", pc_get_ontrack, pc_set_ontrack)
        .getter("sctp", pc_get_null)
        .getter_setter("ondatachannel", pc_get_ondc, pc_set_ondc)
        .getter_setter("onaddstream", pc_get_onaddstream, pc_set_onaddstream)
        .getter_setter("onremovestream", pc_get_onremstream, pc_set_onremstream)
        .method_unchecked("addIceCandidate", pc_add_ice_candidate, 0)
        .method("addStream", pc_add_stream, 1)
        .method("addTrack", pc_add_track, 1)
        .method("addTransceiver", pc_add_transceiver, 1)
        .method("close", pc_close, 0)
        .method_unchecked("createAnswer", pc_create_answer, 0)
        .method("createDTMFSender", pc_create_dtmf_sender, 1)
        .method("createDataChannel", pc_create_data_channel, 1)
        .method_unchecked("createOffer", pc_create_offer, 0)
        .method("getConfiguration", pc_get_configuration, 0)
        .method("getLocalStreams", pc_get_local_streams, 0)
        .method("getReceivers", pc_get_receivers, 0)
        .method("getRemoteStreams", pc_get_remote_streams, 0)
        .method("getSenders", pc_get_senders, 0)
        .method_unchecked("getStats", pc_get_stats, 0)
        .method("getTransceivers", pc_get_transceivers, 0)
        .method("removeStream", pc_remove_stream, 1)
        .method("removeTrack", pc_remove_track, 1)
        .method("restartIce", pc_restart_ice, 0)
        .method("setConfiguration", pc_set_configuration, 0)
        .method_unchecked("setLocalDescription", pc_set_local_desc, 0)
        .method_unchecked("setRemoteDescription", pc_set_remote_desc, 1)
        .finish();
    install_window_aliases(scope);
}

/// Expose legacy `webkitRTCPeerConnection` alias in main and child Window realms.
pub(super) fn install_window_aliases(scope: &mut v8::PinScope) {
    define_alias_on_global(
        scope,
        "webkitRTCPeerConnection",
        InterfaceId::RtcPeerConnection,
    );
}
