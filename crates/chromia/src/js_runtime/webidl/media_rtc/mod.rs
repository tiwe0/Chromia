//! Wave 7 native WebIDL Fonts, Media & WebRTC interfaces (`InterfaceId 200..=236`
//! plus legacy Window aliases `webkitMediaStream` and `webkitRTCPeerConnection`).
//!
//! Covers:
//! - Fonts (`200..=202`): `FontFace`, `FontFaceSet` (`[NoInterfaceObject]`),
//!   `FontFaceSetLoadEvent`, plus `Document.prototype.fonts` / Worker `self.fonts`.
//! - Media (`203..=219`): `MediaSource`, `MediaSourceHandle`, `SourceBuffer`,
//!   `SourceBufferList`, `MediaCapabilities`, `MediaStream` (+ `webkitMediaStream`),
//!   `MediaStreamTrack`, `MediaStreamEvent`, `MediaRecorder`, `BlobEvent`,
//!   `MediaSession`, `MediaMetadata`, `MediaDevices` (`[SecureContext]`),
//!   `MediaDeviceInfo` (`[SecureContext]`), `InputDeviceInfo` (NOT
//!   `[SecureContext]`), `TimeRanges`, `MediaError`.
//! - WebRTC (`220..=236`): `RTCDataChannel` (`[Exposed=(Window,Worker)]`),
//!   `RTCPeerConnection` (+ `webkitRTCPeerConnection`), `RTCSessionDescription`,
//!   `RTCIceCandidate`, `RTCPeerConnectionIceEvent`, `RTCDataChannelEvent`,
//!   `RTCTrackEvent`, `RTCRtpSender`, `RTCRtpReceiver`, `RTCRtpTransceiver`,
//!   `RTCStatsReport`, `RTCError`, `RTCErrorEvent`, `RTCSctpTransport`,
//!   `RTCDtlsTransport`, `RTCIceTransport`, `RTCCertificate`.

mod font_face;
mod font_face_set;
mod media_capabilities;
mod media_devices;
mod media_recorder;
mod media_session;
mod media_source;
mod media_stream;
mod media_stream_track;
mod rtc_data_channel;
mod rtc_desc_ice;
mod rtc_events_stats;
mod rtc_peer;
mod rtc_peer_members;
mod rtc_rtp;
mod rtc_transports;
mod shared;

use deno_core::v8;

use crate::js_runtime::webidl::builder::{define_on_global, delete_private, get_prop, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use shared::{define_getter_prop, is_gecko_ua, is_worker_realm, read_is_secure_context};

fn nav_get_media_devices<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(obj) = media_devices::get_or_create_media_devices(scope) {
        rv.set(obj.into());
    }
}

fn nav_get_media_session<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(obj) = media_session::get_or_create_media_session(scope) {
        rv.set(obj.into());
    }
}

fn nav_get_media_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(obj) = media_capabilities::get_or_create_media_capabilities(scope) {
        rv.set(obj.into());
    }
}

fn find_navigator_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, ctor_name)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    get_prop(scope, ctor, "prototype").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn clear_own_navigator_prop(scope: &mut v8::PinScope, prop_name: &str) {
    let global = scope.get_current_context().global(scope);
    if let Some(nav_obj) =
        get_prop(scope, global, "navigator").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(k) = v8_str(scope, prop_name) {
            let _ = nav_obj.delete(scope, k.into());
        }
    }
}

fn attach_navigator_accessors(scope: &mut v8::PinScope, is_worker: bool) {
    let nav_ctor = if is_worker {
        "WorkerNavigator"
    } else {
        "Navigator"
    };
    let Some(proto) = find_navigator_proto(scope, nav_ctor) else {
        return;
    };
    if !is_worker {
        clear_own_navigator_prop(scope, "mediaSession");
        define_getter_prop(
            scope,
            proto,
            "mediaSession",
            "get mediaSession",
            nav_get_media_session,
        );
        if read_is_secure_context(scope) {
            clear_own_navigator_prop(scope, "mediaDevices");
            define_getter_prop(
                scope,
                proto,
                "mediaDevices",
                "get mediaDevices",
                nav_get_media_devices,
            );
        }
    }
    clear_own_navigator_prop(scope, "mediaCapabilities");
    if is_gecko_ua(scope) {
        if let Some(k) = v8_str(scope, "mediaCapabilities") {
            let _ = proto.delete(scope, k.into());
        }
    } else {
        define_getter_prop(
            scope,
            proto,
            "mediaCapabilities",
            "get mediaCapabilities",
            nav_get_media_capabilities,
        );
    }
}

fn bind_hook_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(target) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let tag = args.data().uint32_value(scope).unwrap_or(0);
    match tag {
        0 => {
            if read_is_secure_context(scope) {
                define_getter_prop(
                    scope,
                    target,
                    "mediaDevices",
                    "get mediaDevices",
                    nav_get_media_devices,
                );
            }
        }
        1 => define_getter_prop(
            scope,
            target,
            "mediaSession",
            "get mediaSession",
            nav_get_media_session,
        ),
        2 => {
            if !is_gecko_ua(scope) {
                define_getter_prop(
                    scope,
                    target,
                    "mediaCapabilities",
                    "get mediaCapabilities",
                    nav_get_media_capabilities,
                );
            }
        }
        _ => {}
    }
}

fn install_one_hook(
    scope: &mut v8::PinScope,
    get_name: &str,
    bind_name: &str,
    tag: u32,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    if let Some(f) = v8::Function::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        define_on_global(scope, get_name, f.into());
    }
    let tag_val = v8::Integer::new_from_unsigned(scope, tag);
    if let Some(bf) = v8::Function::builder(bind_hook_cb)
        .length(1)
        .data(tag_val.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        define_on_global(scope, bind_name, bf.into());
    }
}

fn install_transient_hooks(scope: &mut v8::PinScope, is_worker: bool) {
    if !is_worker {
        install_one_hook(
            scope,
            "__bo_get_media_devices",
            "__bo_bind_media_devices",
            0,
            nav_get_media_devices,
        );
        install_one_hook(
            scope,
            "__bo_get_media_session",
            "__bo_bind_media_session",
            1,
            nav_get_media_session,
        );
    }
    install_one_hook(
        scope,
        "__bo_get_media_capabilities",
        "__bo_bind_media_capabilities",
        2,
        nav_get_media_capabilities,
    );
}

fn media_rtc_context_hook(scope: &mut v8::PinScope) {
    let is_worker = is_worker_realm(scope);
    font_face_set::context_hook(scope, is_worker);
    if !is_worker {
        media_stream::install_window_aliases(scope);
        rtc_peer::install_window_aliases(scope);
        rtc_events_stats::context_hook(scope);
    }
}

/// Install all Wave 7 Fonts, Media & WebRTC interfaces (`InterfaceId 200..=236`)
/// and legacy Window aliases (`webkitMediaStream`, `webkitRTCPeerConnection`)
/// into the current V8 context.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    font_face::install(scope, is_worker);
    font_face_set::install(scope);
    media_source::install(scope);
    media_capabilities::install(scope);
    rtc_data_channel::install(scope);

    if !is_worker {
        media_stream::install(scope);
        media_stream_track::install(scope);
        media_recorder::install(scope);
        media_session::install(scope);
        media_devices::install(scope);
        rtc_desc_ice::install(scope);
        rtc_events_stats::install(scope);
        rtc_rtp::install(scope);
        rtc_transports::install(scope);
        rtc_peer::install(scope);
    }

    font_face_set::install_fonts_accessors(scope, is_worker);
    install_transient_hooks(scope, is_worker);
    WebIdlStore::register_context_hook(scope, media_rtc_context_hook);
}

/// Wire `Document.prototype.fonts`, `Navigator.prototype.{mediaDevices,
/// mediaSession, mediaCapabilities}`, and `WorkerNavigator.prototype.mediaCapabilities`
/// after `BOOTSTRAP_JS` & `cleanup_bootstrap.js` finish.
pub fn install_post_bootstrap(scope: &mut v8::PinScope) {
    let is_worker = is_worker_realm(scope);
    font_face_set::install_fonts_accessors(scope, is_worker);
    attach_navigator_accessors(scope, is_worker);
    // Clean up transient bootstrap hook names from `globalThis`.
    let global = scope.get_current_context().global(scope);
    for name in [
        "__bo_get_media_devices",
        "__bo_bind_media_devices",
        "__bo_get_media_session",
        "__bo_bind_media_session",
        "__bo_get_media_capabilities",
        "__bo_bind_media_capabilities",
    ] {
        if let Some(k) = v8_str(scope, name) {
            let _ = global.delete(scope, k.into());
        }
    }
}

/// Apply Chrome-148-accurate `[SecureContext]` gating for Window-only
/// `MediaDevices`, `MediaDeviceInfo`, and `Navigator.prototype.mediaDevices`
/// (preserving `InputDeviceInfo` even on insecure origins per Chrome 148).
pub fn apply_secure_context(scope: &mut v8::PinScope, is_secure: bool) {
    if is_worker_realm(scope) {
        return;
    }
    let global = scope.get_current_context().global(scope);
    if is_secure {
        for id in [InterfaceId::MediaDevices, InterfaceId::MediaDeviceInfo] {
            if let Some(ctor) = WebIdlStore::get_constructor(scope, id) {
                define_on_global(scope, id.name(), ctor.into());
            }
        }
        if let Some(nav_proto) = find_navigator_proto(scope, "Navigator") {
            clear_own_navigator_prop(scope, "mediaDevices");
            define_getter_prop(
                scope,
                nav_proto,
                "mediaDevices",
                "get mediaDevices",
                nav_get_media_devices,
            );
        }
    } else {
        for name in ["MediaDevices", "MediaDeviceInfo"] {
            if let Some(k) = v8_str(scope, name) {
                let _ = global.delete(scope, k.into());
            }
        }
        clear_own_navigator_prop(scope, "mediaDevices");
        if let Some(nav_proto) = find_navigator_proto(scope, "Navigator") {
            if let Some(k) = v8_str(scope, "mediaDevices") {
                let _ = nav_proto.delete(scope, k.into());
            }
        }
    }
}

/// Clear cached realm singletons (`FontFaceSet`, `MediaDevices`, `MediaSession`,
/// `MediaCapabilities`) and re-sync Navigator accessors on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, font_face_set::PRIV_REALM_FONTS);
    delete_private(scope, global, media_devices::PRIV_NAV_MEDIA_DEVICES);
    delete_private(scope, global, media_session::PRIV_NAV_MEDIA_SESSION);
    delete_private(scope, global, media_capabilities::PRIV_NAV_MEDIA_CAPS);
    let is_worker = is_worker_realm(scope);
    attach_navigator_accessors(scope, is_worker);
    if !is_worker {
        apply_secure_context(scope, read_is_secure_context(scope));
    }
}
