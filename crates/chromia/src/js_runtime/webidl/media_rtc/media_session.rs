//! Native V8 Window-only `MediaSession` (`213`) and `MediaMetadata` (`214`).

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::shared::make_rejected_type_error;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_resolved_promise, require_construct_call, set_private,
    throw_type_error, to_rust_string, try_get_opt_string, try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_MSES_META: &str = "__bo_mses_metadata__";
const PRIV_MSES_HANDLERS: &str = "__bo_mses_handlers__";
const PRIV_MM_ARTWORK: &str = "__bo_mm_artwork__";
pub(super) const PRIV_NAV_MEDIA_SESSION: &str = "__bo_nav_media_session__";

struct MediaSessionState {
    playback_state: &'static str,
}

struct MediaMetadataState {
    title: String,
    artist: String,
    album: String,
}

fn copy_artwork_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<v8::Value>,
) -> Option<v8::Local<'s, v8::Array>> {
    let Ok(src) = v8::Local::<v8::Array>::try_from(val) else {
        throw_type_error(
            scope,
            "Failed to read 'artwork': value must be a sequence of MediaImage.",
        );
        return None;
    };
    let len = (src.length() as usize).min(256);
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let el = src.get_index(scope, i as u32)?;
        out.set_index(scope, i as u32, el);
    }
    Some(out)
}

fn mm_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "MediaMetadata") {
        return;
    }
    let mut title = String::new();
    let mut artist = String::new();
    let mut album = String::new();
    let mut artwork = v8::Array::new(scope, 0);

    let init_val = args.get(0);
    if !init_val.is_undefined() && !init_val.is_null() {
        let Ok(dict) = v8::Local::<v8::Object>::try_from(init_val) else {
            throw_type_error(
                scope,
                "Failed to construct 'MediaMetadata': The provided value is not of type 'MediaMetadataInit'.",
            );
            return;
        };
        let Ok(t) = try_get_opt_string(scope, dict, "title") else {
            return;
        };
        let Ok(a) = try_get_opt_string(scope, dict, "artist") else {
            return;
        };
        let Ok(al) = try_get_opt_string(scope, dict, "album") else {
            return;
        };
        title = t.unwrap_or_default();
        artist = a.unwrap_or_default();
        album = al.unwrap_or_default();
        let Ok(art_val) = try_get_prop(scope, dict, "artwork") else {
            return;
        };
        if !art_val.is_undefined() {
            let Some(arr) = copy_artwork_array(scope, art_val) else {
                return;
            };
            artwork = arr;
        }
    }
    let this = args.this();
    set_private(scope, this, PRIV_MM_ARTWORK, artwork.into());
    WebIdlStore::wrap(
        scope,
        this,
        InterfaceId::MediaMetadata,
        Rc::new(RefCell::new(MediaMetadataState {
            title,
            artist,
            album,
        })),
    );
}

fn mm_get_title<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaMetadataState>(
        scope,
        args.this().into(),
        InterfaceId::MediaMetadata,
    )
    .map(|rc| rc.borrow().title.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mm_set_title<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<MediaMetadataState>(
        scope,
        args.this().into(),
        InterfaceId::MediaMetadata,
    ) {
        rc.borrow_mut().title = s;
    }
}
fn mm_get_artist<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaMetadataState>(
        scope,
        args.this().into(),
        InterfaceId::MediaMetadata,
    )
    .map(|rc| rc.borrow().artist.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mm_set_artist<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<MediaMetadataState>(
        scope,
        args.this().into(),
        InterfaceId::MediaMetadata,
    ) {
        rc.borrow_mut().artist = s;
    }
}
fn mm_get_album<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let v = WebIdlStore::clone_rc::<MediaMetadataState>(
        scope,
        args.this().into(),
        InterfaceId::MediaMetadata,
    )
    .map(|rc| rc.borrow().album.clone())
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &v) {
        rv.set(s.into());
    }
}
fn mm_set_album<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if let Some(rc) = WebIdlStore::clone_rc::<MediaMetadataState>(
        scope,
        args.this().into(),
        InterfaceId::MediaMetadata,
    ) {
        rc.borrow_mut().album = s;
    }
}
fn mm_get_artwork<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MM_ARTWORK) {
        if v.is_array() {
            rv.set(v);
            return;
        }
    }
    rv.set(v8::Array::new(scope, 0).into());
}
fn mm_set_artwork<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(arr) = copy_artwork_array(scope, args.get(0)) {
        set_private(scope, args.this(), PRIV_MM_ARTWORK, arr.into());
    }
}
fn mm_get_chapter_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

fn mses_get_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(v) = get_private(scope, args.this(), PRIV_MSES_META) {
        if !v.is_undefined() {
            rv.set(v);
            return;
        }
    }
    rv.set_null();
}
fn mses_set_metadata<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let val = args.get(0);
    if val.is_null() || val.is_undefined() {
        delete_private(scope, args.this(), PRIV_MSES_META);
    } else if WebIdlStore::is_instance(scope, val, InterfaceId::MediaMetadata) {
        set_private(scope, args.this(), PRIV_MSES_META, val);
    } else {
        throw_type_error(
            scope,
            "Failed to set the 'metadata' property on 'MediaSession': Failed to convert value to 'MediaMetadata'.",
        );
    }
}
fn mses_get_playback_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let s = WebIdlStore::clone_rc::<MediaSessionState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSession,
    )
    .map(|rc| rc.borrow().playback_state)
    .unwrap_or("none");
    if let Some(v) = v8_str(scope, s) {
        rv.set(v.into());
    }
}
fn mses_set_playback_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let next = match s.as_str() {
        "none" => "none",
        "playing" => "playing",
        "paused" => "paused",
        _ => return,
    };
    if let Some(rc) = WebIdlStore::clone_rc::<MediaSessionState>(
        scope,
        args.this().into(),
        InterfaceId::MediaSession,
    ) {
        rc.borrow_mut().playback_state = next;
    }
}
fn mses_set_action_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'setActionHandler' on 'MediaSession': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(action) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let handler = args.get(1);
    if !handler.is_null() && !handler.is_undefined() && !handler.is_function() {
        throw_type_error(
            scope,
            "Failed to execute 'setActionHandler' on 'MediaSession': parameter 2 is not of type 'Function'.",
        );
        return;
    }
    let this = args.this();
    let map = get_private(scope, this, PRIV_MSES_HANDLERS)
        .and_then(|v| v8::Local::<v8::Map>::try_from(v).ok())
        .unwrap_or_else(|| {
            let m = v8::Map::new(scope);
            set_private(scope, this, PRIV_MSES_HANDLERS, m.into());
            m
        });
    if let Some(k) = v8_str(scope, &action) {
        if handler.is_function() {
            let _ = map.set(scope, k.into(), handler);
        } else {
            let _ = map.delete(scope, k.into());
        }
    }
}
fn mses_noop_1<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaSession) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = make_rejected_type_error(
            scope,
            "Failed to execute MediaSession action: 1 argument required, but only 0 present.",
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
fn mses_set_position_state<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

/// Get or lazily construct the realm's singleton `MediaSession` instance.
pub(super) fn get_or_create_media_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_NAV_MEDIA_SESSION) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::MediaSession) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::MediaSession,
        Rc::new(RefCell::new(MediaSessionState {
            playback_state: "none",
        })),
    )?;
    set_private(scope, global, PRIV_NAV_MEDIA_SESSION, obj.into());
    Some(obj)
}

/// Register Window-only `MediaMetadata` and `MediaSession`.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::MediaMetadata, mm_ctor, 0)
        .getter_setter("title", mm_get_title, mm_set_title)
        .getter_setter("artist", mm_get_artist, mm_set_artist)
        .getter_setter("album", mm_get_album, mm_set_album)
        .getter_setter("artwork", mm_get_artwork, mm_set_artwork)
        .getter("chapterInfo", mm_get_chapter_info)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaSession)
        .getter_setter("metadata", mses_get_metadata, mses_set_metadata)
        .getter_setter(
            "playbackState",
            mses_get_playback_state,
            mses_set_playback_state,
        )
        .method("setActionHandler", mses_set_action_handler, 2)
        .method_unchecked("setCameraActive", mses_noop_1, 1)
        .method_unchecked("setMicrophoneActive", mses_noop_1, 1)
        .method("setPositionState", mses_set_position_state, 0)
        .finish();
}
