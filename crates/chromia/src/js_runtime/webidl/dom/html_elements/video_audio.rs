//! Native V8 WHATWG `HTMLVideoElement` (`320`), `HTMLAudioElement` (`321`),
//! Gecko-UA-gated `requestVideoFrameCallback` / `cancelVideoFrameCallback`, and
//! the named `Audio(src?)` constructor.

use super::media::{media_zero_u32, with_media_state_mut};
use crate::dom::node::QualName;
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    define_on_global, get_prop, require_construct_call, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder, ReflectAttr,
};
use crate::js_runtime::webidl::dom::arena_ops::{with_dom_mut, HTML_NS};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::{try_node_id, wrap_node, DomNodeState};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};

fn is_gecko_ua(scope: &v8::PinScope) -> bool {
    let op_state = JsRuntime::op_state_from(scope);
    let borrowed = op_state.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .is_some_and(|p| {
            p.user_agent.contains("Firefox/") || p.user_agent.contains("Gecko/20100101")
        })
}

// ---------------------------------------------------------------------------
// HTMLVideoElement callbacks (rVFC + playback quality)
// ---------------------------------------------------------------------------

fn rvfc_timer_fire<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(cb_val) = payload.get_index(scope, 0) else {
        return;
    };
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    let rvfc_id = payload
        .get_index(scope, 1)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    with_media_state_mut(scope, |s| {
        s.pending_rvfc.remove(&rvfc_id);
    });

    let now_ms = {
        let global = scope.get_current_context().global(scope);
        v8::tc_scope!(let tc, scope);
        get_prop(tc, global, "performance")
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            .and_then(|p| {
                let f = v8::Local::<v8::Function>::try_from(get_prop(tc, p, "now")?).ok()?;
                f.call(tc, p.into(), &[])?.number_value(tc)
            })
            .unwrap_or(0.0)
    };

    let meta = v8::Object::new(scope);
    let fields: &[(&str, f64)] = &[
        ("presentationTime", now_ms),
        ("expectedDisplayTime", now_ms + 16.67),
        ("width", 0.0),
        ("height", 0.0),
        ("mediaTime", 0.0),
        ("presentedFrames", 0.0),
        ("processingDuration", 0.0),
    ];
    for &(k, v) in fields {
        if let Some(ks) = v8_str(scope, k) {
            let nv = v8::Number::new(scope, v);
            let _ = meta.set(scope, ks.into(), nv.into());
        }
    }
    let now_val = v8::Number::new(scope, now_ms);
    let recv = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    let _ = cb_fn.call(tc, recv, &[now_val.into(), meta.into()]);
}

fn video_request_vfc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_none() {
        return;
    }
    if args.length() < 1 || !args.get(0).is_function() {
        throw_type_error(
            scope,
            "Failed to execute 'requestVideoFrameCallback' on 'HTMLVideoElement': The callback provided as parameter 1 is not a function.",
        );
        return;
    }
    let id = with_media_state_mut(scope, |s| {
        s.next_rvfc_id = s.next_rvfc_id.wrapping_add(1).max(1);
        s.next_rvfc_id
    });
    let payload = v8::Array::new(scope, 2);
    payload.set_index(scope, 0, args.get(0));
    let id_v = v8::Integer::new_from_unsigned(scope, id);
    payload.set_index(scope, 1, id_v.into());
    let Some(fire_fn) = v8::Function::builder(rvfc_timer_fire)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    if let Some(st_fn) = get_prop(scope, global, "setTimeout")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let delay = v8::Integer::new(scope, 16);
        if let Some(handle_val) = st_fn.call(scope, global.into(), &[fire_fn.into(), delay.into()])
        {
            if let Some(handle) = handle_val.int32_value(scope) {
                with_media_state_mut(scope, |s| {
                    s.pending_rvfc.insert(id, handle);
                });
            }
        }
    }
    rv.set_uint32(id);
}

fn video_cancel_vfc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_none() {
        return;
    }
    let Some(id) = args.get(0).uint32_value(scope) else {
        return;
    };
    let handle = with_media_state_mut(scope, |s| s.pending_rvfc.remove(&id));
    if let Some(h) = handle {
        let global = scope.get_current_context().global(scope);
        if let Some(ct_fn) = get_prop(scope, global, "clearTimeout")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let hv = v8::Integer::new(scope, h);
            let _ = ct_fn.call(scope, global.into(), &[hv.into()]);
        }
    }
}

fn video_get_playback_quality<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_none() {
        return;
    }
    let obj = v8::Object::new(scope);
    for &(k, v) in &[
        ("creationTime", 0.0),
        ("totalVideoFrames", 0.0),
        ("droppedVideoFrames", 0.0),
        ("corruptedVideoFrames", 0.0),
    ] {
        if let Some(ks) = v8_str(scope, k) {
            let nv = v8::Number::new(scope, v);
            let _ = obj.set(scope, ks.into(), nv.into());
        }
    }
    rv.set(obj.into());
}

// ---------------------------------------------------------------------------
// Named Constructor `Audio(src?)`
// ---------------------------------------------------------------------------

fn audio_named_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "Audio") {
        return;
    }
    let src = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    let Some(el_id) = with_dom_mut(scope, |dom| {
        dom.create_element(QualName::with_ns(HTML_NS, "audio"), Vec::new())
            .to_raw()
    }) else {
        return;
    };
    let el = if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::HtmlAudioElement,
        DomNodeState { node_id: el_id },
    ) {
        crate::js_runtime::webidl::dom::wrapper::cache_wrapper(scope, el_id, obj);
        obj
    } else if let Some(obj) = wrap_node(scope, el_id) {
        obj
    } else {
        return;
    };
    set_attribute_internal(scope, el, el_id, "preload", "auto".to_string());
    if let Some(s) = src {
        set_attribute_internal(scope, el, el_id, "src", s);
    }
    rv.set(el.into());
}

/// Install the named `Audio` constructor in the current Window context
/// (`Audio.prototype === HTMLAudioElement.prototype`, `Audio !== HTMLAudioElement`).
pub(super) fn install_audio_named_ctor(scope: &mut v8::PinScope) {
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::HtmlAudioElement) else {
        return;
    };
    let Some(ctor) = v8::Function::builder(audio_named_ctor)
        .length(0)
        .build(scope)
    else {
        return;
    };
    if let Some(name) = v8_str(scope, "Audio") {
        ctor.set_name(name);
    }
    if let Some(pk) = v8_str(scope, "prototype") {
        let _ = ctor.define_own_property(
            scope,
            pk.into(),
            proto.into(),
            v8::PropertyAttribute::READ_ONLY
                | v8::PropertyAttribute::DONT_ENUM
                | v8::PropertyAttribute::DONT_DELETE,
        );
    }
    define_on_global(scope, "Audio", ctor.into());
}

/// Register native `HTMLVideoElement`, `HTMLAudioElement`, and the `Audio`
/// named constructor context hook.
pub(super) fn install(scope: &mut v8::PinScope) {
    let gecko = is_gecko_ua(scope);
    let mut video = InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlVideoElement)
        .inherit(InterfaceId::HtmlMediaElement)
        .reflect_attrs(&[
            ReflectAttr::ulong("width", "width", 0),
            ReflectAttr::ulong("height", "height", 0),
            ReflectAttr::url("poster"),
            ReflectAttr::bool_attr("playsInline", "playsinline"),
            ReflectAttr::bool_attr("disablePictureInPicture", "disablepictureinpicture"),
        ])
        .getter("videoWidth", media_zero_u32)
        .getter("videoHeight", media_zero_u32)
        .getter("webkitDecodedFrameCount", media_zero_u32)
        .getter("webkitDroppedFrameCount", media_zero_u32)
        .method("getVideoPlaybackQuality", video_get_playback_quality, 0);
    if !gecko {
        video = video
            .method("requestVideoFrameCallback", video_request_vfc, 1)
            .method("cancelVideoFrameCallback", video_cancel_vfc, 1);
    }
    video.finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlAudioElement)
        .inherit(InterfaceId::HtmlMediaElement)
        .finish();

    install_audio_named_ctor(scope);
    WebIdlStore::register_context_hook(scope, install_audio_named_ctor);
}
