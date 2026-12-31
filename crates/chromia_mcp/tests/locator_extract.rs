//! Real subprocess E2E integration tests for `chromia-mcp`'s 5 native tools:
//! `evaluate_json`, `extract`, `locator_query`, `locator_action`, and `handle_op`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};

const PAGE_ONE: &str = r#"<!doctype html>
<html>
<head>
  <title>Catalog Page</title>
  <style>
    body { margin: 0; font-family: sans-serif; }
    .card { width: 240px; padding: 8px; margin: 6px; border: 1px solid #ccc; }
    #hidden-box { display: none; }
    #hover-box { width: 140px; height: 32px; }
    #hover-box .flyout { display: none; }
    #hover-box:hover .flyout { display: block; }
    #search-input { width: 180px; height: 28px; }
    #submit-btn { width: 120px; height: 32px; }
    #spacer { height: 1400px; }
    #far-btn { width: 140px; height: 36px; }
  </style>
</head>
<body>
  <main id="catalog">
    <article class="card" data-sku="sku-1">
      <h2 class="title">Alpha Laptop</h2>
      <span class="price">$999</span>
      <a class="buy" href="/buy/1">Buy Alpha</a>
      <ul class="tags"><li class="tag">fast</li><li class="tag">light</li></ul>
    </article>
    <article class="card" data-sku="sku-2">
      <h2 class="title">Beta Tablet</h2>
      <span class="price">$499</span>
      <a class="buy" href="/buy/2">Buy Beta</a>
      <ul class="tags"><li class="tag">portable</li></ul>
    </article>
    <article class="card" data-sku="sku-3">
      <h2 class="title">Gamma Phone</h2>
      <span class="price">$699</span>
      <a class="buy" href="/buy/3">Buy Gamma</a>
      <ul class="tags"><li class="tag">5g</li><li class="tag">oled</li></ul>
    </article>
  </main>

  <div id="hidden-box">invisible-secret</div>
  <div id="hover-box">Hover Me<span class="flyout" id="flyout">Menu</span></div>
  <input id="search-input" type="text" value="stale" />
  <select id="plan-select">
    <option value="free">Free</option>
    <option value="pro">Pro</option>
  </select>
  <button id="submit-btn" type="button">Submit</button>
  <div id="status-area"></div>

  <iframe id="child" name="childFrame" width="240" height="120"
    srcdoc="<!doctype html><html><body><p class='iframe-msg' data-role='note'>inside-iframe</p><script>window.JSON.stringify = () => { throw new Error('iframe-hijacked'); }; window.__iframeData = { frame: 'child', n: 7 };</script></body></html>">
  </iframe>

  <div id="spacer"></div>
  <button id="far-btn" type="button" data-kind="below-fold">Far Action</button>

  <script>
    // Deliberately tamper window.JSON.stringify to prove native V8 C++ v8::json::stringify bypasses it.
    window.JSON.stringify = function () {
      throw new Error('window.JSON.stringify hijacked');
    };
    window.__events = {
      hovered: false,
      clicked: false,
      typed: false,
      pressed: false,
      selected: false,
      farClicked: false,
      farHovered: false
    };
    document.getElementById('hover-box').addEventListener('mouseenter', (e) => {
      if (e.isTrusted) window.__events.hovered = true;
    });
    const input = document.getElementById('search-input');
    input.addEventListener('input', (e) => {
      if (e.isTrusted) window.__events.typed = true;
    });
    input.addEventListener('keydown', (e) => {
      if (e.isTrusted && e.ctrlKey && e.key.toLowerCase() === 'a') {
        window.__events.pressed = true;
      }
    });
    document.getElementById('plan-select').addEventListener('change', (e) => {
      if (e.isTrusted) window.__events.selected = true;
    });
    document.getElementById('submit-btn').addEventListener('click', (e) => {
      if (e.isTrusted) window.__events.clicked = true;
      setTimeout(() => {
        const el = document.createElement('span');
        el.id = 'async-done';
        el.textContent = 'done:' + input.value + ':' + document.getElementById('plan-select').value;
        document.getElementById('status-area').appendChild(el);
      }, 25);
    });
    const farBtn = document.getElementById('far-btn');
    farBtn.addEventListener('mouseenter', (e) => {
      if (e.isTrusted) window.__events.farHovered = true;
    });
    farBtn.addEventListener('click', (e) => {
      if (e.isTrusted) window.__events.farClicked = true;
    });
  </script>
</body>
</html>"#;

const PAGE_TWO: &str = r#"<!doctype html>
<html>
<head><title>Second Page</title></head>
<body>
  <h1 id="p2-title">Second Page</h1>
  <div class="row" data-id="r1"><span class="label">Row One</span></div>
  <div class="row" data-id="r2"><span class="label">Row Two</span></div>
</body>
</html>"#;

struct LocalFixtureServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalFixtureServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local HTTP fixture server");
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
                            "/page1" => ("200 OK", PAGE_ONE),
                            "/page2" => ("200 OK", PAGE_TWO),
                            _ => ("404 Not Found", "<html><body>not found</body></html>"),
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

struct McpSession {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    stderr_handle: Option<JoinHandle<String>>,
    next_id: u64,
}

impl McpSession {
    fn spawn() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_chromia-mcp"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn chromia-mcp binary");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = BufReader::new(child.stdout.take().expect("child stdout"));
        let mut stderr_pipe = child.stderr.take().expect("child stderr");
        let stderr_handle = std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = stderr_pipe.read_to_string(&mut buf);
            buf
        });
        Self {
            child,
            stdin,
            stdout,
            stderr_handle: Some(stderr_handle),
            next_id: 1,
        }
    }

    fn send_raw(&mut self, msg: &Value) {
        writeln!(self.stdin, "{msg}").expect("write JSON-RPC line");
        self.stdin.flush().expect("flush stdin");
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.send_raw(&msg);
        let mut line = String::new();
        let n = self.stdout.read_line(&mut line).expect("read stdout line");
        assert!(n > 0, "unexpected EOF waiting for response to id={id}");
        let resp: Value = serde_json::from_str(&line).expect("valid JSON-RPC response");
        assert_eq!(resp["id"], id, "mismatched response id: {resp}");
        resp
    }

    fn call_tool_ok(&mut self, name: &str, arguments: Value) -> Value {
        let resp = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(
            resp["result"]["isError"],
            Value::Null,
            "expected success for tool '{name}', got: {resp}"
        );
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("tool content text");
        serde_json::from_str(text).unwrap_or_else(|e| {
            panic!("tool '{name}' returned non-JSON text ({e}): {text}");
        })
    }

    fn call_tool_text_ok(&mut self, name: &str, arguments: Value) -> String {
        let resp = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(
            resp["result"]["isError"],
            Value::Null,
            "expected success for tool '{name}', got: {resp}"
        );
        resp["result"]["content"][0]["text"]
            .as_str()
            .expect("tool content text")
            .to_string()
    }

    fn call_tool_err(&mut self, name: &str, arguments: Value) -> String {
        let resp = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_eq!(
            resp["result"]["isError"], true,
            "expected isError=true for tool '{name}', got: {resp}"
        );
        resp["result"]["content"][0]["text"]
            .as_str()
            .expect("tool error text")
            .to_string()
    }

    fn finish_expect_clean(mut self) {
        drop(self.stdin);
        let status = self.child.wait().expect("wait for chromia-mcp exit");
        let stderr = self
            .stderr_handle
            .take()
            .expect("stderr handle")
            .join()
            .expect("join stderr reader");
        assert!(
            status.success(),
            "chromia-mcp exited {status}; stderr: {stderr}"
        );
        assert!(
            stderr.trim().is_empty(),
            "expected empty stderr from chromia-mcp, got: {stderr}"
        );
    }
}

#[test]
fn chromia_mcp_subprocess_e2e_evaluate_json_extract_locator_and_handles() {
    let srv = LocalFixtureServer::start();
    let url1 = srv.url("/page1");
    let url2 = srv.url("/page2");
    let mut mcp = McpSession::spawn();

    // 1. Initialize & verify tools/list exposes all 5 new native tools
    let init = mcp.request(
        "initialize",
        json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "locator-extract-test", "version": "1.0" }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "chromia-mcp");
    mcp.send_raw(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));

    let listed = mcp.request("tools/list", json!({}));
    let tool_names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "evaluate_json",
        "extract",
        "locator_query",
        "locator_action",
        "handle_op",
    ] {
        assert!(
            tool_names.contains(&expected),
            "tools/list missing '{expected}': {tool_names:?}"
        );
    }

    // 2. evaluate_json navigates to url1 and bypasses tampered window.JSON.stringify
    let eval_res = mcp.call_tool_ok(
        "evaluate_json",
        json!({
            "url": url1,
            "script": "({ title: document.title, count: document.querySelectorAll('.card').length, ok: true })"
        }),
    );
    assert_eq!(eval_res["title"], "Catalog Page");
    assert_eq!(eval_res["count"], 3);
    assert_eq!(eval_res["ok"], true);

    // Promise awaiting & iframe targeting via evaluate_json (iframe also tampered JSON.stringify)
    let eval_iframe = mcp.call_tool_ok(
        "evaluate_json",
        json!({
            "script": "Promise.resolve(window.__iframeData)",
            "await_promise": true,
            "frame": { "name": "childFrame" }
        }),
    );
    assert_eq!(eval_iframe, json!({ "frame": "child", "n": 7 }));

    // evaluate_json timeout error surfaced cleanly
    let eval_timeout = mcp.call_tool_err(
        "evaluate_json",
        json!({
            "script": "new Promise(() => {})",
            "await_promise": true,
            "timeout_ms": 120
        }),
    );
    assert!(
        eval_timeout.contains("evaluate_timeout"),
        "expected evaluate_timeout, got: {eval_timeout}"
    );

    // 3. extract: multi-card nested list with attributes and pagination
    let extracted = mcp.call_tool_ok(
        "extract",
        json!({
            "base_selector": ".card",
            "limit": 2,
            "fields": {
                "sku": { "kind": "attr", "attribute": "data-sku" },
                "title": { "selector": ".title", "kind": "text" },
                "price": { "selector": ".price", "kind": "text" },
                "href": { "selector": "a.buy", "kind": "attr", "attribute": "href" },
                "tags": {
                    "selector": ".tags .tag",
                    "kind": "list",
                    "fields": {
                        "label": { "kind": "text" }
                    }
                }
            }
        }),
    );
    assert_eq!(extracted["matched_count"], 3);
    assert_eq!(extracted["returned_count"], 2);
    assert_eq!(extracted["truncated"], true);
    assert_eq!(extracted["items"][0]["sku"], "sku-1");
    assert_eq!(extracted["items"][0]["title"], "Alpha Laptop");
    assert_eq!(extracted["items"][0]["href"], "/buy/1");
    assert_eq!(
        extracted["items"][0]["tags"],
        json!([{ "label": "fast" }, { "label": "light" }])
    );
    assert_eq!(extracted["items"][1]["sku"], "sku-2");
    assert_eq!(
        extracted["items"][1]["tags"],
        json!([{ "label": "portable" }])
    );

    // Invalid extract spec -> isError with invalid_spec
    let bad_spec = mcp.call_tool_err("extract", json!({ "fields": {} }));
    assert!(bad_spec.contains("invalid_spec"), "got: {bad_spec}");

    // 4. locator_query: count, inspect, text, attribute, bounding_box, is_visible, strict error, iframe, resolve_handle
    let count = mcp.call_tool_ok(
        "locator_query",
        json!({ "query": { "selector": ".card" }, "op": "count" }),
    );
    assert_eq!(count["count"], 3);

    // Chained query: second card -> a.buy
    let inspect_buy = mcp.call_tool_ok(
        "locator_query",
        json!({
            "query": {
                "steps": [
                    { "selector": ".card", "nth": 1 },
                    { "selector": "a.buy" }
                ],
                "strict": true
            },
            "op": "inspect"
        }),
    );
    assert_eq!(inspect_buy["tag_name"], "A");
    assert_eq!(inspect_buy["text"], "Buy Beta");
    assert_eq!(inspect_buy["attributes"]["href"], "/buy/2");
    assert_eq!(inspect_buy["visible"], true);

    let text_last = mcp.call_tool_ok(
        "locator_query",
        json!({
            "query": { "steps": [{ "selector": ".card", "nth": -1 }, { "selector": ".title" }] },
            "op": "text"
        }),
    );
    assert_eq!(text_last["text"], "Gamma Phone");

    let attr_res = mcp.call_tool_ok(
        "locator_query",
        json!({
            "query": { "selector": ".card", "has_text": "Beta Tablet" },
            "op": "attribute",
            "attribute": "data-sku"
        }),
    );
    assert_eq!(attr_res["attribute"], "data-sku");
    assert_eq!(attr_res["value"], "sku-2");

    let bbox_res = mcp.call_tool_ok(
        "locator_query",
        json!({ "query": { "selector": "#submit-btn" }, "op": "bounding_box" }),
    );
    assert!(
        bbox_res["bounding_box"]["width"].as_f64().unwrap_or(0.0) > 0.0,
        "bbox={bbox_res}"
    );
    assert!(
        bbox_res["bounding_box"]["height"].as_f64().unwrap_or(0.0) > 0.0,
        "bbox={bbox_res}"
    );

    let vis_true = mcp.call_tool_ok(
        "locator_query",
        json!({ "query": { "selector": "#submit-btn" }, "op": "is_visible" }),
    );
    assert_eq!(vis_true["is_visible"], true);

    let vis_false = mcp.call_tool_ok(
        "locator_query",
        json!({ "query": { "selector": "#hidden-box" }, "op": "is_visible" }),
    );
    assert_eq!(vis_false["is_visible"], false);

    // Invalid query -> isError with invalid_query
    let bad_query = mcp.call_tool_err(
        "locator_query",
        json!({ "query": { "selector": "div[[[" }, "op": "count" }),
    );
    assert!(bad_query.contains("invalid_query"), "got: {bad_query}");

    // Strict mode violation on multi-match selector
    let strict_err = mcp.call_tool_err(
        "locator_query",
        json!({ "query": { "selector": ".card", "strict": true }, "op": "inspect" }),
    );
    assert!(
        strict_err.contains("strict_mode_violation"),
        "expected strict_mode_violation, got: {strict_err}"
    );

    // Frame-scoped locator_query
    let iframe_attr = mcp.call_tool_ok(
        "locator_query",
        json!({
            "query": { "selector": ".iframe-msg", "frame": { "name": "childFrame" } },
            "op": "attribute",
            "attribute": "data-role"
        }),
    );
    assert_eq!(iframe_attr["value"], "note");

    // 5. locator_action: hover, type, press, select_option, click, wait_for, scroll_into_view
    let hovered = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#hover-box" },
            "action": "hover",
            "humanize": false
        }),
    );
    assert_eq!(hovered["hovered"], true);

    let typed = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#search-input" },
            "action": "type",
            "text": "chromia",
            "clear": true,
            "humanize": false
        }),
    );
    assert_eq!(typed["typed_chars"], 7);

    let pressed = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#search-input" },
            "action": "press",
            "key": "Control+A",
            "humanize": false
        }),
    );
    assert_eq!(pressed["key"], "A");
    assert_eq!(pressed["code"], "KeyA");

    let selected = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#plan-select" },
            "action": "select_option",
            "values": ["pro"]
        }),
    );
    assert_eq!(selected["selected_values"], json!(["pro"]));

    let clicked = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#submit-btn" },
            "action": "click",
            "humanize": false
        }),
    );
    assert_eq!(clicked["clicked"], true);

    let waited = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#async-done" },
            "action": "wait_for",
            "state": "visible",
            "timeout_ms": 2000
        }),
    );
    assert_eq!(waited["matched"], true);

    let done_text = mcp.call_tool_ok(
        "locator_query",
        json!({ "query": { "selector": "#async-done" }, "op": "text" }),
    );
    assert_eq!(done_text["text"], "done:chromia:pro");

    let scrolled = mcp.call_tool_ok(
        "locator_action",
        json!({
            "query": { "selector": "#far-btn" },
            "action": "scroll_into_view"
        }),
    );
    assert_eq!(scrolled["scrolled"], true);

    // 6. resolve_handle + handle_op while live -> second nav via extract(url2) -> stale_element
    let handle = mcp.call_tool_ok(
        "locator_query",
        json!({ "query": { "selector": "#far-btn", "strict": true }, "op": "resolve_handle" }),
    );
    assert!(handle["id"].as_u64().unwrap_or(0) >= 1, "handle={handle}");
    assert!(
        handle["doc_epoch"].as_u64().unwrap_or(0) >= 1,
        "handle={handle}"
    );

    let valid_before = mcp.call_tool_ok("handle_op", json!({ "handle": handle, "op": "is_valid" }));
    assert_eq!(valid_before["is_valid"], true);

    let handle_inspected =
        mcp.call_tool_ok("handle_op", json!({ "handle": handle, "op": "inspect" }));
    assert_eq!(handle_inspected["tag_name"], "BUTTON");
    assert_eq!(handle_inspected["attributes"]["data-kind"], "below-fold");

    let handle_scrolled = mcp.call_tool_ok(
        "handle_op",
        json!({ "handle": handle, "op": "scroll_into_view" }),
    );
    assert!(handle_scrolled["bounding_box"].is_object());

    let handle_hovered = mcp.call_tool_ok(
        "handle_op",
        json!({ "handle": handle, "op": "hover", "humanize": false }),
    );
    assert_eq!(handle_hovered["hovered"], true);

    let handle_clicked = mcp.call_tool_ok(
        "handle_op",
        json!({ "handle": handle, "op": "click", "humanize": false }),
    );
    assert_eq!(handle_clicked["clicked"], true);

    // Verify all native trusted DOM events fired on page1
    let events = mcp.call_tool_ok("evaluate_json", json!({ "script": "window.__events" }));
    assert_eq!(events["hovered"], true);
    assert_eq!(events["typed"], true);
    assert_eq!(events["pressed"], true);
    assert_eq!(events["selected"], true);
    assert_eq!(events["clicked"], true);
    assert_eq!(events["farHovered"], true);
    assert_eq!(events["farClicked"], true);

    // Navigate to page2 via extract(url) — tests LIFO-safe multi-navigation + handle invalidation
    let p2_extract = mcp.call_tool_ok(
        "extract",
        json!({
            "url": url2,
            "base_selector": ".row",
            "fields": {
                "id": { "kind": "attr", "attribute": "data-id" },
                "label": { "selector": ".label", "kind": "text" }
            }
        }),
    );
    assert_eq!(p2_extract["matched_count"], 2);
    assert_eq!(
        p2_extract["items"],
        json!([
            { "id": "r1", "label": "Row One" },
            { "id": "r2", "label": "Row Two" }
        ])
    );

    // Old handle from page1 must now be invalid & inspect must return stale_element
    let valid_after_extract_nav =
        mcp.call_tool_ok("handle_op", json!({ "handle": handle, "op": "is_valid" }));
    assert_eq!(valid_after_extract_nav["is_valid"], false);

    let stale_err = mcp.call_tool_err("handle_op", json!({ "handle": handle, "op": "inspect" }));
    assert!(
        stale_err.contains("stale_element"),
        "expected stale_element after navigation, got: {stale_err}"
    );

    // Third navigation via fetch_page back to page1 to verify clean LIFO teardown on exit
    let fetched = mcp.call_tool_text_ok("fetch_page", json!({ "url": url1, "format": "text" }));
    assert!(
        fetched.contains("title: Catalog Page"),
        "unexpected fetch_page output: {fetched}"
    );

    // Old handle remains stale even after navigating back to url1 (new doc_epoch)
    let valid_after_return =
        mcp.call_tool_ok("handle_op", json!({ "handle": handle, "op": "is_valid" }));
    assert_eq!(valid_after_return["is_valid"], false);

    mcp.finish_expect_clean();
}
