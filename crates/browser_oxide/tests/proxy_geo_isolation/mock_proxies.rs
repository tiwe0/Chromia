//! Local hermetic mock HTTP/JSON origin servers, HTTP CONNECT proxy, and
//! RFC 1928/1929 SOCKS5 proxy helpers for `proxy_geo_isolation` integration tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Recorded HTTP request seen by our local mock target server.
#[derive(Debug, Clone)]
pub(crate) struct RecordedRequest {
    pub(crate) path: String,
    pub(crate) headers: HashMap<String, String>,
}

/// Spawn a local HTTP/1.1 mock GeoIP JSON server returning `(status, body)`.
pub(crate) async fn spawn_mock_json_server(status: u16, body: String) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let body = body.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(1024);
                let mut tmp = [0u8; 512];
                while let Ok(n) = sock.read(&mut tmp).await {
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let reason = if status == 200 { "OK" } else { "Error" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\n\
                     Content-Type: application/json\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });
    port
}

/// Spawn a local mock HTML target server that:
/// - Records every incoming request's path and lowercased headers.
/// - Sets `Set-Cookie: <cookie_kv>; Path=/` when configured.
/// - Serves `html_body`.
pub(crate) async fn spawn_mock_target_server(
    cookie_to_set: Option<String>,
    html_body: String,
) -> (u16, Arc<Mutex<Vec<RecordedRequest>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let recorded: Arc<Mutex<Vec<RecordedRequest>>> = Arc::new(Mutex::new(Vec::new()));
    let rec_clone = recorded.clone();

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let cookie = cookie_to_set.clone();
            let html = html_body.clone();
            let rec = rec_clone.clone();
            tokio::spawn(async move {
                let mut buf = Vec::with_capacity(2048);
                let mut tmp = [0u8; 1024];
                while let Ok(n) = sock.read(&mut tmp).await {
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let mut lines = head.lines();
                let req_line = lines.next().unwrap_or_default();
                let path = req_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let mut headers = HashMap::new();
                for line in lines {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
                    }
                }
                rec.lock().unwrap().push(RecordedRequest { path, headers });

                let set_cookie_hdr = cookie
                    .as_deref()
                    .map(|c| format!("Set-Cookie: {c}; Path=/\r\n"))
                    .unwrap_or_default();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\n\
                     Content-Type: text/html; charset=utf-8\r\n\
                     {set_cookie_hdr}\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{}",
                    html.len(),
                    html
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    (port, recorded)
}

/// Spawn a multi-connection local HTTP CONNECT proxy.
///
/// `routes` maps virtual `host:port` targets (e.g. `geo.proxy-test.invalid:80`)
/// to actual local `127.0.0.1:<port>` listeners so tests can prove traffic MUST
/// traverse this proxy and cannot possibly have used direct host DNS!
pub(crate) async fn spawn_http_connect_proxy(
    expected_auth: Option<(String, String)>,
    routes: HashMap<String, u16>,
) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let expected_auth = expected_auth.clone();
            let routes = routes.clone();
            let hits = hits_clone.clone();
            tokio::spawn(async move {
                let mut head = Vec::with_capacity(512);
                let mut tmp = [0u8; 256];
                loop {
                    let n = match client.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    head.extend_from_slice(&tmp[..n]);
                    if head.windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
                let head_str = String::from_utf8_lossy(&head);
                let first = head_str.lines().next().unwrap_or_default();
                let target = match first.split_whitespace().nth(1) {
                    Some(t) if first.starts_with("CONNECT ") => t.to_string(),
                    _ => {
                        let _ = client.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
                        return;
                    }
                };

                if let Some((ref user, ref pass)) = expected_auth {
                    let expected_token =
                        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
                    let got = head_str
                        .lines()
                        .find_map(|l| l.strip_prefix("Proxy-Authorization: Basic "))
                        .map(str::trim);
                    if got != Some(expected_token.as_str()) {
                        let _ = client
                            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\n\r\n")
                            .await;
                        return;
                    }
                }

                let connect_addr = if let Some(&local_port) = routes.get(&target) {
                    format!("127.0.0.1:{local_port}")
                } else {
                    target
                };

                let upstream = match TcpStream::connect(&connect_addr).await {
                    Ok(s) => s,
                    Err(_) => {
                        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                        return;
                    }
                };

                hits.fetch_add(1, Ordering::SeqCst);
                if client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }

                pipe_bidirectional(client, upstream).await;
            });
        }
    });

    (port, hits)
}

/// Spawn a multi-connection local RFC 1928 / RFC 1929 SOCKS5 proxy supporting
/// optional username/password auth and virtual hostname route remapping.
pub(crate) async fn spawn_socks5_proxy(
    expected_auth: Option<(String, String)>,
    routes: HashMap<String, u16>,
) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        while let Ok((mut client, _)) = listener.accept().await {
            let expected_auth = expected_auth.clone();
            let routes = routes.clone();
            let hits = hits_clone.clone();
            tokio::spawn(async move {
                // Phase 1: greeting
                let mut greet_head = [0u8; 2];
                if client.read_exact(&mut greet_head).await.is_err() || greet_head[0] != 0x05 {
                    return;
                }
                let mut methods = vec![0u8; greet_head[1] as usize];
                if client.read_exact(&mut methods).await.is_err() {
                    return;
                }

                if let Some((ref exp_user, ref exp_pass)) = expected_auth {
                    if !methods.contains(&0x02) {
                        let _ = client.write_all(&[0x05, 0xFF]).await;
                        return;
                    }
                    if client.write_all(&[0x05, 0x02]).await.is_err() {
                        return;
                    }
                    // Phase 2: RFC 1929 username/password
                    let mut uhead = [0u8; 2];
                    if client.read_exact(&mut uhead).await.is_err() || uhead[0] != 0x01 {
                        return;
                    }
                    let mut ubuf = vec![0u8; uhead[1] as usize];
                    if client.read_exact(&mut ubuf).await.is_err() {
                        return;
                    }
                    let mut plen = [0u8; 1];
                    if client.read_exact(&mut plen).await.is_err() {
                        return;
                    }
                    let mut pbuf = vec![0u8; plen[0] as usize];
                    if client.read_exact(&mut pbuf).await.is_err() {
                        return;
                    }
                    if ubuf == exp_user.as_bytes() && pbuf == exp_pass.as_bytes() {
                        if client.write_all(&[0x01, 0x00]).await.is_err() {
                            return;
                        }
                    } else {
                        let _ = client.write_all(&[0x01, 0x01]).await;
                        return;
                    }
                } else {
                    if !methods.contains(&0x00) {
                        let _ = client.write_all(&[0x05, 0xFF]).await;
                        return;
                    }
                    if client.write_all(&[0x05, 0x00]).await.is_err() {
                        return;
                    }
                }

                // Phase 3: CONNECT
                let mut req_head = [0u8; 4];
                if client.read_exact(&mut req_head).await.is_err()
                    || req_head[0] != 0x05
                    || req_head[1] != 0x01
                {
                    let _ = client
                        .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await;
                    return;
                }
                let dst_host = match req_head[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        if client.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        std::net::Ipv4Addr::from(ip).to_string()
                    }
                    0x03 => {
                        let mut len = [0u8; 1];
                        if client.read_exact(&mut len).await.is_err() {
                            return;
                        }
                        let mut host = vec![0u8; len[0] as usize];
                        if client.read_exact(&mut host).await.is_err() {
                            return;
                        }
                        String::from_utf8_lossy(&host).to_string()
                    }
                    0x04 => {
                        let mut ip = [0u8; 16];
                        if client.read_exact(&mut ip).await.is_err() {
                            return;
                        }
                        format!("[{}]", std::net::Ipv6Addr::from(ip))
                    }
                    _ => return,
                };
                let mut pbytes = [0u8; 2];
                if client.read_exact(&mut pbytes).await.is_err() {
                    return;
                }
                let dst_port = u16::from_be_bytes(pbytes);
                let target_key = format!("{dst_host}:{dst_port}");

                let connect_addr = if let Some(&local_port) = routes.get(&target_key) {
                    format!("127.0.0.1:{local_port}")
                } else {
                    target_key
                };

                let upstream = match TcpStream::connect(&connect_addr).await {
                    Ok(s) => s,
                    Err(_) => {
                        let _ = client
                            .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                            .await;
                        return;
                    }
                };

                hits.fetch_add(1, Ordering::SeqCst);
                if client
                    .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                    .await
                    .is_err()
                {
                    return;
                }

                pipe_bidirectional(client, upstream).await;
            });
        }
    });

    (port, hits)
}

async fn pipe_bidirectional(client: TcpStream, upstream: TcpStream) {
    let (mut cr, mut cw) = client.into_split();
    let (mut ur, mut uw) = upstream.into_split();
    let a = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut cr, &mut uw).await;
        let _ = uw.shutdown().await;
    });
    let b = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut ur, &mut cw).await;
        let _ = cw.shutdown().await;
    });
    let _ = tokio::join!(a, b);
}
