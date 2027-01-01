//! N-API option objects, preset resolution, and strict input validation
//! converting JavaScript arguments into typed `chromia::host` options.

use std::collections::HashMap;
use std::time::Duration;

use chromia::host::{
    self, ApiHeaderMode, Contents, KeyModifier, MAX_PRESS_REPEAT, MouseButton, NetworkRulesConfig,
    ResourceType, SelectOptionOptions, SpaWaitOptions, StealthProfile, UrlPattern,
    WsDirectionFilter, stealth::presets,
};
use napi::Result;
use napi_derive::napi;
use serde::Serialize;
use serde_json::Value;

use crate::errors::{display_to_napi, invalid_arg};

/// Maximum JS safe integer (`2^53 - 1`) accepted for numeric `u64` inputs.
const MAX_JS_SAFE_INT: f64 = 9_007_199_254_740_991.0;

/// Options passed to `Browser.launch(options)`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct BrowserLaunchOptions {
    /// Built-in preset name (e.g. `"chrome"`, `"chrome_160_windows"`, `"firefox"`, `"iphone"`, `"pixel"`).
    pub profile: Option<String>,
    /// Path to a custom stealth profile YAML or JSON file (takes precedence over `profile`).
    pub profile_path: Option<String>,
    /// Outbound proxy URL (`http://`, `https://`, `socks5://`, `socks5h://`).
    pub proxy: Option<String>,
    /// Auto-calibrate timezone & locale from exit IP via proxy (default `false`).
    pub align_geo: Option<bool>,
    /// Persistent profile ID inside `dataDir` (requires `dataDir`).
    pub profile_id: Option<String>,
    /// Filesystem directory backing persistent profiles.
    pub data_dir: Option<String>,
    /// Maximum concurrent tabs in this browser instance (default `32`, `1..=64`).
    pub max_tabs: Option<u32>,
    /// Resource types blocked from launch (e.g. `["image", "media", "font"]`).
    pub block_resource_types: Option<Vec<String>>,
    /// Initial `NetworkRulesConfig` object (`capture_rules`, `ws_capture_rules`, `policy`).
    pub network_rules: Option<Value>,
    /// Disable the per-instance cross-tab `SubresourceCache` (default `false`).
    pub disable_subresource_cache: Option<bool>,
}

/// Options passed to `navigate` / `goto`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct NavigateOptions {
    pub max_iterations: Option<u32>,
    pub timeout_ms: Option<u32>,
    pub wait_for_selector: Option<String>,
    pub wait_for_function: Option<String>,
    pub wait_for_network_idle_ms: Option<u32>,
    pub network_idle_max_inflight: Option<u32>,
    /// Whether `page.html` holds the page (default), or nothing.
    pub include_html: Option<bool>,
    /// Whether `page.text` holds the text of the page (default), or nothing.
    pub include_text: Option<bool>,
}

impl NavigateOptions {
    /// Checks the options and hands them to the engine.
    pub(crate) fn for_host(self) -> Result<host::NavigateOptions> {
        Ok(host::NavigateOptions {
            max_iterations: parse_max_iterations(self.max_iterations)?,
            timeout: parse_timeout_ms(self.timeout_ms, "navigation")?,
            wait: build_spa_wait(
                self.wait_for_selector,
                self.wait_for_function,
                self.wait_for_network_idle_ms,
                self.network_idle_max_inflight,
            ),
            contents: Contents {
                html: self.include_html.unwrap_or(true),
                text: self.include_text.unwrap_or(true),
            },
        })
    }
}

/// Options passed to `evaluate`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct EvaluateOptions {
    pub await_promise: Option<bool>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `click`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ClickOpts {
    pub button: Option<String>,
    pub click_count: Option<u32>,
    pub humanize: Option<bool>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `typeText`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct TypeOpts {
    pub clear: Option<bool>,
    pub press_enter: Option<bool>,
    pub humanize: Option<bool>,
    pub wpm: Option<f64>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `scroll`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ScrollOpts {
    pub selector: Option<String>,
    pub delta_x: Option<f64>,
    pub delta_y: Option<f64>,
    pub to_top: Option<bool>,
    pub to_bottom: Option<bool>,
    pub humanize: Option<bool>,
}

/// Options passed to `waitFor`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct WaitForOpts {
    pub selector: Option<String>,
    pub function: Option<String>,
    pub network_idle_ms: Option<u32>,
    pub network_idle_max_inflight: Option<u32>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `hover`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct HoverOpts {
    pub humanize: Option<bool>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `press`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct PressOpts {
    pub selector: Option<String>,
    pub modifiers: Option<Vec<String>>,
    pub repeat: Option<u32>,
    pub humanize: Option<bool>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `selectOption`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct SelectOptionOpts {
    pub value: Option<String>,
    pub values: Option<Vec<String>>,
    pub label: Option<String>,
    pub labels: Option<Vec<String>>,
    pub index: Option<u32>,
    pub indices: Option<Vec<u32>>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `browser.newTab`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct NewTabOptions {
    pub url: Option<String>,
    pub name: Option<String>,
    pub activate: Option<bool>,
    pub max_iterations: Option<u32>,
    pub timeout_ms: Option<u32>,
    pub wait_for_selector: Option<String>,
    pub wait_for_function: Option<String>,
    pub wait_for_network_idle_ms: Option<u32>,
    pub network_idle_max_inflight: Option<u32>,
}

/// Input payload for `browser.setCookie`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct CookieInput {
    pub name: String,
    pub value: String,
    pub domain: Option<String>,
    pub url: Option<String>,
    pub path: Option<String>,
    pub expires: Option<f64>,
    pub secure: Option<bool>,
    pub http_only: Option<bool>,
    pub same_site: Option<String>,
    pub host_only: Option<bool>,
}

/// Optional filter for `browser.deleteCookies`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct DeleteCookiesFilter {
    pub name: Option<String>,
    pub domain: Option<String>,
    pub path: Option<String>,
}

/// Filter options for `browser.capturedResponses`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct CapturedQueryOptions {
    pub rule_id: Option<String>,
    pub since_seq: Option<f64>,
    pub tab_id: Option<String>,
    pub drain: Option<bool>,
    pub limit: Option<u32>,
}

/// Filter options for `browser.waitForResponse`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct WaitForResponseOpts {
    pub rule_id: Option<String>,
    /// Either a plain substring string or a tagged object (`{ substring }`, `{ glob }`, `{ regex }`).
    pub url_pattern: Option<Value>,
    pub methods: Option<Vec<String>>,
    pub status: Option<u32>,
    pub tab_id: Option<String>,
    pub since_seq: Option<f64>,
    pub timeout_ms: Option<u32>,
}

/// Filter options for `browser.capturedWsFrames`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct WsCapturedQueryOptions {
    pub rule_id: Option<String>,
    pub since_seq: Option<f64>,
    pub tab_id: Option<String>,
    pub ws_id: Option<f64>,
    pub direction: Option<String>,
    pub drain: Option<bool>,
    pub limit: Option<u32>,
}

/// Filter options for `browser.waitForWsFrame`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct WaitForWsFrameOpts {
    pub rule_id: Option<String>,
    /// Either a plain substring string or a tagged object (`{ substring }`, `{ glob }`, `{ regex }`).
    pub url_pattern: Option<Value>,
    pub direction: Option<String>,
    /// Either a plain substring string or a tagged object (`{ substring }`, `{ glob }`, `{ regex }`).
    pub payload_pattern: Option<Value>,
    pub tab_id: Option<String>,
    pub since_seq: Option<f64>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `setInputFiles`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct SetInputFilesOpts {
    pub timeout_ms: Option<u32>,
}

/// Filter options for `browser.downloads`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct DownloadQueryOpts {
    pub tab_id: Option<String>,
    pub since_seq: Option<f64>,
    /// Either a plain substring string or a tagged object (`{ substring }`, `{ glob }`, `{ regex }`).
    pub filename_pattern: Option<Value>,
    pub drain: Option<bool>,
    pub limit: Option<u32>,
}

/// Filter options for `browser.waitForDownload`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct WaitForDownloadOpts {
    pub tab_id: Option<String>,
    pub since_seq: Option<f64>,
    /// Either a plain substring string or a tagged object (`{ substring }`, `{ glob }`, `{ regex }`).
    pub filename_pattern: Option<Value>,
    /// Either a plain substring string or a tagged object (`{ substring }`, `{ glob }`, `{ regex }`).
    pub url_pattern: Option<Value>,
    pub timeout_ms: Option<u32>,
}

/// Request options for `browser.request` (`APIRequestContext`).
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct ApiRequestOpts {
    pub method: Option<String>,
    pub headers: Option<HashMap<String, String>>,
    pub body: Option<String>,
    pub body_base64: Option<String>,
    pub header_mode: Option<String>,
    pub referer: Option<String>,
    pub follow_redirects: Option<bool>,
    pub timeout_ms: Option<u32>,
}

/// Built-in preset names supported by [`resolve_preset`].
pub(crate) const PRESET_NAMES: &[&str] = &[
    "chrome",
    "chrome_160_macos",
    "chrome_160_windows",
    "chrome_160_linux",
    "chrome_160_ru",
    "chrome_160_cn",
    "chrome_160_de",
    "chrome_160_jp",
    "firefox",
    "firefox_135_macos",
    "firefox_135_windows",
    "firefox_135_linux",
    "iphone",
    "iphone_15_pro_safari_18",
    "pixel",
    "pixel_9_pro_chrome_160",
];

/// Resolve a built-in stealth profile preset name (matching `chromia_py`).
pub(crate) fn resolve_preset(name: &str) -> Result<StealthProfile> {
    let normalized = name.trim().to_ascii_lowercase().replace('-', "_");
    let profile = match normalized.as_str() {
        "chrome_160_windows" | "chrome_windows" | "windows" | "win" => {
            presets::chrome_160_windows()
        }
        "chrome_160_macos" | "chrome_macos" | "macos" | "mac" | "chrome" | "default" => {
            presets::chrome_160_macos()
        }
        "chrome_160_linux" | "chrome_linux" | "linux" => presets::chrome_160_linux(),
        "chrome_160_ru" | "ru" => presets::chrome_160_ru(),
        "chrome_160_cn" | "cn" => presets::chrome_160_cn(),
        "chrome_160_de" | "de" => presets::chrome_160_de(),
        "chrome_160_jp" | "jp" => presets::chrome_160_jp(),
        "pixel_9_pro_chrome_160" | "pixel_9_pro" | "pixel" | "android" | "chrome_android" => {
            presets::pixel_9_pro_chrome_160()
        }
        "firefox_135_macos" | "firefox_macos" | "firefox" => presets::firefox_135_macos(),
        "firefox_135_windows" | "firefox_windows" => presets::firefox_135_windows(),
        "firefox_135_linux" | "firefox_linux" => presets::firefox_135_linux(),
        "iphone_15_pro_safari_18" | "iphone" | "ios" | "safari_ios" => {
            presets::iphone_15_pro_safari_18()
        }
        "chrome_148_windows" => presets::chrome_148_windows(),
        "chrome_148_macos" => presets::chrome_148_macos(),
        "chrome_148_linux" => presets::chrome_148_linux(),
        "chrome_148_ru" => presets::chrome_148_ru(),
        "chrome_148_cn" => presets::chrome_148_cn(),
        "chrome_148_de" => presets::chrome_148_de(),
        "chrome_148_jp" => presets::chrome_148_jp(),
        "pixel_9_pro_chrome_148" => presets::pixel_9_pro_chrome_148(),
        _ => return Err(invalid_arg(format!("unknown chromia preset: {name:?}"))),
    };
    Ok(profile)
}

/// Resolve launch profile asynchronously from explicit file path (offloaded via
/// `spawn_blocking` so file I/O never stalls a Tokio worker), preset name, or
/// default Chrome 160 macOS.
pub(crate) async fn resolve_launch_profile(
    preset: Option<&str>,
    profile_path: Option<&str>,
) -> Result<StealthProfile> {
    if let Some(path) = profile_path {
        let trimmed = path.trim().to_string();
        if trimmed.is_empty() {
            return Err(invalid_arg("profilePath cannot be empty"));
        }
        return tokio::task::spawn_blocking(move || {
            StealthProfile::load_from_file(&trimmed).map_err(display_to_napi)
        })
        .await
        .map_err(display_to_napi)?;
    }
    match preset {
        Some(name) => resolve_preset(name),
        None => Ok(presets::chrome_160_macos()),
    }
}

/// Serialize any `Serialize` value into a [`serde_json::Value`] for N-API return.
pub(crate) fn to_json_value<T: Serialize>(val: &T) -> Result<Value> {
    serde_json::to_value(val).map_err(display_to_napi)
}

/// Deserialize a [`NetworkRulesConfig`] from a JS object passed as `Value`.
pub(crate) fn parse_network_rules(val: Value) -> Result<NetworkRulesConfig> {
    serde_json::from_value(val).map_err(|e| invalid_arg(format!("invalid networkRules: {e}")))
}

/// Construct optional [`SpaWaitOptions`] from JS navigation options.
pub(crate) fn build_spa_wait(
    wait_for_selector: Option<String>,
    wait_for_function: Option<String>,
    wait_for_network_idle_ms: Option<u32>,
    network_idle_max_inflight: Option<u32>,
) -> Option<SpaWaitOptions> {
    if wait_for_selector.is_none()
        && wait_for_function.is_none()
        && wait_for_network_idle_ms.is_none()
        && network_idle_max_inflight.is_none()
    {
        return None;
    }
    Some(SpaWaitOptions {
        wait_for_selector,
        wait_for_function,
        wait_for_network_idle_ms: wait_for_network_idle_ms.map(u64::from),
        network_idle_max_inflight: network_idle_max_inflight.map(|v| v as usize),
    })
}

/// Validate an optional timeout in milliseconds (`> 0`).
pub(crate) fn parse_timeout_ms(timeout_ms: Option<u32>, label: &str) -> Result<Option<Duration>> {
    match timeout_ms {
        None => Ok(None),
        Some(0) => Err(invalid_arg(format!("{label} timeoutMs must be > 0"))),
        Some(ms) => Ok(Some(Duration::from_millis(u64::from(ms)))),
    }
}

/// Convert an optional JS number (`f64`) into a validated non-negative `u64`.
pub(crate) fn parse_safe_u64(val: Option<f64>, label: &str) -> Result<Option<u64>> {
    let Some(n) = val else {
        return Ok(None);
    };
    if !n.is_finite() || !(0.0..=MAX_JS_SAFE_INT).contains(&n) || n.fract() != 0.0 {
        return Err(invalid_arg(format!(
            "{label} must be a non-negative safe integer"
        )));
    }
    Ok(Some(n as u64))
}

/// Validate optional `maxIterations` (`1..=255`, default `5`).
pub(crate) fn parse_max_iterations(raw: Option<u32>) -> Result<u8> {
    match raw {
        None => Ok(5),
        Some(0) | Some(256..) => Err(invalid_arg("maxIterations must be in 1..=255")),
        Some(v) => Ok(v as u8),
    }
}

/// Parse a mouse button name (`"left"`, `"middle"`, `"right"`).
pub(crate) fn parse_mouse_button(raw: Option<&str>) -> Result<MouseButton> {
    match raw.unwrap_or("left").trim().to_ascii_lowercase().as_str() {
        "left" => Ok(MouseButton::Left),
        "middle" => Ok(MouseButton::Middle),
        "right" => Ok(MouseButton::Right),
        other => Err(invalid_arg(format!(
            "invalid mouse button {other:?}: expected 'left', 'middle', or 'right'"
        ))),
    }
}

/// Parse a list of resource type names (e.g. `["image", "media", "font"]`).
pub(crate) fn parse_resource_types(items: Vec<String>) -> Result<Vec<ResourceType>> {
    let mut out = Vec::with_capacity(items.len());
    for raw in items {
        let lower = raw.trim().to_ascii_lowercase();
        let rt: ResourceType = serde_json::from_value(Value::String(lower)).map_err(|_| {
            invalid_arg(format!(
                "unknown resource type {raw:?}: expected document, stylesheet, script, image, font, media, xhr, fetch, or other"
            ))
        })?;
        out.push(rt);
    }
    Ok(out)
}

/// Parse an [`ApiHeaderMode`] name (`"fetch"`, `"navigate"`, `"raw"`).
pub(crate) fn parse_header_mode(raw: Option<&str>) -> Result<ApiHeaderMode> {
    match raw.unwrap_or("fetch").trim().to_ascii_lowercase().as_str() {
        "fetch" => Ok(ApiHeaderMode::Fetch),
        "navigate" => Ok(ApiHeaderMode::Navigate),
        "raw" => Ok(ApiHeaderMode::Raw),
        other => Err(invalid_arg(format!(
            "invalid headerMode {other:?}: expected 'fetch', 'navigate', or 'raw'"
        ))),
    }
}

/// Parse a [`UrlPattern`] from either a plain substring string or a tagged object.
pub(crate) fn parse_url_pattern(val: Value) -> Result<UrlPattern> {
    if let Value::String(s) = val {
        return Ok(UrlPattern::Substring(s));
    }
    serde_json::from_value(val).map_err(|e| invalid_arg(format!("invalid urlPattern: {e}")))
}

/// Parse a [`WsDirectionFilter`] name (`"both"`, `"inbound"`, `"outbound"`).
pub(crate) fn parse_ws_direction_filter(raw: &str) -> Result<WsDirectionFilter> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "both" => Ok(WsDirectionFilter::Both),
        "inbound" => Ok(WsDirectionFilter::Inbound),
        "outbound" => Ok(WsDirectionFilter::Outbound),
        _ => Err(invalid_arg(format!(
            "invalid WebSocket direction {raw:?}: expected 'both', 'inbound', or 'outbound'"
        ))),
    }
}

/// Parse optional key modifier names (`control`/`ctrl`, `shift`, `alt`/`option`, `meta`/`cmd`/`command`).
pub(crate) fn parse_key_modifiers(raw: Option<Vec<String>>) -> Result<Vec<KeyModifier>> {
    let Some(items) = raw else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let m = match item.trim().to_ascii_lowercase().as_str() {
            "control" | "ctrl" => KeyModifier::Control,
            "shift" => KeyModifier::Shift,
            "alt" | "option" => KeyModifier::Alt,
            "meta" | "cmd" | "command" => KeyModifier::Meta,
            _ => {
                return Err(invalid_arg(format!(
                    "invalid key modifier {item:?}: expected 'control', 'shift', 'alt', or 'meta'"
                )));
            }
        };
        out.push(m);
    }
    Ok(out)
}

/// Validate `press(key, ...)` preserving literal `" "` space and `"Shift+ "`.
pub(crate) fn validate_press_key(key: &str) -> Result<String> {
    if key.is_empty() || (key.trim().is_empty() && key != " ") {
        return Err(invalid_arg("key cannot be empty"));
    }
    Ok(key.to_string())
}

/// Validate `press(..., { repeat })` (`1..=MAX_PRESS_REPEAT`).
pub(crate) fn parse_press_repeat(repeat: Option<u32>) -> Result<u8> {
    let r = repeat.unwrap_or(1);
    if r == 0 || r > u32::from(MAX_PRESS_REPEAT) {
        return Err(invalid_arg(format!(
            "repeat must be in 1..={MAX_PRESS_REPEAT}"
        )));
    }
    Ok(r as u8)
}

/// Validate and merge singular/plural `selectOption` criteria.
pub(crate) fn build_select_option_options(
    selector: &str,
    opts: SelectOptionOpts,
) -> Result<SelectOptionOptions> {
    let sel = selector.trim();
    if sel.is_empty() {
        return Err(invalid_arg("selector cannot be empty"));
    }
    let _ = parse_timeout_ms(opts.timeout_ms, "selectOption")?;
    let mut all_values = opts.values.unwrap_or_default();
    if let Some(v) = opts.value {
        all_values.push(v);
    }
    let mut all_labels = opts.labels.unwrap_or_default();
    if let Some(l) = opts.label {
        all_labels.push(l);
    }
    let mut all_indices: Vec<usize> = opts
        .indices
        .unwrap_or_default()
        .into_iter()
        .map(|i| i as usize)
        .collect();
    if let Some(i) = opts.index {
        all_indices.push(i as usize);
    }
    if all_values.is_empty() && all_labels.is_empty() && all_indices.is_empty() {
        return Err(invalid_arg(
            "provide at least one of value/values, label/labels, or index/indices",
        ));
    }
    Ok(SelectOptionOptions {
        selector: sel.to_string(),
        values: all_values,
        labels: all_labels,
        indices: all_indices,
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

/// Build a zero-leakage IIFE evaluating `document.querySelector(selector)?.outerHTML`
/// encoded cleanly as JSON so `null` distinguishes missing elements from empty HTML.
pub(crate) fn build_query_html_js(selector: &str) -> Result<String> {
    let sel = selector.trim();
    if sel.is_empty() {
        return Err(invalid_arg("selector cannot be empty"));
    }
    let sel_json = serde_json::to_string(sel).map_err(display_to_napi)?;
    Ok(format!(
        "(() => {{ const el = document.querySelector({sel_json}); return el ? JSON.stringify(el.outerHTML) : 'null'; }})()"
    ))
}
