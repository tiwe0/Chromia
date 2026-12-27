//! Country-code → primary locale, `Accept-Language` list, and canonical
//! fallback IANA timezone lookup table.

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
