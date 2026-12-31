//! MCP tool schemas and handlers for Wave I advanced interactions
//! (`hover`, `press`, `select_option`) backed by `EngineHandle` and native
//! Rust Σ-Λ drivers.

use crate::tools_frames::{frame_param_schema, parse_optional_frame_target};
use crate::tools_interact::{
    format_host_err, maybe_navigate, parse_optional_bool, parse_optional_non_empty_str,
    parse_optional_timeout,
};
use crate::{tool_err, tool_text};
use chromia::host::{
    EngineHandle, HoverOptions, KeyModifier, MAX_INTERACT_TIMEOUT_MS, MAX_PRESS_REPEAT,
    PressOptions, SelectOptionOptions,
};
use serde_json::{Value, json};

/// Returns MCP tool descriptors for `hover`, `press`, and `select_option`.
pub(crate) fn advanced_tool_schemas(url: &Value, profile: &Value) -> Vec<Value> {
    vec![
        json!({
            "name": "hover",
            "description": "Move the pointer over an element matching a CSS selector using realistic Sigma-Lognormal motion (isTrusted === true) and update CSS :hover state. Optionally navigates to `url` first; omit `url` to act on the currently loaded page.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector of the element to hover" },
                    "url": url,
                    "profile": profile,
                    "humanize": { "type": "boolean", "description": "Use human-like Sigma-Lognormal mouse motion (default: true)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional ms to wait for selector before hovering" },
                    "frame": frame_param_schema()
                },
                "required": ["selector"]
            }
        }),
        json!({
            "name": "press",
            "description": "Press a key or shortcut chord (e.g. 'Enter', 'Escape', 'Tab', 'Control+A', 'Control+Shift+K', 'Meta+V') with trusted KeyboardEvents and native browser default actions. Optionally focuses `selector` or navigates to `url` first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "key": { "type": "string", "description": "Key name or chord (e.g. 'Enter', 'Control+A', 'Shift+Tab')" },
                    "selector": { "type": "string", "description": "Optional CSS selector to focus before pressing" },
                    "modifiers": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["control", "shift", "alt", "meta"] },
                        "description": "Optional extra modifier keys merged with chord modifiers"
                    },
                    "repeat": { "type": "integer", "minimum": 1, "maximum": MAX_PRESS_REPEAT, "description": "Number of key presses (1..=20, default: 1)" },
                    "humanize": { "type": "boolean", "description": "Use realistic keystroke hold/inter-key timing (default: true)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional ms to wait for selector before pressing" },
                    "url": url,
                    "profile": profile,
                    "frame": frame_param_schema()
                },
                "required": ["key"]
            }
        }),
        json!({
            "name": "select_option",
            "description": "Select one or more <option> elements inside a <select> element by value, visible label, or zero-based index (fires trusted input & change events). Optionally navigates to `url` first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "selector": { "type": "string", "description": "CSS selector of the <select> element" },
                    "values": { "type": "array", "items": { "type": "string" }, "description": "Option value attributes to select" },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Option visible text labels to select" },
                    "indices": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "description": "Zero-based option indices to select" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional ms to wait for selector before selecting" },
                    "url": url,
                    "profile": profile,
                    "frame": frame_param_schema()
                },
                "required": ["selector"]
            }
        }),
    ]
}

fn parse_string_list(args: &Value, key: &str) -> Result<Vec<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item
                    .as_str()
                    .ok_or_else(|| format!("{key} must be an array of strings"))?;
                out.push(s.to_string());
            }
            Ok(out)
        }
        Some(_) => Err(format!("{key} must be an array of strings")),
    }
}

fn parse_usize_list(args: &Value, key: &str) -> Result<Vec<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let n = item
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or_else(|| format!("{key} must be an array of non-negative integers"))?;
                out.push(n);
            }
            Ok(out)
        }
        Some(_) => Err(format!("{key} must be an array of non-negative integers")),
    }
}

fn parse_modifiers(args: &Value) -> Result<Vec<KeyModifier>, String> {
    let raw = parse_string_list(args, "modifiers")?;
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let m = match item.trim().to_ascii_lowercase().as_str() {
            "control" | "ctrl" => KeyModifier::Control,
            "shift" => KeyModifier::Shift,
            "alt" | "option" => KeyModifier::Alt,
            "meta" | "cmd" | "command" => KeyModifier::Meta,
            other => {
                return Err(format!(
                    "invalid modifier '{other}': expected control, shift, alt, or meta"
                ));
            }
        };
        out.push(m);
    }
    Ok(out)
}

/// Dispatches `hover`, `press`, and `select_option` MCP tool calls.
/// Returns `None` if `name` is not an advanced interaction tool.
pub(crate) fn handle_advanced_tool(
    engine: &EngineHandle,
    id: Value,
    name: &str,
    args: &Value,
) -> Option<Value> {
    match name {
        "hover" => Some(handle_hover(engine, id, args)),
        "press" => Some(handle_press(engine, id, args)),
        "select_option" => Some(handle_select_option(engine, id, args)),
        _ => None,
    }
}

fn handle_hover(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let Some(selector) = args
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool_err(id, "missing required argument: selector".into());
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
        Ok(f) => f,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = HoverOptions {
        selector: selector.to_string(),
        humanize,
        timeout_ms,
    };
    let res = match frame {
        Some(target) => engine.frame_hover(target, opts),
        None => engine.hover(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("hover", e)),
    }
}

fn handle_press(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let Some(key) = args
        .get("key")
        .and_then(|v| v.as_str())
        .filter(|k| !k.is_empty() && (!k.trim().is_empty() || *k == " "))
    else {
        return tool_err(id, "missing required argument: key".into());
    };
    let selector = match parse_optional_non_empty_str(args, "selector") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let modifiers = match parse_modifiers(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let repeat = match args.get("repeat") {
        None | Some(Value::Null) => 1u8,
        Some(v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()) {
            Some(n) if (1..=MAX_PRESS_REPEAT).contains(&n) => n,
            _ => {
                return tool_err(
                    id,
                    format!("repeat must be an integer in 1..={MAX_PRESS_REPEAT}"),
                );
            }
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
        Ok(f) => f,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = PressOptions {
        key: key.to_string(),
        selector,
        modifiers,
        repeat,
        humanize,
        timeout_ms,
    };
    let res = match frame {
        Some(target) => engine.frame_press(target, opts),
        None => engine.press(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("press", e)),
    }
}

fn handle_select_option(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let Some(selector) = args
        .get("selector")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return tool_err(id, "missing required argument: selector".into());
    };
    let values = match parse_string_list(args, "values") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let labels = match parse_string_list(args, "labels") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let indices = match parse_usize_list(args, "indices") {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    if values.is_empty() && labels.is_empty() && indices.is_empty() {
        return tool_err(
            id,
            "provide at least one of values, labels, or indices".into(),
        );
    }
    let timeout_ms = match parse_optional_timeout(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let frame = match parse_optional_frame_target(args) {
        Ok(f) => f,
        Err(msg) => return tool_err(id, msg),
    };
    if let Err(msg) = maybe_navigate(engine, args) {
        return tool_err(id, msg);
    }
    let opts = SelectOptionOptions {
        selector: selector.to_string(),
        values,
        labels,
        indices,
        timeout_ms,
    };
    let res = match frame {
        Some(target) => engine.frame_select_option(target, opts),
        None => engine.select_option(opts),
    };
    match res {
        Ok(res) => tool_text(id, json!(res).to_string()),
        Err(e) => tool_err(id, format_host_err("select_option", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{handle_tool_call, tools_list};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn mcp_exposes_10_tools_and_executes_hover_press_select_option() {
        let listed = tools_list();
        let names: Vec<&str> = listed["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names.len(), 16, "expected 16 tools, got {names:?}");
        for req in ["list_frames", "hover", "press", "select_option"] {
            assert!(names.contains(&req), "missing '{req}' in {names:?}");
        }

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mcp adv server");
        let addr = listener.local_addr().expect("local addr");
        let html = concat!(
            "<!doctype html><html><head><title>MCP Wave I</title>",
            "<style>.drop{width:120px;height:32px}.drop .menu{display:none}.drop:hover .menu{display:block}</style>",
            "</head><body><div class='drop' id='drop'>Trigger<div class='menu' id='menu'>Item</div></div>",
            "<input id='inp' type='text' value='hello' />",
            "<select id='sel'><option value='a'>Alpha</option><option value='b'>Beta</option></select>",
            "<script>window.__ev={hovered:false,ctrlA:false,changed:false};",
            "document.getElementById('drop').addEventListener('mouseenter',e=>{if(e.isTrusted)window.__ev.hovered=true;});",
            "document.getElementById('inp').addEventListener('keydown',e=>{if(e.isTrusted&&e.ctrlKey&&e.key.toLowerCase()==='a')window.__ev.ctrlA=true;});",
            "document.getElementById('sel').addEventListener('change',e=>{if(e.isTrusted)window.__ev.changed=true;});",
            "</script></body></html>"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
            html.len()
        );
        let srv = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut req = [0u8; 2048];
                let _ = s.read(&mut req);
                let _ = s.write_all(resp.as_bytes());
            }
        });

        let engine = EngineHandle::spawn();
        let call = |i, name, arguments| {
            handle_tool_call(
                &engine,
                json!(i),
                &json!({ "name": name, "arguments": arguments }),
            )
        };
        let hovered = call(
            1,
            "hover",
            json!({ "url": format!("http://{addr}/"), "selector": "#drop", "humanize": false }),
        );
        let _ = srv.join();
        assert_eq!(hovered["result"]["isError"], Value::Null, "hover={hovered}");

        let pressed = call(
            2,
            "press",
            json!({ "selector": "#inp", "key": "Control+A", "humanize": false }),
        );
        assert_eq!(pressed["result"]["isError"], Value::Null, "press={pressed}");

        // Literal Space key (" ") must be accepted and produce code "Space".
        let spaced = call(20, "press", json!({ "key": " ", "humanize": false }));
        assert_eq!(spaced["result"]["isError"], Value::Null, "space={spaced}");
        let space_json: Value =
            serde_json::from_str(spaced["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(space_json["key"], " ");
        assert_eq!(space_json["code"], "Space");

        let selected = call(
            3,
            "select_option",
            json!({ "selector": "#sel", "labels": ["Beta"] }),
        );
        assert_eq!(
            selected["result"]["isError"],
            Value::Null,
            "select={selected}"
        );
        let sel_json: Value =
            serde_json::from_str(selected["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(sel_json["selected_values"], json!(["b"]));

        let check = call(
            4,
            "evaluate",
            json!({ "js": "JSON.stringify({ ev: window.__ev, disp: getComputedStyle(document.getElementById('menu')).display })" }),
        );
        let txt = check["result"]["content"][0]["text"].as_str().unwrap();
        for want in [
            r#""hovered":true"#,
            r#""ctrlA":true"#,
            r#""changed":true"#,
            r#""disp":"block""#,
        ] {
            assert!(txt.contains(want), "missing {want} in {txt}");
        }
    }

    #[test]
    fn mcp_advanced_rejects_invalid_args_before_navigation() {
        let engine = EngineHandle::spawn();
        let bad = "http://127.0.0.1:1/must-not-navigate";
        let cases = [
            (
                "hover",
                json!({ "url": bad, "selector": "   " }),
                "missing required argument: selector",
            ),
            (
                "hover",
                json!({ "url": bad, "selector": "#x", "timeout_ms": 0 }),
                "timeout_ms must be in 1..=",
            ),
            (
                "press",
                json!({ "url": bad, "key": "   " }),
                "missing required argument: key",
            ),
            (
                "press",
                json!({ "url": bad, "key": "Enter", "repeat": 21 }),
                "repeat must be an integer in 1..=20",
            ),
            (
                "press",
                json!({ "url": bad, "key": "Enter", "modifiers": ["bogus"] }),
                "invalid modifier",
            ),
            (
                "select_option",
                json!({ "url": bad, "selector": "#sel" }),
                "provide at least one of values, labels, or indices",
            ),
            (
                "select_option",
                json!({ "url": bad, "selector": "#sel", "indices": [-1] }),
                "indices must be an array of non-negative integers",
            ),
        ];
        for (i, (name, arguments, substr)) in cases.into_iter().enumerate() {
            let resp = handle_tool_call(
                &engine,
                json!(200 + i),
                &json!({ "name": name, "arguments": arguments }),
            );
            assert_eq!(resp["result"]["isError"], true, "case {i} ({name}): {resp}");
            let msg = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(msg.contains(substr), "case {i} ({name}) got '{msg}'");
            assert!(!msg.contains("navigation failed"), "case {i} navigated!");
        }
    }
}
