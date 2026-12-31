//! Shared helpers for Wave 7 native Fonts, Media & WebRTC interfaces:
//! `StealthState` queries, cycle-free `v8::Private` event handlers, Promise
//! rejection builders, UUIDv4 generator, Chrome 148 codec support tables, and
//! RTP capabilities.

use deno_core::{JsRuntime, v8};
use rand::RngExt as _;

use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_rejected_promise, set_private, v8_str,
};
use crate::js_runtime::webidl::dom_exception::new_dom_exception;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::profile::MediaDeviceInfo as ProfileMediaDevice;

/// Read `StealthState.profile.os_name` directly from `OpState` (default `"Linux"`).
pub(super) fn read_os_name(scope: &v8::PinScope) -> String {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(|p| p.os_name.clone())
        .unwrap_or_else(|| "Linux".to_string())
}

/// Read `StealthState.profile.user_agent` directly from `OpState`.
pub(super) fn read_user_agent(scope: &v8::PinScope) -> String {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(|p| p.user_agent.clone())
        .unwrap_or_default()
}

/// Returns `true` when the active stealth profile models a Gecko/Firefox UA.
pub(super) fn is_gecko_ua(scope: &v8::PinScope) -> bool {
    let ua = read_user_agent(scope);
    ua.contains("Firefox/") || ua.contains("Gecko/20100101")
}

/// Read `StealthState.profile.media_devices` directly from `OpState`.
pub(super) fn read_profile_media_devices(scope: &v8::PinScope) -> Vec<ProfileMediaDevice> {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .and_then(|s| s.profile.as_ref())
        .map(|p| p.media_devices.clone())
        .unwrap_or_default()
}

/// Read `StealthState.is_secure_context` from `OpState` (default `true` for raw
/// unit runtimes without `StealthState`).
pub(super) fn read_is_secure_context(scope: &v8::PinScope) -> bool {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let borrowed = op_state_rc.borrow();
    borrowed
        .try_borrow::<StealthState>()
        .is_none_or(|s| s.is_secure_context)
}

/// Returns `true` when the current isolate is a Worker realm (where Window-only
/// `InterfaceId::Document` is not registered).
pub(super) fn is_worker_realm(scope: &v8::PinScope) -> bool {
    WebIdlStore::get_template(scope, InterfaceId::Document).is_none()
        && WebIdlStore::get_template(scope, InterfaceId::RtcPeerConnection).is_none()
}

/// Read an IDL `EventHandler` from `v8::Private` on `this` (`null` when unset).
pub(super) fn get_event_handler<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    priv_key: &str,
) -> v8::Local<'s, v8::Value> {
    if let Some(v) = get_private(scope, this, priv_key)
        && v.is_function()
    {
        return v;
    }
    v8::null(scope).into()
}

/// Write an IDL `EventHandler` into `v8::Private` on `this` (non-functions clear).
pub(super) fn set_event_handler(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    priv_key: &str,
    val: v8::Local<v8::Value>,
) {
    if val.is_function() {
        set_private(scope, this, priv_key, val);
    } else {
        delete_private(scope, this, priv_key);
    }
}

/// Create a rejected `Promise` carrying a V8 `TypeError(msg)`.
pub(super) fn make_rejected_type_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let s = v8_str(scope, msg)?;
    let err = v8::Exception::type_error(scope, s);
    make_rejected_promise(scope, err)
}

/// Create a rejected `Promise` carrying a native `DOMException(msg, name)`.
pub(super) fn make_rejected_dom_error<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    msg: &str,
    name: &str,
) -> Option<v8::Local<'s, v8::Promise>> {
    let reason: v8::Local<v8::Value> = new_dom_exception(scope, msg, name)
        .map(Into::into)
        .or_else(|| v8_str(scope, msg).map(|s| v8::Exception::error(scope, s)))?;
    make_rejected_promise(scope, reason)
}

/// Define a `{ enumerable: true, configurable: true, get }` accessor property on
/// `target` with Chrome's canonical getter name (`"get <name>"`).
pub(super) fn define_getter_prop(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    prop_name: &str,
    getter_name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter) = v8::Function::builder(cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gname) = v8_str(scope, getter_name) {
        getter.set_name(gname);
    }
    let Some(key) = v8_str(scope, prop_name) else {
        return;
    };
    let mut desc =
        v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
    desc.set_enumerable(true);
    desc.set_configurable(true);
    let _ = target.define_property(scope, key.into(), &desc);
}

/// Generate a random RFC 4122 UUIDv4 string (used for `MediaStream.id`,
/// `MediaStreamTrack.id`, and privacy-preserving `<uuid>.local` mDNS ICE hosts).
pub(super) fn generate_uuid_v4() -> String {
    let mut b = [0u8; 16];
    rand::rng().fill(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

/// Schedule a lightweight native V8 microtask with GC-traced `data`.
pub(super) fn schedule_microtask(
    scope: &mut v8::PinScope,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    data: v8::Local<v8::Value>,
) {
    if let Some(func) = v8::Function::builder(cb)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(func);
    }
}

/// Chrome 148 MIME + codec support predicate shared by
/// `MediaSource.isTypeSupported` and `MediaRecorder.isTypeSupported`.
pub(crate) fn is_media_type_supported(raw: &str) -> bool {
    const EXACT_OR_BASE: &[&str] = &[
        "video/mp4",
        "video/webm",
        "audio/mp4",
        "audio/webm",
        "audio/x-m4a",
        "audio/aac",
        "audio/acc",
        "audio/mpeg",
        "audio/ogg",
        "audio/wav",
        "audio/flac",
        "audio/mp3",
        "audio/x-wav",
    ];
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let base = trimmed
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    EXACT_OR_BASE.contains(&base.as_str())
}

/// Chrome 160 `HTMLMediaElement.prototype.canPlayType` classifier supporting
/// H.264/AVC, VP8, VP9, AV1 (`av01.*`), Opus, Vorbis, AAC/MP4A, FLAC, MP3, WAV.
pub(crate) fn can_play_media_type(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "";
    }
    let mut parts = trimmed.split(';');
    let base = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let mut codecs_param: Option<String> = None;
    for param in parts {
        let p = param.trim();
        if let Some((k, v)) = p.split_once('=')
            && k.trim().eq_ignore_ascii_case("codecs")
        {
            let clean = v.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            codecs_param = Some(clean.to_string());
        }
    }

    if let Some(codecs_str) = codecs_param {
        let codecs: Vec<String> = codecs_str
            .split(',')
            .map(|c| c.trim().to_ascii_lowercase())
            .filter(|c| !c.is_empty())
            .collect();
        if codecs.is_empty() {
            return "";
        }
        let all_supported = codecs.iter().all(|c| match base.as_str() {
            "video/mp4" => {
                c.starts_with("avc1.")
                    || c.starts_with("avc3.")
                    || c.starts_with("av01.")
                    || c.starts_with("vp09.")
                    || c.starts_with("mp4v.")
                    || c.starts_with("mp4a.")
                    || matches!(c.as_str(), "opus" | "flac" | "ac-3" | "ec-3")
            }
            "video/webm" => {
                matches!(c.as_str(), "vp8" | "vp9" | "vorbis" | "opus")
                    || c.starts_with("vp09.")
                    || c.starts_with("av01.")
            }
            "audio/mp4" => c.starts_with("mp4a.") || matches!(c.as_str(), "opus" | "flac"),
            "audio/webm" => matches!(c.as_str(), "opus" | "vorbis"),
            "audio/ogg" => matches!(c.as_str(), "vorbis" | "opus" | "flac"),
            "audio/wav" | "audio/x-wav" => c == "1",
            _ => false,
        });
        return if all_supported { "probably" } else { "" };
    }

    match base.as_str() {
        "audio/mpeg" | "audio/flac" | "audio/aac" | "audio/acc" | "audio/mp3" => "probably",
        "video/mp4" | "video/webm" | "audio/mp4" | "audio/webm" | "audio/ogg" | "audio/wav"
        | "audio/x-m4a" | "audio/x-wav" => "maybe",
        _ => "",
    }
}

/// Build Chrome 148 `RTCRtpCapabilities` for `RTCRtpSender.getCapabilities` and
/// `RTCRtpReceiver.getCapabilities`. Returns `null` for kinds other than
/// `"audio"` or `"video"` per W3C WebRTC §5.2.
pub(super) fn build_rtp_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    kind: &str,
) -> v8::Local<'s, v8::Value> {
    if kind != "audio" && kind != "video" {
        return v8::null(scope).into();
    }
    let out = v8::Object::new(scope);
    let codecs = v8::Array::new(scope, 3);
    let specs: &[(&str, u32, Option<u32>, Option<&str>)] = if kind == "audio" {
        &[
            (
                "audio/opus",
                48_000,
                Some(2),
                Some("minptime=10;useinbandfec=1"),
            ),
            ("audio/PCMU", 8_000, Some(1), None),
            ("audio/PCMA", 8_000, Some(1), None),
        ]
    } else {
        &[
            ("video/VP8", 90_000, None, None),
            ("video/VP9", 90_000, None, Some("profile-id=0")),
            (
                "video/H264",
                90_000,
                None,
                Some("level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"),
            ),
        ]
    };
    for (i, (mime, rate, channels, fmtp)) in specs.iter().enumerate() {
        let obj = v8::Object::new(scope);
        if let (Some(k), Some(v)) = (v8_str(scope, "mimeType"), v8_str(scope, mime)) {
            let _ = obj.create_data_property(scope, k.into(), v.into());
        }
        if let Some(k) = v8_str(scope, "clockRate") {
            let v = v8::Integer::new_from_unsigned(scope, *rate);
            let _ = obj.create_data_property(scope, k.into(), v.into());
        }
        if let Some(ch) = channels
            && let Some(k) = v8_str(scope, "channels")
        {
            let v = v8::Integer::new_from_unsigned(scope, *ch);
            let _ = obj.create_data_property(scope, k.into(), v.into());
        }
        if let Some(line) = fmtp
            && let (Some(k), Some(v)) = (v8_str(scope, "sdpFmtpLine"), v8_str(scope, line))
        {
            let _ = obj.create_data_property(scope, k.into(), v.into());
        }
        codecs.set_index(scope, i as u32, obj.into());
    }
    let header_exts = v8::Array::new(scope, 0);
    if let Some(k) = v8_str(scope, "codecs") {
        let _ = out.create_data_property(scope, k.into(), codecs.into());
    }
    if let Some(k) = v8_str(scope, "headerExtensions") {
        let _ = out.create_data_property(scope, k.into(), header_exts.into());
    }
    out.into()
}
