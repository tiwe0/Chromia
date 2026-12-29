//! Ambient environment (`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` / `NO_PROXY`)
//! and OS system proxy detection (macOS `scutil --proxy`, Windows registry) with
//! zero extra crate dependencies and zero `unsafe`.
//!
//! Safety & isolation invariants:
//! - [`super::ProxyConfig::resolve_isolated`] NEVER calls into this module, so
//!   multi-instance isolation remains strictly airtight.
//! - Every env/OS parser accepts pure injected closures or raw strings so unit
//!   tests run deterministically on any host without mutating process env vars.
//! - Setting `CHROMIA_NO_SYSTEM_PROXY=1` (or `true`/`yes`/`on`) disables
//!   ambient `HTTP(S)_PROXY` / `ALL_PROXY` and OS system proxy auto-detection.

use std::net::Ipv4Addr;

use crate::net::error::NetError;

use super::{ProxyAuth, ProxyConfig, ResolvedProxy};

/// Parsed OS-level system proxy settings (preferred endpoint + bypass list).
#[derive(Debug, Clone, PartialEq)]
pub struct SystemProxySettings {
    /// Preferred proxy endpoint (`HTTPS` > `HTTP` > `SOCKS5`).
    pub proxy: ProxyConfig,
    /// Host/CIDR bypass rules (macOS `ExceptionsList` or Windows `ProxyOverride`).
    pub exceptions: Vec<String>,
}

impl SystemProxySettings {
    /// Returns `true` when `target_url` should be routed through [`Self::proxy`]
    /// (i.e. does not match any entry in [`Self::exceptions`]).
    pub fn applies_to_url(&self, target_url: &str) -> bool {
        if self.exceptions.is_empty() {
            return true;
        }
        let Ok(parsed) = url::Url::parse(target_url) else {
            return true;
        };
        let Some(host) = parsed.host_str() else {
            return true;
        };
        let joined = self.exceptions.join(",");
        !matches_no_proxy(host, parsed.port_or_known_default(), &joined)
    }
}

/// Returns `true` when `CHROMIA_NO_SYSTEM_PROXY` is set to a truthy value
/// (`1`, `true`, `yes`, `on`, ASCII case-insensitive).
pub fn is_system_proxy_disabled(lookup: impl Fn(&str) -> Option<String>) -> bool {
    lookup("CHROMIA_NO_SYSTEM_PROXY").is_some_and(|raw| {
        matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
}

/// Normalize a proxy string from env or OS settings, defaulting bare
/// `host:port` values to `default_scheme://host:port`.
pub fn normalize_proxy_candidate(raw: &str, default_scheme: &str) -> Result<ProxyConfig, NetError> {
    let trimmed = raw.trim();
    if trimmed.contains("://") {
        ProxyConfig::parse(trimmed)
    } else {
        ProxyConfig::parse(&format!("{default_scheme}://{trimmed}"))
    }
}

/// Resolve standard proxy environment variables (`HTTPS_PROXY`, `HTTP_PROXY`,
/// `ALL_PROXY`, lowercase equivalents, and `NO_PROXY`/`no_proxy`) for an
/// optional `target_url` using an injected env-lookup closure.
///
/// When `target_url` is `Some`, `NO_PROXY` / `no_proxy` bypass rules are
/// evaluated first and scheme-specific priority is applied (`http://` prefers
/// `HTTP_PROXY` over `ALL_PROXY`; `https://` prefers `HTTPS_PROXY` over
/// `HTTP_PROXY` over `ALL_PROXY`). When `target_url` is `None`, general
/// priority is `HTTPS_PROXY` → `HTTP_PROXY` → `ALL_PROXY`.
pub fn from_env_lookup_for_url(
    target_url: Option<&str>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<ProxyConfig>, NetError> {
    let scheme = if let Some(raw_url) = target_url {
        let parsed = url::Url::parse(raw_url).ok();
        if let Some(ref u) = parsed
            && let Some(host) = u.host_str()
            && let Some(no_proxy) = lookup("NO_PROXY")
                .filter(|v| !v.trim().is_empty())
                .or_else(|| lookup("no_proxy").filter(|v| !v.trim().is_empty()))
            && matches_no_proxy(host, u.port_or_known_default(), &no_proxy)
        {
            return Ok(None);
        }
        parsed.map(|u| u.scheme().to_ascii_lowercase())
    } else {
        None
    };

    let keys: &[&str] = match scheme.as_deref() {
        Some("http" | "ws") => &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"],
        Some("https" | "wss") | None => &[
            "HTTPS_PROXY",
            "https_proxy",
            "HTTP_PROXY",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ],
        Some(_) => &["ALL_PROXY", "all_proxy"],
    };

    for &key in keys {
        if let Some(raw) = lookup(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return normalize_proxy_candidate(trimmed, "http").map(Some);
            }
        }
    }
    Ok(None)
}

/// Parse a `NO_PROXY` / `no_proxy` / `ProxyOverride` string into normalized
/// non-empty bypass rule tokens.
pub fn parse_no_proxy_list(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .flat_map(str::split_ascii_whitespace)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Resolve ambient proxy env vars (`HTTPS_PROXY` → `HTTP_PROXY` → `ALL_PROXY`)
/// together with any `NO_PROXY` / `no_proxy` bypass rules.
pub fn from_env_lookup_with_bypass(
    lookup: impl Fn(&str) -> Option<String>,
) -> Result<Option<ResolvedProxy>, NetError> {
    let Some(config) = from_env_lookup_for_url(None, &lookup)? else {
        return Ok(None);
    };
    let bypass = lookup("NO_PROXY")
        .filter(|v| !v.trim().is_empty())
        .or_else(|| lookup("no_proxy").filter(|v| !v.trim().is_empty()))
        .map(|raw| parse_no_proxy_list(&raw))
        .unwrap_or_default();
    Ok(Some(ResolvedProxy::with_bypass(config, bypass)))
}

/// Resolve standard proxy environment variables for `target_url` from the live
/// process environment (honoring `NO_PROXY` / `no_proxy`).
pub fn from_env_for_url(target_url: &str) -> Result<Option<ProxyConfig>, NetError> {
    from_env_lookup_for_url(Some(target_url), |k| std::env::var(k).ok())
}

/// Evaluate a pre-parsed slice of bypass rules against `(host, port)`.
pub fn matches_no_proxy_list(host: &str, port: Option<u16>, rules: &[String]) -> bool {
    if rules.is_empty() {
        return false;
    }
    let norm_host = normalize_host(host);
    if norm_host.is_empty() {
        return false;
    }
    rules
        .iter()
        .any(|rule| matches_single_no_proxy_rule(&norm_host, port, rule))
}

/// Evaluate `NO_PROXY` / `no_proxy` / OS bypass lists against `(host, port)`.
///
/// Supports:
/// - `*` (match all)
/// - `<local>` (Windows bare-hostname token without `.`)
/// - exact hostnames and IPv4/IPv6 literals (with optional `:port` or `[ipv6]:port`)
/// - domain suffix rules (`.example.com`, `*.example.com`, `example.com`)
/// - IPv4 prefix wildcards (`127.*`) and CIDR blocks (`127.0.0.0/8`, macOS `169.254/16`)
pub fn matches_no_proxy(host: &str, port: Option<u16>, no_proxy: &str) -> bool {
    let norm_host = normalize_host(host);
    if norm_host.is_empty() {
        return false;
    }
    no_proxy
        .split([',', ';'])
        .flat_map(str::split_ascii_whitespace)
        .any(|entry| matches_single_no_proxy_rule(&norm_host, port, entry))
}

fn matches_single_no_proxy_rule(norm_host: &str, port: Option<u16>, entry: &str) -> bool {
    let raw = entry.trim();
    if raw.is_empty() {
        return false;
    }
    if raw == "*" {
        return true;
    }
    if raw.eq_ignore_ascii_case("<local>") {
        return !norm_host.contains('.') && !norm_host.contains(':');
    }

    let (rule_host_raw, rule_port) = split_rule_host_port(raw);
    if let Some(rp) = rule_port
        && port != Some(rp)
    {
        return false;
    }

    if let Some((net, prefix_len)) = parse_ipv4_cidr(rule_host_raw) {
        return norm_host
            .parse::<Ipv4Addr>()
            .is_ok_and(|ip| ipv4_in_cidr(ip, net, prefix_len));
    }

    let rule_lower = rule_host_raw.to_ascii_lowercase();
    if let Some(prefix) = rule_lower.strip_suffix('*') {
        return !prefix.is_empty() && norm_host.starts_with(prefix);
    }

    let suffix = rule_lower
        .strip_prefix("*.")
        .or_else(|| rule_lower.strip_prefix('.'))
        .unwrap_or(&rule_lower);
    let suffix = normalize_host(suffix);
    if suffix.is_empty() {
        return false;
    }
    if norm_host == suffix {
        return true;
    }
    // Domain-suffix match for non-IP hostnames (`sub.corp.local` matches `corp.local`).
    norm_host.parse::<std::net::IpAddr>().is_err()
        && suffix.parse::<std::net::IpAddr>().is_err()
        && norm_host.len() > suffix.len()
        && norm_host.ends_with(&suffix)
        && norm_host.as_bytes()[norm_host.len() - suffix.len() - 1] == b'.'
}

fn normalize_host(host: &str) -> String {
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    unbracketed.trim_end_matches('.').to_ascii_lowercase()
}

fn split_rule_host_port(rule: &str) -> (&str, Option<u16>) {
    if let Some(rest) = rule.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        let host = &rest[..end];
        let after = &rest[end + 1..];
        if let Some(port_str) = after.strip_prefix(':')
            && let Ok(p) = port_str.parse::<u16>()
        {
            return (host, Some(p));
        }
        return (host, None);
    }
    // Only split `:port` when there is a single colon (IPv6 literals have >= 2 colons).
    if rule.matches(':').count() == 1
        && let Some((h, p_str)) = rule.split_once(':')
        && let Ok(p) = p_str.parse::<u16>()
    {
        return (h, Some(p));
    }
    (rule, None)
}

/// Parse IPv4 CIDR notation including macOS `scutil --proxy` shorthand (e.g. `169.254/16`).
fn parse_ipv4_cidr(s: &str) -> Option<(Ipv4Addr, u8)> {
    let (addr_part, prefix_str) = s.split_once('/')?;
    let prefix_len: u8 = prefix_str.parse().ok()?;
    if prefix_len > 32 {
        return None;
    }
    if let Ok(ip) = addr_part.parse::<Ipv4Addr>() {
        return Some((ip, prefix_len));
    }
    let parts: Vec<&str> = addr_part.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut octets = [0u8; 4];
    for (idx, part) in parts.iter().enumerate() {
        octets[idx] = part.parse::<u8>().ok()?;
    }
    Some((Ipv4Addr::from(octets), prefix_len))
}

fn ipv4_in_cidr(ip: Ipv4Addr, net: Ipv4Addr, prefix_len: u8) -> bool {
    if prefix_len == 0 {
        return true;
    }
    let mask = !0u32 << (32 - prefix_len);
    (u32::from(ip) & mask) == (u32::from(net) & mask)
}

// ---------------------------------------------------------------------------
// OS System Proxy Parsers (pure & unit-testable on all platforms)
// ---------------------------------------------------------------------------

/// Parse macOS `scutil --proxy` dictionary output.
///
/// Priority order: `HTTPS` (`HTTPSEnable`) → `HTTP` (`HTTPEnable`) → `SOCKS5`
/// (`SOCKSEnable`). Note that macOS `HTTPSProxy` speaks plain HTTP CONNECT to
/// the proxy hop (`tls: false`), matching Clash / Surge / V2Ray / Charles.
pub fn parse_scutil_proxy(output: &str) -> Option<SystemProxySettings> {
    let mut http_enable = false;
    let mut http_host: Option<String> = None;
    let mut http_port: Option<u16> = None;

    let mut https_enable = false;
    let mut https_host: Option<String> = None;
    let mut https_port: Option<u16> = None;

    let mut socks_enable = false;
    let mut socks_host: Option<String> = None;
    let mut socks_port: Option<u16> = None;

    let mut exceptions = Vec::new();
    let mut in_exceptions = false;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            if let Some((_, val)) = line.split_once(':') {
                let item = val.trim();
                if !item.is_empty() {
                    exceptions.push(item.to_string());
                }
            }
            continue;
        }
        let Some((raw_k, raw_v)) = line.split_once(':') else {
            continue;
        };
        let key = raw_k.trim();
        let val = raw_v.trim();

        match key {
            "ExceptionsList" if val.contains("<array>") => {
                in_exceptions = true;
            }
            "HTTPEnable" => http_enable = val == "1",
            "HTTPProxy" if !val.is_empty() => http_host = Some(val.to_string()),
            "HTTPPort" => http_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            "HTTPSEnable" => https_enable = val == "1",
            "HTTPSProxy" if !val.is_empty() => https_host = Some(val.to_string()),
            "HTTPSPort" => https_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            "SOCKSEnable" => socks_enable = val == "1",
            "SOCKSProxy" if !val.is_empty() => socks_host = Some(val.to_string()),
            "SOCKSPort" => socks_port = val.parse::<u16>().ok().filter(|&p| p > 0),
            _ => {}
        }
    }

    let https_proxy = https_enable
        .then(|| build_os_http_proxy(https_host.as_deref(), https_port))
        .flatten();
    let http_proxy = http_enable
        .then(|| build_os_http_proxy(http_host.as_deref(), http_port))
        .flatten();
    let socks_proxy = socks_enable
        .then(|| build_os_socks_proxy(socks_host.as_deref(), socks_port))
        .flatten();

    let proxy = https_proxy.or(http_proxy).or(socks_proxy)?;

    Some(SystemProxySettings { proxy, exceptions })
}

fn build_os_http_proxy(host: Option<&str>, port: Option<u16>) -> Option<ProxyConfig> {
    Some(ProxyConfig::Http {
        host: sanitize_os_host(host?)?,
        port: port?,
        auth: ProxyAuth::None,
        tls: false,
    })
}

fn build_os_socks_proxy(host: Option<&str>, port: Option<u16>) -> Option<ProxyConfig> {
    Some(ProxyConfig::Socks5 {
        host: sanitize_os_host(host?)?,
        port: port?,
        auth: ProxyAuth::None,
    })
}

/// Parse Windows `Internet Settings` proxy registry fields (`ProxyEnable`,
/// `ProxyServer`, optional `ProxyOverride`).
///
/// Supports both single-endpoint (`"127.0.0.1:7890"`, `"socks5://127.0.0.1:1080"`)
/// and per-scheme semicolon maps (`"http=127.0.0.1:8080;https=127.0.0.1:8443;socks=127.0.0.1:1080"`),
/// preferring `https` → `http` → `socks`.
pub fn parse_windows_proxy(
    proxy_enable: bool,
    proxy_server: &str,
    proxy_override: Option<&str>,
) -> Option<SystemProxySettings> {
    if !proxy_enable {
        return None;
    }
    let trimmed = proxy_server.trim();
    if trimmed.is_empty() {
        return None;
    }

    let exceptions: Vec<String> = proxy_override
        .unwrap_or_default()
        .split([';', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();

    let proxy = if trimmed.contains('=') {
        let mut https_cand: Option<&str> = None;
        let mut http_cand: Option<&str> = None;
        let mut socks_cand: Option<&str> = None;

        for part in trimmed.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((scheme, addr)) = part.split_once('=') {
                let addr = addr.trim();
                if addr.is_empty() {
                    continue;
                }
                match scheme.trim().to_ascii_lowercase().as_str() {
                    "https" => https_cand = Some(addr),
                    "http" => http_cand = Some(addr),
                    "socks" | "socks5" => socks_cand = Some(addr),
                    _ => {}
                }
            }
        }

        // Windows `https=host:port` specifies an HTTP CONNECT proxy for HTTPS.
        // Fall through cleanly if a higher-priority entry is malformed.
        https_cand
            .and_then(|addr| normalize_proxy_candidate(addr, "http").ok())
            .or_else(|| http_cand.and_then(|addr| normalize_proxy_candidate(addr, "http").ok()))
            .or_else(|| {
                socks_cand.and_then(|addr| normalize_proxy_candidate(addr, "socks5").ok())
            })?
    } else {
        normalize_proxy_candidate(trimmed, "http").ok()?
    };

    Some(SystemProxySettings { proxy, exceptions })
}

/// Parse Windows `reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings"`
/// stdout into [`SystemProxySettings`].
pub fn parse_reg_query_output(output: &str) -> Option<SystemProxySettings> {
    let mut proxy_enable = false;
    let mut proxy_server: Option<String> = None;
    let mut proxy_override: Option<String> = None;

    for raw_line in output.lines() {
        let line = raw_line.trim();
        let mut parts = line
            .splitn(3, char::is_whitespace)
            .filter(|s| !s.is_empty());
        let Some(name) = parts.next() else {
            continue;
        };
        let rest = line[name.len()..].trim_start();
        let Some((_reg_type, val_raw)) = rest.split_once(char::is_whitespace) else {
            continue;
        };
        let val = val_raw.trim();
        match name {
            "ProxyEnable" => {
                proxy_enable = val.eq_ignore_ascii_case("0x1") || val == "1";
            }
            "ProxyServer" if !val.is_empty() => proxy_server = Some(val.to_string()),
            "ProxyOverride" if !val.is_empty() => proxy_override = Some(val.to_string()),
            _ => {}
        }
    }

    parse_windows_proxy(
        proxy_enable,
        proxy_server.as_deref()?,
        proxy_override.as_deref(),
    )
}

fn sanitize_os_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains(['\r', '\n', ' ', '\t']) {
        return None;
    }
    if trimmed.contains(':') && !trimmed.starts_with('[') {
        Some(format!("[{trimmed}]"))
    } else {
        Some(trimmed.to_string())
    }
}

/// Detect the active OS system proxy settings (macOS `scutil --proxy`, Windows
/// `Internet Settings` registry), returning `None` if disabled via
/// `CHROMIA_NO_SYSTEM_PROXY=1` or unavailable.
pub fn detect_system_proxy_settings() -> Option<SystemProxySettings> {
    if is_system_proxy_disabled(|k| std::env::var(k).ok()) {
        return None;
    }
    detect_system_proxy_os()
}

/// Detect the preferred OS system [`ProxyConfig`], returning `None` if disabled
/// via `CHROMIA_NO_SYSTEM_PROXY=1` or no system proxy is configured.
pub fn detect_system_proxy() -> Option<ProxyConfig> {
    detect_system_proxy_settings().map(|s| s.proxy)
}

#[cfg(target_os = "macos")]
fn detect_system_proxy_os() -> Option<SystemProxySettings> {
    let output = std::process::Command::new("scutil")
        .arg("--proxy")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_scutil_proxy(&stdout)
}

#[cfg(target_os = "windows")]
fn detect_system_proxy_os() -> Option<SystemProxySettings> {
    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_reg_query_output(&stdout)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn detect_system_proxy_os() -> Option<SystemProxySettings> {
    None
}
