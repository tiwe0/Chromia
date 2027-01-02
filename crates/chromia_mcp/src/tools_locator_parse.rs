//! Argument parsing, pre-navigation validation, and error formatting helpers
//! for the 5 native MCP tools (`evaluate_json`, `extract`, `locator_query`,
//! `locator_action`, `handle_op`).

use std::collections::BTreeMap;

use chromia::host::{
    Contents, ElementHandle, EngineHandle, ExtractError, ExtractField, ExtractSpec, HostError,
    KeyModifier, LocatorClickOptions, LocatorError, LocatorHoverOptions, LocatorPressOptions,
    LocatorQuery, LocatorSelectOptions, LocatorTypeOptions, LocatorWaitOptions, LocatorWaitState,
    MAX_PRESS_REPEAT, MAX_TYPE_TEXT_LEN, MouseButton,
};
use serde_json::Value;

use crate::profile_from_name;
use crate::tools_frames::parse_optional_frame_target;
use crate::tools_interact::{parse_optional_bool, parse_optional_timeout};

pub(crate) enum ParsedLocatorAction {
    Click(LocatorClickOptions),
    Hover(LocatorHoverOptions),
    Type(LocatorTypeOptions),
    Press(LocatorPressOptions),
    SelectOption(LocatorSelectOptions),
    ScrollIntoView,
    WaitFor(LocatorWaitOptions),
}

pub(crate) fn format_host_err(action: &str, err: HostError) -> String {
    match err {
        HostError::NoPage => {
            "no_page: no active page loaded — provide 'url' or navigate first".to_string()
        }
        HostError::InvalidConfig(msg) => format!("invalid_config: {msg}"),
        HostError::ElementNotFound(msg) => format!("element_not_found: {msg}"),
        HostError::FrameNotFound(msg) => format!("frame_not_found: {msg}"),
        HostError::WaitTimeout(msg) => format!("wait_timeout: {msg}"),
        HostError::EvaluateTimeout(msg) => format!("evaluate_timeout: {msg}"),
        HostError::Timeout(msg) => format!("navigation_timeout: {msg}"),
        HostError::Locator(loc_err) => match loc_err {
            LocatorError::InvalidQuery(msg) => format!("invalid_query: {msg}"),
            LocatorError::InvalidOptions(msg) => format!("invalid_options: {msg}"),
            LocatorError::NotFound(msg) => format!("element_not_found: {msg}"),
            LocatorError::StrictModeViolation { count, selector } => {
                format!("strict_mode_violation: locator '{selector}' matched {count} elements")
            }
            LocatorError::StaleElement(msg) => format!("stale_element: {msg}"),
            LocatorError::WaitTimeout(msg) => format!("wait_timeout: {msg}"),
            LocatorError::Frame(fe) => format_host_err(action, HostError::from(fe)),
            LocatorError::Engine(msg) => format!("{action} failed: {msg}"),
        },
        HostError::Extract(ext_err) => match ext_err {
            ExtractError::InvalidSelector(msg) => format!("invalid_selector: {msg}"),
            ExtractError::MissingAttribute { .. } => format!("invalid_spec: {ext_err}"),
            ExtractError::InvalidSpec(msg) => format!("invalid_spec: {msg}"),
            ExtractError::LimitExceeded(msg) => format!("limit_exceeded: {msg}"),
            ExtractError::Frame(fe) => format_host_err(action, HostError::from(fe)),
            ExtractError::Engine(msg) => format!("{action} failed: {msg}"),
        },
        other => format!("{action} failed: {other}"),
    }
}

pub(crate) fn parse_optional_url(args: &Value) -> Result<Option<String>, String> {
    match args.get("url") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(_) => Err("url must be a string".to_string()),
    }
}

pub(crate) fn parse_optional_profile(args: &Value) -> Result<Option<String>, String> {
    match args.get("profile") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err("profile must be a string".to_string()),
    }
}

/// Goes to the address of a tool that acts on a page.
pub(crate) fn navigate_if_supplied(
    engine: &EngineHandle,
    url: Option<&str>,
    profile_name: Option<&str>,
) -> Result<(), String> {
    if let Some(target_url) = url {
        let profile = profile_from_name(profile_name);
        engine
            .navigate_for(Contents::NONE, target_url, profile, 5)
            .map_err(|e| format!("navigation failed: {e}"))?;
    }
    Ok(())
}

pub(crate) fn parse_button(args: &Value) -> Result<MouseButton, String> {
    match args.get("button") {
        None | Some(Value::Null) => Ok(MouseButton::Left),
        Some(Value::String(s)) => match s.as_str() {
            "left" => Ok(MouseButton::Left),
            "middle" => Ok(MouseButton::Middle),
            "right" => Ok(MouseButton::Right),
            other => Err(format!(
                "invalid button '{other}': expected left, middle, or right"
            )),
        },
        Some(_) => Err("invalid button: expected string 'left', 'middle', or 'right'".to_string()),
    }
}

pub(crate) fn parse_click_count(args: &Value) -> Result<u8, String> {
    match args.get("click_count") {
        None | Some(Value::Null) => Ok(1),
        Some(v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()) {
            Some(n) if (1..=3).contains(&n) => Ok(n),
            _ => Err("click_count must be an integer in 1..=3".to_string()),
        },
    }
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

fn parse_wait_state(args: &Value) -> Result<LocatorWaitState, String> {
    match args.get("state") {
        None | Some(Value::Null) => Ok(LocatorWaitState::Attached),
        Some(Value::String(s)) => match s.as_str() {
            "attached" => Ok(LocatorWaitState::Attached),
            "detached" => Ok(LocatorWaitState::Detached),
            "visible" => Ok(LocatorWaitState::Visible),
            "hidden" => Ok(LocatorWaitState::Hidden),
            other => Err(format!(
                "invalid state '{other}': expected attached, detached, visible, or hidden"
            )),
        },
        Some(_) => Err("state must be a string".to_string()),
    }
}

pub(crate) fn parse_locator_query(args: &Value) -> Result<LocatorQuery, String> {
    let raw_query = args
        .get("query")
        .filter(|v| !v.is_null())
        .ok_or_else(|| "invalid_query: missing required argument: query".to_string())?;
    let mut query = match raw_query {
        Value::String(sel) => LocatorQuery::new(sel.clone()),
        Value::Object(_) => serde_json::from_value::<LocatorQuery>(raw_query.clone())
            .map_err(|e| format!("invalid_query: {e}"))?,
        _ => {
            return Err(
                "invalid_query: query must be a locator object or CSS selector string".to_string(),
            );
        }
    };
    let top_frame = parse_optional_frame_target(args)?;
    match (query.frame.take(), top_frame) {
        (Some(_), Some(_)) => {
            return Err(
                "invalid_query: specify 'frame' either inside 'query' or at the top level, not both"
                    .to_string(),
            );
        }
        (Some(frame), None) => {
            let norm = frame
                .normalized()
                .map_err(|e| format!("invalid frame target: {e}"))?;
            query.frame = Some(norm);
        }
        (None, Some(frame)) => {
            query.frame = Some(frame);
        }
        (None, None) => {}
    }
    query
        .validate()
        .map_err(|e| format_host_err("locator", HostError::from(e)))?;
    Ok(query)
}

pub(crate) fn parse_extract_spec(args: &Value) -> Result<ExtractSpec, String> {
    let base_selector = match args.get("base_selector") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => return Err("invalid_spec: base_selector must be a string".to_string()),
    };
    let offset = match args.get("offset") {
        None | Some(Value::Null) => 0usize,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| "invalid_spec: offset must be a non-negative integer".to_string())?,
    };
    let limit = match args.get("limit") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(|| "invalid_spec: limit must be a non-negative integer".to_string())?,
        ),
    };
    let frame = parse_optional_frame_target(args)?;
    let fields_val = args
        .get("fields")
        .filter(|v| !v.is_null())
        .ok_or_else(|| "invalid_spec: missing required argument: fields".to_string())?;
    if !fields_val.is_object() {
        return Err("invalid_spec: fields must be a JSON object".to_string());
    }
    let fields: BTreeMap<String, ExtractField> =
        serde_json::from_value(fields_val.clone()).map_err(|e| format!("invalid_spec: {e}"))?;
    let spec = ExtractSpec {
        base_selector,
        offset,
        limit,
        frame,
        fields,
    };
    spec.validate()
        .map_err(|e| format_host_err("extract", HostError::from(e)))?;
    Ok(spec)
}

pub(crate) fn parse_element_handle(args: &Value) -> Result<ElementHandle, String> {
    let raw = args
        .get("handle")
        .filter(|v| !v.is_null())
        .ok_or_else(|| "missing required argument: handle".to_string())?;
    if !raw.is_object() {
        return Err("invalid handle: handle must be a JSON object".to_string());
    }
    let mut handle: ElementHandle =
        serde_json::from_value(raw.clone()).map_err(|e| format!("invalid handle: {e}"))?;
    if let Some(frame) = handle.frame.take() {
        let norm = frame
            .normalized()
            .map_err(|e| format!("invalid handle frame: {e}"))?;
        handle.frame = Some(norm);
    }
    Ok(handle)
}

pub(crate) fn parse_locator_action(args: &Value) -> Result<ParsedLocatorAction, String> {
    let action = match args.get("action") {
        Some(Value::String(s)) => s.as_str(),
        None | Some(Value::Null) => return Err("missing required argument: action".to_string()),
        Some(_) => return Err("action must be a string".to_string()),
    };
    match action {
        "click" => Ok(ParsedLocatorAction::Click(LocatorClickOptions {
            button: parse_button(args)?,
            click_count: parse_click_count(args)?,
            humanize: parse_optional_bool(args, "humanize", true)?,
            timeout_ms: parse_optional_timeout(args)?,
        })),
        "hover" => Ok(ParsedLocatorAction::Hover(LocatorHoverOptions {
            humanize: parse_optional_bool(args, "humanize", true)?,
            timeout_ms: parse_optional_timeout(args)?,
        })),
        "type" => {
            let Some(text) = args.get("text").and_then(|v| v.as_str()) else {
                return Err("missing required argument: text".to_string());
            };
            if text.len() > MAX_TYPE_TEXT_LEN {
                return Err(format!(
                    "text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"
                ));
            }
            let wpm = match args.get("wpm") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_f64().map(|n| n as f32) {
                    Some(n) if n.is_finite() && n > 0.0 => Some(n),
                    _ => return Err("wpm must be a positive finite number".to_string()),
                },
            };
            Ok(ParsedLocatorAction::Type(LocatorTypeOptions {
                text: text.to_string(),
                clear: parse_optional_bool(args, "clear", false)?,
                press_enter: parse_optional_bool(args, "press_enter", false)?,
                humanize: parse_optional_bool(args, "humanize", true)?,
                wpm,
                timeout_ms: parse_optional_timeout(args)?,
            }))
        }
        "press" => {
            let Some(key) = args
                .get("key")
                .and_then(|v| v.as_str())
                .filter(|k| !k.is_empty() && (!k.trim().is_empty() || *k == " "))
            else {
                return Err("missing required argument: key".to_string());
            };
            let repeat = match args.get("repeat") {
                None | Some(Value::Null) => 1u8,
                Some(v) => match v.as_u64().and_then(|n| u8::try_from(n).ok()) {
                    Some(n) if (1..=MAX_PRESS_REPEAT).contains(&n) => n,
                    _ => {
                        return Err(format!(
                            "repeat must be an integer in 1..={MAX_PRESS_REPEAT}"
                        ));
                    }
                },
            };
            Ok(ParsedLocatorAction::Press(LocatorPressOptions {
                key: key.to_string(),
                modifiers: parse_modifiers(args)?,
                repeat,
                humanize: parse_optional_bool(args, "humanize", true)?,
                timeout_ms: parse_optional_timeout(args)?,
            }))
        }
        "select_option" => {
            let values = parse_string_list(args, "values")?;
            let labels = parse_string_list(args, "labels")?;
            let indices = parse_usize_list(args, "indices")?;
            if values.is_empty() && labels.is_empty() && indices.is_empty() {
                return Err("provide at least one of values, labels, or indices".to_string());
            }
            Ok(ParsedLocatorAction::SelectOption(LocatorSelectOptions {
                values,
                labels,
                indices,
                timeout_ms: parse_optional_timeout(args)?,
            }))
        }
        "scroll_into_view" => Ok(ParsedLocatorAction::ScrollIntoView),
        "wait_for" => Ok(ParsedLocatorAction::WaitFor(LocatorWaitOptions {
            state: parse_wait_state(args)?,
            timeout_ms: parse_optional_timeout(args)?,
        })),
        other => Err(format!(
            "invalid action '{other}': expected one of click, hover, type, press, select_option, scroll_into_view, wait_for"
        )),
    }
}
