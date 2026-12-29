//! Native V8 implementation of `NavigatorUAData` (`InterfaceId::NavigatorUaData`
//! = `456`, `[Exposed=(Window,Worker)]`).
//!
//! Reads directly from `StealthState.profile` + `crate::stealth::ua_ch` so HTTP
//! `Sec-CH-UA*`, `window.navigator.userAgentData`, and
//! `WorkerNavigator.userAgentData` emit byte-identical brand strings, GREASE
//! versions, and permutation order.

use super::shared::{
    DEFAULT_USER_AGENT, collect_string_sequence, is_mobile_android, is_mobile_ios,
    reject_type_error, resolve_val, with_profile,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_rejected_promise, set_private, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::stealth::ua_ch::{BrandVersion, chrome_brand_version_lists, resolve_chrome_versions};
use deno_core::v8;

const PRIV_UA_CACHE_TAG: &str = "__bo_uadata_tag__";
const PRIV_UA_LOW_BRANDS: &str = "__bo_uadata_low_brands__";
const PRIV_UA_FULL_BRANDS: &str = "__bo_uadata_full_brands__";

struct UaDataState;

struct UaProfileSnapshot {
    major: u32,
    full_version: String,
    platform: String,
    platform_version: String,
    architecture: String,
    bitness: String,
    model: String,
    mobile: bool,
    wow64: bool,
    form_factors: Vec<&'static str>,
}

fn read_ua_snapshot(scope: &v8::PinScope) -> UaProfileSnapshot {
    let is_android = is_mobile_android(scope);
    let is_ios = is_mobile_ios(scope);
    let mobile = is_android || is_ios;
    with_profile(scope, |opt| {
        let Some(p) = opt else {
            let (major, full) = resolve_chrome_versions("", DEFAULT_USER_AGENT, false);
            return UaProfileSnapshot {
                major,
                full_version: full,
                platform: "Windows".to_string(),
                platform_version: "10.0.0".to_string(),
                architecture: "x86".to_string(),
                bitness: "64".to_string(),
                model: String::new(),
                mobile: false,
                wow64: false,
                form_factors: vec!["Desktop"],
            };
        };
        let (major, full) = resolve_chrome_versions(&p.browser_version, &p.user_agent, is_android);
        let platform = if p.os_name.is_empty() {
            "Windows".to_string()
        } else {
            p.os_name.clone()
        };
        let platform_version = if !p.platform_version.is_empty() {
            p.platform_version.clone()
        } else if platform == "Linux" {
            String::new()
        } else {
            let parts: Vec<&str> = p.os_version.split('.').filter(|s| !s.is_empty()).collect();
            match parts.len() {
                0 => String::new(),
                1 => format!("{}.0.0", parts[0]),
                2 => format!("{}.{}.0", parts[0], parts[1]),
                _ => p.os_version.clone(),
            }
        };
        UaProfileSnapshot {
            major,
            full_version: full,
            platform,
            platform_version,
            architecture: if p.cpu_architecture.is_empty() {
                "x86".to_string()
            } else {
                p.cpu_architecture.clone()
            },
            bitness: if p.cpu_bitness.is_empty() {
                "64".to_string()
            } else {
                p.cpu_bitness.clone()
            },
            model: p.ua_model.clone(),
            mobile,
            wow64: p.ua_wow64,
            form_factors: vec![if mobile { "Mobile" } else { "Desktop" }],
        }
    })
}

fn build_brands_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: &[BrandVersion],
    freeze: bool,
) -> Option<v8::Local<'s, v8::Array>> {
    let arr = v8::Array::new(scope, list.len() as i32);
    let k_brand = v8_str(scope, "brand")?;
    let k_ver = v8_str(scope, "version")?;
    for (i, bv) in list.iter().enumerate() {
        let entry = v8::Object::new(scope);
        let b_val = v8_str(scope, &bv.brand)?;
        let v_val = v8_str(scope, &bv.version)?;
        let _ = entry.set(scope, k_brand.into(), b_val.into());
        let _ = entry.set(scope, k_ver.into(), v_val.into());
        if freeze {
            let _ = entry.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
        }
        arr.set_index(scope, i as u32, entry.into());
    }
    if freeze {
        let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    }
    Some(arr)
}

fn cached_brands<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    snap: &UaProfileSnapshot,
    full: bool,
) -> Option<v8::Local<'s, v8::Array>> {
    let tag = format!("{}:{}", snap.major, snap.full_version);
    let cached_tag = get_private(scope, this, PRIV_UA_CACHE_TAG)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope));
    if cached_tag.as_deref() != Some(tag.as_str()) {
        let (low_list, full_list) = chrome_brand_version_lists(snap.major, &snap.full_version);
        let low_arr = build_brands_array(scope, &low_list, true)?;
        let full_arr = build_brands_array(scope, &full_list, true)?;
        if let Some(t) = v8_str(scope, &tag) {
            set_private(scope, this, PRIV_UA_CACHE_TAG, t.into());
        }
        set_private(scope, this, PRIV_UA_LOW_BRANDS, low_arr.into());
        set_private(scope, this, PRIV_UA_FULL_BRANDS, full_arr.into());
        return Some(if full { full_arr } else { low_arr });
    }
    let key = if full {
        PRIV_UA_FULL_BRANDS
    } else {
        PRIV_UA_LOW_BRANDS
    };
    get_private(scope, this, key).and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
}

pub(super) fn new_ua_data<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(scope, InterfaceId::NavigatorUaData, UaDataState)
}

fn ua_get_brands<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let snap = read_ua_snapshot(scope);
    if let Some(arr) = cached_brands(scope, args.this(), &snap, false) {
        rv.set(arr.into());
    }
}

fn ua_get_mobile<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(read_ua_snapshot(scope).mobile);
}

fn ua_get_platform<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let snap = read_ua_snapshot(scope);
    if let Some(s) = v8_str(scope, &snap.platform) {
        rv.set(s.into());
    }
}

fn ua_to_json<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let snap = read_ua_snapshot(scope);
    let (low_list, _) = chrome_brand_version_lists(snap.major, &snap.full_version);
    let obj = v8::Object::new(scope);
    if let (Some(k), Some(brands)) = (
        v8_str(scope, "brands"),
        build_brands_array(scope, &low_list, false),
    ) {
        let _ = obj.set(scope, k.into(), brands.into());
    }
    if let Some(k) = v8_str(scope, "mobile") {
        let b = v8::Boolean::new(scope, snap.mobile);
        let _ = obj.set(scope, k.into(), b.into());
    }
    set_str_prop(scope, obj, "platform", &snap.platform);
    rv.set(obj.into());
}

fn ua_get_high_entropy_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::NavigatorUaData) {
        if let Some(p) = reject_type_error(scope, "Illegal invocation") {
            rv.set(p.into());
        }
        return;
    }
    if args.length() < 1 {
        if let Some(p) = reject_type_error(
            scope,
            "Failed to execute 'getHighEntropyValues' on 'NavigatorUAData': 1 argument required, but only 0 present.",
        ) {
            rv.set(p.into());
        }
        return;
    }
    let hints = match collect_string_sequence(
        scope,
        args.get(0),
        "getHighEntropyValues",
        "NavigatorUAData",
    ) {
        Ok(h) => h,
        Err(exc) => {
            if let Some(p) = make_rejected_promise(scope, exc) {
                rv.set(p.into());
            }
            return;
        }
    };
    let snap = read_ua_snapshot(scope);
    let out = v8::Object::new(scope);
    if let (Some(k), Some(b)) = (
        v8_str(scope, "brands"),
        cached_brands(scope, args.this(), &snap, false),
    ) {
        let _ = out.set(scope, k.into(), b.into());
    }
    if let Some(k) = v8_str(scope, "mobile") {
        let b = v8::Boolean::new(scope, snap.mobile);
        let _ = out.set(scope, k.into(), b.into());
    }
    set_str_prop(scope, out, "platform", &snap.platform);
    for hint in hints {
        match hint.as_str() {
            "architecture" => set_str_prop(scope, out, "architecture", &snap.architecture),
            "bitness" => set_str_prop(scope, out, "bitness", &snap.bitness),
            "model" => set_str_prop(scope, out, "model", &snap.model),
            "platformVersion" => {
                set_str_prop(scope, out, "platformVersion", &snap.platform_version)
            }
            "uaFullVersion" => set_str_prop(scope, out, "uaFullVersion", &snap.full_version),
            "wow64" => {
                if let Some(k) = v8_str(scope, "wow64") {
                    let b = v8::Boolean::new(scope, snap.wow64);
                    let _ = out.set(scope, k.into(), b.into());
                }
            }
            "formFactors" => {
                let ff = v8::Array::new(scope, snap.form_factors.len() as i32);
                for (i, f) in snap.form_factors.iter().enumerate() {
                    if let Some(s) = v8_str(scope, f) {
                        ff.set_index(scope, i as u32, s.into());
                    }
                }
                if let Some(k) = v8_str(scope, "formFactors") {
                    let _ = out.set(scope, k.into(), ff.into());
                }
            }
            "fullVersionList" => {
                if let (Some(k), Some(arr)) = (
                    v8_str(scope, "fullVersionList"),
                    cached_brands(scope, args.this(), &snap, true),
                ) {
                    let _ = out.set(scope, k.into(), arr.into());
                }
            }
            _ => {}
        }
    }
    if let Some(p) = resolve_val(scope, out.into()) {
        rv.set(p.into());
    }
}

fn set_str_prop(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>, key: &str, val: &str) {
    if let (Some(k), Some(v)) = (v8_str(scope, key), v8_str(scope, val)) {
        let _ = obj.set(scope, k.into(), v.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NavigatorUaData)
        .getter("brands", ua_get_brands)
        .getter("mobile", ua_get_mobile)
        .getter("platform", ua_get_platform)
        .method_unchecked("getHighEntropyValues", ua_get_high_entropy_values, 1)
        .method("toJSON", ua_to_json, 0)
        .finish();
}
