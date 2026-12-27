//! Lightweight IP geolocation probe & profile locale/timezone auto-calibration.
//!
//! Runs strictly through an instance's isolated [`crate::net::HttpClient`] so
//! that it measures the **proxy exit IP** (never the host machine's direct IP),
//! then aligns `StealthProfile.timezone`, `StealthProfile.language`, and
//! `StealthProfile.languages` — which automatically propagates to:
//!
//! - HTTP `Accept-Language` headers (`crate::net::headers`)
//! - JS `navigator.language` and `navigator.languages`
//! - JS `Intl.DateTimeFormat().resolvedOptions().timeZone` and `Date.prototype.getTimezoneOffset()`

mod locales;
mod parser;
#[cfg(test)]
mod tests;

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::net::HttpClient;
use crate::stealth::StealthProfile;

pub use locales::{fallback_locale, lookup_country_locale, CountryLocale};
pub use parser::{is_valid_iana_timezone, parse_geo_response};

/// Default lightweight HTTPS JSON endpoints tried in order when probing an
/// exit IP's geolocation.
pub const DEFAULT_GEO_ENDPOINTS: &[&str] = &[
    "https://ipwho.is/",
    "https://ipapi.co/json/",
    "https://ipinfo.io/json",
];

/// Geolocation metadata observed for an outbound IP address.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeoInfo {
    pub ip: String,
    pub country_code: String,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub timezone: Option<String>,
    #[serde(default)]
    pub latitude: Option<f64>,
    #[serde(default)]
    pub longitude: Option<f64>,
    #[serde(default)]
    pub isp: Option<String>,
}

/// Configuration for [`probe_geo`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GeoProbeConfig {
    /// Ordered list of JSON GeoIP endpoint URLs (HTTPS or custom/local HTTP).
    /// Probing stops on the first endpoint that returns a valid [`GeoInfo`].
    pub endpoints: Vec<String>,
    /// Per-endpoint request timeout.
    pub timeout: Duration,
}

impl Default for GeoProbeConfig {
    fn default() -> Self {
        Self {
            endpoints: DEFAULT_GEO_ENDPOINTS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            timeout: Duration::from_secs(5),
        }
    }
}

impl GeoProbeConfig {
    /// Build a probe config targeting a single endpoint (e.g. a self-hosted
    /// GeoIP service or a local test server).
    pub fn single(endpoint: impl Into<String>) -> Self {
        Self {
            endpoints: vec![endpoint.into()],
            timeout: Duration::from_secs(5),
        }
    }

    /// Build a probe config with explicit endpoints and timeout.
    pub fn with_endpoints(endpoints: Vec<String>, timeout: Duration) -> Self {
        Self { endpoints, timeout }
    }
}

/// Errors produced by [`probe_geo`].
#[derive(Debug, thiserror::Error)]
pub enum GeoProbeError {
    #[error("no geo probe endpoints configured")]
    NoEndpoints,
    #[error("all geo probe endpoints failed: {0}")]
    AllEndpointsFailed(String),
}

/// Probe exit-IP geolocation strictly through `client`.
///
/// Endpoints in `config.endpoints` are attempted in order until one succeeds
/// with a 2xx status and parses into a valid [`GeoInfo`].
pub async fn probe_geo(
    client: &HttpClient,
    config: &GeoProbeConfig,
) -> Result<GeoInfo, GeoProbeError> {
    if config.endpoints.is_empty() {
        return Err(GeoProbeError::NoEndpoints);
    }

    let extra_headers = [("accept".to_string(), "application/json".to_string())];
    let mut errors = Vec::new();

    for endpoint in &config.endpoints {
        let req_fut = client.get_follow_with_headers(endpoint, &extra_headers, 3);
        let resp = match tokio::time::timeout(config.timeout, req_fut).await {
            Ok(Ok(resp)) => resp,
            Ok(Err(e)) => {
                errors.push(format!("{endpoint}: {e}"));
                continue;
            }
            Err(_) => {
                errors.push(format!(
                    "{endpoint}: timed out after {}ms",
                    config.timeout.as_millis()
                ));
                continue;
            }
        };

        if !resp.ok() {
            errors.push(format!("{endpoint}: HTTP {}", resp.status));
            continue;
        }

        match parse_geo_response(&resp.body) {
            Ok(info) => return Ok(info),
            Err(reason) => {
                errors.push(format!("{endpoint}: {reason}"));
            }
        }
    }

    Err(GeoProbeError::AllEndpointsFailed(errors.join("; ")))
}

/// Align `profile.timezone`, `profile.language`, and `profile.languages` with
/// the observed proxy exit-IP geolocation.
///
/// - Uses `geo.timezone` when it is a valid IANA identifier; otherwise falls
///   back to the country's canonical timezone if `geo.country_code` is known.
/// - Sets `profile.language` and `profile.languages` from the country table
///   (falling back to `en-US` / `["en-US", "en"]` for unknown non-empty country
///   codes) while preserving `StealthProfile::validate()` invariants.
pub fn calibrate_profile_from_geo(profile: &mut StealthProfile, geo: &GeoInfo) {
    let country_locale = if geo.country_code.trim().is_empty() {
        None
    } else {
        Some(lookup_country_locale(&geo.country_code).unwrap_or_else(fallback_locale))
    };

    // 1. Timezone: prefer validated IANA timezone reported by the GeoIP probe;
    // fall back to country default if the probe omitted or gave an invalid tz.
    if let Some(tz) = geo.timezone.as_deref().map(str::trim) {
        if is_valid_iana_timezone(tz) {
            profile.timezone = tz.to_string();
        } else if let Some(loc) = country_locale {
            profile.timezone = loc.default_timezone.to_string();
        }
    } else if let Some(loc) = country_locale {
        profile.timezone = loc.default_timezone.to_string();
    }

    // 2. Language & Accept-Language list.
    if let Some(loc) = country_locale {
        profile.language = loc.language.to_string();
        profile.languages = loc.languages.iter().map(|s| (*s).to_string()).collect();
    }
}
