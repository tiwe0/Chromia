//! Native V8 Window-only `MediaStream` (`208` + `webkitMediaStream`) and
//! `MediaStreamEvent` (`210`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::media_stream_track::MediaStreamTrackState;
use super::shared::{generate_uuid_v4, get_event_handler, set_event_handler};
use crate::js_runtime::webidl::builder::{
    define_alias_on_global, get_private, require_construct_call, set_private, throw_type_error,
    to_rust_string, try_get_opt_bool, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::events::{current_timestamp, EventExtra, EventState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_TRACKS: usize = 256;

const PRIV_MS_TRACKS: &str = "__bo_mstream_tracks__";
const PRIV_MS_ONADD: &str = "__bo_mstream_onadd__";
const PRIV_MS_ONREM: &str = "__bo_mstream_onrem__";
const PRIV_MS_ONACT: &str = "__bo_mstream_onact__";
const PRIV_MS_ONINACT: &str = "__bo_mstream_oninact__";
const PRIV_MSE_STREAM: &str = "__bo_mse_stream__";

struct MediaStreamState {
    id: String,
}

macro_rules! priv_eh {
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
// MediaStream (`208`, ctor len 0, EventTarget + webkitMediaStream)
// ============================================================================

fn mstream_tracks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    if let Some(v) = get_private(scope, this, PRIV_MS_TRACKS) {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(v) {
            return arr;
        }
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_MS_TRACKS, arr.into());
    arr
}

fn mstream_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MediaStream") {
        return;
    }
    let mut tracks: Vec<v8::Local<v8::Value>> = Vec::new();
    if args.length() >= 1 && !args.get(0).is_undefined() {
        let arg = args.get(0);
        if WebIdlStore::is_instance(scope, arg, InterfaceId::MediaStream) {
            if let Ok(src_obj) = v8::Local::<v8::Object>::try_from(arg) {
                let src_arr = mstream_tracks(scope, src_obj);
                for i in 0..src_arr.length() {
                    if let Some(t) = src_arr.get_index(scope, i) {
                        tracks.push(t);
                    }
                }
            }
        } else if let Ok(arr) = v8::Local::<v8::Array>::try_from(arg) {
            let len = (arr.length() as usize).min(MAX_TRACKS);
            for i in 0..len {
                let Some(el) = arr.get_index(scope, i as u32) else {
                    return;
                };
                if !WebIdlStore::is_instance(scope, el, InterfaceId::MediaStreamTrack) {
                    throw_type_error(
                        scope,
                        "Failed to construct 'MediaStream': sequence element is not of type 'MediaStreamTrack'.",
                    );
                    return;
                }
                tracks.push(el);
            }
        } else {
            throw_type_error(
                scope,
                "Failed to construct 'MediaStream': parameter 1 is neither a MediaStream nor a sequence of MediaStreamTrack.",
            );
            return;
        }
    }
    let this = args.this();
    let arr = v8::Array::new_with_elements(scope, &tracks);
    set_private(scope, this, PRIV_MS_TRACKS, arr.into());
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::MediaStream,
        MediaStreamState {
            id: generate_uuid_v4(),
        },
    );
}

fn mstream_get_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = WebIdlStore::with_state::<MediaStreamState, _>(
        scope,
        args.this().into(),
        InterfaceId::MediaStream,
        |s| s.id.clone(),
    )
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &id) {
        rv.set(s.into());
    }
}

fn mstream_get_active<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = mstream_tracks(scope, args.this());
    let mut active = false;
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            if let Some(rc) = WebIdlStore::clone_rc::<MediaStreamTrackState>(
                scope,
                el,
                InterfaceId::MediaStreamTrack,
            ) {
                if rc.borrow().ready_state == "live" {
                    active = true;
                    break;
                }
            }
        }
    }
    rv.set_bool(active);
}

fn mstream_filter_tracks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    kind_filter: Option<&str>,
) -> v8::Local<'s, v8::Array> {
    let arr = mstream_tracks(scope, this);
    let mut out = Vec::new();
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            let keep = match kind_filter {
                None => true,
                Some(k) => WebIdlStore::clone_rc::<MediaStreamTrackState>(
                    scope,
                    el,
                    InterfaceId::MediaStreamTrack,
                )
                .is_some_and(|rc| rc.borrow().kind == k),
            };
            if keep {
                out.push(el);
            }
        }
    }
    v8::Array::new_with_elements(scope, &out)
}

fn mstream_get_tracks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(mstream_filter_tracks(scope, args.this(), None).into());
}
fn mstream_get_audio_tracks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(mstream_filter_tracks(scope, args.this(), Some("audio")).into());
}
fn mstream_get_video_tracks<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(mstream_filter_tracks(scope, args.this(), Some("video")).into());
}
fn mstream_get_track_by_id<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getTrackById' on 'MediaStream': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let arr = mstream_tracks(scope, args.this());
    for i in 0..arr.length() {
        if let Some(el) = arr.get_index(scope, i) {
            if WebIdlStore::clone_rc::<MediaStreamTrackState>(
                scope,
                el,
                InterfaceId::MediaStreamTrack,
            )
            .is_some_and(|rc| rc.borrow().id == target)
            {
                rv.set(el);
                return;
            }
        }
    }
    rv.set_null();
}
fn mstream_add_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'addTrack' on 'MediaStream': 1 argument required, but only 0 present.",
        );
        return;
    }
    let track = args.get(0);
    if !WebIdlStore::is_instance(scope, track, InterfaceId::MediaStreamTrack) {
        throw_type_error(
            scope,
            "Failed to execute 'addTrack' on 'MediaStream': parameter 1 is not of type 'MediaStreamTrack'.",
        );
        return;
    }
    let arr = mstream_tracks(scope, args.this());
    let len = arr.length();
    for i in 0..len {
        if arr
            .get_index(scope, i)
            .is_some_and(|e| e.strict_equals(track))
        {
            return;
        }
    }
    if (len as usize) < MAX_TRACKS {
        arr.set_index(scope, len, track);
    }
}
fn mstream_remove_track<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeTrack' on 'MediaStream': 1 argument required, but only 0 present.",
        );
        return;
    }
    let track = args.get(0);
    let this = args.this();
    let arr = mstream_tracks(scope, this);
    let mut kept = Vec::new();
    for i in 0..arr.length() {
        if let Some(e) = arr.get_index(scope, i) {
            if !e.strict_equals(track) {
                kept.push(e);
            }
        }
    }
    let next = v8::Array::new_with_elements(scope, &kept);
    set_private(scope, this, PRIV_MS_TRACKS, next.into());
}
fn mstream_clone<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(cloned) = WebIdlStore::new_instance(
        scope,
        InterfaceId::MediaStream,
        MediaStreamState {
            id: generate_uuid_v4(),
        },
    ) else {
        return;
    };
    let tracks = mstream_filter_tracks(scope, args.this(), None);
    set_private(scope, cloned, PRIV_MS_TRACKS, tracks.into());
    rv.set(cloned.into());
}

priv_eh!(mstream_get_onadd, mstream_set_onadd, PRIV_MS_ONADD);
priv_eh!(mstream_get_onrem, mstream_set_onrem, PRIV_MS_ONREM);
priv_eh!(mstream_get_onact, mstream_set_onact, PRIV_MS_ONACT);
priv_eh!(mstream_get_oninact, mstream_set_oninact, PRIV_MS_ONINACT);

// ============================================================================
// MediaStreamEvent (`210`)
// ============================================================================

fn mse_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MediaStreamEvent") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'MediaStreamEvent': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(ev_type) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let (mut bubbles, mut cancelable, mut composed) = (false, false, false);
    let init_val = args.get(1);
    let this = args.this();
    if !init_val.is_undefined() && !init_val.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
            throw_type_error(
                scope,
                "Failed to construct 'MediaStreamEvent': The provided value is not of type 'MediaStreamEventInit'.",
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
        bubbles = b.unwrap_or(false);
        cancelable = c.unwrap_or(false);
        composed = cm.unwrap_or(false);
        let Ok(sv) = try_get_prop(scope, dict, "stream") else {
            return;
        };
        if !sv.is_undefined() && !sv.is_null() {
            if !WebIdlStore::is_instance(scope, sv, InterfaceId::MediaStream) {
                throw_type_error(
                    scope,
                    "Failed to construct 'MediaStreamEvent': 'stream' must be a MediaStream.",
                );
                return;
            }
            set_private(scope, this, PRIV_MSE_STREAM, sv);
        }
    }
    let ts = current_timestamp(scope);
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::MediaStreamEvent,
        Rc::new(RefCell::new(EventState::new(
            ev_type,
            bubbles,
            cancelable,
            composed,
            ts,
            EventExtra::Base,
        ))),
    );
}
fn mse_get_stream<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MSE_STREAM) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}

/// Register Window-only `MediaStream` (+ `webkitMediaStream`),
/// `MediaStreamTrack`, and `MediaStreamEvent`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::MediaStream, mstream_ctor, 0)
        .inherit(InterfaceId::EventTarget)
        .getter("id", mstream_get_id)
        .getter("active", mstream_get_active)
        .getter_setter("onaddtrack", mstream_get_onadd, mstream_set_onadd)
        .getter_setter("onremovetrack", mstream_get_onrem, mstream_set_onrem)
        .getter_setter("onactive", mstream_get_onact, mstream_set_onact)
        .getter_setter("oninactive", mstream_get_oninact, mstream_set_oninact)
        .method("addTrack", mstream_add_track, 1)
        .method("clone", mstream_clone, 0)
        .method("getAudioTracks", mstream_get_audio_tracks, 0)
        .method("getTrackById", mstream_get_track_by_id, 1)
        .method("getTracks", mstream_get_tracks, 0)
        .method("getVideoTracks", mstream_get_video_tracks, 0)
        .method("removeTrack", mstream_remove_track, 1)
        .finish();
    install_window_aliases(scope);

    InterfaceBuilder::new(scope, InterfaceId::MediaStreamEvent, mse_ctor, 1)
        .inherit(InterfaceId::Event)
        .getter("stream", mse_get_stream)
        .finish();
}

/// Expose legacy `webkitMediaStream` alias in main and child Window realms.
pub(super) fn install_window_aliases(scope: &mut v8::PinScope) {
    define_alias_on_global(scope, "webkitMediaStream", InterfaceId::MediaStream);
}
