//! Native V8 `RTCDataChannel` (`220`, `[Exposed=(Window,Worker)]`, illegal
//! ctor, parent `EventTarget`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{get_event_handler, set_event_handler};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_DC_ONOPEN: &str = "__bo_dc_onopen__";
const PRIV_DC_ONBUFLOW: &str = "__bo_dc_onbuflow__";
const PRIV_DC_ONERROR: &str = "__bo_dc_onerror__";
const PRIV_DC_ONCLOSING: &str = "__bo_dc_onclosing__";
const PRIV_DC_ONCLOSE: &str = "__bo_dc_onclose__";
const PRIV_DC_ONMESSAGE: &str = "__bo_dc_onmessage__";

struct RtcDataChannelState {
    label: String,
    ordered: bool,
    max_packet_life_time: Option<u16>,
    max_retransmits: Option<u16>,
    protocol: String,
    negotiated: bool,
    id: Option<u16>,
    ready_state: &'static str,
    buffered_amount: u32,
    buffered_amount_low_threshold: u32,
    binary_type: &'static str,
}

/// Parameters for creating a native `RTCDataChannel` from `RTCPeerConnection`.
pub(super) struct DataChannelInit {
    pub(super) label: String,
    pub(super) ordered: bool,
    pub(super) max_packet_life_time: Option<u16>,
    pub(super) max_retransmits: Option<u16>,
    pub(super) protocol: String,
    pub(super) negotiated: bool,
    pub(super) id: Option<u16>,
}

/// Construct a native `RTCDataChannel` from `RTCPeerConnection.createDataChannel`.
pub(super) fn new_rtc_data_channel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    init: DataChannelInit,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::RtcDataChannel,
        Rc::new(RefCell::new(RtcDataChannelState {
            label: init.label,
            ordered: init.ordered,
            max_packet_life_time: init.max_packet_life_time,
            max_retransmits: init.max_retransmits,
            protocol: init.protocol,
            negotiated: init.negotiated,
            id: init.id,
            ready_state: "connecting",
            buffered_amount: 0,
            buffered_amount_low_threshold: 0,
            binary_type: "arraybuffer",
        })),
    )
}

macro_rules! dc_eh {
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

dc_eh!(dc_get_onopen, dc_set_onopen, PRIV_DC_ONOPEN);
dc_eh!(dc_get_onbuflow, dc_set_onbuflow, PRIV_DC_ONBUFLOW);
dc_eh!(dc_get_onerror, dc_set_onerror, PRIV_DC_ONERROR);
dc_eh!(dc_get_onclosing, dc_set_onclosing, PRIV_DC_ONCLOSING);
dc_eh!(dc_get_onclose, dc_set_onclose, PRIV_DC_ONCLOSE);
dc_eh!(dc_get_onmessage, dc_set_onmessage, PRIV_DC_ONMESSAGE);

fn dc_get_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .map(|rc| rc.borrow().label.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn dc_get_ordered<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .is_none_or(|rc| rc.borrow().ordered);
    rv.set_bool(v);
}
fn dc_get_max_pkt_life<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let opt = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .and_then(|rc| rc.borrow().max_packet_life_time);
    match opt {
        Some(v) => rv.set_uint32(u32::from(v)),
        None => rv.set_null(),
    }
}
fn dc_get_max_retransmits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let opt = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .and_then(|rc| rc.borrow().max_retransmits);
    match opt {
        Some(v) => rv.set_uint32(u32::from(v)),
        None => rv.set_null(),
    }
}
fn dc_get_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .map(|rc| rc.borrow().protocol.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn dc_get_negotiated<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .is_some_and(|rc| rc.borrow().negotiated);
    rv.set_bool(v);
}
fn dc_get_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let opt = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .and_then(|rc| rc.borrow().id);
    match opt {
        Some(v) => rv.set_uint32(u32::from(v)),
        None => rv.set_null(),
    }
}
fn dc_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .map(|rc| rc.borrow().ready_state)
    .unwrap_or("closed");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn dc_get_buffered_amount<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .map_or(0, |rc| rc.borrow().buffered_amount);
    rv.set_uint32(v);
}
fn dc_get_buf_low<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .map_or(0, |rc| rc.borrow().buffered_amount_low_threshold);
    rv.set_uint32(v);
}
fn dc_set_buf_low<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    ) {
        rc.borrow_mut().buffered_amount_low_threshold = n;
    }
}
fn dc_get_binary_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .map(|rc| rc.borrow().binary_type)
    .unwrap_or("arraybuffer");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn dc_set_binary_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let next = match s.as_str() {
        "blob" => "blob",
        "arraybuffer" => "arraybuffer",
        _ => {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to set the 'binaryType' property on 'RTCDataChannel': Unknown binary type : {s}"
                ),
                "TypeMismatchError",
            );
            return;
        }
    };
    if let Some(rc) = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    ) {
        rc.borrow_mut().binary_type = next;
    }
}
fn dc_get_reliable<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let rel = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .is_none_or(|rc| {
        let s = rc.borrow();
        s.ordered && s.max_packet_life_time.is_none() && s.max_retransmits.is_none()
    });
    rv.set_bool(rel);
}
fn dc_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    ) {
        rc.borrow_mut().ready_state = "closed";
    }
}
fn dc_send<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'send' on 'RTCDataChannel': 1 argument required, but only 0 present.",
        );
        return;
    }
    let open = WebIdlStore::clone_rc::<RtcDataChannelState>(
        scope,
        args.this().into(),
        InterfaceId::RtcDataChannel,
    )
    .is_some_and(|rc| rc.borrow().ready_state == "open");
    if !open {
        throw_dom_exception(
            scope,
            "Failed to execute 'send' on 'RTCDataChannel': RTCDataChannel.readyState is not 'open'",
            "InvalidStateError",
        );
    }
}

/// Register `RTCDataChannel` (`[Exposed=(Window,Worker)]`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RtcDataChannel)
        .inherit(InterfaceId::EventTarget)
        .getter("label", dc_get_label)
        .getter("ordered", dc_get_ordered)
        .getter("maxPacketLifeTime", dc_get_max_pkt_life)
        .getter("maxRetransmits", dc_get_max_retransmits)
        .getter("protocol", dc_get_protocol)
        .getter("negotiated", dc_get_negotiated)
        .getter("id", dc_get_id)
        .getter("readyState", dc_get_ready_state)
        .getter("bufferedAmount", dc_get_buffered_amount)
        .getter_setter("bufferedAmountLowThreshold", dc_get_buf_low, dc_set_buf_low)
        .getter_setter("onopen", dc_get_onopen, dc_set_onopen)
        .getter_setter("onbufferedamountlow", dc_get_onbuflow, dc_set_onbuflow)
        .getter_setter("onerror", dc_get_onerror, dc_set_onerror)
        .getter_setter("onclosing", dc_get_onclosing, dc_set_onclosing)
        .getter_setter("onclose", dc_get_onclose, dc_set_onclose)
        .getter_setter("onmessage", dc_get_onmessage, dc_set_onmessage)
        .getter_setter("binaryType", dc_get_binary_type, dc_set_binary_type)
        .getter("reliable", dc_get_reliable)
        .method("close", dc_close, 0)
        .method("send", dc_send, 1)
        .finish();
}
