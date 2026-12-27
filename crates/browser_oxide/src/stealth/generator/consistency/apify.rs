//! External Apify / `veilus/fingerprint-generator` payload extraction and
//! cross-OS GPU/screen reconciliation helpers.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::stealth::generator::dataset::{self, GpuSpec, ScreenSpec};

/// Prefix Apify's `fingerprint-generator` uses for JSON-encoded node values.
const APIFY_STRINGIFIED_PREFIX: &str = "*STRINGIFIED*";

/// Return the first non-empty trimmed value among candidate node keys.
pub(super) fn first_non_empty<'a>(
    sampled: &'a BTreeMap<String, String>,
    keys: &[&str],
) -> Option<&'a str> {
    for &key in keys {
        if let Some(v) = sampled.get(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Parse an Apify `*STRINGIFIED*{...}` or raw JSON object node value.
pub(super) fn parse_apify_json(raw: &str) -> Option<Value> {
    let body = raw
        .strip_prefix(APIFY_STRINGIFIED_PREFIX)
        .unwrap_or(raw)
        .trim();
    if body.starts_with('{') {
        serde_json::from_str(body).ok()
    } else {
        None
    }
}

/// Infer canonical OS family from a raw User-Agent string when an external
/// network omits an explicit OS node.
pub(super) fn infer_os_from_ua(ua: &str) -> Option<&'static str> {
    if ua.contains("iPhone") || ua.contains("iPad") {
        Some("ios")
    } else if ua.contains("Android") {
        Some("android")
    } else if ua.contains("Windows NT") {
        Some("windows")
    } else if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        Some("macos")
    } else if ua.contains("Linux") {
        Some("linux")
    } else {
        None
    }
}

/// Infer canonical browser family from a raw User-Agent string when an external
/// network omits an explicit browser node.
pub(super) fn infer_browser_from_ua(ua: &str) -> Option<&'static str> {
    if ua.contains("Firefox/") {
        Some("firefox")
    } else if ua.contains("Chrome/") || ua.contains("CriOS/") {
        Some("chrome")
    } else if ua.contains("Safari/") {
        Some("safari")
    } else {
        None
    }
}

/// Resolve a GPU specification strictly matching `(os_family, cpu_arch)`.
pub(super) fn resolve_gpu(
    sampled: &BTreeMap<String, String>,
    os_family: &str,
    cpu_arch: &str,
) -> GpuSpec {
    if let Some(raw_gpu) = first_non_empty(sampled, &["gpu", "videoCard", "webgl"]) {
        // 1. Direct bundled catalog ID.
        if let Some(spec) = dataset::gpu_spec(raw_gpu) {
            if spec.os_family == os_family && spec.cpu_arch == cpu_arch {
                return spec;
            }
        }
        // 2. Apify `*STRINGIFIED*{"vendor":"...","renderer":"..."}` videoCard node.
        if let Some(val) = parse_apify_json(raw_gpu) {
            if let (Some(vendor), Some(renderer)) = (
                val.get("vendor").and_then(Value::as_str),
                val.get("renderer").and_then(Value::as_str),
            ) {
                if let Some(matched) = match_external_gpu(vendor, renderer, os_family, cpu_arch) {
                    return matched;
                }
            }
        }
    }
    dataset::default_gpu_for(os_family, cpu_arch)
}

/// Safely map an external Apify/veilus `videoCard` string pair to a verified
/// OS-compatible [`GpuSpec`] so external networks can never inject cross-OS GPU
/// contradictions (like NVIDIA D3D11 on macOS or Apple Metal on Windows).
fn match_external_gpu(
    vendor: &str,
    renderer: &str,
    os_family: &str,
    cpu_arch: &str,
) -> Option<GpuSpec> {
    let r_lower = renderer.to_ascii_lowercase();
    let v_lower = vendor.to_ascii_lowercase();
    match os_family {
        "windows" => {
            if r_lower.contains("nvidia") || v_lower.contains("nvidia") {
                if r_lower.contains("4070") {
                    dataset::gpu_spec("win_nvidia_rtx_4070")
                } else if r_lower.contains("3080") {
                    dataset::gpu_spec("win_nvidia_rtx_3080")
                } else if r_lower.contains("1660") {
                    dataset::gpu_spec("win_nvidia_gtx_1660s")
                } else {
                    dataset::gpu_spec("win_nvidia_rtx_3060")
                }
            } else if r_lower.contains("amd")
                || r_lower.contains("radeon")
                || v_lower.contains("amd")
            {
                dataset::gpu_spec("win_amd_rx_6700_xt")
            } else if r_lower.contains("intel") || v_lower.contains("intel") {
                dataset::gpu_spec("win_intel_iris_xe")
            } else {
                None
            }
        }
        "macos" if cpu_arch == "arm" => {
            if r_lower.contains("m3 max") {
                dataset::gpu_spec("mac_apple_m3_max")
            } else if r_lower.contains("m3 pro") {
                dataset::gpu_spec("mac_apple_m3_pro")
            } else if r_lower.contains("m2 pro") {
                dataset::gpu_spec("mac_apple_m2_pro")
            } else if r_lower.contains("m2") {
                dataset::gpu_spec("mac_apple_m2")
            } else if r_lower.contains("m1") {
                dataset::gpu_spec("mac_apple_m1")
            } else {
                dataset::gpu_spec("mac_apple_m3")
            }
        }
        "macos" => {
            if r_lower.contains("intel") || v_lower.contains("intel") {
                dataset::gpu_spec("mac_intel_iris_plus_655")
            } else {
                dataset::gpu_spec("mac_amd_radeon_pro_5500m")
            }
        }
        "linux" => {
            if r_lower.contains("nvidia") || v_lower.contains("nvidia") {
                dataset::gpu_spec("linux_nvidia_rtx_3060")
            } else if r_lower.contains("amd") || r_lower.contains("radeon") {
                dataset::gpu_spec("linux_amd_radeon_rx_6600")
            } else {
                dataset::gpu_spec("linux_intel_uhd_630")
            }
        }
        "android" => {
            if r_lower.contains("adreno") || v_lower.contains("qualcomm") {
                dataset::gpu_spec("android_adreno_750")
            } else {
                dataset::gpu_spec("android_mali_g715_mp7")
            }
        }
        "ios" => dataset::gpu_spec("ios_apple_gpu"),
        _ => None,
    }
}

/// Resolve screen geometry strictly matching `os_family` (and mobile model).
pub(super) fn resolve_screen(sampled: &BTreeMap<String, String>, os_family: &str) -> ScreenSpec {
    if let Some(raw_screen) = first_non_empty(sampled, &["screen", "screenResolution"]) {
        // 1. Direct catalog ID (must belong to the resolved OS family).
        if let Some(spec) = dataset::screen_spec(raw_screen) {
            let os_prefix = match os_family {
                "windows" => "win_",
                "macos" => "mac_",
                "linux" => "linux_",
                "android" => "android_",
                "ios" => "ios_",
                _ => "win_",
            };
            if spec.id.starts_with(os_prefix) {
                return spec;
            }
        }
        // 2. Apify `*STRINGIFIED*{"width":...,"height":...}` or plain `"WxH"` string.
        if let Some((w, h, dpr)) = parse_external_screen_dims(raw_screen) {
            return normalize_external_screen(w, h, dpr, os_family);
        }
    }
    dataset::default_screen_for_os(os_family)
}

fn parse_external_screen_dims(raw: &str) -> Option<(u32, u32, Option<f64>)> {
    if let Some(val) = parse_apify_json(raw) {
        let w = val
            .get("width")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())?;
        let h = val
            .get("height")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())?;
        let dpr = val
            .get("devicePixelRatio")
            .or_else(|| val.get("dpr"))
            .and_then(Value::as_f64);
        if w > 0 && h > 0 {
            return Some((w, h, dpr));
        }
    }
    // Plain `"1920x1080"` or `"1920x1080@1.25"` form.
    let (dims, dpr_str) = match raw.split_once('@') {
        Some((a, b)) => (a, Some(b)),
        None => (raw, None),
    };
    let (w_str, h_str) = dims.split_once('x').or_else(|| dims.split_once('X'))?;
    let w: u32 = w_str.trim().parse().ok()?;
    let h: u32 = h_str.trim().parse().ok()?;
    let dpr = dpr_str.and_then(|s| s.trim().parse::<f64>().ok());
    if w > 0 && h > 0 {
        Some((w, h, dpr))
    } else {
        None
    }
}

fn normalize_external_screen(w: u32, h: u32, dpr: Option<f64>, os_family: &str) -> ScreenSpec {
    let fallback = dataset::default_screen_for_os(os_family);
    let is_mobile = matches!(os_family, "android" | "ios");
    if is_mobile && !(320..=500).contains(&w) {
        return fallback;
    }
    if !is_mobile && !(1024..=5120).contains(&w) {
        return fallback;
    }
    if !(480..=3200).contains(&h) {
        return fallback;
    }

    match os_family {
        "macos" => ScreenSpec {
            id: "external_macos",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h.saturating_sub(25),
            avail_top: 25,
            color_depth: 30,
            dpr: dpr.filter(|&d| (2.0..=3.0).contains(&d)).unwrap_or(2.0),
            mobile_model: None,
            android_build: None,
        },
        "windows" => ScreenSpec {
            id: "external_windows",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h.saturating_sub(40),
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (1.0..=2.5).contains(&d)).unwrap_or(1.0),
            mobile_model: None,
            android_build: None,
        },
        "linux" => ScreenSpec {
            id: "external_linux",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h.saturating_sub(27),
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (1.0..=2.5).contains(&d)).unwrap_or(1.0),
            mobile_model: None,
            android_build: None,
        },
        "android" => ScreenSpec {
            id: "external_android",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h,
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (2.0..=4.0).contains(&d)).unwrap_or(2.625),
            mobile_model: fallback.mobile_model,
            android_build: fallback.android_build,
        },
        "ios" => ScreenSpec {
            id: "external_ios",
            width: w,
            height: h,
            avail_width: w,
            avail_height: h,
            avail_top: 0,
            color_depth: 24,
            dpr: dpr.filter(|&d| (2.0..=3.0).contains(&d)).unwrap_or(3.0),
            mobile_model: Some("iPhone"),
            android_build: None,
        },
        _ => fallback,
    }
}
