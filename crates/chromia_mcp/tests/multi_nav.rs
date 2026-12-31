//! Offline regression tests for V8 `OwnedIsolate` strict-LIFO drop ordering
//! across repeated navigations in `EngineHandle` and the `chromia-mcp` binary.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use chromia::host::{EngineHandle, HostError, stealth::presets};
use serde_json::{Value, json};

const PAGE_ONE: &str = concat!(
    "<!doctype html><html><head><title>Page One</title></head><body>",
    "<h1>Page One</h1><p id='msg'>alpha</p>",
    "<p>This local fixture page verifies multi-navigation V8 isolate LIFO teardown.</p>",
    "<iframe id='if1' name='frameOne' srcdoc='<p>in-frame-1</p>'></iframe>",
    "<script>window.__page = 'one';</script></body></html>"
);
const PAGE_TWO: &str = concat!(
    "<!doctype html><html><head><title>Page Two</title></head><body>",
    "<h1>Page Two</h1><p id='msg'>beta</p>",
    "<p>This second local fixture page verifies clean isolate handoff across navigations.</p>",
    "<iframe id='if2' name='frameTwo' srcdoc='<p>in-frame-2</p>'></iframe>",
    "<script>window.__page = 'two';</script></body></html>"
);

struct LocalFixtureServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalFixtureServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test HTTP server");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("set nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, body) = match path {
                            "/one" => ("200 OK", PAGE_ONE),
                            "/two" => ("200 OK", PAGE_TWO),
                            _ => ("404 Not Found", "<html><body>missing</body></html>"),
                        };
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for LocalFixtureServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn ok_tool_text(resp: &Value, expected_id: u64) -> &str {
    assert_eq!(resp["id"], expected_id, "resp={resp}");
    assert_eq!(resp["result"]["isError"], Value::Null, "resp={resp}");
    resp["result"]["content"][0]["text"]
        .as_str()
        .expect("tool text content")
}

#[test]
fn engine_handle_multi_navigate_lifo_and_pre_commit_error_recovery() {
    let srv = LocalFixtureServer::start();
    let (url1, url2) = (srv.url("/one"), srv.url("/two"));
    let profile = presets::chrome_160_macos();
    let engine = EngineHandle::spawn();

    // 1. Initial navigation + repeated cross-URL and same-URL navigations
    let s1 = engine.navigate(&url1, profile.clone(), 5).expect("nav 1");
    assert_eq!(s1.title, "Page One");
    assert_eq!(engine.evaluate("window.__page").expect("eval 1"), "one");

    let s2 = engine.navigate(&url2, profile.clone(), 5).expect("nav 2");
    assert_eq!(s2.title, "Page Two");
    assert_eq!(engine.evaluate("window.__page").expect("eval 2"), "two");

    let s3 = engine.navigate(&url2, profile.clone(), 5).expect("nav 3");
    assert_eq!(s3.title, "Page Two");
    assert_eq!(engine.query_text("#msg").expect("q3"), Some("beta".into()));

    let s4 = engine.navigate(&url1, profile.clone(), 5).expect("nav 4");
    assert_eq!(s4.title, "Page One");
    assert_eq!(engine.evaluate("window.__page").expect("eval 4"), "one");

    // 2. Pre-commit failure must preserve prior Page intact for subsequent calls
    let err = engine
        .navigate("http://[::1]:0/invalid-pre-commit", profile.clone(), 5)
        .expect_err("expected pre-commit error");
    assert!(matches!(err, HostError::Engine(_)), "unexpected err: {err}");
    assert_eq!(
        engine.evaluate("window.__page").expect("prior page alive"),
        "one"
    );
    assert_eq!(engine.query_text("#msg").expect("q4"), Some("alpha".into()));

    // 3. Subsequent navigation after pre-commit failure swaps cleanly in LIFO order
    let s5 = engine.navigate(&url2, profile, 5).expect("nav 5");
    assert_eq!(s5.title, "Page Two");
    assert_eq!(engine.evaluate("window.__page").expect("eval 5"), "two");
    drop(engine);
}

#[test]
fn chromia_mcp_subprocess_multi_nav_session_exits_cleanly() {
    let srv = LocalFixtureServer::start();
    let (url1, url2) = (srv.url("/one"), srv.url("/two"));
    let mut child = Command::new(env!("CARGO_BIN_EXE_chromia-mcp"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn chromia-mcp binary");

    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fetch_page","arguments":{"url":url1,"format":"text"}}}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"fetch_page","arguments":{"url":url2,"format":"text"}}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"check_protection","arguments":{"url":url1}}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"evaluate","arguments":{"url":url2,"js":"window.__page"}}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"evaluate","arguments":{"js":"document.getElementById('msg').textContent"}}}),
        json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"list_frames","arguments":{}}}),
    ];

    {
        let mut stdin = child.stdin.take().expect("child stdin");
        for req in &requests {
            writeln!(stdin, "{req}").expect("write request");
        }
        stdin.flush().expect("flush stdin");
    }

    let stdout = child.stdout.take().expect("child stdout");
    let mut stderr_pipe = child.stderr.take().expect("child stderr");
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr_pipe.read_to_string(&mut buf);
        buf
    });

    let responses: Vec<Value> = BufReader::new(stdout)
        .lines()
        .map(|l| serde_json::from_str(&l.expect("stdout line")).expect("valid JSON-RPC"))
        .collect();
    let status = child.wait().expect("wait chromia-mcp");
    let stderr = stderr_handle.join().expect("join stderr reader");

    assert!(
        status.success(),
        "chromia-mcp exited {status}; stderr: {stderr}"
    );
    assert!(stderr.trim().is_empty(), "unexpected stderr: {stderr}");
    assert_eq!(responses.len(), 7, "responses={responses:?}");
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "chromia-mcp");

    let r2 = ok_tool_text(&responses[1], 2);
    assert!(
        r2.contains("title: Page One") && r2.contains("alpha"),
        "{r2}"
    );
    let r3 = ok_tool_text(&responses[2], 3);
    assert!(
        r3.contains("title: Page Two") && r3.contains("beta"),
        "{r3}"
    );

    let r4: Value = serde_json::from_str(ok_tool_text(&responses[3], 4)).expect("json");
    assert_eq!(r4["title"], "Page One");
    assert_eq!(r4["verdict"], "pass");
    assert_eq!(r4["is_challenge"], false);

    assert_eq!(ok_tool_text(&responses[4], 5), "two");
    assert_eq!(ok_tool_text(&responses[5], 6), "beta");

    let r7: Value = serde_json::from_str(ok_tool_text(&responses[6], 7)).expect("json");
    assert_eq!(r7["total"], 1);
    assert_eq!(r7["frames"][0]["name"], "frameTwo");
}
