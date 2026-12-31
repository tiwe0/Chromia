//! MCP tool handlers for native V8 structured evaluation (`evaluate_json`),
//! zero-eval batch extraction (`extract`), Playwright-style locators
//! (`locator_query`, `locator_action`), and ABA-proof handles (`handle_op`),
//! backed directly by [`EngineHandle`].

use std::time::Duration;

use chromia::host::{EngineHandle, LocatorClickOptions, LocatorHoverOptions};
use serde_json::{Value, json};

use crate::tools_frames::parse_optional_frame_target;
use crate::tools_interact::{parse_optional_bool, parse_optional_timeout};
use crate::tools_locator_parse::{
    ParsedLocatorAction, format_host_err, navigate_if_supplied, parse_button, parse_click_count,
    parse_element_handle, parse_extract_spec, parse_locator_action, parse_locator_query,
    parse_optional_profile, parse_optional_url,
};
pub(crate) use crate::tools_locator_schema::locator_tool_schemas;
use crate::{tool_err, tool_text};

/// Dispatch `evaluate_json`, `extract`, `locator_query`, `locator_action`, and
/// `handle_op`. Returns `None` when `name` is not handled here.
pub(crate) fn handle_locator_tool(
    engine: &EngineHandle,
    id: Value,
    name: &str,
    args: &Value,
) -> Option<Value> {
    match name {
        "evaluate_json" => Some(handle_evaluate_json(engine, id, args)),
        "extract" => Some(handle_extract(engine, id, args)),
        "locator_query" => Some(handle_locator_query(engine, id, args)),
        "locator_action" => Some(handle_locator_action(engine, id, args)),
        "handle_op" => Some(handle_handle_op(engine, id, args)),
        _ => None,
    }
}

fn handle_evaluate_json(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let url = match parse_optional_url(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let profile = match parse_optional_profile(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let script = match args.get("script") {
        Some(Value::String(s)) => s.as_str(),
        Some(Value::Null) | None => match args.get("js") {
            Some(Value::String(s)) => s.as_str(),
            Some(Value::Null) | None => {
                return tool_err(id, "missing required argument: script".into());
            }
            Some(_) => return tool_err(id, "script must be a string".into()),
        },
        Some(_) => return tool_err(id, "script must be a string".into()),
    };
    let await_promise = match args.get("await_promise") {
        None | Some(Value::Null) => match parse_optional_bool(args, "awaitPromise", false) {
            Ok(v) => v,
            Err(msg) => return tool_err(id, msg),
        },
        Some(_) => match parse_optional_bool(args, "await_promise", false) {
            Ok(v) => v,
            Err(msg) => return tool_err(id, msg),
        },
    };
    let timeout = match parse_optional_timeout(args) {
        Ok(ms) => ms.map(Duration::from_millis),
        Err(msg) => return tool_err(id, msg),
    };
    let frame = match parse_optional_frame_target(args) {
        Ok(f) => f,
        Err(msg) => return tool_err(id, msg),
    };

    if let Err(msg) = navigate_if_supplied(engine, url.as_deref(), profile.as_deref()) {
        return tool_err(id, msg);
    }

    let res = if let Some(target) = frame {
        engine.evaluate_json_in_frame(target, script, await_promise, timeout)
    } else {
        engine.evaluate_json_with_options(script, await_promise, timeout)
    };
    match res {
        Ok(val) => tool_text(id, val.to_string()),
        Err(e) => tool_err(id, format_host_err("evaluate_json", e)),
    }
}

fn handle_extract(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let url = match parse_optional_url(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let profile = match parse_optional_profile(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let spec = match parse_extract_spec(args) {
        Ok(s) => s,
        Err(msg) => return tool_err(id, msg),
    };

    if let Err(msg) = navigate_if_supplied(engine, url.as_deref(), profile.as_deref()) {
        return tool_err(id, msg);
    }

    match engine.extract(spec) {
        Ok(result) => tool_text(id, json!(result).to_string()),
        Err(e) => tool_err(id, format_host_err("extract", e)),
    }
}

fn handle_locator_query(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let url = match parse_optional_url(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let profile = match parse_optional_profile(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let query = match parse_locator_query(args) {
        Ok(q) => q,
        Err(msg) => return tool_err(id, msg),
    };
    let op = match args.get("op") {
        Some(Value::String(s)) => s.as_str(),
        None | Some(Value::Null) => return tool_err(id, "missing required argument: op".into()),
        Some(_) => return tool_err(id, "op must be a string".into()),
    };
    let attribute = if op == "attribute" {
        match args
            .get("attribute")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(a) => Some(a.to_string()),
            None => {
                return tool_err(
                    id,
                    "invalid_options: missing required argument: attribute (required when op is 'attribute')"
                        .into(),
                );
            }
        }
    } else {
        None
    };
    if !matches!(
        op,
        "count"
            | "inspect"
            | "text"
            | "attribute"
            | "bounding_box"
            | "is_visible"
            | "resolve_handle"
    ) {
        return tool_err(
            id,
            format!(
                "invalid op '{op}': expected one of count, inspect, text, attribute, bounding_box, is_visible, resolve_handle"
            ),
        );
    }

    if let Err(msg) = navigate_if_supplied(engine, url.as_deref(), profile.as_deref()) {
        return tool_err(id, msg);
    }

    let payload = match op {
        "count" => engine.locator_count(query).map(|c| json!({ "count": c })),
        "inspect" => engine.locator_inspect(query).map(|info| json!(info)),
        "text" => engine
            .locator_text(query)
            .map(|text| json!({ "text": text })),
        "attribute" => {
            let attr = attribute.unwrap_or_default();
            engine
                .locator_get_attribute(query, &attr)
                .map(|value| json!({ "attribute": attr, "value": value }))
        }
        "bounding_box" => engine
            .locator_bounding_box(query)
            .map(|bbox| json!({ "bounding_box": bbox })),
        "is_visible" => engine
            .locator_is_visible(query)
            .map(|visible| json!({ "is_visible": visible })),
        "resolve_handle" => engine
            .locator_resolve_handle(query)
            .map(|handle| json!(handle)),
        _ => unreachable!(),
    };
    match payload {
        Ok(val) => tool_text(id, val.to_string()),
        Err(e) => tool_err(id, format_host_err("locator_query", e)),
    }
}

fn handle_locator_action(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let url = match parse_optional_url(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let profile = match parse_optional_profile(args) {
        Ok(v) => v,
        Err(msg) => return tool_err(id, msg),
    };
    let query = match parse_locator_query(args) {
        Ok(q) => q,
        Err(msg) => return tool_err(id, msg),
    };
    let parsed_action = match parse_locator_action(args) {
        Ok(a) => a,
        Err(msg) => return tool_err(id, msg),
    };

    if let Err(msg) = navigate_if_supplied(engine, url.as_deref(), profile.as_deref()) {
        return tool_err(id, msg);
    }

    let payload = match parsed_action {
        ParsedLocatorAction::Click(opts) => engine.locator_click(query, opts).map(|r| json!(r)),
        ParsedLocatorAction::Hover(opts) => engine.locator_hover(query, opts).map(|r| json!(r)),
        ParsedLocatorAction::Type(opts) => engine.locator_type(query, opts).map(|r| json!(r)),
        ParsedLocatorAction::Press(opts) => engine.locator_press(query, opts).map(|r| json!(r)),
        ParsedLocatorAction::SelectOption(opts) => {
            engine.locator_select_option(query, opts).map(|r| json!(r))
        }
        ParsedLocatorAction::ScrollIntoView => {
            engine.locator_scroll_into_view(query).map(|r| json!(r))
        }
        ParsedLocatorAction::WaitFor(opts) => {
            engine.locator_wait_for(query, opts).map(|r| json!(r))
        }
    };
    match payload {
        Ok(val) => tool_text(id, val.to_string()),
        Err(e) => tool_err(id, format_host_err("locator_action", e)),
    }
}

fn handle_handle_op(engine: &EngineHandle, id: Value, args: &Value) -> Value {
    let handle = match parse_element_handle(args) {
        Ok(h) => h,
        Err(msg) => return tool_err(id, msg),
    };
    let op = match args.get("op") {
        Some(Value::String(s)) => s.as_str(),
        None | Some(Value::Null) => return tool_err(id, "missing required argument: op".into()),
        Some(_) => return tool_err(id, "op must be a string".into()),
    };

    let payload = match op {
        "is_valid" => engine
            .handle_is_valid(handle)
            .map(|valid| json!({ "is_valid": valid })),
        "inspect" => engine.handle_inspect(handle).map(|info| json!(info)),
        "scroll_into_view" => engine.handle_scroll_into_view(handle).map(|r| json!(r)),
        "click" => {
            let opts = match (
                parse_button(args),
                parse_click_count(args),
                parse_optional_bool(args, "humanize", true),
                parse_optional_timeout(args),
            ) {
                (Ok(button), Ok(click_count), Ok(humanize), Ok(timeout_ms)) => {
                    LocatorClickOptions {
                        button,
                        click_count,
                        humanize,
                        timeout_ms,
                    }
                }
                (Err(m), _, _, _) | (_, Err(m), _, _) | (_, _, Err(m), _) | (_, _, _, Err(m)) => {
                    return tool_err(id, m);
                }
            };
            engine.handle_click(handle, opts).map(|r| json!(r))
        }
        "hover" => {
            let opts = match (
                parse_optional_bool(args, "humanize", true),
                parse_optional_timeout(args),
            ) {
                (Ok(humanize), Ok(timeout_ms)) => LocatorHoverOptions {
                    humanize,
                    timeout_ms,
                },
                (Err(m), _) | (_, Err(m)) => return tool_err(id, m),
            };
            engine.handle_hover(handle, opts).map(|r| json!(r))
        }
        other => {
            return tool_err(
                id,
                format!(
                    "invalid op '{other}': expected one of is_valid, inspect, click, hover, scroll_into_view"
                ),
            );
        }
    };
    match payload {
        Ok(val) => tool_text(id, val.to_string()),
        Err(e) => tool_err(id, format_host_err("handle_op", e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{handle_tool_call, tools_list};

    #[test]
    fn mcp_tools_list_includes_all_five_locator_and_extract_tools() {
        let listed = tools_list();
        let names: Vec<&str> = listed["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        for required in [
            "evaluate_json",
            "extract",
            "locator_query",
            "locator_action",
            "handle_op",
        ] {
            assert!(
                names.contains(&required),
                "missing tool '{required}' in {names:?}"
            );
        }
    }

    #[test]
    fn mcp_locator_tools_reject_invalid_args_before_navigation() {
        let engine = EngineHandle::spawn();
        let bad_url = "http://127.0.0.1:1/must-not-navigate";
        let cases = [
            (
                "evaluate_json",
                json!({ "url": bad_url }),
                "missing required argument: script",
            ),
            (
                "evaluate_json",
                json!({ "url": bad_url, "script": "1", "timeout_ms": 0 }),
                "timeout_ms must be in 1..=",
            ),
            (
                "evaluate_json",
                json!({ "url": bad_url, "script": "1", "frame": {} }),
                "invalid frame target",
            ),
            (
                "extract",
                json!({ "url": bad_url, "fields": {} }),
                "invalid_spec:",
            ),
            (
                "extract",
                json!({ "url": bad_url, "base_selector": "[[[invalid", "fields": { "a": { "kind": "text" } } }),
                "invalid_selector:",
            ),
            (
                "extract",
                json!({ "url": bad_url, "fields": { "href": { "kind": "attr" } } }),
                "invalid_spec:",
            ),
            (
                "locator_query",
                json!({ "url": bad_url, "query": { "selector": "div[[[" }, "op": "count" }),
                "invalid_query:",
            ),
            (
                "locator_query",
                json!({ "url": bad_url, "query": { "selector": "div" }, "op": "attribute" }),
                "missing required argument: attribute",
            ),
            (
                "locator_query",
                json!({
                    "url": bad_url,
                    "query": { "selector": "div", "frame": { "index": 0 } },
                    "frame": { "index": 0 },
                    "op": "count"
                }),
                "not both",
            ),
            (
                "locator_action",
                json!({ "url": bad_url, "query": { "selector": "button" }, "action": "bogus" }),
                "invalid action",
            ),
            (
                "locator_action",
                json!({ "url": bad_url, "query": { "selector": "input" }, "action": "type" }),
                "missing required argument: text",
            ),
            (
                "locator_action",
                json!({ "url": bad_url, "query": { "selector": "select" }, "action": "select_option" }),
                "provide at least one of values, labels, or indices",
            ),
            (
                "locator_action",
                json!({ "url": bad_url, "query": { "selector": "div" }, "action": "wait_for", "state": "bogus" }),
                "invalid state",
            ),
            (
                "handle_op",
                json!({ "handle": { "id": 1, "node_id": 2, "doc_epoch": 1 }, "op": "bogus" }),
                "invalid op",
            ),
            (
                "handle_op",
                json!({ "op": "is_valid" }),
                "missing required argument: handle",
            ),
        ];

        for (idx, (tool, arguments, expected)) in cases.into_iter().enumerate() {
            let resp = handle_tool_call(
                &engine,
                json!(300 + idx),
                &json!({ "name": tool, "arguments": arguments }),
            );
            assert_eq!(
                resp["result"]["isError"], true,
                "case {idx} ({tool}): {resp}"
            );
            let text = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
            assert!(
                text.contains(expected),
                "case {idx} ({tool}) expected '{expected}', got '{text}'"
            );
            assert!(
                !text.contains("navigation failed"),
                "case {idx} ({tool}) navigated despite invalid arguments: {text}"
            );
        }
    }
}
