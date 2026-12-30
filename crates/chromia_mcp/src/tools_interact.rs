//! MCP tool schemas and handlers for high-level page interactions
//! (`click`, `type`, `scroll`, `wait_for`) backed by `EngineHandle`'s persistent
//! browser page and native Rust Σ-Λ humanize engine.

use crate::tools_frames::{frame_param_schema, parse_optional_frame_target};
use crate::{profile_from_name, tool_err, tool_text};
use chromia::host::{
    ClickOptions, EngineHandle, HostError, MAX_INTERACT_TIMEOUT_MS, MAX_TYPE_TEXT_LEN, MouseButton,
    ScrollOptions, TypeOptions, WaitForOptions,
};
use serde_json::{Value, json};

const MAX_WAIT_NETWORK_IDLE_MS: u64 = 30_000;

/// Returns MCP tool descriptors for `click`, `type`, `scroll`, and `wait_for`.
pub(crate) fn interact_tool_schemas(url: &Value, profile: &Value) -> Vec<Value> {
    vec![
        json!({
            "name": "click",
            "description": "Click an element matching a CSS selector using realistic native Sigma-Lognormal mouse trajectories (isTrusted === true). Optionally navigates to `url` first; omit `url` to act on the currently loaded page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector of the element to click" },
                    "url": url,
                    "profile": profile,
                    "button": { "type": "string", "enum": ["left", "middle", "right"], "description": "Mouse button (default: left)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Number of clicks (1 for click, 2 for dblclick, 3 for triple-click)" },
                    "humanize": { "type": "boolean", "description": "Use human-like Sigma-Lognormal mouse motion (default: true)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional ms to wait for selector before clicking" },
                    "frame": frame_param_schema()
                },
                "required": ["selector"]
            }
        }),
        json!({
            "name": "type",
            "description": "Focus an input/textarea/contenteditable element and type text with realistic native keystroke cadence (isTrusted === true, React controlled-input compatible). Optionally navigates to `url` first; omit `url` to act on the currently loaded page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector of the editable element" },
                    "text": { "type": "string", "description": "Text to type" },
                    "url": url,
                    "profile": profile,
                    "clear": { "type": "boolean", "description": "Clear existing value before typing (default: false)" },
                    "press_enter": { "type": "boolean", "description": "Press Enter and submit enclosing form if applicable (default: false)" },
                    "humanize": { "type": "boolean", "description": "Use human-like keystroke timing (default: true)" },
                    "wpm": { "type": "number", "description": "Optional typing speed in words per minute (15..=240)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional ms to wait for selector before typing" },
                    "frame": frame_param_schema()
                },
                "required": ["selector", "text"]
            }
        }),
        json!({
            "name": "scroll",
            "description": "Scroll the window or a scrollable container element with realistic inertia-curved wheel/scroll events (isTrusted === true). Optionally navigates to `url` first; omit `url` to act on the currently loaded page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "selector": { "type": "string", "description": "Optional CSS selector of a scrollable container (defaults to window)" },
                    "delta_x": { "type": "number", "description": "Horizontal scroll delta in pixels" },
                    "delta_y": { "type": "number", "description": "Vertical scroll delta in pixels" },
                    "to_top": { "type": "boolean", "description": "Scroll to the top of the target" },
                    "to_bottom": { "type": "boolean", "description": "Scroll to the bottom of the target" },
                    "humanize": { "type": "boolean", "description": "Use multi-step inertia-curved scroll events (default: true)" },
                    "frame": frame_param_schema()
                }
            }
        }),
        json!({
            "name": "wait_for",
            "description": "Wait on the active page until a CSS selector appears, a JS predicate becomes truthy, and/or the network becomes idle. Optionally navigates to `url` first; omit `url` to wait on the currently loaded page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "selector": { "type": "string", "description": "CSS selector to wait for" },
                    "function": { "type": "string", "description": "JS expression or zero-arg function polled until truthy" },
                    "network_idle_ms": { "type": "integer", "minimum": 1, "maximum": 30000, "description": "Network quiet window in ms" },
                    "network_idle_max_inflight": { "type": "integer", "minimum": 0, "description": "Optional max tolerated short-lived non-SSE fetches during network idle (default: 0)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Wait timeout in ms (default: 15000)" },
                    "frame": frame_param_schema()
                }
            }
        }),
    ]
}

pub(crate) fn format_host_err(action: &str, err: HostError) -> String {
    match err {
        HostError::ElementNotFound(msg) => format!("element_not_found: {msg}"),
        HostError::FrameNotFound(msg) => format!("frame_not_found: {msg}"),
        HostError::WaitTimeout(msg) => format!("wait_timeout: {msg}"),
        HostError::EvaluateTimeout(msg) => format!("evaluate_timeout: {msg}"),
        HostError::Timeout(msg) => format!("navigation_timeout: {msg}"),
        other => format!("{action} failed: {other}"),
    }
}

pub(crate) fn maybe_navigate(engine: &EngineHandle, args: &Value) -> Result<(), String> {
    if let Some(url) = args
        .get("url")
        .and_then(|u| u.as_str())
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let profile = profile_from_name(args.get("profile").and_then(|p| p.as_str()));
        engine
            .navigate(url, profile, 5)
            .map_err(|e| format!("navigation failed: {e}"))?;
    }
    Ok(())
}

pub(crate) fn parse_optional_bool(args: &Value, key: &str, default: bool) -> Result<bool, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("{key} must be a boolean")),
    }
}

fn parse_optional_f64(args: &Value, key: &str, default: f64) -> Result<f64, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => match v.as_f64() {
            Some(n) if n.is_finite() => Ok(n),
            _ => Err(format!("{key} must be a finite number")),
        },
    }
}

pub(crate) fn parse_optional_non_empty_str(
    args: &Value,
    key: &str,
) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_str().map(str::trim) {
            Some(s) if !s.is_empty() => Ok(Some(s.to_string())),
            _ => Err(format!("{key} must be a non-empty string")),
        },
    }
}

pub(crate) fn parse_optional_timeout(args: &Value) -> Result<Option<u64>, String> {
    match args.get("timeout_ms") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let ms = v
                .as_u64()
                .ok_or_else(|| "timeout_ms must be a positive integer".to_string())?;
            if ms == 0 || ms > MAX_INTERACT_TIMEOUT_MS {
                return Err(format!(
                    "timeout_ms must be in 1..={MAX_INTERACT_TIMEOUT_MS}"
                ));
            }
            Ok(Some(ms))
        }
    }
}

/// Dispatches `click`, `type`, `scroll`, and `wait_for` MCP tool calls.
/// Returns `None` if `name` is not an interaction tool.
pub(crate) fn handle_interact_tool(
    engine: &EngineHandle,
    id: Value,
    name: &str,
    args: &Value,
) -> Option<Value> {
    match name {
        "click" => Some(handle_click(engine, id, args)),
        "type" => Some(handle_type(engine, id, args)),
        "scroll" => Some(handle_scroll(engine, id, args)),
        "wait_for" => Some(handle_wait_for(engine, id, args)),
        _ => None,
    }
}

fn handle_click(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let Some(selector) = args
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool_err(id, "missing required argument: selector".into());
    };
    let button = match args.get("button") {
        None | Some(Value::Null) => MouseButton::Left,
        Some(Value::String(s)) => match s.as_str() {
            "left" => MouseButton::Left,
            "middle" => MouseButton::Middle,
            "right" => MouseButton::Right,
            other => {
                return tool_err(
                    id,
                    format!("invalid button '{other}': expected left, middle, or right"),
                );
            }
        },
        Some(_) => {
            return tool_err(
                id,
                "invalid button: expected string 'left', 'middle', or 'right'".into(),
            );
        }
    };
    let click_count = match args.get("click_count") {
        None | Some(Value::Null) => 1u8,
        Some(v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()) {
            Some(n) if (1..=3).contains(&n) => n,
            _ => return tool_err(id, "click_count must be an integer in 1..=3".into()),
        },
    };
    let humanize = match parse_optional_bool(args, "humanize", true) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let timeout_ms = match parse_optional_timeout(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let frame = match parse_optional_frame_target(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = ClickOptions {
        selector: selector.to_string(),
        button,
        click_count,
        humanize,
        timeout_ms,
    };
    let res = match frame {
        Some(target) => engine.frame_click(target, opts),
        None => engine.click(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("click", e)),
    }
}

fn handle_type(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let Some(selector) = args
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool_err(id, "missing required argument: selector".into());
    };
    let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
        return tool_err(id, "missing required argument: text".into());
    };
    if text.len() > MAX_TYPE_TEXT_LEN {
        return tool_err(
            id,
            format!("text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"),
        );
    }
    let clear = match parse_optional_bool(args, "clear", false) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let press_enter = match parse_optional_bool(args, "press_enter", false) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let humanize = match parse_optional_bool(args, "humanize", true) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let wpm = match args.get("wpm") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64().map(|n| n as f32) {
            Some(n) if n.is_finite() && n > 0.0 => Some(n),
            _ => return tool_err(id, "wpm must be a positive finite number".into()),
        },
    };
    let timeout_ms = match parse_optional_timeout(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let frame = match parse_optional_frame_target(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = TypeOptions {
        selector: selector.to_string(),
        text: text.to_string(),
        clear,
        press_enter,
        humanize,
        wpm,
        timeout_ms,
    };
    let res = match frame {
        Some(target) => engine.frame_type_text(target, opts),
        None => engine.type_text(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("type", e)),
    }
}

fn handle_scroll(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let selector = match parse_optional_non_empty_str(args, "selector") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let delta_x = match parse_optional_f64(args, "delta_x", 0.0) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let delta_y = match parse_optional_f64(args, "delta_y", 0.0) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let to_top = match parse_optional_bool(args, "to_top", false) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let to_bottom = match parse_optional_bool(args, "to_bottom", false) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let humanize = match parse_optional_bool(args, "humanize", true) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if to_top && to_bottom {
        return tool_err(id, "cannot specify both to_top and to_bottom".into());
    }
    let frame = match parse_optional_frame_target(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = ScrollOptions {
        selector,
        delta_x,
        delta_y,
        to_top,
        to_bottom,
        humanize,
    };
    let res = match frame {
        Some(target) => engine.frame_scroll(target, opts),
        None => engine.scroll(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("scroll", e)),
    }
}

fn handle_wait_for(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let selector = match parse_optional_non_empty_str(args, "selector") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let function = match parse_optional_non_empty_str(args, "function") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let network_idle_ms = match args.get("network_idle_ms") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64() {
            Some(ms) if (1..=MAX_WAIT_NETWORK_IDLE_MS).contains(&ms) => Some(ms),
            _ => {
                return tool_err(
                    id,
                    format!("network_idle_ms must be an integer in 1..={MAX_WAIT_NETWORK_IDLE_MS}"),
                );
            }
        },
    };
    let network_idle_max_inflight = match args.get("network_idle_max_inflight") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_u64().and_then(|n| usize::try_from(n).ok()) {
            Some(n) => Some(n),
            None => {
                return tool_err(
                    id,
                    "network_idle_max_inflight must be a non-negative integer".into(),
                );
            }
        },
    };
    let timeout_ms = match parse_optional_timeout(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if selector.is_none() && function.is_none() && network_idle_ms.is_none() {
        return tool_err(
            id,
            "provide at least one of selector, function, or network_idle_ms".into(),
        );
    }
    let frame = match parse_optional_frame_target(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = WaitForOptions {
        selector,
        function,
        network_idle_ms,
        network_idle_max_inflight,
        timeout_ms,
    };
    let res = match frame {
        Some(target) => engine.frame_wait_for(target, opts),
        None => engine.wait_for(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("wait_for", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{handle_tool_call, tools_list};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn mcp_tools_list_exposes_interact_tools_and_persistent_workflow_works() {
        let listed = tools_list();
        let names: Vec<&str> = listed["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for required in [
            "fetch_page",
            "evaluate",
            "check_protection",
            "click",
            "type",
            "scroll",
            "wait_for",
        ] {
            assert!(
                names.contains(&required),
                "missing tool '{required}' in {names:?}"
            );
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mcp interact server");
        let addr = listener.local_addr().expect("local addr");
        let html = r#"<!doctype html>
<html>
<head>
  <title>MCP Interact</title>
  <style>body { height: 2600px; margin: 0; } #btn { width: 120px; height: 36px; }</style>
</head>
<body>
  <input id="q" type="text" value="old" />
  <button id="btn" type="button">Go</button>
  <div id="out"></div>
  <script>
    window.__trusted = { click: false, input: false, wheel: false };
    const q = document.getElementById('q');
    q.addEventListener('input', (e) => { if (e.isTrusted) window.__trusted.input = true; });
    window.addEventListener('wheel', (e) => { if (e.isTrusted) window.__trusted.wheel = true; });
    document.getElementById('btn').addEventListener('click', (e) => {
      if (e.isTrusted) window.__trusted.click = true;
      setTimeout(() => {
        const span = document.createElement('span');
        span.id = 'done';
        span.textContent = 'typed:' + q.value;
        document.getElementById('out').appendChild(span);
      }, 40);
    });
  </script>
</body>
</html>"#;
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

        // 1. Load page via fetch_page
        let fetched = handle_tool_call(
            &engine,
            json!(1),
            &json!({ "name": "fetch_page", "arguments": { "url": format!("http://{addr}/") } }),
        );
        let _ = srv.join();
        assert_eq!(fetched["result"]["isError"], Value::Null, "fetch={fetched}");

        // 2. Chain `type` without `url`
        let typed = handle_tool_call(
            &engine,
            json!(2),
            &json!({
                "name": "type",
                "arguments": { "selector": "#q", "text": "rust", "clear": true, "humanize": true }
            }),
        );
        assert_eq!(typed["result"]["isError"], Value::Null, "type={typed}");
        let typed_json: Value =
            serde_json::from_str(typed["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(typed_json["typed_chars"], 4);
        assert_eq!(typed_json["value_length"], 4);

        // 3. Chain `click` without `url`
        let clicked = handle_tool_call(
            &engine,
            json!(3),
            &json!({ "name": "click", "arguments": { "selector": "#btn", "humanize": true } }),
        );
        assert_eq!(clicked["result"]["isError"], Value::Null, "click={clicked}");
        let click_json: Value =
            serde_json::from_str(clicked["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(click_json["clicked"], true);
        assert!(click_json["trajectory_points"].as_u64().unwrap_or(0) >= 2);

        // 4. Chain `wait_for` without `url`
        let waited = handle_tool_call(
            &engine,
            json!(4),
            &json!({ "name": "wait_for", "arguments": { "selector": "#done", "timeout_ms": 2000 } }),
        );
        assert_eq!(waited["result"]["isError"], Value::Null, "wait={waited}");
        let wait_json: Value =
            serde_json::from_str(waited["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(wait_json["matched"], true);

        // 5. Chain `scroll` without `url`
        let scrolled = handle_tool_call(
            &engine,
            json!(5),
            &json!({ "name": "scroll", "arguments": { "delta_y": 400.0, "humanize": true } }),
        );
        assert_eq!(
            scrolled["result"]["isError"],
            Value::Null,
            "scroll={scrolled}"
        );
        let scroll_json: Value =
            serde_json::from_str(scrolled["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert!(scroll_json["scroll_y"].as_f64().unwrap_or(0.0) > 0.0);

        // 6. Chain `evaluate` without `url` + `await_promise: true`
        let evaled = handle_tool_call(
            &engine,
            json!(6),
            &json!({
                "name": "evaluate",
                "arguments": {
                    "js": "Promise.resolve(document.getElementById('done').textContent + '|' + JSON.stringify(window.__trusted))",
                    "await_promise": true
                }
            }),
        );
        assert_eq!(evaled["result"]["isError"], Value::Null, "eval={evaled}");
        let eval_text = evaled["result"]["content"][0]["text"].as_str().unwrap();
        assert!(
            eval_text.starts_with("typed:rust|"),
            "eval_text={eval_text}"
        );
        assert!(
            eval_text.contains(r#""click":true"#),
            "eval_text={eval_text}"
        );
        assert!(
            eval_text.contains(r#""input":true"#),
            "eval_text={eval_text}"
        );
        assert!(
            eval_text.contains(r#""wheel":true"#),
            "eval_text={eval_text}"
        );

        // 7. Missing selector -> isError with element_not_found; unmet wait_for -> wait_timeout
        let not_found = handle_tool_call(
            &engine,
            json!(7),
            &json!({ "name": "click", "arguments": { "selector": "#does-not-exist" } }),
        );
        assert_eq!(not_found["result"]["isError"], true);
        assert!(
            not_found["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("element_not_found"),
            "not_found={not_found}"
        );

        let timed_out = handle_tool_call(
            &engine,
            json!(8),
            &json!({ "name": "wait_for", "arguments": { "selector": "#never", "timeout_ms": 200 } }),
        );
        assert_eq!(timed_out["result"]["isError"], true);
        assert!(
            timed_out["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("wait_timeout"),
            "timed_out={timed_out}"
        );
    }

    #[test]
    fn mcp_interact_rejects_invalid_args_before_navigation() {
        let engine = EngineHandle::spawn();
        let bad_url = "http://127.0.0.1:1/must-not-navigate";
        let cases = [
            (
                "click",
                json!({ "url": bad_url, "selector": "#b", "button": 123 }),
                "invalid button",
            ),
            (
                "click",
                json!({ "url": bad_url, "selector": "#b", "click_count": 4 }),
                "click_count must be an integer in 1..=3",
            ),
            (
                "type",
                json!({ "url": bad_url, "selector": "#q", "text": "x".repeat(MAX_TYPE_TEXT_LEN + 1) }),
                "text length must not exceed",
            ),
            (
                "scroll",
                json!({ "url": bad_url, "delta_y": "abc" }),
                "delta_y must be a finite number",
            ),
            (
                "wait_for",
                json!({ "url": bad_url, "selector": "   ", "function": "true" }),
                "selector must be a non-empty string",
            ),
            (
                "wait_for",
                json!({ "url": bad_url, "function": 42 }),
                "function must be a non-empty string",
            ),
            (
                "wait_for",
                json!({ "url": bad_url, "network_idle_ms": 0 }),
                "network_idle_ms must be an integer in 1..=30000",
            ),
            (
                "wait_for",
                json!({ "url": bad_url, "network_idle_ms": 30_001 }),
                "network_idle_ms must be an integer in 1..=30000",
            ),
            (
                "wait_for",
                json!({ "url": bad_url, "network_idle_ms": "fast" }),
                "network_idle_ms must be an integer in 1..=30000",
            ),
        ];

        for (i, (name, arguments, expected_substr)) in cases.into_iter().enumerate() {
            let resp = handle_tool_call(
                &engine,
                json!(100 + i),
                &json!({ "name": name, "arguments": arguments }),
            );
            assert_eq!(resp["result"]["isError"], true, "case {i} ({name}): {resp}");
            let msg = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(
                msg.contains(expected_substr),
                "case {i} ({name}) expected '{expected_substr}', got '{msg}'"
            );
            assert!(
                !msg.contains("navigation failed"),
                "case {i} ({name}) attempted navigation before validation: {msg}"
            );
        }
    }
}
