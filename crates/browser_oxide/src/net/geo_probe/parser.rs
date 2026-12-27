//! Multi-provider GeoIP JSON payload parsing and IANA timezone validation.

use serde_json::Value;

use super::GeoInfo;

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

    let timezone = extract_timezone(obj).filter(|tz| is_valid_iana_timezone(tz));

    if country_code.is_empty() && timezone.is_none() {
        return Err("response contains neither country_code nor valid timezone".to_string());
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
