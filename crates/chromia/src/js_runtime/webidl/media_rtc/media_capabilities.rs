//! Native V8 `MediaCapabilities` (`207`, `[Exposed=(Window,Worker)]`) with
//! Chrome 148 codec support table and Gecko-UA navigator gating.

use deno_core::v8;

use super::shared::make_rejected_type_error;
use crate::js_runtime::webidl::builder::{
    get_private, make_rejected_promise, make_resolved_promise, set_private, try_get_opt_string,
    try_get_prop, v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const PRIV_NAV_MEDIA_CAPS: &str = "__bo_nav_media_capabilities__";

struct MediaCapabilitiesState;

const CAP_SUPPORTED_PREFIXES: &[&str] = &[
    "video/mp4",
    "video/webm",
    "video/h264",
    "video/h265",
    "video/hevc",
    "video/avc",
    "video/vp8",
    "video/vp9",
    "video/av1",
    "video/avs3",
    "audio/mp4",
    "audio/webm",
    "audio/aac",
    "audio/mpeg",
    "audio/opus",
    "audio/vorbis",
    "audio/flac",
    "audio/wav",
    "audio/ogg",
    "application/x-mpegurl",
];

fn supports_cap_content_type(ct: &str) -> bool {
    let lower = ct.trim().to_ascii_lowercase();
    !lower.is_empty() && CAP_SUPPORTED_PREFIXES.iter().any(|p| lower.starts_with(p))
}

fn mc_query_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    is_decoding: bool,
) {
    let fn_name = if is_decoding {
        "decodingInfo"
    } else {
        "encodingInfo"
    };
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::MediaCapabilities) {
        if let Some(p) = make_rejected_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    let cfg_val = args.get(0);
    let Ok(cfg_obj) = v8::Local::<v8::Object>::try_from(cfg_val) else {
        if let Some(p) = make_rejected_type_error(
            scope,
            &format!(
                "Failed to execute '{fn_name}' on 'MediaCapabilities': 1 argument required, must be an object."
            ),
        ) {
            rv.set(p.into());
        }
        return;
    };

    let type_str = {
        v8::tc_scope!(let tc, scope);
        let res = try_get_opt_string(tc, cfg_obj, "type");
        if tc.has_caught() {
            if let Some(exc) = tc.exception() {
                if let Some(p) = make_rejected_promise(tc, exc) {
                    rv.set(p.into());
                }
            }
            return;
        }
        res.ok().flatten().unwrap_or_default()
    };

    let valid_type = if is_decoding {
        matches!(type_str.as_str(), "file" | "media-source" | "webrtc")
    } else {
        matches!(type_str.as_str(), "record" | "webrtc")
    };
    if !valid_type {
        let enum_name = if is_decoding {
            "MediaDecodingType"
        } else {
            "MediaEncodingType"
        };
        if let Some(p) = make_rejected_type_error(
            scope,
            &format!(
                "Failed to execute '{fn_name}' on 'MediaCapabilities': The provided value '{type_str}' is not a valid enum value of type {enum_name}."
            ),
        ) {
            rv.set(p.into());
        }
        return;
    }

    let supported = {
        v8::tc_scope!(let tc, scope);
        let mut ok = true;
        for sub in ["audio", "video"] {
            let sub_res = try_get_prop(tc, cfg_obj, sub);
            if tc.has_caught() {
                if let Some(exc) = tc.exception() {
                    if let Some(p) = make_rejected_promise(tc, exc) {
                        rv.set(p.into());
                    }
                }
                return;
            }
            if let Ok(sub_val) = sub_res {
                if let Ok(sub_obj) = v8::Local::<v8::Object>::try_from(sub_val) {
                    let ct_res = try_get_opt_string(tc, sub_obj, "contentType");
                    if tc.has_caught() {
                        if let Some(exc) = tc.exception() {
                            if let Some(p) = make_rejected_promise(tc, exc) {
                                rv.set(p.into());
                            }
                        }
                        return;
                    }
                    let ct = ct_res.ok().flatten().unwrap_or_default();
                    if !supports_cap_content_type(&ct) {
                        ok = false;
                    }
                }
            }
        }
        ok
    };

    let info = v8::Object::new(scope);
    let b_val = v8::Boolean::new(scope, supported);
    for key in ["supported", "smooth", "powerEfficient"] {
        if let Some(k) = v8_str(scope, key) {
            let _ = info.create_data_property(scope, k.into(), b_val.into());
        }
    }
    if let Some(k) = v8_str(scope, "configuration") {
        let _ = info.create_data_property(scope, k.into(), cfg_val);
    }
    if let Some(p) = make_resolved_promise(scope, info.into()) {
        rv.set(p.into());
    }
}

fn mc_decoding_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mc_query_info(scope, args, rv, true);
}

fn mc_encoding_info<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    mc_query_info(scope, args, rv, false);
}

/// Get or lazily construct the realm's singleton `MediaCapabilities` instance.
pub(super) fn get_or_create_media_capabilities<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_NAV_MEDIA_CAPS) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::MediaCapabilities) {
                return Some(obj);
            }
        }
    }
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::MediaCapabilities,
        MediaCapabilitiesState,
    )?;
    set_private(scope, global, PRIV_NAV_MEDIA_CAPS, obj.into());
    Some(obj)
}

/// Register native `MediaCapabilities` (`[Exposed=(Window,Worker)]`).
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MediaCapabilities)
        .method_unchecked("decodingInfo", mc_decoding_info, 1)
        .method_unchecked("encodingInfo", mc_encoding_info, 1)
        .finish();
}
