//! MCP tool schema and handler for `list_frames`, plus shared `frame` target
//! schema and argument parser for `evaluate`, `click`, `type`, `scroll`, and
//! `wait_for`.

use chromia::host::{EngineHandle, FrameTarget, HostError};
use serde_json::{Value, json};

use crate::{profile_from_name, tool_err, tool_text};

/// JSON Schema describing the optional `frame` object accepted by `evaluate`,
/// `click`, `type`, `scroll`, and `wait_for`.
pub(crate) fn frame_param_schema() -> Value {
    json!({
        "type": "object",
        "description": "Optional target iframe specification (same-origin, nested, srcdoc, or cross-origin). Specify at least one of frame_id, name, selector, selector_chain, url_substring, or index.",
        "properties": {
            "frame_id": { "type": "string", "description": "Deterministic frame_id returned by list_frames" },
            "name": { "type": "string", "description": "HTML name attribute of the iframe" },
            "selector": { "type": "string", "description": "CSS selector matching a top-level iframe in the parent document" },
            "selector_chain": {
                "type": "array",
                "items": { "type": "string" },
                "description": "CSS selector chain traversing nested iframes (e.g. [\"iframe#outer\", \"iframe#inner\"])"
            },
            "url_substring": { "type": "string", "description": "Substring matched against the frame's live URL or src attribute" },
            "index": { "type": "integer", "minimum": 0, "description": "Zero-based document-order index returned by list_frames" }
        }
    })
}

/// MCP tool descriptor for `list_frames`.
pub(crate) fn list_frames_tool_schema(url: &Value, profile: &Value) -> Value {
    json!({
        "name": "list_frames",
        "description": "Enumerate all active iframes (same-origin, nested, srcdoc, and cross-origin) on the loaded page, returning deterministic frame_ids, URLs, names, bounding rects, and same_origin flags. Optionally navigates to `url` first.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": url,
                "profile": profile
            }
        }
    })
}

/// Parse and validate an optional `frame` object from MCP tool arguments BEFORE
/// any navigation runs.
pub(crate) fn parse_optional_frame_target(args: &Value) -> Result<Option<FrameTarget>, String> {
    let Some(val) = args.get("frame") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if !val.is_object() {
        return Err("frame must be a JSON object".to_string());
    }
    let parsed: FrameTarget =
        serde_json::from_value(val.clone()).map_err(|e| format!("invalid frame target: {e}"))?;
    let norm = parsed
        .normalized()
        .map_err(|e| format!("invalid frame target: {e}"))?;
    Ok(Some(norm))
}

/// Dispatch `list_frames` if `name == "list_frames"`.
pub(crate) fn handle_frame_tool(
    engine: &EngineHandle,
    id: Value,
    name: &str,
    args: &Value,
) -> Option<Value> {
    if name != "list_frames" {
        return None;
    }
    if let Some(url) = args
        .get("url")
        .and_then(|u| u.as_str())
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        let profile = profile_from_name(args.get("profile").and_then(|p| p.as_str()));
        if let Err(e) = engine.navigate(url, profile, 5) {
            return Some(tool_err(id, format!("navigation failed: {e}")));
        }
    }
    match engine.list_frames() {
        Ok(frames) => Some(tool_text(
            id,
            json!({ "frames": frames, "total": frames.len() }).to_string(),
        )),
        Err(HostError::FrameNotFound(msg)) => Some(tool_err(id, format!("frame_not_found: {msg}"))),
        Err(e) => Some(tool_err(id, format!("list_frames failed: {e}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{handle_tool_call, tools_list};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn mcp_list_frames_and_frame_targeted_tools_work_end_to_end() {
        let listed = tools_list();
        let tools = listed["tools"].as_array().expect("tools array");
        assert!(
            tools.iter().any(|t| t["name"] == "list_frames"),
            "missing list_frames tool"
        );
        for name in ["evaluate", "click", "type", "scroll", "wait_for"] {
            let tool = tools
                .iter()
                .find(|t| t["name"] == name)
                .unwrap_or_else(|| panic!("missing tool {name}"));
            assert!(
                tool["inputSchema"]["properties"].get("frame").is_some(),
                "tool {name} missing optional 'frame' schema property"
            );
        }

        // Reject invalid frame target before attempting navigation
        let engine = EngineHandle::spawn();
        let bad_resp = handle_tool_call(
            &engine,
            json!(1),
            &json!({
                "name": "evaluate",
                "arguments": {
                    "url": "http://127.0.0.1:1/never",
                    "js": "1+1",
                    "frame": {}
                }
            }),
        );
        assert_eq!(bad_resp["result"]["isError"], true);
        let bad_txt = bad_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or("");
        assert!(bad_txt.contains("invalid frame target"), "got: {bad_txt}");
        assert!(
            !bad_txt.contains("navigation failed"),
            "should reject invalid frame before navigation: {bad_txt}"
        );

        // Serve a local page containing a srcdoc iframe with interactive controls
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mcp frame server");
        let addr = listener.local_addr().expect("local addr");
        let html = r#"<!doctype html><html><head><title>MCP Frames</title></head><body>
          <h1>Parent</h1>
          <iframe id="card" name="cardFrame" width="320" height="220" srcdoc="<!doctype html><html><head><style>body{height:1600px;margin:0;}</style></head><body><input id='u' type='text'/><button id='go' type='button'>Go</button><div id='res'></div><script>document.getElementById('go').addEventListener('click', () => { setTimeout(() => { const p = document.createElement('p'); p.id = 'ok'; p.textContent = 'hi:' + document.getElementById('u').value; document.getElementById('res').appendChild(p); }, 25); });</script></body></html>"></iframe>
        </body></html>"#;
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

        let frames_reply = handle_tool_call(
            &engine,
            json!(2),
            &json!({ "name": "list_frames", "arguments": { "url": format!("http://{addr}/") } }),
        );
        let _ = srv.join();
        assert_eq!(
            frames_reply["result"]["isError"],
            Value::Null,
            "frames_reply={frames_reply}"
        );
        let frames_json: Value = serde_json::from_str(
            frames_reply["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(frames_json["total"], 1);
        assert_eq!(frames_json["frames"][0]["name"], "cardFrame");

        let frame_sel = json!({ "name": "cardFrame" });
        let typed = handle_tool_call(
            &engine,
            json!(3),
            &json!({
                "name": "type",
                "arguments": { "selector": "#u", "text": "alice", "frame": frame_sel }
            }),
        );
        assert_eq!(typed["result"]["isError"], Value::Null, "typed={typed}");

        let clicked = handle_tool_call(
            &engine,
            json!(4),
            &json!({
                "name": "click",
                "arguments": { "selector": "#go", "frame": { "selector": "iframe#card" } }
            }),
        );
        assert_eq!(
            clicked["result"]["isError"],
            Value::Null,
            "clicked={clicked}"
        );

        let waited = handle_tool_call(
            &engine,
            json!(5),
            &json!({
                "name": "wait_for",
                "arguments": { "selector": "#ok", "timeout_ms": 2000, "frame": { "name": "cardFrame" } }
            }),
        );
        assert_eq!(waited["result"]["isError"], Value::Null, "waited={waited}");

        let evaled = handle_tool_call(
            &engine,
            json!(6),
            &json!({
                "name": "evaluate",
                "arguments": {
                    "js": "Promise.resolve(document.getElementById('ok').textContent)",
                    "await_promise": true,
                    "frame": { "name": "cardFrame" }
                }
            }),
        );
        assert_eq!(evaled["result"]["isError"], Value::Null, "evaled={evaled}");
        assert_eq!(evaled["result"]["content"][0]["text"], "hi:alice");

        let scrolled = handle_tool_call(
            &engine,
            json!(7),
            &json!({
                "name": "scroll",
                "arguments": { "delta_y": 240.0, "frame": { "index": 0 } }
            }),
        );
        assert_eq!(
            scrolled["result"]["isError"],
            Value::Null,
            "scrolled={scrolled}"
        );

        let missing = handle_tool_call(
            &engine,
            json!(8),
            &json!({
                "name": "evaluate",
                "arguments": { "js": "1+1", "frame": { "name": "no-such-frame" } }
            }),
        );
        assert_eq!(missing["result"]["isError"], true);
        assert!(
            missing["result"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .contains("frame_not_found"),
            "missing={missing}"
        );
    }
}
