//! HTTP CONNECT and SOCKS5 proxy support.
//!
//! Phase 7 follow-up T1C — gives `StealthProfile.proxy` a real
//! implementation so we can route requests through residential
//! proxies / IP rotators when the direct path is reputation-blocked
//! (by various challenge / bot-detection vendors).
//!
//! ## Supported schemes
//!
//! - `http://[user[:pass]@]host:port` — uses HTTP/1.1 `CONNECT host:port`
//!   tunneling. The TLS handshake then runs unchanged on the tunnel.
//! - `https://[user[:pass]@]host:port` — same as `http://` but the hop
//!   to the proxy is itself TLS-wrapped (TLS-in-TLS); we currently
//!   plain-CONNECT and warn — a tiny fraction of providers require it.
//! - `socks5://[user[:pass]@]host:port` / `socks5h://[user[:pass]@]host:port` —
//!   RFC 1928 SOCKS5 with optional RFC 1929 username/password auth (hostnames are
//!   always resolved remotely via ATYP=0x03 DOMAINNAME so local DNS never leaks).
//!
//! ## Selection
//!
//! For legacy shared/default clients ([`ProxyConfig::resolve`]):
//! 1. `BROWSER_OXIDE_PROXY` env var (override; useful for one-off CI runs)
//! 2. `StealthProfile.proxy` field on the active profile
//!
//! For isolated per-instance clients ([`ProxyConfig::resolve_isolated`]):
//! 1. Explicit per-instance `proxy_override`
//! 2. `StealthProfile.proxy` field on the profile
//!
//! `resolve_isolated` NEVER reads `BROWSER_OXIDE_PROXY`, guaranteeing zero
//! cross-instance bleed or silent env overrides.
//!
//! If absent, no proxy is used (direct connect via `tcp::happy_eyeballs`).

mod handshake;
#[cfg(test)]
mod tests;

use std::time::Duration;

use tokio::net::TcpStream;

use crate::net::error::NetError;
use crate::net::tcp::DnsCache;

#[derive(Debug, Clone, PartialEq)]
pub enum ProxyAuth {
    None,
    UserPass(String, String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProxyConfig {
    Http {
        host: String,
        port: u16,
        auth: ProxyAuth,
        /// True for `https://` proxy URLs (TLS-wrapped hop).
        tls: bool,
    },
    Socks5 {
        host: String,
        port: u16,
        auth: ProxyAuth,
    },
}

impl ProxyConfig {
    /// Resolve the active proxy config:
    ///
    /// 1. `BROWSER_OXIDE_PROXY` env var (override)
    /// 2. `profile_proxy` (the `StealthProfile.proxy` string)
    ///
    /// Returns `None` if neither is set.
    pub fn resolve(profile_proxy: Option<&str>) -> Result<Option<Self>, NetError> {
        if let Ok(env) = std::env::var("BROWSER_OXIDE_PROXY") {
            if !env.is_empty() {
                return Self::parse(&env).map(Some);
            }
        }
        match profile_proxy {
            Some(s) if !s.is_empty() => Self::parse(s).map(Some),
            _ => Ok(None),
        }
    }

    /// Resolve an explicit proxy configuration for an isolated browser instance.
    ///
    /// Priority order:
    /// 1. `instance_proxy` (if `Some` and non-empty after trimming)
    /// 2. `profile_proxy` (if `Some` and non-empty after trimming)
    /// 3. `None` (direct connection)
    ///
    /// Unlike [`Self::resolve`], this method NEVER consults the process-wide
    /// `BROWSER_OXIDE_PROXY` environment variable so concurrent instances
    /// remain strictly isolated. Malformed proxy URLs always return `Err`
    /// rather than silently falling back to a direct connection.
    pub fn resolve_isolated(
        instance_proxy: Option<&str>,
        profile_proxy: Option<&str>,
    ) -> Result<Option<Self>, NetError> {
        if let Some(raw) = instance_proxy.map(str::trim).filter(|s| !s.is_empty()) {
            return Self::parse(raw).map(Some);
        }
        Self::parse_optional(profile_proxy)
    }

    /// Parse an optional proxy URL string without consulting any environment
    /// variables. Returns `Ok(None)` when `raw` is `None` or whitespace-only.
    pub fn parse_optional(raw: Option<&str>) -> Result<Option<Self>, NetError> {
        match raw.map(str::trim) {
            Some(s) if !s.is_empty() => Self::parse(s).map(Some),
            _ => Ok(None),
        }
    }

    /// Parse a proxy URL string. Accepts the shapes documented at the
    /// top of this module.
    pub fn parse(s: &str) -> Result<Self, NetError> {
        let trimmed = s.trim();
        let safe = redact_raw_proxy_url(trimmed);
        let url = url::Url::parse(trimmed)
            .map_err(|e| NetError::Http(format!("invalid proxy URL {safe:?}: {e}")))?;

        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| NetError::Http(format!("proxy URL {safe:?} has no host")))?
            .to_string();
        if host.contains('\r') || host.contains('\n') {
            return Err(NetError::Http(format!(
                "proxy host contains invalid control characters in {safe:?}"
            )));
        }
        // url.port() returns None when the port matches the scheme default.
        // For http/https/ws/wss the url crate resolves defaults; for
        // socks5/socks5h we apply the IANA-registered 1080 ourselves.
        let port = url
            .port()
            .or_else(|| match url.scheme() {
                "http" | "ws" => Some(80),
                "https" | "wss" => Some(443),
                "socks5" | "socks5h" => Some(1080),
                _ => None,
            })
            .ok_or_else(|| NetError::Http(format!("proxy URL {safe:?} must include a port")))?;

        let auth = match (url.username(), url.password()) {
            ("", None) => ProxyAuth::None,
            (u, Some(p)) => {
                let user = percent_decode(u)?;
                let pass = percent_decode(p)?;
                if user.contains('\r')
                    || user.contains('\n')
                    || pass.contains('\r')
                    || pass.contains('\n')
                {
                    return Err(NetError::Http(
                        "proxy credentials contain invalid control characters".into(),
                    ));
                }
                ProxyAuth::UserPass(user, pass)
            }
            (u, None) => {
                let user = percent_decode(u)?;
                if user.contains('\r') || user.contains('\n') {
                    return Err(NetError::Http(
                        "proxy username contains invalid control characters".into(),
                    ));
                }
                ProxyAuth::UserPass(user, String::new())
            }
        };

        match url.scheme() {
            "http" => Ok(Self::Http {
                host,
                port,
                auth,
                tls: false,
            }),
            "https" => Ok(Self::Http {
                host,
                port,
                auth,
                tls: true,
            }),
            "socks5" | "socks5h" => Ok(Self::Socks5 { host, port, auth }),
            other => Err(NetError::Http(format!(
                "unsupported proxy scheme {other:?} in {safe:?} \
                 (use http://, https://, socks5://, or socks5h://)"
            ))),
        }
    }

    /// Return the normalized scheme label (`"http"`, `"https"`, or `"socks5"`).
    pub fn scheme(&self) -> &'static str {
        match self {
            Self::Http { tls: true, .. } => "https",
            Self::Http { tls: false, .. } => "http",
            Self::Socks5 { .. } => "socks5",
        }
    }

    /// Return the proxy server hostname or IP literal.
    pub fn host(&self) -> &str {
        match self {
            Self::Http { host, .. } | Self::Socks5 { host, .. } => host,
        }
    }

    /// Return the proxy server port.
    pub fn port(&self) -> u16 {
        match self {
            Self::Http { port, .. } | Self::Socks5 { port, .. } => *port,
        }
    }

    /// Return a credential-redacted URL suitable for logs and API status responses.
    pub fn redacted_url(&self) -> String {
        let scheme = self.scheme();
        let host = self.host();
        let port = self.port();
        let has_auth = match self {
            Self::Http { auth, .. } | Self::Socks5 { auth, .. } => !matches!(auth, ProxyAuth::None),
        };
        if has_auth {
            format!("{scheme}://***@{host}:{port}")
        } else {
            format!("{scheme}://{host}:{port}")
        }
    }
}

/// Redact any embedded credentials (`user:pass@`, `:pass@`, `user@`) from a
/// raw proxy URL string — even when the URL is malformed or uses an unsupported
/// scheme — so passwords can never leak into error messages or logs.
pub fn redact_raw_proxy_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let (prefix, after_scheme) = match trimmed.find("://") {
        Some(idx) if !trimmed[..idx].contains(['/', '?', '#']) => {
            (&trimmed[..idx + 3], &trimmed[idx + 3..])
        }
        _ => ("", trimmed),
    };
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let suffix = &after_scheme[authority_end..];

    let sanitized = if let Some(at_pos) = authority.rfind('@') {
        format!("{prefix}***@{}{suffix}", &authority[at_pos + 1..])
    } else {
        trimmed.to_string()
    };
    sanitized.replace(['\r', '\n'], "")
}

fn percent_decode(s: &str) -> Result<String, NetError> {
    percent_encoding::percent_decode_str(s)
        .decode_utf8()
        .map(|c| c.into_owned())
        .map_err(|e| NetError::Http(format!("invalid percent-encoding in proxy auth: {e}")))
}

/// Connect to `target_host:target_port` via the given `proxy`. Returns
/// a TcpStream that's already tunneled to the target and ready for the
/// caller's TLS handshake (caller still passes target SNI to the TLS
/// layer; the tunnel is bytes-only).
pub async fn connect(
    target_host: &str,
    target_port: u16,
    timeout: Duration,
    dns_cache: Option<&DnsCache>,
    proxy: &ProxyConfig,
) -> Result<TcpStream, NetError> {
    let deadline = tokio::time::Instant::now() + timeout;

    // Connect to the proxy itself with happy-eyeballs + DNS cache.
    // (Proxy hops are direct TCP — no proxy-of-proxy chaining yet.)
    let mut stream =
        crate::net::tcp::connect_with_cache(proxy.host(), proxy.port(), timeout, dns_cache).await?;

    let handshake_fut = async {
        match proxy {
            ProxyConfig::Http { auth, tls, .. } => {
                if *tls {
                    // TLS-in-TLS: most residential providers don't require
                    // it. Emit a one-shot warning rather than silently failing
                    // the handshake.
                    eprintln!(
                        "[proxy] WARN: https:// proxy hop requested for {} but \
                         TLS-in-TLS isn't implemented; trying plain CONNECT \
                         (works for most providers)",
                        proxy.host()
                    );
                }
                handshake::http_connect(&mut stream, target_host, target_port, auth).await
            }
            ProxyConfig::Socks5 { auth, .. } => {
                handshake::socks5_handshake(&mut stream, target_host, target_port, auth).await
            }
        }
    };

    tokio::time::timeout_at(deadline, handshake_fut)
        .await
        .map_err(|_| {
            NetError::Tcp(format!(
                "proxy handshake to {target_host}:{target_port} timed out after {}ms",
                timeout.as_millis()
            ))
        })??;

    Ok(stream)
}
