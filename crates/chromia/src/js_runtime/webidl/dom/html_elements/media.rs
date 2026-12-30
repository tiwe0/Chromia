//! Native V8 WHATWG `HTMLMediaElement` (`319`) base interface.
//!
//! Migrates Chrome-accurate `HTMLMediaElement.prototype.canPlayType` natively
//! out of `window_bootstrap.js` and keeps all playback/rVFC state as pure-POD
//! structs inside [`MediaModuleState`] (zero `v8::Global` GC cycles).

use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::reflect::resolve_reflected_url;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, delete_private, get_private, make_resolved_promise, set_private,
    throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, child_node_ids, get_attr, has_attr, with_dom,
};
use crate::js_runtime::webidl::dom::try_node_id;
use crate::js_runtime::webidl::media_rtc::{
    attach_media_source_to_element, attached_media_source_duration,
    detach_media_source_from_element, is_media_type_supported, lookup_media_source_url,
};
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
    pub current_src: String,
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
            current_src: String::new(),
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

fn lookup_ms_for_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    raw_url: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(ms) = lookup_media_source_url(scope, trimmed) {
        return Some(ms);
    }
    let resolved = resolve_reflected_url(scope, trimmed);
    if resolved != trimmed {
        return lookup_media_source_url(scope, &resolved);
    }
    None
}

/// WHATWG HTML §4.8.11.5 / W3C MSE §2.4.1 media resource selection for
/// `HTMLMediaElement`: detaches any previously attached `MediaSource` and
/// resolves `srcObject` → `src` attribute → child `<source>` elements.
fn run_media_resource_selection(
    scope: &mut v8::PinScope,
    media_el: v8::Local<v8::Object>,
    media_node_id: u32,
) {
    detach_media_source_from_element(scope, media_el, media_node_id);
    with_media_state_mut(scope, |s| {
        if let Some(entry) = s.elements.get_mut(&media_node_id) {
            entry.current_src.clear();
        }
    });

    // 1. `srcObject` takes precedence over `src` attribute and `<source>` children.
    if let Some(src_obj) = get_private(scope, media_el, PRIV_MEDIA_SRC_OBJ)
        && !src_obj.is_null_or_undefined()
    {
        if WebIdlStore::is_instance(scope, src_obj, InterfaceId::MediaSource)
            && let Ok(ms_obj) = v8::Local::<v8::Object>::try_from(src_obj)
        {
            let _ = attach_media_source_to_element(scope, media_el, media_node_id, ms_obj);
        }
        return;
    }

    // 2. `src` content attribute (suppresses `<source>` fallback when present).
    let attr_src = with_dom(scope, |dom| get_attr(dom, media_node_id, "src")).flatten();
    if let Some(raw_src) = attr_src {
        let trimmed = raw_src.trim();
        if !trimmed.is_empty()
            && let Some(ms_obj) = lookup_ms_for_url(scope, trimmed)
        {
            let _ = attach_media_source_to_element(scope, media_el, media_node_id, ms_obj);
        }
        return;
    }

    // 3. Direct child `<source>` elements in tree order.
    let candidates: Vec<(String, Option<String>)> = with_dom(scope, |dom| {
        let mut out = Vec::new();
        for cid in child_node_ids(dom, media_node_id) {
            if let Some(el) = dom.get(NodeId::from_raw(cid)).and_then(|n| n.as_element())
                && matches!(el.name.ns.as_deref(), None | Some(HTML_NS))
                && el.name.local.eq_ignore_ascii_case("source")
                && let Some(src) = get_attr(dom, cid, "src")
            {
                let trimmed = src.trim().to_string();
                if !trimmed.is_empty() {
                    out.push((trimmed, get_attr(dom, cid, "type")));
                }
            }
        }
        out
    })
    .unwrap_or_default();

    for (src, type_attr) in candidates {
        if let Some(t) = type_attr.as_deref()
            && !t.trim().is_empty()
            && !is_media_type_supported(t)
        {
            continue;
        }
        if let Some(ms_obj) = lookup_ms_for_url(scope, &src)
            && attach_media_source_to_element(scope, media_el, media_node_id, ms_obj)
        {
            let resolved = resolve_reflected_url(scope, &src);
            with_media_state_mut(scope, |s| {
                s.elements.entry(media_node_id).or_default().current_src = resolved;
            });
            break;
        }
    }
}

/// Hook invoked by `Element.setAttribute` / `removeAttribute` when the `"src"`
/// attribute changes. Fast no-op for non-`HTMLMediaElement` nodes.
pub(crate) fn notify_media_src_changed(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
) {
    if !WebIdlStore::is_instance(scope, el.into(), InterfaceId::HtmlMediaElement) {
        return;
    }
    run_media_resource_selection(scope, el, node_id);
}

fn media_get_current_src<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    if get_private(scope, this, PRIV_MEDIA_SRC_OBJ).is_some_and(|v| !v.is_null_or_undefined()) {
        if let Some(s) = v8_str(scope, "") {
            rv.set(s.into());
        }
        return;
    }
    let raw = with_dom(scope, |dom| get_attr(dom, id, "src"))
        .flatten()
        .unwrap_or_default();
    let resolved = if !raw.trim().is_empty() {
        resolve_reflected_url(scope, &raw)
    } else {
        with_media_state(scope, |s| {
            s.elements
                .get(&id)
                .map(|e| e.current_src.clone())
                .unwrap_or_default()
        })
    };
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
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let val = args.get(0);
    if val.is_null_or_undefined() {
        delete_private(scope, this, PRIV_MEDIA_SRC_OBJ);
        run_media_resource_selection(scope, this, id);
    } else if val.is_object() {
        set_private(scope, this, PRIV_MEDIA_SRC_OBJ, val);
        run_media_resource_selection(scope, this, id);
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
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let d = attached_media_source_duration(scope, args.this()).unwrap_or(f64::NAN);
    rv.set_double(d);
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
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    with_media_state_mut(scope, |s| {
        let entry = s.elements.entry(id).or_default();
        entry.paused = true;
        entry.ended = false;
        entry.current_time = 0.0;
    });
    run_media_resource_selection(scope, this, id);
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
