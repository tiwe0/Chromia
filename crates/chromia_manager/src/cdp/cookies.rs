//! Chrome CDP cookie conversion and `Storage.*` / `Network.*` cookie operations
//! backed directly by [`chromia::host::InstanceHandle::export_state`] and
//! [`chromia::host::InstanceHandle::import_state`].

use crate::cdp::protocol::{CdpErrorObj, CdpResult};
use chromia::host::InstanceHandle;
use chromia::profile_store::{PersistedCookie, PersistedState};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

/// Incoming CDP `Network.CookieParam` object used by `Storage.setCookies`,
/// `Network.setCookies`, and `Network.setCookie`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpCookieParam {
    pub name: String,
    pub value: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub secure: Option<bool>,
    #[serde(default)]
    pub http_only: Option<bool>,
    #[serde(default)]
    pub same_site: Option<String>,
    #[serde(default)]
    pub expires: Option<f64>,
}

/// Parameters for `Network.deleteCookies`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCookiesParams {
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub domain: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
}

/// Converts a Chromia [`PersistedCookie`] to Chrome's CDP `Network.Cookie` JSON.
pub fn persisted_to_cdp_cookie(c: &PersistedCookie) -> Value {
    let clean_domain = c.domain.trim_start_matches('.');
    let wire_domain = if c.host_only {
        clean_domain.to_string()
    } else {
        format!(".{clean_domain}")
    };
    let expires = c.expires.map(|e| e as f64).unwrap_or(-1.0);
    let session = c.expires.is_none();
    let size = c.name.len() + c.value.len();
    let mut obj = json!({
        "name": c.name,
        "value": c.value,
        "domain": wire_domain,
        "path": c.path,
        "expires": expires,
        "size": size,
        "httpOnly": c.http_only,
        "secure": c.secure,
        "session": session,
        "priority": "Medium",
        "sameParty": false,
        "sourceScheme": if c.secure { "Secure" } else { "NonSecure" },
    });
    if let Some(ss) = c.same_site.as_deref().and_then(normalize_same_site)
        && let Some(map) = obj.as_object_mut()
    {
        map.insert("sameSite".to_string(), Value::String(ss.to_string()));
    }
    obj
}

/// Converts a CDP [`CdpCookieParam`] into a Chromia [`PersistedCookie`].
pub fn cdp_param_to_persisted(param: &CdpCookieParam) -> CdpResult<PersistedCookie> {
    if param.name.is_empty() {
        return Err(CdpErrorObj::invalid_params("cookie name must not be empty"));
    }

    let parsed_url = param
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Url::parse)
        .transpose()
        .map_err(|e| CdpErrorObj::invalid_params(format!("invalid cookie url: {e}")))?;

    let (domain, host_only) = match param
        .domain
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw_domain) => {
            let has_dot = raw_domain.starts_with('.');
            let clean = raw_domain.trim_start_matches('.').to_ascii_lowercase();
            if clean.is_empty() {
                return Err(CdpErrorObj::invalid_params("cookie domain is empty"));
            }
            (clean, !has_dot)
        }
        None => {
            let host = parsed_url
                .as_ref()
                .and_then(|u| u.host_str())
                .map(str::to_ascii_lowercase)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    CdpErrorObj::invalid_params(
                        "cookie must specify either 'domain' or a valid 'url'",
                    )
                })?;
            (host, true)
        }
    };

    let path = match param.path.as_deref().filter(|s| !s.is_empty()) {
        Some(p) => p.to_string(),
        None => parsed_url
            .as_ref()
            .map(default_cookie_path_from_url)
            .unwrap_or_else(|| "/".to_string()),
    };

    let secure = param
        .secure
        .unwrap_or_else(|| parsed_url.as_ref().is_some_and(|u| u.scheme() == "https"));

    let expires = match param.expires {
        None => None,
        Some(e) if !e.is_finite() || e < 0.0 => None,
        Some(e) => Some(e.floor() as u64),
    };

    let same_site = param
        .same_site
        .as_deref()
        .and_then(normalize_same_site)
        .map(str::to_string);

    Ok(PersistedCookie {
        name: param.name.clone(),
        value: param.value.clone(),
        domain,
        path,
        expires,
        secure,
        http_only: param.http_only.unwrap_or(false),
        same_site,
        host_only,
    })
}

/// Exports cookies from `instance`, optionally filtering to cookies matching at
/// least one URL in `filter_urls` (RFC 6265 domain/path/secure matching).
pub async fn get_cookies(
    instance: &InstanceHandle,
    filter_urls: Option<&[String]>,
) -> CdpResult<Vec<Value>> {
    let state = instance.export_state().await?;
    let has_filter = filter_urls.is_some_and(|u| !u.is_empty());
    let parsed_filters: Vec<Url> = filter_urls
        .unwrap_or(&[])
        .iter()
        .filter_map(|raw| Url::parse(raw).ok())
        .collect();

    let out = state
        .cookies
        .iter()
        .filter(|c| {
            if !has_filter {
                true
            } else {
                parsed_filters.iter().any(|u| cookie_matches_url(c, u))
            }
        })
        .map(persisted_to_cdp_cookie)
        .collect();
    Ok(out)
}

/// Imports a batch of CDP cookies into `instance` (immediately visible to both
/// outgoing HTTP requests and all open tabs' `document.cookie` mirrors).
pub async fn set_cookies(instance: &InstanceHandle, params: &[CdpCookieParam]) -> CdpResult<()> {
    if params.is_empty() {
        return Ok(());
    }
    let mut cookies = Vec::with_capacity(params.len());
    for p in params {
        cookies.push(cdp_param_to_persisted(p)?);
    }
    instance
        .import_state(PersistedState {
            cookies,
            ..PersistedState::default()
        })
        .await?;
    Ok(())
}

/// Clears all cookies from `instance` by issuing RFC 6265 expiry deletions via
/// [`InstanceHandle::import_state`], updating both the HTTP jar and all open
/// tabs' JS cookie mirrors.
pub async fn clear_cookies(instance: &InstanceHandle) -> CdpResult<()> {
    let state = instance.export_state().await?;
    if state.cookies.is_empty() {
        return Ok(());
    }
    let deletions: Vec<PersistedCookie> = state
        .cookies
        .into_iter()
        .map(|mut c| {
            c.expires = Some(1);
            c
        })
        .collect();
    instance
        .import_state(PersistedState {
            cookies: deletions,
            ..PersistedState::default()
        })
        .await?;
    Ok(())
}

/// Deletes cookies matching `params` (`name` plus optional `url`/`domain`/`path`)
/// from `instance`.
pub async fn delete_cookies(
    instance: &InstanceHandle,
    params: &DeleteCookiesParams,
) -> CdpResult<()> {
    if params.name.is_empty() {
        return Err(CdpErrorObj::invalid_params("cookie name must not be empty"));
    }
    let state = instance.export_state().await?;
    let filter_url = params
        .url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Url::parse)
        .transpose()
        .map_err(|e| CdpErrorObj::invalid_params(format!("invalid url: {e}")))?;
    let filter_domain = params
        .domain
        .as_deref()
        .map(|d| d.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            filter_url
                .as_ref()
                .and_then(|u| u.host_str())
                .map(str::to_ascii_lowercase)
        });
    let filter_path = params.path.as_deref().filter(|s| !s.is_empty());

    let deletions: Vec<PersistedCookie> = state
        .cookies
        .into_iter()
        .filter(|c| {
            if c.name != params.name {
                return false;
            }
            if let Some(ref dom) = filter_domain {
                let stored = c.domain.trim_start_matches('.').to_ascii_lowercase();
                if c.host_only {
                    if stored != *dom {
                        return false;
                    }
                } else if !domain_matches(dom, &stored) && stored != *dom {
                    return false;
                }
            }
            if let Some(p) = filter_path
                && c.path != p
            {
                return false;
            }
            true
        })
        .map(|mut c| {
            c.expires = Some(1);
            c
        })
        .collect();

    if !deletions.is_empty() {
        instance
            .import_state(PersistedState {
                cookies: deletions,
                ..PersistedState::default()
            })
            .await?;
    }
    Ok(())
}

fn normalize_same_site(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "strict" => Some("Strict"),
        "lax" => Some("Lax"),
        "none" => Some("None"),
        _ => None,
    }
}

fn default_cookie_path_from_url(url: &Url) -> String {
    let path = url.path();
    if path.is_empty() || !path.starts_with('/') {
        return "/".to_string();
    }
    match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => path[..idx].to_string(),
    }
}

fn domain_matches(request_host: &str, cookie_domain: &str) -> bool {
    let r = request_host.trim_start_matches('.').to_ascii_lowercase();
    let c = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    r == c || r.ends_with(&format!(".{c}"))
}

fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if request_path == cookie_path {
        return true;
    }
    if let Some(rest) = request_path.strip_prefix(cookie_path) {
        return cookie_path.ends_with('/') || rest.starts_with('/');
    }
    false
}

fn cookie_matches_url(cookie: &PersistedCookie, url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let req_host = host.to_ascii_lowercase();
    let stored_domain = cookie.domain.trim_start_matches('.').to_ascii_lowercase();
    if cookie.host_only {
        if req_host != stored_domain {
            return false;
        }
    } else if !domain_matches(&req_host, &stored_domain) {
        return false;
    }
    if cookie.secure && url.scheme() != "https" {
        return false;
    }
    path_matches(url.path(), &cookie.path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persisted_cookie_maps_to_chrome_cdp_schema() {
        let host_only = PersistedCookie {
            name: "sid".to_string(),
            value: "abc123".to_string(),
            domain: "127.0.0.1".to_string(),
            path: "/".to_string(),
            expires: None,
            secure: false,
            http_only: true,
            same_site: Some("lax".to_string()),
            host_only: true,
        };
        let v = persisted_to_cdp_cookie(&host_only);
        assert_eq!(v["name"], "sid");
        assert_eq!(v["value"], "abc123");
        assert_eq!(v["domain"], "127.0.0.1");
        assert_eq!(v["path"], "/");
        assert_eq!(v["expires"], -1.0);
        assert_eq!(v["size"], 9);
        assert_eq!(v["httpOnly"], true);
        assert_eq!(v["secure"], false);
        assert_eq!(v["session"], true);
        assert_eq!(v["sameSite"], "Lax");

        let domain_wide = PersistedCookie {
            host_only: false,
            domain: "example.com".to_string(),
            expires: Some(1_893_456_000),
            same_site: None,
            ..host_only
        };
        let v2 = persisted_to_cdp_cookie(&domain_wide);
        assert_eq!(v2["domain"], ".example.com");
        assert_eq!(v2["session"], false);
        assert_eq!(v2["expires"], 1_893_456_000.0);
        assert!(v2.get("sameSite").is_none());
    }

    #[test]
    fn cdp_param_conversion_handles_url_domain_and_session_expiry() {
        let p = CdpCookieParam {
            name: "tok".to_string(),
            value: "v1".to_string(),
            url: Some("https://sub.example.com/app/page".to_string()),
            domain: None,
            path: None,
            secure: None,
            http_only: Some(true),
            same_site: Some("Strict".to_string()),
            expires: Some(-1.0),
        };
        let pc = cdp_param_to_persisted(&p).unwrap();
        assert_eq!(pc.domain, "sub.example.com");
        assert!(pc.host_only);
        assert_eq!(pc.path, "/app");
        assert!(pc.secure);
        assert!(pc.http_only);
        assert_eq!(pc.expires, None);
        assert_eq!(pc.same_site.as_deref(), Some("Strict"));

        let u_match = Url::parse("https://sub.example.com/app/other").unwrap();
        let u_miss = Url::parse("http://sub.example.com/app/other").unwrap();
        assert!(cookie_matches_url(&pc, &u_match));
        assert!(!cookie_matches_url(&pc, &u_miss));
    }
}
