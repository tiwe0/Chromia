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
    // Invalid timezone with no country_code must fail so endpoint fallback runs.
    assert!(parse_geo_response(br#"{"ip": "203.0.113.1", "timezone": "N/A"}"#).is_err());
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
    let hdrs = crate::net::headers::nav_headers_for_url(&profile, "http://127.0.0.1:8080/", false);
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
