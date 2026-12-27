//! RFC 6265 Set-Cookie parsing, HTTP-date parsing, and domain/path matching.

use super::Cookie;

/// True iff `request_domain` is the same as `cookie_domain` or a subdomain
/// of it. Used both to validate a Set-Cookie's `Domain=` attribute (the
/// request URL must be a subdomain of the proposed Domain) and to match
/// stored cookies on outgoing requests.
pub(super) fn domain_matches(request_domain: &str, cookie_domain: &str) -> bool {
    let r = request_domain.trim_start_matches('.').to_lowercase();
    let c = cookie_domain.trim_start_matches('.').to_lowercase();
    r == c || r.ends_with(&format!(".{c}"))
}

/// RFC 6265 §5.1.4 path-match predicate.
///
/// A request path matches a cookie path iff:
/// 1. `request_path` and `cookie_path` are identical, OR
/// 2. `cookie_path` is a prefix of `request_path` and ends with `'/'`, OR
/// 3. `cookie_path` is a prefix of `request_path` and the first character of
///    `request_path` not included in `cookie_path` is `'/'`.
///
/// Prevents prefix confusion such as `Path=/app` matching `/application`.
pub(super) fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if let Some(rest) = request_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

/// Current unix timestamp in seconds (signed so arithmetic with Max-Age
/// deltas can't underflow before the `.max(0)` clamp).
pub(super) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Parse a cookie `Expires=` HTTP-date into a unix timestamp. Handles the
/// RFC 1123 / RFC 850 / asctime-ish forms browsers actually emit (incl. the
/// `… GMT` and `-` dotted-month deletion form). Returns `None` if unparseable
/// — an unparseable Expires is treated as "no expiry" (session cookie), never
/// as a deletion, so a parse miss can't silently drop a live cookie.
pub(super) fn parse_http_date(s: &str) -> Option<u64> {
    let s = s.trim();
    const FORMATS: &[&str] = &[
        "%a, %d %b %Y %H:%M:%S GMT",
        // Abbreviated weekday + 2-digit year (`Mon, 31-May-27 …`) — Ozon and
        // others emit this. MUST come before the 4-digit `%Y` form: `%Y` on
        // "27" mis-parses to year 0027 → a NEGATIVE/epoch-0 timestamp → the
        // expiry guard (`set_cookies`) then DELETES the cookie, so Ozon's
        // antibot cookie is never stored and its 307-redirect loop never breaks.
        // `%y` maps 27 → 2027. (Full-weekday `%A` form below
        // needs "Monday", not "Mon", so it never matched this string.)
        "%a, %d-%b-%y %H:%M:%S GMT",
        "%a, %d-%b-%Y %H:%M:%S GMT",
        "%A, %d-%b-%y %H:%M:%S GMT",
        "%a %b %e %H:%M:%S %Y",
    ];
    for f in FORMATS {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(s, f) {
            let ts = ndt.and_utc().timestamp();
            // A NEGATIVE timestamp = a mis-parse (e.g. a future 2-digit year
            // read as year 00xx). Skip it so a wrong format can't return 0 and
            // trigger a spurious deletion; let a better format (or the session
            // fallback) win.
            if ts >= 0 {
                return Some(ts as u64);
            }
        }
    }
    chrono::DateTime::parse_from_rfc2822(s)
        .ok()
        .map(|dt| dt.timestamp().max(0) as u64)
}

/// Parse a Set-Cookie header value into a Cookie. Honors `Domain=`,
/// `Path=`, `Secure`, `HttpOnly`, `SameSite`, `Max-Age`, and `Expires` attributes.
pub(super) fn parse_set_cookie(
    header: &str,
    request_domain: &str,
    default_path: &str,
) -> Option<Cookie> {
    let mut parts = header.split(';');

    // First part is name=value
    let name_value = parts.next()?.trim();
    let (name, value) = name_value.split_once('=')?;
    let name = name.trim().to_string();
    let value = value.trim().to_string();

    if name.is_empty() {
        return None;
    }

    let mut path = default_path.to_string();
    let mut domain: Option<String> = None;
    let mut secure = false;
    let mut http_only = false;
    let mut same_site: Option<String> = None;
    // Parse Max-Age / Expires so the
    // jar can HONOR deletions. AWS-WAF's challenge.js deletes stale tokens
    // via `aws-waf-token=; expires=Thu, 01 Jan 1970 …` before setting the
    // real one; without parsing expiry we stored those as empty-value
    // cookies, poisoning the Cookie header (`aws-waf-token=; aws-waf-token=…`)
    // so AWS read an empty token and re-served the 202 stub. Verified on imdb.
    let mut max_age: Option<i64> = None;
    let mut expires_str: Option<String> = None;

    for attr in parts {
        let attr = attr.trim();
        let (attr_name, attr_value) = attr
            .split_once('=')
            .map(|(n, v)| (n.trim().to_lowercase(), Some(v.trim())))
            .unwrap_or_else(|| (attr.to_lowercase(), None));

        match attr_name.as_str() {
            "path" => {
                if let Some(v) = attr_value {
                    path = v.to_string();
                }
            }
            "max-age" => {
                if let Some(v) = attr_value {
                    max_age = v.parse::<i64>().ok();
                }
            }
            "expires" => {
                if let Some(v) = attr_value {
                    expires_str = Some(v.to_string());
                }
            }
            "domain" => {
                if let Some(v) = attr_value {
                    let v = v.trim_start_matches('.').to_lowercase();
                    if !v.is_empty() {
                        // Per RFC 6265 §5.3 step 6 — reject the cookie if
                        // the proposed Domain isn't a host-suffix of the
                        // request URL. This prevents `e.mail.ru` from
                        // setting cookies on `evil.com`.
                        if domain_matches(request_domain, &v) {
                            domain = Some(v);
                        }
                        // If the Domain attribute is present but invalid,
                        // the cookie is dropped entirely per spec.
                        else {
                            return None;
                        }
                    }
                }
            }
            "secure" => secure = true,
            "httponly" => http_only = true,
            "samesite" => {
                if let Some(v) = attr_value {
                    if !v.is_empty() {
                        same_site = Some(v.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    // Max-Age takes precedence over Expires (RFC 6265 §5.3). Resolve to an
    // absolute unix timestamp; `set_cookies` treats a past timestamp as a
    // deletion.
    let now = unix_now();
    let expires: Option<u64> = if let Some(ma) = max_age {
        Some((now + ma).max(0) as u64)
    } else if let Some(es) = &expires_str {
        parse_http_date(es)
    } else {
        None
    };

    Some(Cookie {
        name,
        value,
        path,
        domain,
        secure,
        http_only,
        expires,
        same_site,
    })
}
