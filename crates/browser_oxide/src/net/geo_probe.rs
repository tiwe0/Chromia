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

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::net::HttpClient;
use crate::stealth::StealthProfile;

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

/// Parse common GeoIP JSON response schemas into [`GeoInfo`].
///
/// Supports:
/// - `ipwho.is` (`ip`, `country_code`, `region`, `city`, `timezone.id`, `latitude`, `longitude`, `connection.isp`)
/// - `ipapi.co` (`ip`, `country_code`, `region`, `city`, `timezone`, `latitude`, `longitude`, `org`)
/// - `ipinfo.io` (`ip`, `country`, `region`, `city`, `timezone`, `loc: "lat,lon"`, `org`)
/// - `ip-api.com` (`query`, `countryCode`, `regionName`, `city`, `timezone`, `lat`, `lon`, `isp`)
/// - Custom / self-hosted JSON using any combination of the above field names.
pub fn parse_geo_response(body: &[u8]) -> Result<GeoInfo, String> {
    let v: Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid JSON payload: {e}"))?;
    let obj = v
        .as_object()
        .ok_or_else(|| "expected top-level JSON object".to_string())?;

    // Detect provider-level error envelopes.
    if obj.get("success").and_then(Value::as_bool) == Some(false) {
        let msg =
            extract_str(obj, &["message", "reason"]).unwrap_or_else(|| "success=false".into());
        return Err(format!("provider returned error: {msg}"));
    }
    if obj.get("error").and_then(Value::as_bool) == Some(true) {
        let msg = extract_str(obj, &["reason", "message"]).unwrap_or_else(|| "error=true".into());
        return Err(format!("provider returned error: {msg}"));
    }
    if obj
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|s| s.eq_ignore_ascii_case("fail"))
    {
        let msg = extract_str(obj, &["message", "reason"]).unwrap_or_else(|| "status=fail".into());
        return Err(format!("provider returned error: {msg}"));
    }

    let ip = extract_str(obj, &["ip", "query", "ip_address"])
        .ok_or_else(|| "missing 'ip' / 'query' field".to_string())?;

    let raw_cc =
        extract_str(obj, &["country_code", "countryCode", "country_iso_code"]).or_else(|| {
            extract_str(obj, &["country"])
                .filter(|c| c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()))
        });
    let country_code = raw_cc
        .map(|c| c.trim().to_ascii_uppercase())
        .unwrap_or_default();

    let region = extract_str(obj, &["region", "regionName", "region_name"]);
    let city = extract_str(obj, &["city"]);

    let timezone = extract_timezone(obj);

    if country_code.is_empty() && timezone.is_none() {
        return Err("response contains neither country_code nor timezone".to_string());
    }

    let (mut latitude, mut longitude) = (
        extract_f64(obj, &["latitude", "lat"]),
        extract_f64(obj, &["longitude", "lon", "lng"]),
    );
    if latitude.is_none() || longitude.is_none() {
        if let Some(loc) = extract_str(obj, &["loc"]) {
            if let Some((lat_s, lon_s)) = loc.split_once(',') {
                if latitude.is_none() {
                    latitude = lat_s.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                }
                if longitude.is_none() {
                    longitude = lon_s.trim().parse::<f64>().ok().filter(|n| n.is_finite());
                }
            }
        }
    }

    let isp = obj
        .get("connection")
        .and_then(Value::as_object)
        .and_then(|conn| extract_str(conn, &["isp", "org"]))
        .or_else(|| extract_str(obj, &["isp", "org", "asn", "as"]));

    Ok(GeoInfo {
        ip,
        country_code,
        region,
        city,
        timezone,
        latitude,
        longitude,
        isp,
    })
}

fn extract_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for &k in keys {
        if let Some(s) = obj.get(k).and_then(Value::as_str) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_f64(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f64> {
    for &k in keys {
        match obj.get(k) {
            Some(Value::Number(n)) => {
                if let Some(f) = n.as_f64().filter(|f| f.is_finite()) {
                    return Some(f);
                }
            }
            Some(Value::String(s)) => {
                if let Ok(f) = s.trim().parse::<f64>() {
                    if f.is_finite() {
                        return Some(f);
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn extract_timezone(obj: &serde_json::Map<String, Value>) -> Option<String> {
    for key in ["timezone", "time_zone", "tz"] {
        match obj.get(key) {
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_string());
                }
            }
            Some(Value::Object(tz_obj)) => {
                if let Some(id) = extract_str(tz_obj, &["id", "name", "iana"]) {
                    return Some(id);
                }
            }
            _ => {}
        }
    }
    None
}

/// Validate that `tz` looks like a legitimate IANA timezone identifier
/// (e.g. `"America/New_York"`, `"Asia/Tokyo"`, `"America/Argentina/Buenos_Aires"`, `"UTC"`).
pub fn is_valid_iana_timezone(tz: &str) -> bool {
    let tz = tz.trim();
    if tz.is_empty() || tz.len() > 64 || tz.contains("..") {
        return false;
    }
    if matches!(tz, "UTC" | "GMT") {
        return true;
    }
    let parts: Vec<&str> = tz.split('/').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return false;
    }
    const VALID_AREAS: &[&str] = &[
        "Africa",
        "America",
        "Antarctica",
        "Arctic",
        "Asia",
        "Atlantic",
        "Australia",
        "Brazil",
        "Canada",
        "Chile",
        "Etc",
        "Europe",
        "Indian",
        "Mexico",
        "Pacific",
        "US",
    ];
    if !VALID_AREAS.contains(&parts[0]) {
        return false;
    }
    parts[1..].iter().all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'+'))
    })
}

/// Locale & fallback timezone defaults for an ISO 3166-1 alpha-2 country code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CountryLocale {
    pub language: &'static str,
    pub languages: &'static [&'static str],
    pub default_timezone: &'static str,
}

/// Map an ISO 3166-1 alpha-2 country code (case-insensitive) to a realistic
/// primary browser locale, ordered `Accept-Language` / `navigator.languages`
/// list, and fallback IANA timezone.
///
/// Returns `None` for unrecognized codes; callers should fall back to
/// [`fallback_locale`].
pub fn lookup_country_locale(country_code: &str) -> Option<CountryLocale> {
    let code = country_code.trim().to_ascii_uppercase();
    let entry = match code.as_str() {
        "US" => CountryLocale {
            language: "en-US",
            languages: &["en-US", "en"],
            default_timezone: "America/New_York",
        },
        "GB" | "UK" => CountryLocale {
            language: "en-GB",
            languages: &["en-GB", "en-US", "en"],
            default_timezone: "Europe/London",
        },
        "CA" => CountryLocale {
            language: "en-CA",
            languages: &["en-CA", "en-US", "en", "fr-CA"],
            default_timezone: "America/Toronto",
        },
        "AU" => CountryLocale {
            language: "en-AU",
            languages: &["en-AU", "en-GB", "en-US", "en"],
            default_timezone: "Australia/Sydney",
        },
        "NZ" => CountryLocale {
            language: "en-NZ",
            languages: &["en-NZ", "en-GB", "en"],
            default_timezone: "Pacific/Auckland",
        },
        "IE" => CountryLocale {
            language: "en-IE",
            languages: &["en-IE", "en-GB", "en"],
            default_timezone: "Europe/Dublin",
        },
        "DE" => CountryLocale {
            language: "de-DE",
            languages: &["de-DE", "de", "en-US", "en"],
            default_timezone: "Europe/Berlin",
        },
        "AT" => CountryLocale {
            language: "de-AT",
            languages: &["de-AT", "de", "en-US", "en"],
            default_timezone: "Europe/Vienna",
        },
        "CH" => CountryLocale {
            language: "de-CH",
            languages: &["de-CH", "de", "fr-CH", "en-US", "en"],
            default_timezone: "Europe/Zurich",
        },
        "FR" => CountryLocale {
            language: "fr-FR",
            languages: &["fr-FR", "fr", "en-US", "en"],
            default_timezone: "Europe/Paris",
        },
        "BE" => CountryLocale {
            language: "nl-BE",
            languages: &["nl-BE", "nl", "fr-BE", "en-US", "en"],
            default_timezone: "Europe/Brussels",
        },
        "JP" => CountryLocale {
            language: "ja-JP",
            languages: &["ja-JP", "ja", "en-US", "en"],
            default_timezone: "Asia/Tokyo",
        },
        "KR" => CountryLocale {
            language: "ko-KR",
            languages: &["ko-KR", "ko", "en-US", "en"],
            default_timezone: "Asia/Seoul",
        },
        "CN" => CountryLocale {
            language: "zh-CN",
            languages: &["zh-CN", "zh", "en-US", "en"],
            default_timezone: "Asia/Shanghai",
        },
        "TW" => CountryLocale {
            language: "zh-TW",
            languages: &["zh-TW", "zh", "en-US", "en"],
            default_timezone: "Asia/Taipei",
        },
        "HK" => CountryLocale {
            language: "zh-HK",
            languages: &["zh-HK", "zh-TW", "zh", "en-US", "en"],
            default_timezone: "Asia/Hong_Kong",
        },
        "MO" => CountryLocale {
            language: "zh-MO",
            languages: &["zh-MO", "zh-HK", "zh", "en-US", "en"],
            default_timezone: "Asia/Macau",
        },
        "SG" => CountryLocale {
            language: "en-SG",
            languages: &["en-SG", "en-US", "en", "zh-CN"],
            default_timezone: "Asia/Singapore",
        },
        "MY" => CountryLocale {
            language: "ms-MY",
            languages: &["ms-MY", "ms", "en-US", "en"],
            default_timezone: "Asia/Kuala_Lumpur",
        },
        "RU" => CountryLocale {
            language: "ru-RU",
            languages: &["ru-RU", "ru", "en-US", "en"],
            default_timezone: "Europe/Moscow",
        },
        "BY" => CountryLocale {
            language: "ru-BY",
            languages: &["ru-BY", "ru", "be-BY", "en-US", "en"],
            default_timezone: "Europe/Minsk",
        },
        "KZ" => CountryLocale {
            language: "ru-KZ",
            languages: &["ru-KZ", "ru", "kk-KZ", "en-US", "en"],
            default_timezone: "Asia/Almaty",
        },
        "BR" => CountryLocale {
            language: "pt-BR",
            languages: &["pt-BR", "pt", "en-US", "en"],
            default_timezone: "America/Sao_Paulo",
        },
        "PT" => CountryLocale {
            language: "pt-PT",
            languages: &["pt-PT", "pt", "en-US", "en"],
            default_timezone: "Europe/Lisbon",
        },
        "ES" => CountryLocale {
            language: "es-ES",
            languages: &["es-ES", "es", "en-US", "en"],
            default_timezone: "Europe/Madrid",
        },
        "MX" => CountryLocale {
            language: "es-MX",
            languages: &["es-MX", "es", "en-US", "en"],
            default_timezone: "America/Mexico_City",
        },
        "AR" => CountryLocale {
            language: "es-AR",
            languages: &["es-AR", "es", "en-US", "en"],
            default_timezone: "America/Argentina/Buenos_Aires",
        },
        "CL" => CountryLocale {
            language: "es-CL",
            languages: &["es-CL", "es", "en-US", "en"],
            default_timezone: "America/Santiago",
        },
        "CO" => CountryLocale {
            language: "es-CO",
            languages: &["es-CO", "es", "en-US", "en"],
            default_timezone: "America/Bogota",
        },
        "PE" => CountryLocale {
            language: "es-PE",
            languages: &["es-PE", "es", "en-US", "en"],
            default_timezone: "America/Lima",
        },
        "IT" => CountryLocale {
            language: "it-IT",
            languages: &["it-IT", "it", "en-US", "en"],
            default_timezone: "Europe/Rome",
        },
        "NL" => CountryLocale {
            language: "nl-NL",
            languages: &["nl-NL", "nl", "en-US", "en"],
            default_timezone: "Europe/Amsterdam",
        },
        "SE" => CountryLocale {
            language: "sv-SE",
            languages: &["sv-SE", "sv", "en-US", "en"],
            default_timezone: "Europe/Stockholm",
        },
        "NO" => CountryLocale {
            language: "nb-NO",
            languages: &["nb-NO", "no", "en-US", "en"],
            default_timezone: "Europe/Oslo",
        },
        "DK" => CountryLocale {
            language: "da-DK",
            languages: &["da-DK", "da", "en-US", "en"],
            default_timezone: "Europe/Copenhagen",
        },
        "FI" => CountryLocale {
            language: "fi-FI",
            languages: &["fi-FI", "fi", "en-US", "en"],
            default_timezone: "Europe/Helsinki",
        },
        "PL" => CountryLocale {
            language: "pl-PL",
            languages: &["pl-PL", "pl", "en-US", "en"],
            default_timezone: "Europe/Warsaw",
        },
        "CZ" => CountryLocale {
            language: "cs-CZ",
            languages: &["cs-CZ", "cs", "en-US", "en"],
            default_timezone: "Europe/Prague",
        },
        "SK" => CountryLocale {
            language: "sk-SK",
            languages: &["sk-SK", "sk", "en-US", "en"],
            default_timezone: "Europe/Bratislava",
        },
        "HU" => CountryLocale {
            language: "hu-HU",
            languages: &["hu-HU", "hu", "en-US", "en"],
            default_timezone: "Europe/Budapest",
        },
        "RO" => CountryLocale {
            language: "ro-RO",
            languages: &["ro-RO", "ro", "en-US", "en"],
            default_timezone: "Europe/Bucharest",
        },
        "BG" => CountryLocale {
            language: "bg-BG",
            languages: &["bg-BG", "bg", "en-US", "en"],
            default_timezone: "Europe/Sofia",
        },
        "GR" => CountryLocale {
            language: "el-GR",
            languages: &["el-GR", "el", "en-US", "en"],
            default_timezone: "Europe/Athens",
        },
        "TR" => CountryLocale {
            language: "tr-TR",
            languages: &["tr-TR", "tr", "en-US", "en"],
            default_timezone: "Europe/Istanbul",
        },
        "UA" => CountryLocale {
            language: "uk-UA",
            languages: &["uk-UA", "uk", "ru-RU", "en-US", "en"],
            default_timezone: "Europe/Kyiv",
        },
        "IN" => CountryLocale {
            language: "en-IN",
            languages: &["en-IN", "en-US", "en", "hi-IN"],
            default_timezone: "Asia/Kolkata",
        },
        "ID" => CountryLocale {
            language: "id-ID",
            languages: &["id-ID", "id", "en-US", "en"],
            default_timezone: "Asia/Jakarta",
        },
        "TH" => CountryLocale {
            language: "th-TH",
            languages: &["th-TH", "th", "en-US", "en"],
            default_timezone: "Asia/Bangkok",
        },
        "VN" => CountryLocale {
            language: "vi-VN",
            languages: &["vi-VN", "vi", "en-US", "en"],
            default_timezone: "Asia/Ho_Chi_Minh",
        },
        "PH" => CountryLocale {
            language: "en-PH",
            languages: &["en-PH", "en-US", "en"],
            default_timezone: "Asia/Manila",
        },
        "IL" => CountryLocale {
            language: "he-IL",
            languages: &["he-IL", "he", "en-US", "en"],
            default_timezone: "Asia/Jerusalem",
        },
        "AE" => CountryLocale {
            language: "ar-AE",
            languages: &["ar-AE", "ar", "en-US", "en"],
            default_timezone: "Asia/Dubai",
        },
        "SA" => CountryLocale {
            language: "ar-SA",
            languages: &["ar-SA", "ar", "en-US", "en"],
            default_timezone: "Asia/Riyadh",
        },
        "EG" => CountryLocale {
            language: "ar-EG",
            languages: &["ar-EG", "ar", "en-US", "en"],
            default_timezone: "Africa/Cairo",
        },
        "ZA" => CountryLocale {
            language: "en-ZA",
            languages: &["en-ZA", "en-GB", "en"],
            default_timezone: "Africa/Johannesburg",
        },
        "NG" => CountryLocale {
            language: "en-NG",
            languages: &["en-NG", "en-GB", "en"],
            default_timezone: "Africa/Lagos",
        },
        _ => return None,
    };
    Some(entry)
}

/// Sensible default locale when a country code is unrecognized.
pub const fn fallback_locale() -> CountryLocale {
    CountryLocale {
        language: "en-US",
        languages: &["en-US", "en"],
        default_timezone: "UTC",
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stealth::presets;

    #[test]
    fn parse_ipwho_is_schema() {
        let payload = br#"{
            "ip": "203.0.113.10",
            "success": true,
            "country": "Japan",
            "country_code": "JP",
            "region": "Tokyo",
            "city": "Shibuya",
            "latitude": 35.6595,
            "longitude": 139.7004,
            "connection": { "isp": "NTT Communications" },
            "timezone": { "id": "Asia/Tokyo", "abbr": "JST" }
        }"#;
        let info = parse_geo_response(payload).unwrap();
        assert_eq!(info.ip, "203.0.113.10");
        assert_eq!(info.country_code, "JP");
        assert_eq!(info.region.as_deref(), Some("Tokyo"));
        assert_eq!(info.city.as_deref(), Some("Shibuya"));
        assert_eq!(info.timezone.as_deref(), Some("Asia/Tokyo"));
        assert_eq!(info.latitude, Some(35.6595));
        assert_eq!(info.longitude, Some(139.7004));
        assert_eq!(info.isp.as_deref(), Some("NTT Communications"));
    }

    #[test]
    fn parse_ipinfo_io_schema() {
        let payload = br#"{
            "ip": "198.51.100.42",
            "city": "Frankfurt am Main",
            "region": "Hesse",
            "country": "DE",
            "loc": "50.1109,8.6821",
            "org": "AS24940 Hetzner Online GmbH",
            "timezone": "Europe/Berlin"
        }"#;
        let info = parse_geo_response(payload).unwrap();
        assert_eq!(info.ip, "198.51.100.42");
        assert_eq!(info.country_code, "DE");
        assert_eq!(info.timezone.as_deref(), Some("Europe/Berlin"));
        assert_eq!(info.latitude, Some(50.1109));
        assert_eq!(info.longitude, Some(8.6821));
        assert_eq!(info.isp.as_deref(), Some("AS24940 Hetzner Online GmbH"));
    }

    #[test]
    fn parse_ipapi_co_and_ip_api_com_schemas() {
        let ipapi = br#"{
            "ip": "192.0.2.5",
            "country_code": "fr",
            "region": "Ile-de-France",
            "city": "Paris",
            "timezone": "Europe/Paris",
            "latitude": 48.8566,
            "longitude": 2.3522,
            "org": "Orange S.A."
        }"#;
        let info = parse_geo_response(ipapi).unwrap();
        assert_eq!(info.country_code, "FR");
        assert_eq!(info.timezone.as_deref(), Some("Europe/Paris"));

        let ip_api_com = br#"{
            "status": "success",
            "query": "192.0.2.99",
            "countryCode": "BR",
            "regionName": "Sao Paulo",
            "city": "Sao Paulo",
            "timezone": "America/Sao_Paulo",
            "lat": -23.5505,
            "lon": -46.6333,
            "isp": "Claro S.A."
        }"#;
        let info2 = parse_geo_response(ip_api_com).unwrap();
        assert_eq!(info2.ip, "192.0.2.99");
        assert_eq!(info2.country_code, "BR");
        assert_eq!(info2.region.as_deref(), Some("Sao Paulo"));
        assert_eq!(info2.isp.as_deref(), Some("Claro S.A."));
    }

    #[test]
    fn parse_rejects_provider_errors() {
        assert!(parse_geo_response(br#"{"success": false, "message": "reserved range"}"#).is_err());
        assert!(parse_geo_response(br#"{"error": true, "reason": "RateLimited"}"#).is_err());
        assert!(parse_geo_response(br#"{"status": "fail", "message": "private range"}"#).is_err());
    }

    #[test]
    fn iana_timezone_validation() {
        assert!(is_valid_iana_timezone("Asia/Tokyo"));
        assert!(is_valid_iana_timezone("America/Argentina/Buenos_Aires"));
        assert!(is_valid_iana_timezone("Etc/GMT+5"));
        assert!(is_valid_iana_timezone("UTC"));
        assert!(!is_valid_iana_timezone(""));
        assert!(!is_valid_iana_timezone("NotATimezone"));
        assert!(!is_valid_iana_timezone("Asia/Tokyo; alert(1)"));
        assert!(!is_valid_iana_timezone("Mars/Olympus_Mons"));
        assert!(!is_valid_iana_timezone("Europe/../London"));
    }

    #[test]
    fn calibrate_aligns_timezone_language_and_passes_validate() {
        let mut profile = presets::chrome_148_windows();
        let geo = GeoInfo {
            ip: "203.0.113.77".into(),
            country_code: "JP".into(),
            region: Some("Tokyo".into()),
            city: Some("Tokyo".into()),
            timezone: Some("Asia/Tokyo".into()),
            latitude: Some(35.6762),
            longitude: Some(139.6503),
            isp: Some("Example ISP".into()),
        };

        calibrate_profile_from_geo(&mut profile, &geo);
        assert_eq!(profile.timezone, "Asia/Tokyo");
        assert_eq!(profile.language, "ja-JP");
        assert_eq!(profile.languages, vec!["ja-JP", "ja", "en-US", "en"]);
        profile
            .validate()
            .expect("calibrated profile must pass validate()");

        // Verify Accept-Language header picks up the calibrated profile languages.
        let hdrs =
            crate::net::headers::nav_headers_for_url(&profile, "http://127.0.0.1:8080/", false);
        let accept_lang = hdrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("accept-language"))
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert!(
            accept_lang.starts_with("ja-JP,ja;q=0.9"),
            "unexpected accept-language: {accept_lang}"
        );
    }

    #[test]
    fn calibrate_falls_back_on_invalid_timezone_and_unknown_country() {
        let mut profile = presets::chrome_148_macos();
        let geo = GeoInfo {
            ip: "198.51.100.1".into(),
            country_code: "DE".into(),
            region: None,
            city: None,
            timezone: Some("INVALID_TZ".into()),
            latitude: None,
            longitude: None,
            isp: None,
        };
        calibrate_profile_from_geo(&mut profile, &geo);
        assert_eq!(profile.timezone, "Europe/Berlin");
        assert_eq!(profile.language, "de-DE");
        profile.validate().unwrap();

        let unknown = GeoInfo {
            ip: "198.51.100.2".into(),
            country_code: "ZZ".into(),
            region: None,
            city: None,
            timezone: Some("Atlantic/Reykjavik".into()),
            latitude: None,
            longitude: None,
            isp: None,
        };
        calibrate_profile_from_geo(&mut profile, &unknown);
        assert_eq!(profile.timezone, "Atlantic/Reykjavik");
        assert_eq!(profile.language, "en-US");
        assert_eq!(profile.languages, vec!["en-US", "en"]);
        profile.validate().unwrap();
    }
}
