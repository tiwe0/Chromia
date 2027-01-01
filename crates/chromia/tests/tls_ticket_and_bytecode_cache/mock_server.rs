//! Offline chunked/gzip HTTP/1.1 mock server and helpers shared by Track N4
//! integration tests.

use chromia::js_runtime::code_cache::MIN_SCRIPT_BYTES;
use chromia::net::HttpClient;
use chromia::stealth::presets;
use chromia::{Page, SpaWaitOptions};
use flate2::Compression;
use flate2::write::GzEncoder;
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Generate a deterministic classic JS script strictly larger than `MIN_SCRIPT_BYTES`.
pub fn large_classic_script(tag: &str) -> String {
    let mut s = format!("// {tag}\n(function() {{\n  let acc = 0;\n");
    for i in 0..220 {
        s.push_str(&format!(
            "  acc = (acc + ({i} * 7 + 3)) % 1000003; // pad-{tag}-{i:04}\n"
        ));
    }
    s.push_str("  globalThis.__ccResult = acc;\n  return acc;\n})();\n");
    assert!(s.len() >= MIN_SCRIPT_BYTES);
    s
}

/// Generate a deterministic ES module strictly larger than `MIN_SCRIPT_BYTES`.
pub fn large_es_module(tag: &str) -> String {
    let mut s = format!("// module {tag}\nlet acc = 0;\n");
    for i in 0..220 {
        s.push_str(&format!(
            "acc = (acc + ({i} * 11 + 5)) % 1000003; // mod-pad-{tag}-{i:04}\n"
        ));
    }
    s.push_str("export const value = acc;\nglobalThis.__modCacheResult = acc;\n");
    assert!(s.len() >= MIN_SCRIPT_BYTES);
    s
}

pub async fn nav_isolated(url: &str, wait_js: Option<&str>) -> Page {
    let profile = presets::chrome_160_macos();
    let client = HttpClient::new_isolated(&profile, None).expect("client");
    let wait = wait_js.map(|f| SpaWaitOptions {
        wait_for_function: Some(f.to_string()),
        ..Default::default()
    });
    Page::navigate_with_client_state_budget_and_wait(
        url,
        profile,
        client,
        None,
        2,
        Some(Duration::from_secs(10)),
        wait.as_ref(),
    )
    .await
    .expect("navigate")
}

#[derive(Default)]
pub struct ServerTelemetry {
    pub hits: Mutex<HashMap<String, usize>>,
    pub first_seen: Mutex<HashMap<String, Instant>>,
    pub body_finished_at: Mutex<Option<Instant>>,
    pub redirect_hits: AtomicUsize,
}

impl ServerTelemetry {
    pub fn record_hit(&self, path: &str) {
        let now = Instant::now();
        *self
            .hits
            .lock()
            .unwrap()
            .entry(path.to_string())
            .or_insert(0) += 1;
        self.first_seen
            .lock()
            .unwrap()
            .entry(path.to_string())
            .or_insert(now);
    }

    pub fn hit_count(&self, path: &str) -> usize {
        *self.hits.lock().unwrap().get(path).unwrap_or(&0)
    }

    pub fn first_seen(&self, path: &str) -> Option<Instant> {
        self.first_seen.lock().unwrap().get(path).copied()
    }
}

async fn write_chunk(sock: &mut tokio::net::TcpStream, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    let _ = sock
        .write_all(format!("{:x}\r\n", data.len()).as_bytes())
        .await;
    let _ = sock.write_all(data).await;
    let _ = sock.write_all(b"\r\n").await;
    let _ = sock.flush().await;
}

pub struct MockServerOpts {
    pub chunk1: Vec<u8>,
    pub chunk2: Vec<u8>,
    pub body_delay: Duration,
    pub gzip: bool,
    pub doc_extra_headers: String,
    pub asset_cache_control: &'static str,
    pub assets: HashMap<String, (&'static str, String)>,
    pub redirect_from: Option<(String, String, String)>,
}

impl Default for MockServerOpts {
    fn default() -> Self {
        Self {
            chunk1: Vec::new(),
            chunk2: Vec::new(),
            body_delay: Duration::ZERO,
            gzip: false,
            doc_extra_headers: String::new(),
            asset_cache_control: "public, max-age=60",
            assets: HashMap::new(),
            redirect_from: None,
        }
    }
}

/// Spawn a raw HTTP/1.1 chunked server sending `chunk1` immediately, sleeping
/// `body_delay`, then finishing with `chunk2` (optionally gzipped).
pub async fn spawn_chunked_server(opts: MockServerOpts) -> (String, Arc<ServerTelemetry>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let telemetry = Arc::new(ServerTelemetry::default());
    let opts = Arc::new(opts);
    let tel_clone = Arc::clone(&telemetry);

    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let (tel, opts) = (Arc::clone(&tel_clone), Arc::clone(&opts));
            tokio::spawn(async move {
                let mut req_buf = vec![0u8; 4096];
                let n = sock.read(&mut req_buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let path = String::from_utf8_lossy(&req_buf[..n])
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .to_string();
                tel.record_hit(&path);

                if let Some((from_path, location, redir_body)) = &opts.redirect_from
                    && path == *from_path
                {
                    tel.redirect_hits.fetch_add(1, Ordering::SeqCst);
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{redir_body}",
                        redir_body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    let _ = sock.flush().await;
                    return;
                }

                if path == "/" || path == "/final" {
                    let enc_hdr = if opts.gzip {
                        "Content-Encoding: gzip\r\n"
                    } else {
                        ""
                    };
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{enc_hdr}{}Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                        opts.doc_extra_headers
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.flush().await;
                    if opts.gzip {
                        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
                        enc.write_all(&opts.chunk1).unwrap();
                        enc.flush().unwrap();
                        write_chunk(&mut sock, &std::mem::take(enc.get_mut())).await;
                        if !opts.body_delay.is_zero() {
                            tokio::time::sleep(opts.body_delay).await;
                        }
                        enc.write_all(&opts.chunk2).unwrap();
                        write_chunk(&mut sock, &enc.finish().unwrap()).await;
                    } else {
                        write_chunk(&mut sock, &opts.chunk1).await;
                        if !opts.body_delay.is_zero() {
                            tokio::time::sleep(opts.body_delay).await;
                        }
                        write_chunk(&mut sock, &opts.chunk2).await;
                    }
                    *tel.body_finished_at.lock().unwrap() = Some(Instant::now());
                    let _ = sock.write_all(b"0\r\n\r\n").await;
                    let _ = sock.flush().await;
                    return;
                }

                if let Some((ct, body)) = opts.assets.get(&path) {
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nCache-Control: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        opts.asset_cache_control,
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(body.as_bytes()).await;
                    let _ = sock.flush().await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    (format!("http://127.0.0.1:{}", addr.port()), telemetry)
}
