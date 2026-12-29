//! Native V8 Window-only `RTCError` (`231`, parent `DOMException`),
//! `RTCErrorEvent` (`232`, parent `Event`), `RTCSctpTransport` (`233`),
//! `RTCDtlsTransport` (`234`), `RTCIceTransport` (`235`), and `RTCCertificate`
//! (`236`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;
use rand::RngExt as _;

use super::shared::{get_event_handler, set_event_handler};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, require_construct_call, set_private, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_opt_string, try_get_prop, v8_str,
};
use crate::js_runtime::webidl::dom_exception::wrap_dom_exception_subclass;
use crate::js_runtime::webidl::events::{EventExtra, EventState, current_timestamp};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_RTCERR_DETAIL: &str = "__bo_rtcerr_detail__";
const PRIV_RTCERR_SDP_LINE: &str = "__bo_rtcerr_sdp_line__";
const PRIV_RTCERR_HTTP: &str = "__bo_rtcerr_http__";
const PRIV_RTCERR_SCTP: &str = "__bo_rtcerr_sctp__";
const PRIV_RTCERR_RX_ALERT: &str = "__bo_rtcerr_rx_alert__";
const PRIV_RTCERR_TX_ALERT: &str = "__bo_rtcerr_tx_alert__";

const PRIV_ERR_EV_ERR: &str = "__bo_rtc_errev_err__";
const PRIV_SCTP_ONSTATE: &str = "__bo_sctp_onstate__";
const PRIV_DTLS_ONSTATE: &str = "__bo_dtls_onstate__";
const PRIV_DTLS_ONERR: &str = "__bo_dtls_onerr__";
const PRIV_ICE_ONSTATE: &str = "__bo_ice_onstate__";
const PRIV_ICE_ONGATH: &str = "__bo_ice_ongath__";
const PRIV_ICE_ONPAIR: &str = "__bo_ice_onpair__";

struct RtcCertificateState {
    expires: f64,
    fingerprint_sha256: String,
}

/// Construct a native `RTCCertificate` (used by `RTCPeerConnection.generateCertificate`).
pub(super) fn new_rtc_certificate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    expires: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    let mut raw = [0u8; 32];
    rand::rng().fill(&mut raw);
    let fp = raw
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    WebIdlStore::new_instance(
        scope,
        InterfaceId::RtcCertificate,
        RtcCertificateState {
            expires,
            fingerprint_sha256: fp,
        },
    )
}

// ============================================================================
// RTCError (`231`, ctor len 1, parent DOMException) & RTCErrorEvent (`232`)
// ============================================================================

fn valid_error_detail(s: &str) -> bool {
    matches!(
        s,
        "data-channel-failure"
            | "dtls-failure"
            | "fingerprint-failure"
            | "sctp-failure"
            | "sdp-syntax-error"
            | "hardware-encoder-not-available"
            | "hardware-encoder-error"
    )
}

fn rtc_err_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCError") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'RTCError': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(dict) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to construct 'RTCError': The provided value is not of type 'RTCErrorInit'.",
        );
        return;
    };
    let Ok(detail_opt) = try_get_opt_string(scope, dict, "errorDetail") else {
        return;
    };
    let Some(detail) = detail_opt else {
        throw_type_error(
            scope,
            "Failed to construct 'RTCError': Failed to read the 'errorDetail' property from 'RTCErrorInit': Required member is undefined.",
        );
        return;
    };
    if !valid_error_detail(&detail) {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'RTCError': The provided value '{detail}' is not a valid enum value of type RTCErrorDetailType."
            ),
        );
        return;
    }
    let message = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(m) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        m
    } else {
        String::new()
    };

    let this = args.this();
    if let Some(d_str) = v8_str(scope, &detail) {
        set_private(scope, this, PRIV_RTCERR_DETAIL, d_str.into());
    }
    for (prop, key) in [
        ("sdpLineNumber", PRIV_RTCERR_SDP_LINE),
        ("httpRequestStatusCode", PRIV_RTCERR_HTTP),
        ("sctpCauseCode", PRIV_RTCERR_SCTP),
        ("receivedAlert", PRIV_RTCERR_RX_ALERT),
        ("sentAlert", PRIV_RTCERR_TX_ALERT),
    ] {
        let Ok(v) = try_get_prop(scope, dict, prop) else {
            return;
        };
        if !v.is_undefined() && !v.is_null() {
            let Some(n) = v.int32_value(scope) else {
                return;
            };
            let iv = v8::Integer::new(scope, n);
            set_private(scope, this, key, iv.into());
        }
    }
    wrap_dom_exception_subclass(
        scope,
        this,
        InterfaceId::RtcError,
        message,
        "OperationError".to_string(),
    );
}

fn rtc_err_get_detail<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_RTCERR_DETAIL) {
        rv.set(v);
    } else if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

macro_rules! rtc_err_opt_num {
    ($fn_name:ident, $key:expr) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            if let Some(v) = get_private(scope, args.this(), $key) {
                if !v.is_undefined() {
                    rv.set(v);
                    return;
                }
            }
            rv.set_null();
        }
    };
}

rtc_err_opt_num!(rtc_err_get_sdp_line, PRIV_RTCERR_SDP_LINE);
rtc_err_opt_num!(rtc_err_get_http, PRIV_RTCERR_HTTP);
rtc_err_opt_num!(rtc_err_get_sctp, PRIV_RTCERR_SCTP);
rtc_err_opt_num!(rtc_err_get_rx_alert, PRIV_RTCERR_RX_ALERT);
rtc_err_opt_num!(rtc_err_get_tx_alert, PRIV_RTCERR_TX_ALERT);

fn rtc_err_ev_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "RTCErrorEvent") {
        return;
    }
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to construct 'RTCErrorEvent': 2 arguments required, but only {} present.",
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
            "Failed to construct 'RTCErrorEvent': The provided value is not of type 'RTCErrorEventInit'.",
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
    let Ok(err_val) = try_get_prop(scope, dict, "error") else {
        return;
    };
    if !WebIdlStore::is_instance(scope, err_val, InterfaceId::RtcError) {
        throw_type_error(
            scope,
            "Failed to construct 'RTCErrorEvent': required member 'error' is not of type 'RTCError'.",
        );
        return;
    }
    let this = args.this();
    set_private(scope, this, PRIV_ERR_EV_ERR, err_val);
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::RtcErrorEvent,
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
fn rtc_err_ev_get_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(
        get_private(scope, args.this(), PRIV_ERR_EV_ERR).unwrap_or_else(|| v8::null(scope).into()),
    );
}

// ============================================================================
// Transports (`233..=235`) & RTCCertificate (`236`)
// ============================================================================

macro_rules! tr_eh {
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

tr_eh!(sctp_get_onstate, sctp_set_onstate, PRIV_SCTP_ONSTATE);
tr_eh!(dtls_get_onstate, dtls_set_onstate, PRIV_DTLS_ONSTATE);
tr_eh!(dtls_get_onerr, dtls_set_onerr, PRIV_DTLS_ONERR);
tr_eh!(ice_get_onstate, ice_set_onstate, PRIV_ICE_ONSTATE);
tr_eh!(ice_get_ongath, ice_set_ongath, PRIV_ICE_ONGATH);
tr_eh!(ice_get_onpair, ice_set_onpair, PRIV_ICE_ONPAIR);

fn tr_null<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
fn tr_empty_arr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}
fn sctp_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "connecting") {
        rv.set(s.into());
    }
}
fn sctp_get_max_msg<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(262_144.0);
}
fn dtls_get_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "new") {
        rv.set(s.into());
    }
}
fn ice_get_role<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "unknown") {
        rv.set(s.into());
    }
}
fn ice_get_new<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(s) = v8_str(scope, "new") {
        rv.set(s.into());
    }
}

fn cert_get_expires<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let exp = WebIdlStore::with_state::<RtcCertificateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcCertificate,
        |s| s.expires,
    )
    .unwrap_or(0.0);
    rv.set_double(exp);
}
fn cert_get_fingerprints<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let fp = WebIdlStore::with_state::<RtcCertificateState, _>(
        scope,
        args.this().into(),
        InterfaceId::RtcCertificate,
        |s| s.fingerprint_sha256.clone(),
    )
    .unwrap_or_default();
    let entry = v8::Object::new(scope);
    if let (Some(k), Some(v)) = (v8_str(scope, "algorithm"), v8_str(scope, "sha-256")) {
        let _ = entry.create_data_property(scope, k.into(), v.into());
    }
    if let (Some(k), Some(v)) = (v8_str(scope, "value"), v8_str(scope, &fp)) {
        let _ = entry.create_data_property(scope, k.into(), v.into());
    }
    let arr = v8::Array::new_with_elements(scope, &[entry.into()]);
    rv.set(arr.into());
}

/// Register Window-only `RTCError`, `RTCErrorEvent`, `RTCSctpTransport`,
/// `RTCDtlsTransport`, `RTCIceTransport`, and `RTCCertificate`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::RtcError, rtc_err_ctor, 1)
        .inherit(InterfaceId::DomException)
        .getter("errorDetail", rtc_err_get_detail)
        .getter("sdpLineNumber", rtc_err_get_sdp_line)
        .getter("httpRequestStatusCode", rtc_err_get_http)
        .getter("sctpCauseCode", rtc_err_get_sctp)
        .getter("receivedAlert", rtc_err_get_rx_alert)
        .getter("sentAlert", rtc_err_get_tx_alert)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::RtcErrorEvent, rtc_err_ev_ctor, 2)
        .inherit(InterfaceId::Event)
        .getter("error", rtc_err_ev_get_error)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcSctpTransport)
        .inherit(InterfaceId::EventTarget)
        .getter("transport", tr_null)
        .getter("state", sctp_get_state)
        .getter("maxMessageSize", sctp_get_max_msg)
        .getter("maxChannels", tr_null)
        .getter_setter("onstatechange", sctp_get_onstate, sctp_set_onstate)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcDtlsTransport)
        .inherit(InterfaceId::EventTarget)
        .getter("iceTransport", tr_null)
        .getter("state", dtls_get_state)
        .getter_setter("onstatechange", dtls_get_onstate, dtls_set_onstate)
        .getter_setter("onerror", dtls_get_onerr, dtls_set_onerr)
        .method("getRemoteCertificates", tr_empty_arr, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcIceTransport)
        .inherit(InterfaceId::EventTarget)
        .getter("role", ice_get_role)
        .getter("state", ice_get_new)
        .getter("gatheringState", ice_get_new)
        .getter_setter("onstatechange", ice_get_onstate, ice_set_onstate)
        .getter_setter("ongatheringstatechange", ice_get_ongath, ice_set_ongath)
        .getter_setter(
            "onselectedcandidatepairchange",
            ice_get_onpair,
            ice_set_onpair,
        )
        .method("getLocalCandidates", tr_empty_arr, 0)
        .method("getLocalParameters", tr_null, 0)
        .method("getRemoteCandidates", tr_empty_arr, 0)
        .method("getRemoteParameters", tr_null, 0)
        .method("getSelectedCandidatePair", tr_null, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcCertificate)
        .getter("expires", cert_get_expires)
        .method("getFingerprints", cert_get_fingerprints, 0)
        .finish();
}
