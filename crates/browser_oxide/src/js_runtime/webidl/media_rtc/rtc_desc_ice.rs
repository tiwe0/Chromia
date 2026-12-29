//! Native V8 Window-only `RTCSessionDescription` (`222`, ctor len 0) and
//! `RTCIceCandidate` (`223`, ctor len 0, RFC 5245 candidate attribute parser).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{
    require_construct_call, throw_type_error, to_rust_string, try_get_opt_string, try_get_prop,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

struct RtcSessionDescriptionState {
    sdp_type: Option<String>,
    sdp: String,
}

struct RtcIceCandidateState {
    candidate: String,
    sdp_mid: Option<String>,
    sdp_mline_index: Option<u16>,
    foundation: Option<String>,
    component: Option<&'static str>,
    priority: Option<u32>,
    address: Option<String>,
    protocol: Option<String>,
    port: Option<u16>,
    cand_type: Option<String>,
    tcp_type: Option<String>,
    related_address: Option<String>,
    related_port: Option<u16>,
    username_fragment: Option<String>,
}

// ============================================================================
// RTCSessionDescription (`222`)
// ============================================================================

/// Create a native `RTCSessionDescription` directly from Rust.
pub(super) fn new_session_description<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sdp_type: &str,
    sdp: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::RtcSessionDescription,
        Rc::new(RefCell::new(RtcSessionDescriptionState {
            sdp_type: Some(sdp_type.to_string()),
            sdp: sdp.to_string(),
        })),
    )
}

fn valid_sdp_type(s: &str) -> bool {
    matches!(s, "offer" | "pranswer" | "answer" | "rollback")
}

fn sd_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCSessionDescription") {
        return;
    }
    let mut sdp_type: Option<String> = None;
    let mut sdp = String::new();
    let init = args.get(0);
    if !init.is_undefined() && !init.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init) else {
            throw_type_error(
                scope,
                "Failed to construct 'RTCSessionDescription': The provided value is not of type 'RTCSessionDescriptionInit'.",
            );
            return;
        };
        let Ok(t_opt) = try_get_opt_string(scope, dict, "type") else {
            return;
        };
        if let Some(t) = t_opt {
            if !valid_sdp_type(&t) {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to construct 'RTCSessionDescription': The provided value '{t}' is not a valid enum value of type RTCSdpType."
                    ),
                );
                return;
            }
            sdp_type = Some(t);
        }
        let Ok(s_opt) = try_get_opt_string(scope, dict, "sdp") else {
            return;
        };
        if let Some(s) = s_opt {
            sdp = s;
        }
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::RtcSessionDescription,
        Rc::new(RefCell::new(RtcSessionDescriptionState { sdp_type, sdp })),
    );
}

fn sd_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let opt = WebIdlStore::clone_rc::<RtcSessionDescriptionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcSessionDescription,
    )
    .and_then(|rc| rc.borrow().sdp_type.clone());
    match opt {
        Some(t) => {
            if let Some(s) = v8_str(scope, &t) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}
fn sd_set_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(t) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if !valid_sdp_type(&t) {
        return;
    }
    if let Some(rc) = WebIdlStore::clone_rc::<RtcSessionDescriptionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcSessionDescription,
    ) {
        rc.borrow_mut().sdp_type = Some(t);
    }
}
fn sd_get_sdp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let sdp = WebIdlStore::clone_rc::<RtcSessionDescriptionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcSessionDescription,
    )
    .map(|rc| rc.borrow().sdp.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &sdp) {
        rv.set(s.into());
    }
}
fn sd_set_sdp<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(sdp) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<RtcSessionDescriptionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcSessionDescription,
    ) {
        rc.borrow_mut().sdp = sdp;
    }
}
fn sd_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<RtcSessionDescriptionState>(
        scope,
        args.this().into(),
        InterfaceId::RtcSessionDescription,
    ) else {
        return;
    };
    let (sdp_type, sdp) = {
        let s = rc.borrow();
        (s.sdp_type.clone(), s.sdp.clone())
    };
    let out = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "type") {
        let v: v8::Local<v8::Value> = match sdp_type {
            Some(t) => v8_str(scope, &t)
                .map(Into::into)
                .unwrap_or_else(|| v8::null(scope).into()),
            None => v8::null(scope).into(),
        };
        let _ = out.create_data_property(scope, k.into(), v);
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "sdp"), v8_str(scope, &sdp)) {
        let _ = out.create_data_property(scope, k.into(), v.into());
    }
    rv.set(out.into());
}

// ============================================================================
// RTCIceCandidate (`223`, RFC 5245 parser)
// ============================================================================

fn parse_ice_candidate(
    candidate: String,
    sdp_mid: Option<String>,
    sdp_mline_index: Option<u16>,
    username_fragment: Option<String>,
) -> RtcIceCandidateState {
    let mut st = RtcIceCandidateState {
        candidate: candidate.clone(),
        sdp_mid,
        sdp_mline_index,
        foundation: None,
        component: None,
        priority: None,
        address: None,
        protocol: None,
        port: None,
        cand_type: None,
        tcp_type: None,
        related_address: None,
        related_port: None,
        username_fragment,
    };
    let trimmed = candidate
        .trim()
        .strip_prefix("a=")
        .unwrap_or(candidate.trim());
    let Some(rest) = trimmed.strip_prefix("candidate:") else {
        return st;
    };
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() >= 8 && tokens[6] == "typ" {
        st.foundation = Some(tokens[0].to_string());
        st.component = match tokens[1] {
            "1" => Some("rtp"),
            "2" => Some("rtcp"),
            _ => None,
        };
        st.protocol = Some(tokens[2].to_ascii_lowercase());
        st.priority = tokens[3].parse::<u32>().ok();
        st.address = Some(tokens[4].to_string());
        st.port = tokens[5].parse::<u16>().ok();
        st.cand_type = Some(tokens[7].to_string());
        let mut i = 8;
        while i + 1 < tokens.len() {
            match tokens[i] {
                "raddr" => st.related_address = Some(tokens[i + 1].to_string()),
                "rport" => st.related_port = tokens[i + 1].parse::<u16>().ok(),
                "tcptype" => st.tcp_type = Some(tokens[i + 1].to_string()),
                "ufrag" if st.username_fragment.is_none() => {
                    st.username_fragment = Some(tokens[i + 1].to_string());
                }
                _ => {}
            }
            i += 2;
        }
    }
    st
}

/// Construct a native `RTCIceCandidate` directly from Rust (used by mDNS ICE
/// gathering in `RTCPeerConnection.setLocalDescription`).
pub(super) fn new_ice_candidate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    candidate: &str,
    sdp_mid: Option<&str>,
    sdp_mline_index: Option<u16>,
    ufrag: Option<&str>,
) -> Option<v8::Local<'s, v8::Object>> {
    let st = parse_ice_candidate(
        candidate.to_string(),
        sdp_mid.map(ToString::to_string),
        sdp_mline_index,
        ufrag.map(ToString::to_string),
    );
    WebIdlStore::new_instance(scope, InterfaceId::RtcIceCandidate, st)
}

fn ic_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCIceCandidate") {
        return;
    }
    let mut candidate = String::new();
    let mut sdp_mid = None;
    let mut sdp_mline_index = None;
    let mut username_fragment = None;
    let init = args.get(0);
    if !init.is_undefined() && !init.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init) else {
            throw_type_error(
                scope,
                "Failed to construct 'RTCIceCandidate': The provided value is not of type 'RTCIceCandidateInit'.",
            );
            return;
        };
        let Ok(c) = try_get_opt_string(scope, dict, "candidate") else {
            return;
        };
        let Ok(mid) = try_get_opt_string(scope, dict, "sdpMid") else {
            return;
        };
        let Ok(ufrag) = try_get_opt_string(scope, dict, "usernameFragment") else {
            return;
        };
        let Ok(mli_val) = try_get_prop(scope, dict, "sdpMLineIndex") else {
            return;
        };
        if !mli_val.is_undefined() && !mli_val.is_null() {
            let Some(n) = mli_val.uint32_value(scope) else {
                return;
            };
            sdp_mline_index = Some(n as u16);
        }
        candidate = c.unwrap_or_default();
        sdp_mid = mid;
        username_fragment = ufrag;
    }
    if sdp_mid.is_none() && sdp_mline_index.is_none() {
        throw_type_error(
            scope,
            "Failed to construct 'RTCIceCandidate': sdpMid and sdpMLineIndex are both null.",
        );
        return;
    }
    let st = parse_ice_candidate(candidate, sdp_mid, sdp_mline_index, username_fragment);
    WebIdlStore::wrap(scope, args.this(), InterfaceId::RtcIceCandidate, st);
}

macro_rules! ic_opt_str {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let opt = WebIdlStore::with_state::<RtcIceCandidateState, _>(
                scope,
                args.this().into(),
                InterfaceId::RtcIceCandidate,
                |s| s.$field.clone(),
            )
            .flatten();
            match opt {
                Some(v) => {
                    if let Some(s) = v8_str(scope, &v) {
                        rv.set(s.into());
                    }
                }
                None => rv.set_null(),
            }
        }
    };
}

fn ic_get_candidate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| s.candidate.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
ic_opt_str!(ic_get_sdp_mid, sdp_mid);
ic_opt_str!(ic_get_foundation, foundation);
ic_opt_str!(ic_get_address, address);
ic_opt_str!(ic_get_protocol, protocol);
ic_opt_str!(ic_get_type, cand_type);
ic_opt_str!(ic_get_tcp_type, tcp_type);
ic_opt_str!(ic_get_rel_addr, related_address);
ic_opt_str!(ic_get_ufrag, username_fragment);

fn ic_get_component<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let opt = WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| s.component,
    )
    .flatten();
    match opt {
        Some(v) => {
            if let Some(s) = v8_str(scope, v) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}
fn ic_get_mline<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| s.sdp_mline_index,
    )
    .flatten()
    {
        Some(n) => rv.set_uint32(u32::from(n)),
        None => rv.set_null(),
    }
}
fn ic_get_priority<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| s.priority,
    )
    .flatten()
    {
        Some(n) => rv.set_uint32(n),
        None => rv.set_null(),
    }
}
fn ic_get_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| s.port,
    )
    .flatten()
    {
        Some(n) => rv.set_uint32(u32::from(n)),
        None => rv.set_null(),
    }
}
fn ic_get_rel_port<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| s.related_port,
    )
    .flatten()
    {
        Some(n) => rv.set_uint32(u32::from(n)),
        None => rv.set_null(),
    }
}
fn ic_get_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
fn ic_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some((cand, mid, mli, ufrag)) = WebIdlStore::with_state::<RtcIceCandidateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcIceCandidate,
        |s| {
            (
                s.candidate.clone(),
                s.sdp_mid.clone(),
                s.sdp_mline_index,
                s.username_fragment.clone(),
            )
        },
    ) else {
        return;
    };
    let out = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8_str(scope, "candidate"), v8_str(scope, &cand)) {
        let _ = out.create_data_property(scope, k.into(), v.into());
    }
    if let Some(k) = v8_str(scope, "sdpMid") {
        let v: v8::Local<v8::Value> = mid
            .and_then(|m| v8_str(scope, &m).map(Into::into))
            .unwrap_or_else(|| v8::null(scope).into());
        let _ = out.create_data_property(scope, k.into(), v);
    }
    if let Some(k) = v8_str(scope, "sdpMLineIndex") {
        let v: v8::Local<v8::Value> = mli
            .map(|n| v8::Integer::new_from_unsigned(scope, u32::from(n)).into())
            .unwrap_or_else(|| v8::null(scope).into());
        let _ = out.create_data_property(scope, k.into(), v);
    }
    if let Some(k) = v8_str(scope, "usernameFragment") {
        let v: v8::Local<v8::Value> = ufrag
            .and_then(|u| v8_str(scope, &u).map(Into::into))
            .unwrap_or_else(|| v8::null(scope).into());
        let _ = out.create_data_property(scope, k.into(), v);
    }
    rv.set(out.into());
}

/// Register Window-only `RTCSessionDescription` and `RTCIceCandidate`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::RtcSessionDescription, sd_ctor, 0)
        .getter_setter("type", sd_get_type, sd_set_type)
        .getter_setter("sdp", sd_get_sdp, sd_set_sdp)
        .method("toJSON", sd_to_json, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::RtcIceCandidate, ic_ctor, 0)
        .getter("candidate", ic_get_candidate)
        .getter("sdpMid", ic_get_sdp_mid)
        .getter("sdpMLineIndex", ic_get_mline)
        .getter("foundation", ic_get_foundation)
        .getter("component", ic_get_component)
        .getter("priority", ic_get_priority)
        .getter("address", ic_get_address)
        .getter("protocol", ic_get_protocol)
        .getter("port", ic_get_port)
        .getter("type", ic_get_type)
        .getter("tcpType", ic_get_tcp_type)
        .getter("relatedAddress", ic_get_rel_addr)
        .getter("relatedPort", ic_get_rel_port)
        .getter("usernameFragment", ic_get_ufrag)
        .getter("relayProtocol", ic_get_null)
        .getter("url", ic_get_null)
        .method("toJSON", ic_to_json, 0)
        .finish();
}
