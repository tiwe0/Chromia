//! Native Node.js bindings (`napi-rs`) for Chromia — a stealth headless
//! browser engine written in Rust with BoringSSL TLS and native fingerprints
//! (zero Chromium, zero CDP).
//!
//! Exposes `NativeBrowser`, `NativeTab`, `NativePage`, `NativeFrame`,
//! `presetNames`, `resolvePresetInfo`, and `version` for the `chromia-browser`
//! npm package.

mod browser;
mod convert;
mod errors;
mod files;
mod frame;
mod locator;
mod locator_exec;
mod locator_types;
mod network;
mod page;
mod runtime;
mod tab;

use napi::Result;
use napi_derive::napi;
use serde_json::Value;

pub use browser::NativeBrowser;
pub use convert::{
    ApiRequestOpts, BrowserLaunchOptions, CapturedQueryOptions, ClickOpts, CookieInput,
    DeleteCookiesFilter, DownloadQueryOpts, EvaluateOptions, HoverOpts, NavigateOptions,
    NewTabOptions, PressOpts, ScrollOpts, SelectOptionOpts, SetInputFilesOpts, TypeOpts,
    WaitForDownloadOpts, WaitForOpts, WaitForResponseOpts, WaitForWsFrameOpts,
    WsCapturedQueryOptions,
};
pub use frame::NativeFrame;
pub use locator_types::{LocatorPressOpts, LocatorWaitOpts};
pub use page::NativePage;
pub use tab::NativeTab;

/// Return the crate/package version string (`"0.3.4"`).
#[napi]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Return the list of built-in stealth profile preset names.
#[napi]
pub fn preset_names() -> Vec<String> {
    convert::PRESET_NAMES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Inspect a built-in preset's effective metadata (`user_agent`, `platform`,
/// `timezone`, `language`, `languages`, `os_name`, `tls_impersonate`).
#[napi]
pub fn resolve_preset_info(name: String) -> Result<Value> {
    let p = convert::resolve_preset(&name)?;
    Ok(serde_json::json!({
        "preset": name,
        "userAgent": p.user_agent,
        "platform": p.platform,
        "osName": p.os_name,
        "timezone": p.timezone,
        "language": p.language,
        "languages": p.languages,
        "tlsImpersonate": format!("{:?}", p.tls_impersonate),
    }))
}
