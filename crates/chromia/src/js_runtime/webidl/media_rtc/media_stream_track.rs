//! Native V8 Window-only `MediaStreamTrack` (`209`, illegal ctor, parent
//! `EventTarget`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::{
    generate_uuid_v4, get_event_handler, make_rejected_type_error, set_event_handler,
};
use crate::js_runtime::webidl::builder::{
    make_resolved_promise, to_rust_string, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MST_ONMUTE: &str = "__bo_mst_onmute__";
const PRIV_MST_ONUNMUTE: &str = "__bo_mst_onunmute__";
const PRIV_MST_ONENDED: &str = "__bo_mst_onended__";
const PRIV_MST_ONCAP: &str = "__bo_mst_oncap__";

/// Internal mutable state backing a native `MediaStreamTrack`.
pub(super) struct MediaStreamTrackState {
    pub(super) kind: String,
    pub(super) id: String,
    pub(super) label: String,
    pub(super) enabled: bool,
    pub(super) muted: bool,
    pub(super) ready_state: &'static str,
    pub(super) content_hint: String,
}

/// Create a synthetic native `MediaStreamTrack` (used internally by
/// `RTCPeerConnection.addTransceiver` / `RTCRtpReceiver`).
pub(super) fn new_media_stream_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::MediaStreamTrack,
        Rc::new(RefCell::new(MediaStreamTrackState {
            kind: kind.to_string(),
            id: generate_uuid_v4(),
            label: String::new(),
            enabled: true,
            muted: false,
            ready_state: "live",
            content_hint: String::new(),
        })),
    )
}

macro_rules! mst_eh {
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

mst_eh!(mst_get_onmute, mst_set_onmute, PRIV_MST_ONMUTE);
mst_eh!(mst_get_onunmute, mst_set_onunmute, PRIV_MST_ONUNMUTE);
mst_eh!(mst_get_onended, mst_set_onended, PRIV_MST_ONENDED);
mst_eh!(mst_get_oncap, mst_set_oncap, PRIV_MST_ONCAP);

fn mst_get_kind<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .map(|rc| rc.borrow().kind.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mst_get_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .map(|rc| rc.borrow().id.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mst_get_label<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .map(|rc| rc.borrow().label.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mst_get_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .is_some_and(|rc| rc.borrow().enabled);
    rv.set_bool(v);
}
fn mst_set_enabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let b = args.get(0).boolean_value(scope);
    if let Some(rc) = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    ) {
        rc.borrow_mut().enabled = b;
    }
}
fn mst_get_muted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .is_some_and(|rc| rc.borrow().muted);
    rv.set_bool(v);
}
fn mst_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .map(|rc| rc.borrow().ready_state)
    .unwrap_or("ended");
    if let Some(s) = v8_str(scope, v) {
        rv.set(s.into());
    }
}
fn mst_get_stats<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}
fn mst_get_content_hint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    )
    .map(|rc| rc.borrow().content_hint.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mst_set_content_hint<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    ) {
        rc.borrow_mut().content_hint = s;
    }
}
fn mst_apply_constraints<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaStreamTrack) {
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
fn mst_clone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    ) else {
        return;
    };
    let next = {
        let s = rc.borrow();
        MediaStreamTrackState {
            kind: s.kind.clone(),
            id: generate_uuid_v4(),
            label: s.label.clone(),
            enabled: s.enabled,
            muted: s.muted,
            ready_state: s.ready_state,
            content_hint: s.content_hint.clone(),
        }
    };
    if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::MediaStreamTrack,
        Rc::new(RefCell::new(next)),
    ) {
        rv.set(obj.into());
    }
}
fn mst_empty_obj<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Object::new(scope).into());
}
fn mst_stop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(rc) = WebIdlStore::clone_rc::<MediaStreamTrackState>(
        scope,
        args.this().into(),
        InterfaceId::MediaStreamTrack,
    ) {
        rc.borrow_mut().ready_state = "ended";
    }
}
fn mst_get_capture_handle<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

/// Register Window-only `MediaStreamTrack`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaStreamTrack)
        .inherit(InterfaceId::EventTarget)
        .getter("kind", mst_get_kind)
        .getter("id", mst_get_id)
        .getter("label", mst_get_label)
        .getter_setter("enabled", mst_get_enabled, mst_set_enabled)
        .getter("muted", mst_get_muted)
        .getter_setter("onmute", mst_get_onmute, mst_set_onmute)
        .getter_setter("onunmute", mst_get_onunmute, mst_set_onunmute)
        .getter("readyState", mst_get_ready_state)
        .getter_setter("onended", mst_get_onended, mst_set_onended)
        .getter("stats", mst_get_stats)
        .getter_setter("contentHint", mst_get_content_hint, mst_set_content_hint)
        .method_unchecked("applyConstraints", mst_apply_constraints, 0)
        .method("clone", mst_clone, 0)
        .method("getCapabilities", mst_empty_obj, 0)
        .method("getConstraints", mst_empty_obj, 0)
        .method("getSettings", mst_empty_obj, 0)
        .method("stop", mst_stop, 0)
        .getter_setter("oncapturehandlechange", mst_get_oncap, mst_set_oncap)
        .method("getCaptureHandle", mst_get_capture_handle, 0)
        .finish();
}
