//! JSON Schema descriptors for the 5 native MCP tools:
//! `evaluate_json`, `extract`, `locator_query`, `locator_action`, and `handle_op`.

use crate::tools_frames::frame_param_schema;
use chromia::host::{
    MAX_EXTRACT_ITEMS, MAX_INTERACT_TIMEOUT_MS, MAX_LOCATOR_STEPS, MAX_PRESS_REPEAT,
};
use serde_json::{Value, json};

/// Reusable JSON Schema for a flat or chained `LocatorQuery`.
pub(crate) fn locator_query_param_schema() -> Value {
    json!({
        "type": "object",
        "description": format!(
            "Locator query (flat {{ selector, nth?, has_text?, visible_only?, strict?, frame? }} or chained {{ steps: [...], strict?, frame? }}, max {MAX_LOCATOR_STEPS} steps). A bare CSS selector string is also accepted as shorthand."
        ),
        "properties": {
            "selector": { "type": "string", "description": "Flat-form CSS selector (mutually exclusive with steps)" },
            "nth": { "type": "integer", "description": "Flat-form zero-based index (negative counts from end, e.g. -1 = last)" },
            "has_text": { "type": "string", "description": "Flat-form visible-text substring filter" },
            "visible_only": { "type": "boolean", "description": "Flat-form visibility filter (default: false)" },
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": MAX_LOCATOR_STEPS,
                "description": "Chained CSS scoping steps evaluated sequentially from parent to descendant matches",
                "items": {
                    "type": "object",
                    "properties": {
                        "selector": { "type": "string", "description": "CSS selector for this step" },
                        "nth": { "type": "integer", "description": "Optional index (negative counts from end)" },
                        "has_text": { "type": "string", "description": "Optional visible-text substring filter" },
                        "visible_only": { "type": "boolean", "description": "Keep only visible elements (default: false)" }
                    },
                    "required": ["selector"]
                }
            },
            "strict": { "type": "boolean", "description": "Playwright-style strict mode: error with strict_mode_violation if more than 1 element matches (default: false)" },
            "frame": frame_param_schema()
        }
    })
}

/// Reusable JSON Schema for an ABA-proof, navigation-proof `ElementHandle`.
pub(crate) fn element_handle_param_schema() -> Value {
    let mut nullable_frame = frame_param_schema();
    if let Some(obj) = nullable_frame.as_object_mut() {
        obj.insert("type".to_string(), json!(["object", "null"]));
    }
    json!({
        "type": "object",
        "description": "Short-lived ABA-proof and navigation-proof element handle returned by locator_query with op='resolve_handle'.",
        "properties": {
            "id": { "type": "integer", "minimum": 1, "description": "Monotonic private handle identity" },
            "node_id": { "type": "integer", "minimum": 0, "description": "Native DOM arena node id" },
            "doc_epoch": { "type": "integer", "minimum": 1, "description": "Document epoch token invalidated on reload/navigation" },
            "frame": nullable_frame
        },
        "required": ["id", "node_id", "doc_epoch"]
    })
}

/// Returns MCP tool descriptors for `evaluate_json`, `extract`,
/// `locator_query`, `locator_action`, and `handle_op`.
pub(crate) fn locator_tool_schemas(url: &Value, profile: &Value) -> Vec<Value> {
    let query_schema = locator_query_param_schema();
    let frame_schema = frame_param_schema();
    vec![
        json!({
            "name": "evaluate_json",
            "description": "Evaluate JavaScript natively and serialize the completion value in V8 C++ (v8::json::stringify), returning structured JSON directly while bypassing any page-side window.JSON.stringify tampering. Optionally navigates to `url` first and supports Promise awaiting and iframe targeting.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "script": { "type": "string", "description": "JavaScript expression or script to evaluate" },
                    "await_promise": { "type": "boolean", "description": "Await a returned Promise before serializing (default: false)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional evaluation timeout in ms (1..=120000)" },
                    "frame": frame_schema
                },
                "required": ["script"]
            }
        }),
        json!({
            "name": "extract",
            "description": "Single-shot Crawl4AI-style batch structured DOM extraction executed natively in Rust/V8 (zero JS eval, zero leaked globals). Extracts a single object (when base_selector is omitted) or an array of scoped card/row objects with nested objects, lists, attributes, values, visibility, and bounding boxes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "base_selector": { "type": "string", "description": "Optional CSS selector for repeated cards/rows; omit to extract a single object from the document root" },
                    "offset": { "type": "integer", "minimum": 0, "description": "Number of matched base_selector elements to skip (default: 0)" },
                    "limit": { "type": "integer", "minimum": 0, "maximum": MAX_EXTRACT_ITEMS, "description": "Optional cap on returned top-level items (0..=10000)" },
                    "frame": frame_schema,
                    "fields": {
                        "type": "object",
                        "description": "Map of field names to extraction specs ({ selector?, kind?, attribute?, all?, limit?, fields? })",
                        "additionalProperties": {
                            "type": "object",
                            "properties": {
                                "selector": { "type": "string", "description": "Optional relative CSS selector inside current scope (omit to read current scoped element)" },
                                "kind": {
                                    "type": "string",
                                    "enum": [
                                        "text", "raw_text", "html", "outer_html",
                                        "attr", "attrs", "value", "exists", "count",
                                        "visible", "bounding_box", "nested", "list"
                                    ],
                                    "description": "Extraction kind (default: text)"
                                },
                                "attribute": { "type": "string", "description": "Required attribute name when kind is 'attr'" },
                                "all": { "type": "boolean", "description": "Collect array across all matching sub-elements for scalar kinds (default: false)" },
                                "limit": { "type": "integer", "minimum": 0, "maximum": MAX_EXTRACT_ITEMS, "description": "Optional item cap for all=true or kind='list'" },
                                "fields": { "type": "object", "description": "Child field map (required when kind is 'nested' or 'list')" }
                            }
                        }
                    }
                },
                "required": ["fields"]
            }
        }),
        json!({
            "name": "locator_query",
            "description": "Query, inspect, or resolve a live DOM element using a flat or chained Playwright-style LocatorQuery (CSS scoping, nth, has_text, visible_only, strict mode, iframe targeting) with zero JS eval.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "query": query_schema,
                    "op": {
                        "type": "string",
                        "enum": ["count", "inspect", "text", "attribute", "bounding_box", "is_visible", "resolve_handle"],
                        "description": "Query operation to execute on the locator"
                    },
                    "attribute": { "type": "string", "description": "Attribute name (required when op is 'attribute')" },
                    "frame": frame_schema
                },
                "required": ["query", "op"]
            }
        }),
        json!({
            "name": "locator_action",
            "description": "Execute a native Sigma-Lognormal interaction or wait on an element resolved by a flat or chained LocatorQuery (with strict mode and iframe support). Optionally navigates to `url` first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": url,
                    "profile": profile,
                    "query": query_schema,
                    "action": {
                        "type": "string",
                        "enum": ["click", "hover", "type", "press", "select_option", "scroll_into_view", "wait_for"],
                        "description": "Action to perform on the resolved locator"
                    },
                    "frame": frame_schema,
                    "button": { "type": "string", "enum": ["left", "middle", "right"], "description": "Mouse button for click (default: left)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Click count 1..=3 for click (default: 1)" },
                    "text": { "type": "string", "description": "Text to type (required when action is 'type')" },
                    "clear": { "type": "boolean", "description": "Clear existing value before typing (default: false)" },
                    "press_enter": { "type": "boolean", "description": "Press Enter after typing (default: false)" },
                    "wpm": { "type": "number", "description": "Optional typing speed in words per minute for type" },
                    "key": { "type": "string", "description": "Key or chord (e.g. 'Enter', 'Control+A') when action is 'press'" },
                    "modifiers": {
                        "type": "array",
                        "items": { "type": "string", "enum": ["control", "shift", "alt", "meta"] },
                        "description": "Optional extra modifier keys for press"
                    },
                    "repeat": { "type": "integer", "minimum": 1, "maximum": MAX_PRESS_REPEAT, "description": "Key repeat count 1..=20 for press (default: 1)" },
                    "values": { "type": "array", "items": { "type": "string" }, "description": "Option values for select_option" },
                    "labels": { "type": "array", "items": { "type": "string" }, "description": "Option visible labels for select_option" },
                    "indices": { "type": "array", "items": { "type": "integer", "minimum": 0 }, "description": "Zero-based option indices for select_option" },
                    "state": { "type": "string", "enum": ["attached", "detached", "visible", "hidden"], "description": "Target state for wait_for (default: attached)" },
                    "humanize": { "type": "boolean", "description": "Use Sigma-Lognormal human motion/cadence (default: true)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional timeout in ms (1..=120000)" }
                },
                "required": ["query", "action"]
            }
        }),
        json!({
            "name": "handle_op",
            "description": "Validate, inspect, scroll, click, or hover a short-lived ABA-proof and navigation-proof ElementHandle returned by locator_query(op='resolve_handle'). Surfaces stale_element cleanly if detached, replaced, or navigated.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "handle": element_handle_param_schema(),
                    "op": {
                        "type": "string",
                        "enum": ["is_valid", "inspect", "click", "hover", "scroll_into_view"],
                        "description": "Operation to perform on the ElementHandle"
                    },
                    "button": { "type": "string", "enum": ["left", "middle", "right"], "description": "Mouse button for click (default: left)" },
                    "click_count": { "type": "integer", "minimum": 1, "maximum": 3, "description": "Click count 1..=3 for click (default: 1)" },
                    "humanize": { "type": "boolean", "description": "Use Sigma-Lognormal human motion for click/hover (default: true)" },
                    "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_INTERACT_TIMEOUT_MS, "description": "Optional timeout in ms for click/hover (1..=120000)" }
                },
                "required": ["handle", "op"]
            }
        }),
    ]
}
