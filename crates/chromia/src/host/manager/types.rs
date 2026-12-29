//! Request and status types for [`super::InstanceManager`].

use serde::{Deserialize, Serialize};

use crate::net::geo_probe::{GeoInfo, GeoProbeConfig};
use crate::profile_store::PersistedState;
use crate::stealth::generator::GeneratorConstraints;
use crate::stealth::StealthProfile;

/// Stack size (64 MiB) for every dedicated V8 instance thread, matching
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
    /// URL of the most recently navigated page, if any.
    pub current_url: Option<String>,
    /// Verdict of the most recently navigated page, if any.
    pub verdict: Option<String>,
    /// RFC 3339 UTC timestamp when this instance was launched.
    pub created_at: String,
}
