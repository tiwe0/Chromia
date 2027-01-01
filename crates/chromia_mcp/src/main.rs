//! MCP (Model Context Protocol) server for chromia.
//!
//! A stealth headless browser an AI agent can drive over stdio JSON-RPC 2.0
//! (no SDK — line-delimited JSON, same shape as the rest of the *_oxide MCPs).
//!
//! Tools:
//!   - `fetch_page`       — render a URL, return html/text + the challenge verdict
//!   - `evaluate`         — run JS in the active page (optionally navigating first & awaiting Promises)
//!   - `check_protection` — render a URL, report the anti-bot verdict + vendor tag
//!   - `click`            — click a selector with native Σ-Λ human mouse motion
//!   - `type`             — type text into an element with native keystroke timing
//!   - `scroll`           — scroll the window or a container with inertia-curved wheel events
//!   - `wait_for`         — wait for selector, JS predicate, and/or network idle
//!   - `hover`            — hover an element with Σ-Λ motion and CSS `:hover` state
//!   - `press`            — press a key or shortcut chord with trusted KeyboardEvents
//!   - `select_option`    — select `<option>`(s) in a `<select>` by value, label, or index
//!   - `list_frames`      — enumerate active iframes (same-origin, nested, srcdoc, cross-origin)
//!   - `evaluate_json`    — evaluate JS and serialize natively via V8 C++ `v8::json::stringify`
//!   - `extract`          — single-shot zero-eval batch structured DOM extraction
//!   - `locator_query`    — query, inspect, or resolve handles with a Playwright-style locator
//!   - `locator_action`   — execute native Σ-Λ actions or waits on a locator
//!   - `handle_op`        — validate, inspect, or act on an ABA-proof `ElementHandle`
//!
//! Wire it into an MCP client (Claude Desktop / Code / Cursor):
//! ```json
//! { "mcpServers": { "chromia": { "command": "chromia-mcp" } } }
//! ```

mod tools_advanced;
mod tools_frames;
mod tools_interact;
mod tools_locator;
mod tools_locator_parse;
mod tools_locator_schema;

use chromia::host::{Contents, EngineHandle, HostError, MAX_INTERACT_TIMEOUT_MS, StealthProfile};
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::time::Duration;

const SERVER_NAME: &str = "chromia-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL_VERSION: &str = "2024-11-05";

fn main() {
    let engine = EngineHandle::spawn();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                write_msg(
                    &mut out,
                    &rpc_error(Value::Null, -32700, &format!("parse error: {e}")),
                );
                continue;
            }
        };

        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        match method {
            // Notifications (no id) — acknowledge by staying silent.
            _ if id.is_null() && method.starts_with("notifications/") => {}
            "initialize" => write_msg(&mut out, &rpc_ok(id, initialize_result())),
            "ping" => write_msg(&mut out, &rpc_ok(id, json!({}))),
            "tools/list" => write_msg(&mut out, &rpc_ok(id, tools_list())),
            "tools/call" => {
                let resp = handle_tool_call(&engine, id.clone(), &params);
                write_msg(&mut out, &resp);
            }
            "" => {} // malformed/notification without method
            other => write_msg(
                &mut out,
                &rpc_error(id, -32601, &format!("method not found: {other}")),
            ),
        }
    }
}

fn write_msg(out: &mut impl Write, msg: &Value) {
    let _ = writeln!(out, "{msg}");
    let _ = out.flush();
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": SERVER_NAME, "version": SERVER_VERSION }
    })
}

pub(crate) fn tools_list() -> Value {
    let url = json!({ "type": "string", "description": "Absolute URL to load" });
    let profile = json!({
        "type": "string",
        "description": "Browser identity: chrome (default, Chrome 160 macOS), firefox, iphone, pixel (Chrome 160 Pixel 9 Pro), or an explicit preset such as chrome_160_macos, chrome_160_windows, chrome_160_linux, chrome_160_ru, chrome_160_cn, chrome_160_de, chrome_160_jp, pixel_9_pro_chrome_160 (legacy chrome_148_* aliases also accepted)"
    });
    let mut tools = vec![
        json!({
            "name": "fetch_page",
            "description": "Render a URL with a real stealth browser engine (own TLS + V8, no Chromium) and return its content. Returns the honest challenge verdict so you know if the body is real content vs. a bot wall.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "format": { "type": "string", "enum": ["text", "html"], "description": "text (default) or full html" }
                },
                "required": ["url"]
            }
        }),
        json!({
            "name": "evaluate",
            "description": "Run a JavaScript expression in the page realm and return its string result. Optionally navigates to `url` first; omit `url` to evaluate on the currently loaded page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "js": { "type": "string", "description": "JavaScript to evaluate in the page" },
                    "profile": profile,
                    "await_promise": { "type": "boolean", "description": "Await a returned Promise before returning (default: false)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional evaluation timeout in ms (default: 30000 when await_promise is true)" },
                    "frame": tools_frames::frame_param_schema()
                },
                "required": ["js"]
            }
        }),
        tools_frames::list_frames_tool_schema(&url, &profile),
        json!({
            "name": "check_protection",
            "description": "Render a URL and report whether it is behind an anti-bot wall and whether a real render got through. Returns the verdict (pass / thin-shell / edge-block / sensor-fail / challenge-incomplete), whether it is a challenge, and the rendered byte size.",
            "inputSchema": {
                "type": "object",
                "properties": { "url": url, "profile": profile },
                "required": ["url"]
            }
        }),
    ];
    tools.extend(tools_interact::interact_tool_schemas(&url, &profile));
    tools.extend(tools_advanced::advanced_tool_schemas(&url, &profile));
    tools.extend(tools_locator::locator_tool_schemas(&url, &profile));
    json!({ "tools": tools })
}

pub(crate) fn profile_from_name(name: Option<&str>) -> StealthProfile {
    use chromia::host::stealth::presets;
    let normalized = name
        .unwrap_or("chrome")
        .trim()
        .to_ascii_lowercase()
        .replace('-', "_");
    match normalized.as_str() {
        // Primary Chrome 160 presets & generic/default aliases
        "chrome_160_windows" | "chrome_windows" | "windows" | "win" => {
            presets::chrome_160_windows()
        }
        "chrome_160_macos" | "chrome_macos" | "macos" | "mac" | "chrome" | "default" => {
            presets::chrome_160_macos()
        }
        "chrome_160_linux" | "chrome_linux" | "linux" => presets::chrome_160_linux(),
        "chrome_160_ru" | "ru" => presets::chrome_160_ru(),
        "chrome_160_cn" | "cn" => presets::chrome_160_cn(),
        "chrome_160_de" | "de" => presets::chrome_160_de(),
        "chrome_160_jp" | "jp" => presets::chrome_160_jp(),
        "pixel_9_pro_chrome_160" | "pixel_9_pro" | "pixel" | "android" | "chrome_android" => {
            presets::pixel_9_pro_chrome_160()
        }
        // Firefox & Safari presets
        "firefox_135_macos" | "firefox_macos" | "firefox" => presets::firefox_135_macos(),
        "firefox_135_windows" | "firefox_windows" => presets::firefox_135_windows(),
        "firefox_135_linux" | "firefox_linux" => presets::firefox_135_linux(),
        "iphone_15_pro_safari_18" | "iphone" | "ios" | "safari_ios" => {
            presets::iphone_15_pro_safari_18()
        }
        // Backwards-compatible legacy Chrome 148 aliases
        "chrome_148_windows" => presets::chrome_148_windows(),
        "chrome_148_macos" => presets::chrome_148_macos(),
        "chrome_148_linux" => presets::chrome_148_linux(),
        "chrome_148_ru" => presets::chrome_148_ru(),
        "chrome_148_cn" => presets::chrome_148_cn(),
        "chrome_148_de" => presets::chrome_148_de(),
        "chrome_148_jp" => presets::chrome_148_jp(),
        "pixel_9_pro_chrome_148" => presets::pixel_9_pro_chrome_148(),
        _ => presets::chrome_160_macos(),
    }
}

/// Wrap a tool's text payload in the MCP `content` envelope.
pub(crate) fn tool_text(id: Value, text: String) -> Value {
    rpc_ok(id, json!({ "content": [{ "type": "text", "text": text }] }))
}

pub(crate) fn tool_err(id: Value, msg: String) -> Value {
    rpc_ok(
        id,
        json!({ "content": [{ "type": "text", "text": msg }], "isError": true }),
    )
}

pub(crate) fn handle_tool_call(engine: &EngineHandle, id: Value, params: &Value) -> Value {
    let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
    let args = params.get("arguments").cloned().unwrap_or(Value::Null);

    if let Some(resp) = tools_frames::handle_frame_tool(engine, id.clone(), name, &args) {
        return resp;
    }
    if let Some(resp) = tools_interact::handle_interact_tool(engine, id.clone(), name, &args) {
        return resp;
    }
    if let Some(resp) = tools_advanced::handle_advanced_tool(engine, id.clone(), name, &args) {
        return resp;
    }
    if let Some(resp) = tools_locator::handle_locator_tool(engine, id.clone(), name, &args) {
        return resp;
    }

    let url = args
        .get("url")
        .and_then(|u| u.as_str())
        .map(str::trim)
        .filter(|u| !u.is_empty());
    let profile = profile_from_name(args.get("profile").and_then(|p| p.as_str()));

    match name {
        "fetch_page" => {
            let Some(url) = url else {
                return tool_err(id, "missing required argument: url".into());
            };
            let fmt = args
                .get("format")
                .and_then(|f| f.as_str())
                .unwrap_or("text");
            let html = fmt == "html";
            match engine.navigate_for(Contents { html, text: !html }, url, profile, 5) {
                Ok(s) => {
                    let body = if html { s.html } else { s.text };
                    tool_text(
                        id,
                        format!(
                            "url: {}\ntitle: {}\nverdict: {}\nbytes: {}\n\n{}",
                            s.url,
                            s.title,
                            s.verdict,
                            body.len(),
                            body
                        ),
                    )
                }
                Err(e) => tool_err(id, format!("navigation failed: {e}")),
            }
        }
        "evaluate" => {
            let Some(js) = args.get("js").and_then(|j| j.as_str()) else {
                return tool_err(id, "missing required argument: js".into());
            };
            let await_promise = args
                .get("await_promise")
                .or_else(|| args.get("awaitPromise"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let timeout = match args.get("timeout_ms") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_u64() {
                    Some(ms) if (1..=MAX_INTERACT_TIMEOUT_MS).contains(&ms) => {
                        Some(Duration::from_millis(ms))
                    }
                    _ => {
                        return tool_err(
                            id,
                            format!("timeout_ms must be in 1..={MAX_INTERACT_TIMEOUT_MS}"),
                        );
                    }
                },
            };
            let frame = match tools_frames::parse_optional_frame_target(&args) {
                Ok(f) => f,
                Err(msg) => return tool_err(id, msg),
            };
            if let Err(message) = tools_interact::maybe_navigate(engine, &args) {
                return tool_err(id, message);
            }
            let res = if let Some(target) = frame {
                engine.frame_evaluate(target, js, await_promise, timeout)
            } else if await_promise || timeout.is_some() {
                engine.evaluate_with_options(js, await_promise, timeout)
            } else {
                engine.evaluate(js)
            };
            match res {
                Ok(r) => tool_text(id, r),
                Err(HostError::EvaluateTimeout(msg)) => {
                    tool_err(id, format!("evaluate_timeout: {msg}"))
                }
                Err(HostError::FrameNotFound(msg)) => {
                    tool_err(id, format!("frame_not_found: {msg}"))
                }
                Err(e) => tool_err(id, format!("evaluate failed: {e}")),
            }
        }
        "check_protection" => {
            let Some(url) = url else {
                return tool_err(id, "missing required argument: url".into());
            };
            let contents = Contents {
                html: true,
                text: false,
            };
            match engine.navigate_for(contents, url, profile, 5) {
                Ok(s) => tool_text(
                    id,
                    json!({
                        "url": s.url,
                        "verdict": s.verdict,
                        "is_challenge": s.is_challenge,
                        "rendered_bytes": s.html.len(),
                        "title": s.title,
                    })
                    .to_string(),
                ),
                Err(e) => tool_err(id, format!("navigation failed: {e}")),
            }
        }
        other => rpc_error(id, -32602, &format!("unknown tool: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_and_chrome_160_presets_resolve_and_validate() {
        let default_profile = profile_from_name(None);
        assert!(default_profile.browser_version.starts_with("160."));
        assert!(default_profile.validate().is_ok());

        for name in [
            "chrome",
            "default",
            "chrome_160_macos",
            "chrome_160_windows",
            "chrome_160_linux",
            "chrome_160_ru",
            "chrome_160_cn",
            "chrome_160_de",
            "chrome_160_jp",
            "pixel",
            "pixel_9_pro",
            "pixel_9_pro_chrome_160",
            "android",
        ] {
            let p = profile_from_name(Some(name));
            assert!(
                p.browser_version.starts_with("160."),
                "expected Chrome 160 for '{name}', got '{}'",
                p.browser_version
            );
            assert!(
                p.validate().is_ok(),
                "expected valid profile for '{name}': {:?}",
                p.validate()
            );
        }
    }

    #[test]
    fn legacy_chrome_148_aliases_remain_accepted() {
        for name in [
            "chrome_148_macos",
            "chrome_148_windows",
            "chrome_148_linux",
            "chrome_148_ru",
            "chrome_148_cn",
            "chrome_148_de",
            "chrome_148_jp",
            "pixel_9_pro_chrome_148",
        ] {
            let p = profile_from_name(Some(name));
            assert!(
                p.browser_version.starts_with("148."),
                "expected Chrome 148 for legacy '{name}', got '{}'",
                p.browser_version
            );
            assert!(
                p.validate().is_ok(),
                "expected valid profile for legacy '{name}': {:?}",
                p.validate()
            );
        }
    }

    #[test]
    fn fetch_page_strips_non_visible_tags_and_passes_minimal_static_page() {
        use std::io::Read;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        let html = concat!(
            "<!doctype html><html><head><title>Example Domain</title>",
            "<style>body{margin:0}svg{display:block}</style></head><body>",
            "<h1>Example Domain</h1>",
            "<p>This domain is for use in documentation examples.</p>",
            "<noscript>noscript-fallback-hidden</noscript>",
            "<template><p>hidden-template</p></template>",
            "<script>window.__mcpTest = 1;</script>",
            "</body></html>",
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let srv = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 2048];
                let _ = stream.read(&mut req);
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let engine = EngineHandle::spawn();
        let reply = handle_tool_call(
            &engine,
            json!(1),
            &json!({
                "name": "fetch_page",
                "arguments": {
                    "url": format!("http://{addr}/"),
                    "format": "text"
                }
            }),
        );
        let _ = srv.join();

        assert_eq!(reply["result"]["isError"], Value::Null, "reply={reply}");
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .expect("mcp text");
        assert!(
            text.contains("verdict: pass"),
            "expected pass verdict: {text}"
        );
        assert!(text.contains("Example Domain"), "missing heading: {text}");
        assert!(
            text.contains("documentation examples"),
            "missing prose: {text}"
        );
        for leaked in [
            "svg{display:block}",
            "body{margin:0}",
            "window.__mcpTest",
            "noscript-fallback-hidden",
            "hidden-template",
        ] {
            assert!(
                !text.contains(leaked),
                "MCP fetch_page leaked non-visible content '{leaked}': {text}"
            );
        }
    }
}
