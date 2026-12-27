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

use std::time::Duration;

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
        let url = url::Url::parse(trimmed)
            .map_err(|e| NetError::Http(format!("invalid proxy URL {s:?}: {e}")))?;

        let host = url
            .host_str()
            .filter(|h| !h.is_empty())
            .ok_or_else(|| NetError::Http(format!("proxy URL {s:?} has no host")))?
            .to_string();
        if host.contains('\r') || host.contains('\n') {
            return Err(NetError::Http(format!(
                "proxy host contains invalid control characters in {s:?}"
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
            .ok_or_else(|| NetError::Http(format!("proxy URL {s:?} must include a port")))?;

        let auth = match (url.username(), url.password()) {
            ("", _) => ProxyAuth::None,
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
                "unsupported proxy scheme {other:?} in {s:?} \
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
    // Connect to the proxy itself with happy-eyeballs + DNS cache.
    // (Proxy hops are direct TCP — no proxy-of-proxy chaining yet.)
    let mut stream =
        crate::net::tcp::connect_with_cache(proxy.host(), proxy.port(), timeout, dns_cache).await?;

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
            http_connect(&mut stream, target_host, target_port, auth).await?;
        }
        ProxyConfig::Socks5 { auth, .. } => {
            socks5_handshake(&mut stream, target_host, target_port, auth).await?;
        }
    }

    Ok(stream)
}

/// Send `CONNECT host:port HTTP/1.1` to the upstream proxy and read
/// the 200 response. The TCP stream is then bytes-pipe to the target.
async fn http_connect(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
    auth: &ProxyAuth,
) -> Result<(), NetError> {
    if target_host.contains('\r') || target_host.contains('\n') {
        return Err(NetError::Http(
            "proxy CONNECT target host contains invalid control characters".into(),
        ));
    }
    let formatted_host = if target_host.contains(':') && !target_host.starts_with('[') {
        format!("[{target_host}]")
    } else {
        target_host.to_string()
    };
    let mut req = format!(
        "CONNECT {formatted_host}:{target_port} HTTP/1.1\r\nHost: {formatted_host}:{target_port}\r\n"
    );
    if let ProxyAuth::UserPass(user, pass) = auth {
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("Proxy-Connection: keep-alive\r\n\r\n");

    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| NetError::Http(format!("proxy CONNECT write failed: {e}")))?;

    // Read response headers up to and including \r\n\r\n WITHOUT consuming
    // any bytes past the header terminator. Using `peek` + `read_exact`
    // ensures any immediate origin banner/TLS record coalesced into the
    // same TCP segment stays unread on `stream`.
    let mut buf = Vec::with_capacity(256);
    let mut tmp = [0u8; 512];
    loop {
        let n = stream
            .peek(&mut tmp)
            .await
            .map_err(|e| NetError::Http(format!("proxy CONNECT read failed: {e}")))?;
        if n == 0 {
            return Err(NetError::Http(
                "proxy CONNECT: server closed before response".into(),
            ));
        }
        let prev_len = buf.len();
        let mut combined = Vec::with_capacity(prev_len + n);
        combined.extend_from_slice(&buf);
        combined.extend_from_slice(&tmp[..n]);
        if let Some(pos) = combined.windows(4).position(|w| w == b"\r\n\r\n") {
            let end = pos + 4;
            let to_consume = end - prev_len;
            let mut exact = vec![0u8; to_consume];
            stream
                .read_exact(&mut exact)
                .await
                .map_err(|e| NetError::Http(format!("proxy CONNECT read failed: {e}")))?;
            buf.extend_from_slice(&exact);
            break;
        }
        let mut exact = vec![0u8; n];
        stream
            .read_exact(&mut exact)
            .await
            .map_err(|e| NetError::Http(format!("proxy CONNECT read failed: {e}")))?;
        buf.extend_from_slice(&exact);
        if buf.len() > 8192 {
            return Err(NetError::Http("proxy CONNECT: response too large".into()));
        }
    }

    let head = String::from_utf8_lossy(&buf);
    let status_line = head.lines().next().unwrap_or_default().trim();
    // Expect "HTTP/1.1 200 ..." (or HTTP/1.0). Anything else is a failure.
    let ok = status_line
        .split_whitespace()
        .nth(1)
        .map(|c| c == "200")
        .unwrap_or(false);
    if !ok {
        return Err(NetError::Http(format!(
            "proxy CONNECT denied: {status_line}"
        )));
    }
    Ok(())
}

/// RFC 1928 SOCKS5 + RFC 1929 user/pass auth.
async fn socks5_handshake(
    stream: &mut TcpStream,
    target_host: &str,
    target_port: u16,
    auth: &ProxyAuth,
) -> Result<(), NetError> {
    // === Phase 1: greeting ===
    // VER=5, NMETHODS, METHODS...
    let methods: &[u8] = match auth {
        ProxyAuth::None => &[0x00],           // NO AUTH
        ProxyAuth::UserPass(_, _) => &[0x02], // USER/PASS
    };
    let mut greet = vec![0x05, methods.len() as u8];
    greet.extend_from_slice(methods);
    stream
        .write_all(&greet)
        .await
        .map_err(|e| NetError::Http(format!("SOCKS5 greet write failed: {e}")))?;

    let mut resp = [0u8; 2];
    stream
        .read_exact(&mut resp)
        .await
        .map_err(|e| NetError::Http(format!("SOCKS5 greet read failed: {e}")))?;
    if resp[0] != 0x05 {
        return Err(NetError::Http(format!(
            "SOCKS5 unexpected version {}",
            resp[0]
        )));
    }
    match resp[1] {
        0x00 => {
            if matches!(auth, ProxyAuth::UserPass(_, _)) {
                return Err(NetError::Http(
                    "SOCKS5 server selected NO_AUTH when USER/PASS was offered".into(),
                ));
            }
        }
        0x02 => {
            // === Phase 2: RFC 1929 username/password auth ===
            let (user, pass) = match auth {
                ProxyAuth::UserPass(u, p) => (u.as_bytes(), p.as_bytes()),
                ProxyAuth::None => {
                    return Err(NetError::Http(
                        "SOCKS5 server selected USER/PASS but no creds configured".into(),
                    ));
                }
            };
            if user.len() > 255 || pass.len() > 255 {
                return Err(NetError::Http(
                    "SOCKS5 USER/PASS fields must each be ≤255 bytes".into(),
                ));
            }
            let mut auth_req = vec![0x01, user.len() as u8];
            auth_req.extend_from_slice(user);
            auth_req.push(pass.len() as u8);
            auth_req.extend_from_slice(pass);
            stream
                .write_all(&auth_req)
                .await
                .map_err(|e| NetError::Http(format!("SOCKS5 auth write failed: {e}")))?;
            let mut auth_resp = [0u8; 2];
            stream
                .read_exact(&mut auth_resp)
                .await
                .map_err(|e| NetError::Http(format!("SOCKS5 auth read failed: {e}")))?;
            if auth_resp[0] != 0x01 {
                return Err(NetError::Http(format!(
                    "SOCKS5 auth unexpected subnegotiation version {}",
                    auth_resp[0]
                )));
            }
            if auth_resp[1] != 0x00 {
                return Err(NetError::Http(format!(
                    "SOCKS5 auth denied (status=0x{:02x})",
                    auth_resp[1]
                )));
            }
        }
        0xFF => {
            return Err(NetError::Http(
                "SOCKS5 server rejected all auth methods".into(),
            ));
        }
        other => {
            return Err(NetError::Http(format!(
                "SOCKS5 server selected unsupported auth method 0x{other:02x}"
            )));
        }
    }

    // === Phase 3: CONNECT request ===
    // VER=5, CMD=1 (CONNECT), RSV=0, ATYP, DST.ADDR, DST.PORT
    // Use ATYP=1 for IPv4 literals, ATYP=4 for IPv6 literals, and ATYP=3
    // (DOMAINNAME) for hostnames so the proxy resolves DNS remotely.
    let unbracketed = target_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(target_host);
    let mut req = vec![0x05, 0x01, 0x00];
    if let Ok(ip) = unbracketed.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(v4) => {
                req.push(0x01);
                req.extend_from_slice(&v4.octets());
            }
            std::net::IpAddr::V6(v6) => {
                req.push(0x04);
                req.extend_from_slice(&v6.octets());
            }
        }
    } else {
        if target_host.is_empty() || target_host.len() > 255 {
            return Err(NetError::Http(format!(
                "SOCKS5 DOMAINNAME must be 1..=255 bytes, got {}",
                target_host.len()
            )));
        }
        req.push(0x03);
        req.push(target_host.len() as u8);
        req.extend_from_slice(target_host.as_bytes());
    }
    req.extend_from_slice(&target_port.to_be_bytes());
    stream
        .write_all(&req)
        .await
        .map_err(|e| NetError::Http(format!("SOCKS5 CONNECT write failed: {e}")))?;

    // Reply: VER, REP, RSV, ATYP, BND.ADDR, BND.PORT
    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .await
        .map_err(|e| NetError::Http(format!("SOCKS5 CONNECT read failed: {e}")))?;
    if head[0] != 0x05 {
        return Err(NetError::Http(format!(
            "SOCKS5 unexpected reply version {}",
            head[0]
        )));
    }
    if head[1] != 0x00 {
        let reason = match head[1] {
            0x01 => "general SOCKS server failure",
            0x02 => "connection not allowed by ruleset",
            0x03 => "network unreachable",
            0x04 => "host unreachable",
            0x05 => "connection refused",
            0x06 => "TTL expired",
            0x07 => "command not supported",
            0x08 => "address type not supported",
            _ => "unknown error",
        };
        return Err(NetError::Http(format!(
            "SOCKS5 CONNECT denied (rep=0x{:02x}: {reason})",
            head[1]
        )));
    }
    // Drain BND.ADDR + BND.PORT so the stream is positioned at the start
    // of the tunneled bytes.
    let bnd_len = match head[3] {
        0x01 => 4,  // IPv4
        0x04 => 16, // IPv6
        0x03 => {
            let mut len_buf = [0u8; 1];
            stream
                .read_exact(&mut len_buf)
                .await
                .map_err(|e| NetError::Http(format!("SOCKS5 BND read failed: {e}")))?;
            len_buf[0] as usize
        }
        other => {
            return Err(NetError::Http(format!(
                "SOCKS5 unknown ATYP 0x{other:02x} in CONNECT reply"
            )));
        }
    };
    let mut bnd = vec![0u8; bnd_len + 2];
    stream
        .read_exact(&mut bnd)
        .await
        .map_err(|e| NetError::Http(format!("SOCKS5 BND tail read failed: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_http_no_auth() {
        let p = ProxyConfig::parse("http://proxy.example.com:8080").unwrap();
        assert_eq!(
            p,
            ProxyConfig::Http {
                host: "proxy.example.com".into(),
                port: 8080,
                auth: ProxyAuth::None,
                tls: false,
            }
        );
    }

    #[test]
    fn parse_socks5_with_auth() {
        let p = ProxyConfig::parse("socks5://alice:s3cret@residential.example.com:1080").unwrap();
        assert_eq!(
            p,
            ProxyConfig::Socks5 {
                host: "residential.example.com".into(),
                port: 1080,
                auth: ProxyAuth::UserPass("alice".into(), "s3cret".into()),
            }
        );
    }

    #[test]
    fn parse_https_proxy() {
        let p = ProxyConfig::parse("https://proxy.example.com:443").unwrap();
        match p {
            ProxyConfig::Http { tls, .. } => assert!(tls),
            _ => panic!("expected Http with tls=true"),
        }
    }

    #[test]
    fn parse_rejects_unknown_scheme() {
        assert!(ProxyConfig::parse("ftp://proxy:21").is_err());
    }

    #[test]
    fn parse_uses_scheme_default_port() {
        // http://...without :port → 80 (scheme default).
        let p = ProxyConfig::parse("http://proxy.example.com").unwrap();
        match p {
            ProxyConfig::Http { port, .. } => assert_eq!(port, 80),
            _ => panic!("expected Http"),
        }
        // socks5 default is 1080.
        let p = ProxyConfig::parse("socks5://proxy.example.com").unwrap();
        match p {
            ProxyConfig::Socks5 { port, .. } => assert_eq!(port, 1080),
            _ => panic!("expected Socks5"),
        }
    }

    #[test]
    fn parse_percent_decoded_password() {
        // Password with a colon needs percent-encoding in the URL.
        let p = ProxyConfig::parse("http://u:a%3Ab@proxy:8080").unwrap();
        let auth = match &p {
            ProxyConfig::Http { auth, .. } => auth.clone(),
            _ => panic!(),
        };
        assert_eq!(auth, ProxyAuth::UserPass("u".into(), "a:b".into()));
    }

    #[test]
    fn resolve_env_overrides_profile() {
        // Save and restore env to avoid affecting other tests.
        let saved = std::env::var("BROWSER_OXIDE_PROXY").ok();
        std::env::set_var("BROWSER_OXIDE_PROXY", "socks5://env.example:1080");
        let r = ProxyConfig::resolve(Some("http://profile.example:8080")).unwrap();
        match r {
            Some(ProxyConfig::Socks5 { host, .. }) => assert_eq!(host, "env.example"),
            other => panic!("expected env override Socks5, got {other:?}"),
        }
        match saved {
            Some(v) => std::env::set_var("BROWSER_OXIDE_PROXY", v),
            None => std::env::remove_var("BROWSER_OXIDE_PROXY"),
        }
    }

    /// Integration test: spin up a fake SOCKS5 proxy server in-process,
    /// drive a connect through it, and verify the bytes that arrive at
    /// the proxy match RFC 1928. Catches handshake drift end-to-end
    /// without depending on a live external proxy.
    #[tokio::test]
    async fn socks5_handshake_roundtrip() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();

        // Fake SOCKS5 proxy: greet, accept NO_AUTH, send CONNECT reply
        // success (BND.ADDR=0.0.0.0:0). Then close.
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Greet: VER=5, NMETHODS=1, METHOD=NO_AUTH(0)
            let mut greet = [0u8; 3];
            sock.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [0x05, 0x01, 0x00]);
            // Reply: VER=5, METHOD=NO_AUTH(0)
            sock.write_all(&[0x05, 0x00]).await.unwrap();
            // CONNECT: VER=5, CMD=1, RSV=0, ATYP=3, LEN, host bytes, port (BE)
            let mut head = [0u8; 5];
            sock.read_exact(&mut head).await.unwrap();
            assert_eq!(head[0], 0x05);
            assert_eq!(head[1], 0x01); // CONNECT
            assert_eq!(head[3], 0x03); // DOMAINNAME
            let host_len = head[4] as usize;
            let mut host_buf = vec![0u8; host_len + 2];
            sock.read_exact(&mut host_buf).await.unwrap();
            let host_str = std::str::from_utf8(&host_buf[..host_len])
                .unwrap()
                .to_string();
            assert_eq!(host_str, "target.example.com");
            // Reply: VER=5, REP=0 (SUCCESS), RSV=0, ATYP=1, BND.ADDR=0.0.0.0, BND.PORT=0
            sock.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await
                .unwrap();
        });

        let proxy = ProxyConfig::Socks5 {
            host: "127.0.0.1".into(),
            port: proxy_port,
            auth: ProxyAuth::None,
        };
        let _stream = connect(
            "target.example.com",
            443,
            std::time::Duration::from_secs(2),
            None,
            &proxy,
        )
        .await
        .expect("SOCKS5 round-trip should succeed");
        server.await.unwrap();
    }

    #[test]
    fn resolve_profile_when_no_env() {
        let saved = std::env::var("BROWSER_OXIDE_PROXY").ok();
        std::env::remove_var("BROWSER_OXIDE_PROXY");
        let r = ProxyConfig::resolve(Some("http://profile.example:8080")).unwrap();
        assert!(matches!(r, Some(ProxyConfig::Http { .. })));
        let r = ProxyConfig::resolve(None).unwrap();
        assert!(r.is_none());
        let r = ProxyConfig::resolve(Some("")).unwrap();
        assert!(r.is_none());
        if let Some(v) = saved {
            std::env::set_var("BROWSER_OXIDE_PROXY", v);
        }
    }

    #[test]
    fn resolve_isolated_ignores_env_and_prefers_instance_override() {
        let saved = std::env::var("BROWSER_OXIDE_PROXY").ok();
        std::env::set_var("BROWSER_OXIDE_PROXY", "http://env-bleed.example:9999");

        // Instance override wins over profile proxy and ignores env var.
        let r = ProxyConfig::resolve_isolated(
            Some("socks5h://u:p@inst.example:1080"),
            Some("http://profile.example:8080"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(r.host(), "inst.example");
        assert_eq!(r.port(), 1080);
        assert_eq!(r.redacted_url(), "socks5://***@inst.example:1080");

        // Profile proxy used when instance override is None (still ignores env var).
        let r = ProxyConfig::resolve_isolated(None, Some("http://profile.example:8080"))
            .unwrap()
            .unwrap();
        assert_eq!(r.host(), "profile.example");
        assert_eq!(r.redacted_url(), "http://profile.example:8080");

        // Direct when both are None (still ignores env var!).
        let r = ProxyConfig::resolve_isolated(None, None).unwrap();
        assert!(r.is_none());

        // Malformed proxy returns Err (never silently falls back to direct).
        assert!(ProxyConfig::resolve_isolated(Some("ftp://bad:21"), None).is_err());

        match saved {
            Some(v) => std::env::set_var("BROWSER_OXIDE_PROXY", v),
            None => std::env::remove_var("BROWSER_OXIDE_PROXY"),
        }
    }

    #[test]
    fn parse_rejects_crlf_in_credentials() {
        assert!(ProxyConfig::parse("http://user%0d%0aInjected:pass@proxy:8080").is_err());
    }

    #[tokio::test]
    async fn socks5_userpass_auth_roundtrip_and_ipv4_literal() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut greet = [0u8; 3];
            sock.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [0x05, 0x01, 0x02]);
            sock.write_all(&[0x05, 0x02]).await.unwrap();

            // RFC 1929 auth
            let mut auth_head = [0u8; 2];
            sock.read_exact(&mut auth_head).await.unwrap();
            assert_eq!(auth_head[0], 0x01);
            let mut user = vec![0u8; auth_head[1] as usize];
            sock.read_exact(&mut user).await.unwrap();
            let mut plen = [0u8; 1];
            sock.read_exact(&mut plen).await.unwrap();
            let mut pass = vec![0u8; plen[0] as usize];
            sock.read_exact(&mut pass).await.unwrap();
            assert_eq!(user, b"alice");
            assert_eq!(pass, b"secret");
            sock.write_all(&[0x01, 0x00]).await.unwrap();

            // CONNECT to IPv4 127.0.0.1:8080 => ATYP=0x01
            let mut req = [0u8; 10];
            sock.read_exact(&mut req).await.unwrap();
            assert_eq!(req[0..4], [0x05, 0x01, 0x00, 0x01]);
            assert_eq!(req[4..8], [127, 0, 0, 1]);
            assert_eq!(u16::from_be_bytes([req[8], req[9]]), 8080);
            sock.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await
                .unwrap();
        });

        let proxy =
            ProxyConfig::parse(&format!("socks5h://alice:secret@127.0.0.1:{proxy_port}")).unwrap();
        let _stream = connect(
            "127.0.0.1",
            8080,
            std::time::Duration::from_secs(2),
            None,
            &proxy,
        )
        .await
        .expect("SOCKS5 user/pass round-trip should succeed");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn http_connect_does_not_swallow_coalesced_origin_bytes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf).await.unwrap();
            // Send CONNECT 200 AND first payload bytes in a single write!
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\nIMMEDIATE_PAYLOAD")
                .await
                .unwrap();
        });

        let proxy = ProxyConfig::parse(&format!("http://127.0.0.1:{proxy_port}")).unwrap();
        let mut stream = connect(
            "127.0.0.1",
            80,
            std::time::Duration::from_secs(2),
            None,
            &proxy,
        )
        .await
        .unwrap();

        let mut payload = [0u8; 17];
        stream.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"IMMEDIATE_PAYLOAD");
        server.await.unwrap();
    }
}
