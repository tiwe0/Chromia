//! Low-level HTTP/1.1 `CONNECT` and RFC 1928 / RFC 1929 SOCKS5 tunnel
//! handshake routines.

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::ProxyAuth;
use crate::net::error::NetError;

/// Send `CONNECT host:port HTTP/1.1` to the upstream proxy and read
/// the 200 response. The TCP stream is then bytes-pipe to the target.
pub(super) async fn http_connect(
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
pub(super) async fn socks5_handshake(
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
