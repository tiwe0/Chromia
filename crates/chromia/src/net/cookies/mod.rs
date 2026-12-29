//! Simple cookie jar for persisting cookies across requests.

mod parser;
#[cfg(test)]
mod tests;

use parser::{domain_matches, parse_set_cookie, path_matches, unix_now};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use url::Url;

/// A simple cookie jar that stores cookies per domain.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CookieJar {
    /// Cookies keyed by domain → (name → Cookie)
    cookies: HashMap<String, HashMap<String, Cookie>>,
}

/// Serializable snapshot of a single cookie stored in a [`CookieJar`].
///
/// Captures all RFC 6265 attributes needed to round-trip cookies across
/// browser restarts or transfer them between isolated [`CookieJar`]s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedCookie {
    pub name: String,
    pub value: String,
    /// Effective storage domain (lowercased, without leading dot).
    pub domain: String,
    pub path: String,
    /// Expiry as Unix timestamp in seconds (`None` = session cookie).
    #[serde(default)]
    pub expires: Option<u64>,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    /// Optional `SameSite` attribute (e.g. `"Lax"`, `"Strict"`, `"None"`).
    #[serde(default)]
    pub same_site: Option<String>,
    /// True when the cookie was set without a `Domain=` attribute (matches
    /// only the exact host).
    #[serde(default)]
    pub host_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Cookie {
    pub(super) name: String,
    pub(super) value: String,
    pub(super) path: String,
    /// Domain= attribute parsed from the Set-Cookie header (leading dot
    /// stripped, lowercased). `None` means host-only cookie — only the
    /// exact request domain matches. `Some(d)` is the suffix-match scope.
    /// Fixes mail-ru cookie relay.
    #[serde(default)]
    pub(super) domain: Option<String>,
    pub(super) secure: bool,
    pub(super) http_only: bool,
    /// Expiry as unix timestamp, None = session cookie
    pub(super) expires: Option<u64>,
    /// Optional SameSite attribute parsed from Set-Cookie.
    #[serde(default)]
    pub(super) same_site: Option<String>,
}

impl CookieJar {
    pub fn new() -> Self {
        Self::default()
    }

    /// Total cookie count across all domains (diagnostics).
    pub fn cookie_count(&self) -> usize {
        self.cookies.values().map(|m| m.len()).sum()
    }

    /// Parse and store cookies from Set-Cookie response headers.
    ///
    /// Honors the `Domain=` attribute when present so subdomain → parent-
    /// domain redirects carry cookies correctly (e.g., `e.mail.ru`
    /// setting `Domain=.mail.ru` makes the cookie visible on
    /// `mail.ru/?afterReload`). Cross-domain Set-Cookie attempts (e.g.,
    /// `e.mail.ru` setting `Domain=evil.com`) are rejected per RFC 6265
    /// §5.3 step 6 — host-suffix-match only.
    pub fn set_cookies(&mut self, url: &Url, set_cookie_headers: &[String]) {
        let request_domain = match url.host_str() {
            Some(d) => d.to_lowercase(),
            None => return,
        };

        let now = unix_now().max(0) as u64;
        for header in set_cookie_headers {
            if let Some(cookie) = parse_set_cookie(header, &request_domain, url.path()) {
                // Use the cookie's domain (Domain= attribute) if it's a
                // host-suffix-match of the request URL. Otherwise fall
                // back to the request domain (host-only cookie per spec).
                let store_domain = match &cookie.domain {
                    Some(d) if domain_matches(&request_domain, d) => d.clone(),
                    _ => request_domain.clone(),
                };
                // A Set-Cookie whose expiry is in the past
                // is a DELETION (RFC 6265 §5.3 step 11) — remove the matching
                // cookie instead of storing an empty-value entry. Without
                // this, AWS-WAF's `aws-waf-token=; expires=1970` deletes left
                // an empty `aws-waf-token=` in the Cookie header that AWS read
                // before the real token → 202 stub on every reload.
                if cookie.expires.is_some_and(|e| e <= now) {
                    if let Some(bucket) = self.cookies.get_mut(&store_domain) {
                        bucket.remove(&cookie.name);
                        if bucket.is_empty() {
                            self.cookies.remove(&store_domain);
                        }
                    }
                    continue;
                }
                self.cookies
                    .entry(store_domain)
                    .or_default()
                    .insert(cookie.name.clone(), cookie);
            }
        }
    }

    /// Get the Cookie header value for a given URL.
    pub fn cookies_for(&self, url: &Url) -> Option<String> {
        self.matching_cookies(url, true)
    }

    /// Get the `document.cookie`-visible cookie string for a given URL.
    ///
    /// Identical to [`Self::cookies_for`], except `HttpOnly` cookies are excluded
    /// per RFC 6265 / HTML spec so JavaScript `document.cookie` never observes
    /// `HttpOnly` credentials while outgoing HTTP requests still include them.
    pub fn js_cookies_for(&self, url: &Url) -> Option<String> {
        self.matching_cookies(url, false)
    }

    fn matching_cookies(&self, url: &Url, include_http_only: bool) -> Option<String> {
        let request_domain = url.host_str()?.to_lowercase();
        let path = url.path();
        let is_secure = url.scheme() == "https";
        let now = unix_now().max(0) as u64;

        let mut pairs = Vec::new();

        // Check exact domain and parent domains via the canonical
        // host-suffix-match. Honors host-only cookies (cookie.domain
        // is None) by requiring exact domain equality.
        for (stored_domain, cookies) in &self.cookies {
            if !domain_matches(&request_domain, stored_domain) {
                continue;
            }
            for cookie in cookies.values() {
                if !include_http_only && cookie.http_only {
                    continue;
                }
                // Skip expired cookies per RFC 6265.
                if cookie.expires.is_some_and(|e| e <= now) {
                    continue;
                }
                // Host-only cookies (no Domain= attribute parsed):
                // only the exact request domain matches per RFC 6265.
                if cookie.domain.is_none() && request_domain != *stored_domain {
                    continue;
                }
                if cookie.secure && !is_secure {
                    continue;
                }
                // RFC 6265 §5.1.4 path matching: exact match or segment boundary.
                if !path_matches(path, &cookie.path) {
                    continue;
                }
                pairs.push(format!("{}={}", cookie.name, cookie.value));
            }
        }

        if pairs.is_empty() {
            None
        } else {
            Some(pairs.join("; "))
        }
    }

    /// Export all non-expired cookies in this jar as a deterministically sorted
    /// list of [`PersistedCookie`] snapshots.
    pub fn export_cookies(&self) -> Vec<PersistedCookie> {
        let now = unix_now().max(0) as u64;
        let mut out = Vec::new();
        for (stored_domain, bucket) in &self.cookies {
            for cookie in bucket.values() {
                if cookie.expires.is_some_and(|e| e <= now) {
                    continue;
                }
                let host_only = cookie.domain.is_none();
                let domain = cookie
                    .domain
                    .clone()
                    .unwrap_or_else(|| stored_domain.clone());
                out.push(PersistedCookie {
                    name: cookie.name.clone(),
                    value: cookie.value.clone(),
                    domain,
                    path: cookie.path.clone(),
                    expires: cookie.expires,
                    secure: cookie.secure,
                    http_only: cookie.http_only,
                    same_site: cookie.same_site.clone(),
                    host_only,
                });
            }
        }
        out.sort_by(|a, b| {
            a.domain
                .cmp(&b.domain)
                .then_with(|| a.path.cmp(&b.path))
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// Import a slice of [`PersistedCookie`] snapshots into this jar.
    ///
    /// Expired entries delete any existing cookie with the same domain+name
    /// (RFC 6265 deletion semantics) and are not inserted. Invalid entries with
    /// an empty domain or empty name are silently ignored.
    pub fn import_cookies(&mut self, cookies: &[PersistedCookie]) {
        let now = unix_now().max(0) as u64;
        for pc in cookies {
            let store_domain = pc.domain.trim_start_matches('.').to_ascii_lowercase();
            if store_domain.is_empty() || pc.name.is_empty() {
                continue;
            }
            if pc.expires.is_some_and(|e| e <= now) {
                if let Some(bucket) = self.cookies.get_mut(&store_domain) {
                    bucket.remove(&pc.name);
                    if bucket.is_empty() {
                        self.cookies.remove(&store_domain);
                    }
                }
                continue;
            }
            let path = if pc.path.is_empty() {
                "/".to_string()
            } else {
                pc.path.clone()
            };
            let cookie = Cookie {
                name: pc.name.clone(),
                value: pc.value.clone(),
                path,
                domain: if pc.host_only {
                    None
                } else {
                    Some(store_domain.clone())
                },
                secure: pc.secure,
                http_only: pc.http_only,
                expires: pc.expires,
                same_site: pc.same_site.clone(),
            };
            self.cookies
                .entry(store_domain)
                .or_default()
                .insert(cookie.name.clone(), cookie);
        }
    }

    /// Persist the jar to a JSON file. Atomic via tempfile + rename.
    /// Used to accumulate challenge-vendor (and other) trust across pipeline runs:
    /// once /tl issues us a session, we keep tkrm_alpekz_*, AKA_A2 etc.
    /// for subsequent runs which lifts our reputation score.
    pub fn save_to_file(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Load a jar from a JSON file. Returns an empty jar if the file
    /// doesn't exist (first-run case). Returns an error only if the
    /// file exists but is malformed.
    pub fn load_from_file(path: &std::path::Path) -> std::io::Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes = std::fs::read(path)?;
        serde_json::from_slice(&bytes).map_err(std::io::Error::other)
    }

    /// Remove all stored cookies whose stored-domain key is a host-
    /// suffix-match of `target_domain` (i.e. the cookie belongs to
    /// `target_domain` itself or any of its subdomains).
    ///
    /// Used for the x.com / twitter.com rebrand-collision band-aid:
    /// clearing `twitter.com` before a fresh `x.com` nav prevents the
    /// cross-identity cookie poisoning that triggers x.com's WAF.
    /// Returns the number of (domain → cookie-map) buckets evicted —
    /// useful for the call-site to log when the band-aid fired.
    pub fn clear_for_domain(&mut self, target_domain: &str) -> usize {
        let target = target_domain.trim_start_matches('.').to_ascii_lowercase();
        let before = self.cookies.len();
        self.cookies
            .retain(|stored, _| !domain_matches(stored, &target));
        before - self.cookies.len()
    }
}
