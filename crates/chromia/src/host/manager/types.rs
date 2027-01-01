//! Request and status types for [`super::InstanceManager`] and multi-tab
//! [`super::InstanceHandle`] / [`super::TabHandle`].

use std::time::Duration;

use rand::RngExt;
use serde::{Deserialize, Serialize};

use crate::host::{Contents, HostError};
use crate::net::geo_probe::{GeoInfo, GeoProbeConfig};
use crate::net::{BandwidthSnapshot, NetworkRulesConfig, ResourceType};
use crate::page_spa::SpaWaitOptions;
use crate::profile_store::{PersistedState, ProfileStoreError};
use crate::stealth::StealthProfile;
use crate::stealth::generator::GeneratorConstraints;

/// Stack size (64 MiB) for every dedicated V8 tab thread, matching
/// `.cargo/config.toml` (`RUST_MIN_STACK`) and Chrome's renderer budget so
/// V8's stack guard triggers cleanly before C-stack exhaustion.
pub const V8_THREAD_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Request payload for launching a new isolated browser instance via
/// [`super::InstanceManager::create_instance`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateInstanceRequest {
    /// Optional caller-chosen instance ID (`[A-Za-z0-9_-]{1,128}`). When
    /// omitted, a unique random ID is generated.
    #[serde(default)]
    pub instance_id: Option<String>,
    /// Bind to an existing profile in the manager's
    /// [`crate::profile_store::ProfileStorageBackend`].
    #[serde(default)]
    pub profile_id: Option<String>,
    /// Inline [`StealthProfile`] used when `profile_id` is `None`.
    #[serde(default)]
    pub profile: Option<StealthProfile>,
    /// Bayesian fingerprint generator constraints used when both `profile_id`
    /// and `profile` are `None`.
    #[serde(default)]
    pub generate: Option<GeneratorConstraints>,
    /// Explicit per-instance outbound proxy (`http://`, `https://`,
    /// `socks5://`, `socks5h://`). Overrides `ProfileConfig.proxy` and
    /// `StealthProfile.proxy`.
    #[serde(default)]
    pub proxy: Option<String>,
    /// Optional host/CIDR bypass rules applied when the proxy came from an
    /// auto-detected ambient/OS default proxy (always empty for explicit
    /// per-instance or profile proxies).
    #[serde(default)]
    pub proxy_bypass: Vec<String>,
    /// Override exit-IP geolocation auto-calibration on launch. When `None`,
    /// inherits `ProfileConfig.auto_calibrate_geo` (or `false` for ephemeral
    /// instances).
    #[serde(default)]
    pub auto_calibrate_geo: Option<bool>,
    /// Per-instance [`GeoProbeConfig`] overriding the manager's default.
    #[serde(default)]
    pub geo_probe: Option<GeoProbeConfig>,
    /// Optional initial [`PersistedState`] for ephemeral instances (or to
    /// override the stored state on launch).
    #[serde(default)]
    pub initial_state: Option<PersistedState>,
    /// Optional maximum concurrent open tabs for this instance's
    /// [`crate::tab_context::SharedBrowserContext`] (clamped to `1..=64`;
    /// defaults to [`crate::tab_context::DEFAULT_MAX_TABS`] = 32).
    #[serde(default)]
    pub max_tabs: Option<usize>,
    /// Optional initial network ruleset (capture rules, URL/resource blocking,
    /// mock responses) installed on this instance's shared `HttpClient`.
    #[serde(default)]
    pub network_rules: Option<NetworkRulesConfig>,
    /// Convenience list of [`ResourceType`] categories to block from launch
    /// (merged into `network_rules.policy.block_resource_types`).
    #[serde(default)]
    pub block_resource_types: Vec<ResourceType>,
    /// Disable the per-instance cross-tab [`crate::net::SubresourceCache`]
    /// (defaults to `false`, meaning static immutable and `max-age`
    /// subresources are cached in-memory strictly within this instance).
    #[serde(default)]
    pub disable_subresource_cache: bool,
}

fn default_true() -> bool {
    true
}

/// Request payload for opening a new tab inside a running browser instance via
/// [`super::InstanceHandle::create_tab`] or [`super::InstanceManager::create_tab`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTabRequest {
    /// Optional initial URL to navigate to immediately after creating the tab.
    #[serde(default)]
    pub url: Option<String>,
    /// Optional window target name (`window.name`) for named `window.open()` reuse.
    #[serde(default)]
    pub name: Option<String>,
    /// Whether the newly created tab becomes the instance's active tab
    /// (defaults to `true`).
    #[serde(default = "default_true")]
    pub activate: bool,
    /// Optional navigation max iterations when `url` is provided (defaults to 3).
    #[serde(default)]
    pub max_iterations: Option<u8>,
    /// Optional wall-clock navigation timeout when `url` is provided.
    #[serde(default)]
    pub timeout: Option<Duration>,
    /// Optional post-navigation [`SpaWaitOptions`] when `url` is provided.
    #[serde(default)]
    pub wait: Option<SpaWaitOptions>,
}

impl Default for CreateTabRequest {
    fn default() -> Self {
        Self {
            url: None,
            name: None,
            activate: true,
            max_iterations: None,
            timeout: None,
            wait: None,
        }
    }
}

/// How a tab goes to an address, for
/// [`super::TabHandle::navigate_with_options`] and the like.
#[derive(Debug, Clone)]
pub struct NavigateOptions {
    /// How many documents may follow each other when a page leads on to another.
    pub max_iterations: u8,
    /// Wall-clock limit of it all, `wait` included.
    pub timeout: Option<Duration>,
    /// What to wait for after the load.
    pub wait: Option<SpaWaitOptions>,
    /// What the returned snapshot holds of the page.
    pub contents: Contents,
}

impl Default for NavigateOptions {
    fn default() -> Self {
        Self {
            max_iterations: 5,
            timeout: None,
            wait: None,
            contents: Contents::ALL,
        }
    }
}

impl NavigateOptions {
    /// Refuses values that cannot be meant.
    pub(super) fn validate(&self) -> Result<(), HostError> {
        let refused = |why: &str| Err(HostError::InvalidConfig(why.into()));
        if self.timeout == Some(Duration::ZERO) {
            return refused("navigation timeout must be greater than zero");
        }
        if self.max_iterations == 0 {
            return refused("max_iterations must be at least 1");
        }
        let Some(wait) = &self.wait else {
            return Ok(());
        };
        let is_blank = |text: &Option<String>| text.as_ref().is_some_and(|s| s.trim().is_empty());
        if is_blank(&wait.wait_for_selector) {
            return refused("wait_for_selector must not be empty");
        }
        if is_blank(&wait.wait_for_function) {
            return refused("wait_for_function must not be empty");
        }
        if wait.wait_for_network_idle_ms == Some(0) {
            return refused("wait_for_network_idle_ms must be greater than zero");
        }
        Ok(())
    }
}

/// Read-only status snapshot of a single tab inside a browser instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabInfo {
    pub tab_id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub verdict: Option<String>,
    pub name: Option<String>,
    pub opener_tab_id: Option<String>,
    pub active: bool,
    pub closed: bool,
    pub created_at: String,
}

/// Read-only status snapshot of a running browser instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub instance_id: String,
    pub profile_id: Option<String>,
    /// Credential-redacted outbound proxy URL (e.g. `socks5://***@host:1080`),
    /// or `None` when connecting directly.
    pub proxy: Option<String>,
    /// Observed exit-IP geolocation if auto-calibration ran at launch.
    pub geo: Option<GeoInfo>,
    /// Effective IANA timezone applied to this instance.
    pub timezone: String,
    /// Effective primary browser language (`navigator.language`).
    pub language: String,
    /// Effective ordered language list (`navigator.languages` / `Accept-Language`).
    pub languages: Vec<String>,
    /// Effective User-Agent string.
    pub user_agent: String,
    /// URL of the active tab's most recently navigated page, if any.
    pub current_url: Option<String>,
    /// Verdict of the active tab's most recently navigated page, if any.
    pub verdict: Option<String>,
    /// Currently active tab ID within this instance, if any tab is open.
    #[serde(default)]
    pub active_tab_id: Option<String>,
    /// Number of currently open tabs in this instance.
    #[serde(default)]
    pub tab_count: usize,
    /// Cumulative network bandwidth and request counters for this instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<BandwidthSnapshot>,
    /// RFC 3339 UTC timestamp when this instance was launched.
    pub created_at: String,
}

pub(super) fn validate_instance_id(id: &str) -> Result<(), HostError> {
    if id.is_empty() || id.len() > 128 {
        return Err(HostError::InvalidConfig(
            "instance_id must be 1..=128 characters".into(),
        ));
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(HostError::InvalidConfig(format!(
            "instance_id {id:?} may only contain ASCII letters, digits, '-', and '_'"
        )));
    }
    Ok(())
}

pub(super) fn generate_instance_id() -> String {
    let mut rng = rand::rng();
    let hi: u64 = rng.random();
    format!("inst-{hi:016x}")
}

pub(super) fn map_store_err(err: ProfileStoreError) -> HostError {
    match err {
        ProfileStoreError::NotFound(id) => HostError::ProfileNotFound(id),
        ProfileStoreError::InvalidProfileId(msg) | ProfileStoreError::InvalidConfig(msg) => {
            HostError::InvalidConfig(msg)
        }
        ProfileStoreError::InvalidFingerprint(errs) => HostError::InvalidConfig(errs.join("; ")),
        other => HostError::ProfileStore(other.to_string()),
    }
}
