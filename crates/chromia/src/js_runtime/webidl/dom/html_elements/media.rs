//! Native V8 WHATWG `HTMLMediaElement` (`319`) base interface.
//!
//! Migrates Chrome-accurate `HTMLMediaElement.prototype.canPlayType` natively
//! out of `window_bootstrap.js` and keeps all playback/rVFC state as pure-POD
//! structs inside [`MediaModuleState`] (zero `v8::Global` GC cycles).

use crate::js_runtime::webidl::builder::reflect::resolve_reflected_url;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, delete_private, get_private, make_resolved_promise, set_private,
    throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, has_attr, with_dom};
use crate::js_runtime::webidl::dom::try_node_id;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::collections::HashMap;

const PRIV_MEDIA_SRC_OBJ: &str = "__bo_media_src_object__";

#[derive(Debug, Clone)]
pub(super) struct MediaPlaybackState {
    pub paused: bool,
    pub ended: bool,
    pub current_time: f64,
    pub playback_rate: f64,
    pub default_playback_rate: f64,
    pub volume: f64,
    pub muted: Option<bool>,
    pub preserves_pitch: bool,
}

impl Default for MediaPlaybackState {
    fn default() -> Self {
        Self {
            paused: true,
            ended: false,
            current_time: 0.0,
            playback_rate: 1.0,
            default_playback_rate: 1.0,
            volume: 1.0,
            muted: None,
            preserves_pitch: true,
        }
    }
}

/// Pure-POD per-isolate media playback & rVFC handle table (zero `v8::Global`).
#[derive(Default)]
pub(super) struct MediaModuleState {
    pub elements: HashMap<u32, MediaPlaybackState>,
    pub next_rvfc_id: u32,
    pub pending_rvfc: HashMap<u32, i32>,
}

pub(super) fn with_media_state<R: Default>(
    scope: &mut v8::PinScope,
    f: impl FnOnce(&MediaModuleState) -> R,
) -> R {
    let Some(rc) = WebIdlStore::clone_module_rc(scope, MediaModuleState::default) else {
        return R::default();
    };
    let st = rc.borrow();
    f(&st)
}

pub(super) fn with_media_state_mut<R: Default>(
    scope: &mut v8::PinScope,
    f: impl FnOnce(&mut MediaModuleState) -> R,
) -> R {
    let Some(rc) = WebIdlStore::clone_module_rc(scope, MediaModuleState::default) else {
        return R::default();
    };
    let mut st = rc.borrow_mut();
    f(&mut st)
}

/// Clear transient per-document media playback & rVFC state on warm reuse.
pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<MediaModuleState>(scope) {
        let mut st = rc.borrow_mut();
        st.elements.clear();
        st.pending_rvfc.clear();
        st.next_rvfc_id = 0;
    }
}

/// Chrome-faithful codec-qualified & self-describing MIME types returning `"probably"`.
const SUPPORTED_MEDIA_PROBABLY: &[&str] = &[
    "video/mp4; codecs=\"avc1.42E01E\"",
    "video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"",
    "video/mp4; codecs=\"avc1.4D401E\"",
    "video/mp4; codecs=\"avc1.64001E\"",
    "video/webm; codecs=\"vp8\"",
    "video/webm; codecs=\"vp8, vorbis\"",
    "video/webm; codecs=\"vp9\"",
    "video/webm; codecs=\"vp09.00.10.08\"",
    "audio/mp4; codecs=\"mp4a.40.2\"",
    "audio/webm; codecs=\"opus\"",
    "audio/webm; codecs=\"vorbis\"",
    "audio/mpeg",
    "audio/ogg; codecs=\"vorbis\"",
    "audio/ogg; codecs=\"opus\"",
    "audio/wav; codecs=\"1\"",
    "audio/flac",
    "audio/aac",
    "audio/acc",
    "audio/mp3",
];

/// Chrome-faithful container MIME types returning `"maybe"` without explicit codecs.
const SUPPORTED_MEDIA_MAYBE: &[&str] = &[
    "video/mp4",
    "video/webm",
    "audio/mp4",
    "audio/webm",
    "audio/mpeg",
    "audio/ogg",
    "audio/wav",
    "audio/flac",
    "audio/x-m4a",
    "audio/aac",
    "audio/acc",
    "audio/mp3",
    "audio/x-wav",
];

// ---------------------------------------------------------------------------
// Empty TimeRanges helper inheriting native `TimeRanges.prototype`
// ---------------------------------------------------------------------------

fn empty_tr_len<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0);
}

fn empty_tr_oob<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_dom_exception(
        scope,
        "The index provided is out of range.",
        "IndexSizeError",
    );
}

fn make_empty_time_ranges<'s>(scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Object> {
    let obj = v8::Object::new(scope);
    if let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::TimeRanges) {
        let _ = obj.set_prototype(scope, proto.into());
    }
    if let (Some(k), Some(g)) = (
        v8_str(scope, "length"),
        v8::Function::builder(empty_tr_len)
            .length(0)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let mut d = v8::PropertyDescriptor::new_from_get_set(g.into(), v8::undefined(scope).into());
        d.set_enumerable(true);
        d.set_configurable(true);
        let _ = obj.define_property(scope, k.into(), &d);
    }
    for m in ["start", "end"] {
        if let (Some(k), Some(f)) = (
            v8_str(scope, m),
            v8::Function::builder(empty_tr_oob)
                .length(1)
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope),
        ) {
            f.set_name(k);
            let _ = obj.define_own_property(scope, k.into(), f.into(), v8::PropertyAttribute::NONE);
        }
    }
    obj
}

// ---------------------------------------------------------------------------
// HTMLMediaElement callbacks
// ---------------------------------------------------------------------------

pub(super) fn media_zero_u32<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_uint32(0);
}

fn media_can_play_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'canPlayType' on 'HTMLMediaElement': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(mime) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let verdict = if SUPPORTED_MEDIA_PROBABLY.contains(&mime.as_str()) {
        "probably"
    } else {
        let base = mime.split(';').next().unwrap_or("").trim();
        if SUPPORTED_MEDIA_MAYBE.contains(&base) {
            "maybe"
        } else {
            ""
        }
    };
    if let Some(s) = v8_str(scope, verdict) {
        rv.set(s.into());
    }
}

fn media_get_current_src<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let raw = with_dom(scope, |dom| get_attr(dom, id, "src"))
        .flatten()
        .unwrap_or_default();
    let resolved = resolve_reflected_url(scope, &raw);
    if let Some(s) = v8_str(scope, &resolved) {
        rv.set(s.into());
    }
}

fn media_get_src_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if try_node_id(scope, this.into()).is_none() {
        return;
    }
    match get_private(scope, this, PRIV_MEDIA_SRC_OBJ) {
        Some(v) if !v.is_undefined() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn media_set_src_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if try_node_id(scope, this.into()).is_none() {
        return;
    }
    let val = args.get(0);
    if val.is_null_or_undefined() {
        delete_private(scope, this, PRIV_MEDIA_SRC_OBJ);
    } else if val.is_object() {
        set_private(scope, this, PRIV_MEDIA_SRC_OBJ, val);
    } else {
        throw_type_error(
            scope,
            "Failed to set the 'srcObject' property on 'HTMLMediaElement': value is not an object.",
        );
    }
}

fn media_false_bool<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(false);
}

fn media_null<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

fn media_get_duration<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(f64::NAN);
}

fn media_get_time_ranges<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_none() {
        return;
    }
    let tr = make_empty_time_ranges(scope);
    rv.set(tr.into());
}

fn media_get_paused<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let paused = with_media_state(scope, |s| s.elements.get(&id).is_none_or(|e| e.paused));
    rv.set_bool(paused);
}

fn media_get_ended<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ended = with_media_state(scope, |s| s.elements.get(&id).is_some_and(|e| e.ended));
    rv.set_bool(ended);
}

fn media_get_current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let t = with_media_state(scope, |s| {
        s.elements.get(&id).map(|e| e.current_time).unwrap_or(0.0)
    });
    rv.set_double(t);
}

fn media_set_current_time<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if !v.is_finite() {
        throw_type_error(scope, "The provided double value is non-finite.");
        return;
    }
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().current_time = v.max(0.0);
    });
}

fn media_get_playback_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let r = with_media_state(scope, |s| {
        s.elements.get(&id).map(|e| e.playback_rate).unwrap_or(1.0)
    });
    rv.set_double(r);
}

fn media_set_playback_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if !v.is_finite() {
        throw_type_error(scope, "The provided double value is non-finite.");
        return;
    }
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().playback_rate = v;
    });
}

fn media_get_default_playback_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let r = with_media_state(scope, |s| {
        s.elements
            .get(&id)
            .map(|e| e.default_playback_rate)
            .unwrap_or(1.0)
    });
    rv.set_double(r);
}

fn media_set_default_playback_rate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if !v.is_finite() {
        throw_type_error(scope, "The provided double value is non-finite.");
        return;
    }
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().default_playback_rate = v;
    });
}

fn media_get_volume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let vol = with_media_state(scope, |s| {
        s.elements.get(&id).map(|e| e.volume).unwrap_or(1.0)
    });
    rv.set_double(vol);
}

fn media_set_volume<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(v) = args.get(0).number_value(scope) else {
        return;
    };
    if !v.is_finite() {
        throw_type_error(scope, "The provided double value is non-finite.");
        return;
    }
    if !(0.0..=1.0).contains(&v) {
        throw_dom_exception(
            scope,
            "Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided is outside the range [0, 1].",
            "IndexSizeError",
        );
        return;
    }
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().volume = v;
    });
}

fn media_get_muted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let explicit = with_media_state(scope, |s| s.elements.get(&id).and_then(|e| e.muted));
    let muted = explicit
        .unwrap_or_else(|| with_dom(scope, |dom| has_attr(dom, id, "muted")).unwrap_or(false));
    rv.set_bool(muted);
}

fn media_set_muted<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let m = args.get(0).boolean_value(scope);
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().muted = Some(m);
    });
}

fn media_get_preserves_pitch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let p = with_media_state(scope, |s| {
        s.elements.get(&id).is_none_or(|e| e.preserves_pitch)
    });
    rv.set_bool(p);
}

fn media_set_preserves_pitch<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let p = args.get(0).boolean_value(scope);
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().preserves_pitch = p;
    });
}

fn media_play<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().paused = false;
    });
    let undef = v8::undefined(scope);
    if let Some(p) = make_resolved_promise(scope, undef.into()) {
        rv.set(p.into());
    }
}

fn media_pause<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    with_media_state_mut(scope, |s| {
        s.elements.entry(id).or_default().paused = true;
    });
}

fn media_load<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    with_media_state_mut(scope, |s| {
        let entry = s.elements.entry(id).or_default();
        entry.paused = true;
        entry.ended = false;
        entry.current_time = 0.0;
    });
}

/// Register native `HTMLMediaElement` (`HTMLElement` subclass).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlMediaElement)
        .inherit(InterfaceId::HtmlElement)
        .constant_u32("NETWORK_EMPTY", 0)
        .constant_u32("NETWORK_IDLE", 1)
        .constant_u32("NETWORK_LOADING", 2)
        .constant_u32("NETWORK_NO_SOURCE", 3)
        .constant_u32("HAVE_NOTHING", 0)
        .constant_u32("HAVE_METADATA", 1)
        .constant_u32("HAVE_CURRENT_DATA", 2)
        .constant_u32("HAVE_FUTURE_DATA", 3)
        .constant_u32("HAVE_ENOUGH_DATA", 4)
        .reflect_attrs(&[
            ReflectAttr::url("src"),
            ReflectAttr::nullable_str("crossOrigin", "crossorigin"),
            ReflectAttr::str("preload"),
            ReflectAttr::bool("autoplay"),
            ReflectAttr::bool("loop"),
            ReflectAttr::bool("controls"),
            ReflectAttr::token_list("controlsList", "controlslist"),
            ReflectAttr::bool_attr("defaultMuted", "muted"),
            ReflectAttr::bool_attr("disableRemotePlayback", "disableremoteplayback"),
        ])
        .getter("currentSrc", media_get_current_src)
        .getter_setter("srcObject", media_get_src_object, media_set_src_object)
        .getter("networkState", media_zero_u32)
        .getter("readyState", media_zero_u32)
        .getter("seeking", media_false_bool)
        .getter("duration", media_get_duration)
        .getter("error", media_null)
        .getter("buffered", media_get_time_ranges)
        .getter("played", media_get_time_ranges)
        .getter("seekable", media_get_time_ranges)
        .getter("paused", media_get_paused)
        .getter("ended", media_get_ended)
        .getter_setter(
            "currentTime",
            media_get_current_time,
            media_set_current_time,
        )
        .getter_setter(
            "playbackRate",
            media_get_playback_rate,
            media_set_playback_rate,
        )
        .getter_setter(
            "defaultPlaybackRate",
            media_get_default_playback_rate,
            media_set_default_playback_rate,
        )
        .getter_setter("volume", media_get_volume, media_set_volume)
        .getter_setter("muted", media_get_muted, media_set_muted)
        .getter_setter(
            "preservesPitch",
            media_get_preserves_pitch,
            media_set_preserves_pitch,
        )
        .method("canPlayType", media_can_play_type, 1)
        .method("play", media_play, 0)
        .method("pause", media_pause, 0)
        .method("load", media_load, 0)
        .finish();
}
