//! Option structs and strict JS-to-Rust parsers for native `Locator`,
//! `ElementHandle`, and `ExtractSpec` N-API bindings.

use std::collections::BTreeMap;

use chromia::host::{
    ElementHandle, ExtractField, ExtractFieldKind, ExtractSpec, FrameTarget, HostError,
    LocatorClickOptions, LocatorHoverOptions, LocatorPressOptions, LocatorQuery,
    LocatorSelectOptions, LocatorStep, LocatorTypeOptions, LocatorWaitOptions, LocatorWaitState,
    MAX_EXTRACT_DEPTH,
};
use napi::Result;
use napi_derive::napi;
use serde_json::{Map, Value};

use crate::convert::{
    ClickOpts, HoverOpts, SelectOptionOpts, TypeOpts, parse_key_modifiers, parse_mouse_button,
    parse_press_repeat, parse_timeout_ms, validate_press_key,
};
use crate::errors::{host_err_to_napi, invalid_arg};
use crate::frame::parse_frame_target;

/// Maximum JS safe integer (`2^53 - 1`) accepted for `u64` handle IDs/epochs.
const MAX_JS_SAFE_INT_U64: u64 = 9_007_199_254_740_991;

/// Options passed to `locatorPress(query, key, options)`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct LocatorPressOpts {
    pub modifiers: Option<Vec<String>>,
    pub repeat: Option<u32>,
    pub humanize: Option<bool>,
    pub timeout_ms: Option<u32>,
}

/// Options passed to `locatorWaitFor(query, options)`.
#[napi(object)]
#[derive(Debug, Default, Clone)]
pub struct LocatorWaitOpts {
    pub state: Option<String>,
    pub timeout_ms: Option<u32>,
}

fn take_alias(
    map: &mut Map<String, Value>,
    camel: &str,
    snake: &str,
    label: &str,
) -> Result<Option<Value>> {
    let a = map.remove(camel).filter(|v| !v.is_null());
    let b = map.remove(snake).filter(|v| !v.is_null());
    match (a, b) {
        (Some(_), Some(_)) => Err(invalid_arg(format!(
            "{label} cannot specify both '{camel}' and '{snake}'"
        ))),
        (Some(v), None) | (None, Some(v)) => Ok(Some(v)),
        (None, None) => Ok(None),
    }
}

fn parse_opt_string(val: Option<Value>, field: &str) -> Result<Option<String>> {
    match val {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(invalid_arg(format!("{field} must be a string"))),
    }
}

fn parse_opt_bool(val: Option<Value>, field: &str) -> Result<Option<bool>> {
    match val {
        None => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(b)),
        Some(_) => Err(invalid_arg(format!("{field} must be a boolean"))),
    }
}

fn parse_opt_i32(val: Option<Value>, field: &str) -> Result<Option<i32>> {
    match val {
        None => Ok(None),
        Some(Value::Number(n)) => {
            let i = n
                .as_i64()
                .ok_or_else(|| invalid_arg(format!("{field} must be an integer")))?;
            let out = i32::try_from(i)
                .map_err(|_| invalid_arg(format!("{field} is out of 32-bit integer range")))?;
            Ok(Some(out))
        }
        Some(_) => Err(invalid_arg(format!("{field} must be an integer"))),
    }
}

fn parse_opt_usize(val: Option<Value>, field: &str) -> Result<Option<usize>> {
    match val {
        None => Ok(None),
        Some(Value::Number(n)) => {
            let u = n
                .as_u64()
                .ok_or_else(|| invalid_arg(format!("{field} must be a non-negative integer")))?;
            let out = usize::try_from(u)
                .map_err(|_| invalid_arg(format!("{field} exceeds platform usize")))?;
            Ok(Some(out))
        }
        Some(_) => Err(invalid_arg(format!(
            "{field} must be a non-negative integer"
        ))),
    }
}

fn parse_req_u64(val: Option<Value>, field: &str) -> Result<u64> {
    match val {
        Some(Value::Number(n)) => {
            let u = n
                .as_u64()
                .filter(|v| *v <= MAX_JS_SAFE_INT_U64)
                .ok_or_else(|| {
                    invalid_arg(format!("{field} must be a non-negative safe integer"))
                })?;
            Ok(u)
        }
        _ => Err(invalid_arg(format!(
            "{field} must be a non-negative safe integer"
        ))),
    }
}

fn parse_req_u32(val: Option<Value>, field: &str) -> Result<u32> {
    let u = parse_req_u64(val, field)?;
    u32::try_from(u)
        .map_err(|_| invalid_arg(format!("{field} exceeds 32-bit unsigned integer range")))
}

fn parse_locator_step(val: Value, idx: usize) -> Result<LocatorStep> {
    let Value::Object(mut map) = val else {
        return Err(invalid_arg(format!(
            "locator.steps[{idx}] must be an object"
        )));
    };
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "selector" | "nth" | "hasText" | "has_text" | "visibleOnly" | "visible_only"
        ) {
            return Err(invalid_arg(format!(
                "unknown key {key:?} in locator.steps[{idx}]; expected selector, nth, hasText, or visibleOnly"
            )));
        }
    }
    let selector = parse_opt_string(
        map.remove("selector"),
        &format!("locator.steps[{idx}].selector"),
    )?
    .ok_or_else(|| invalid_arg(format!("locator.steps[{idx}].selector must be a string")))?;
    let nth = parse_opt_i32(
        map.remove("nth").filter(|v| !v.is_null()),
        &format!("locator.steps[{idx}].nth"),
    )?;
    let has_text = parse_opt_string(
        take_alias(
            &mut map,
            "hasText",
            "has_text",
            &format!("locator.steps[{idx}]"),
        )?,
        &format!("locator.steps[{idx}].hasText"),
    )?;
    let visible_only = parse_opt_bool(
        take_alias(
            &mut map,
            "visibleOnly",
            "visible_only",
            &format!("locator.steps[{idx}]"),
        )?,
        &format!("locator.steps[{idx}].visibleOnly"),
    )?
    .unwrap_or(false);
    Ok(LocatorStep {
        selector,
        nth,
        has_text,
        visible_only,
    })
}

/// Parse and validate a JS `LocatorQuery` (string shorthand, flat object, or
/// chained `{ steps, strict?, frame? }`), enforcing frame scoping when invoked
/// from `NativeFrame`.
pub(crate) fn parse_locator_query(
    val: Value,
    forced_frame: Option<&FrameTarget>,
) -> Result<LocatorQuery> {
    let mut query = match val {
        Value::String(selector) => LocatorQuery::new(selector),
        Value::Object(mut map) => {
            for key in map.keys() {
                if !matches!(
                    key.as_str(),
                    "steps"
                        | "selector"
                        | "nth"
                        | "hasText"
                        | "has_text"
                        | "visibleOnly"
                        | "visible_only"
                        | "strict"
                        | "frame"
                ) {
                    return Err(invalid_arg(format!(
                        "unknown key {key:?} in locator query; expected steps, selector, nth, hasText, visibleOnly, strict, or frame"
                    )));
                }
            }
            let strict = parse_opt_bool(
                map.remove("strict").filter(|v| !v.is_null()),
                "locator.strict",
            )?
            .unwrap_or(false);
            let frame = match map.remove("frame").filter(|v| !v.is_null()) {
                None => None,
                Some(raw) => Some(parse_frame_target(raw)?),
            };
            let raw_steps = map.remove("steps").filter(|v| !v.is_null());
            let selector = parse_opt_string(
                map.remove("selector").filter(|v| !v.is_null()),
                "locator.selector",
            )?;
            let nth = parse_opt_i32(map.remove("nth").filter(|v| !v.is_null()), "locator.nth")?;
            let has_text = parse_opt_string(
                take_alias(&mut map, "hasText", "has_text", "locator query")?,
                "locator.hasText",
            )?;
            let visible_only = parse_opt_bool(
                take_alias(&mut map, "visibleOnly", "visible_only", "locator query")?,
                "locator.visibleOnly",
            )?
            .unwrap_or(false);
            let has_flat_filter = nth.is_some() || has_text.is_some() || visible_only;

            let steps = match (raw_steps, selector) {
                (Some(Value::Array(items)), None) => {
                    if has_flat_filter {
                        return Err(invalid_arg(
                            "flat filters (nth, hasText, visibleOnly) cannot be combined with steps",
                        ));
                    }
                    let mut parsed = Vec::with_capacity(items.len());
                    for (idx, item) in items.into_iter().enumerate() {
                        parsed.push(parse_locator_step(item, idx)?);
                    }
                    parsed
                }
                (Some(_), None) => return Err(invalid_arg("locator.steps must be an array")),
                (None, Some(sel)) => vec![LocatorStep {
                    selector: sel,
                    nth,
                    has_text,
                    visible_only,
                }],
                (Some(Value::Array(items)), Some(sel)) if items.is_empty() => vec![LocatorStep {
                    selector: sel,
                    nth,
                    has_text,
                    visible_only,
                }],
                (Some(_), Some(_)) => {
                    return Err(invalid_arg(
                        "specify either steps or flat selector, not both",
                    ));
                }
                (None, None) => {
                    return Err(invalid_arg(
                        "locator query must specify selector or non-empty steps",
                    ));
                }
            };

            LocatorQuery {
                steps,
                strict,
                frame,
            }
        }
        _ => {
            return Err(invalid_arg(
                "locator query must be a CSS selector string or a LocatorQuery object",
            ));
        }
    };

    if let Some(target) = forced_frame {
        if query.frame.is_some() {
            return Err(invalid_arg(
                "cannot specify 'frame' inside a frame-scoped locator query",
            ));
        }
        query.frame = Some(target.clone());
    }

    query
        .validate()
        .map_err(|e| host_err_to_napi(HostError::Locator(e)))?;
    Ok(query)
}

/// Parse and validate a JS `ElementHandle` wire object (`{ id, node_id/nodeId,
/// doc_epoch/docEpoch, frame? }`).
pub(crate) fn parse_element_handle(
    val: Value,
    forced_frame: Option<&FrameTarget>,
) -> Result<ElementHandle> {
    let Value::Object(mut map) = val else {
        return Err(invalid_arg("element handle must be an object"));
    };
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "id" | "nodeId" | "node_id" | "docEpoch" | "doc_epoch" | "frame"
        ) {
            return Err(invalid_arg(format!(
                "unknown key {key:?} in element handle; expected id, nodeId/node_id, docEpoch/doc_epoch, or frame"
            )));
        }
    }
    let id = parse_req_u64(map.remove("id"), "handle.id")?;
    let node_id = parse_req_u32(
        take_alias(&mut map, "nodeId", "node_id", "element handle")?,
        "handle.nodeId",
    )?;
    let doc_epoch = parse_req_u64(
        take_alias(&mut map, "docEpoch", "doc_epoch", "element handle")?,
        "handle.docEpoch",
    )?;
    let mut frame = match map.remove("frame").filter(|v| !v.is_null()) {
        None => None,
        Some(raw) => Some(parse_frame_target(raw)?),
    };
    if let Some(target) = forced_frame {
        match &frame {
            None => frame = Some(target.clone()),
            Some(existing) if existing == target => {}
            Some(_) => {
                return Err(invalid_arg(
                    "element handle belongs to a different frame target",
                ));
            }
        }
    }
    Ok(ElementHandle {
        id,
        node_id,
        doc_epoch,
        frame,
    })
}

fn parse_extract_field_kind(raw: &str) -> Result<ExtractFieldKind> {
    match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "text" => Ok(ExtractFieldKind::Text),
        "raw_text" | "rawtext" => Ok(ExtractFieldKind::RawText),
        "html" => Ok(ExtractFieldKind::Html),
        "outer_html" | "outerhtml" => Ok(ExtractFieldKind::OuterHtml),
        "attr" => Ok(ExtractFieldKind::Attr),
        "attrs" => Ok(ExtractFieldKind::Attrs),
        "value" => Ok(ExtractFieldKind::Value),
        "exists" => Ok(ExtractFieldKind::Exists),
        "count" => Ok(ExtractFieldKind::Count),
        "visible" => Ok(ExtractFieldKind::Visible),
        "bounding_box" | "boundingbox" => Ok(ExtractFieldKind::BoundingBox),
        "nested" => Ok(ExtractFieldKind::Nested),
        "list" => Ok(ExtractFieldKind::List),
        other => Err(invalid_arg(format!(
            "invalid extract field kind {other:?}: expected text, raw_text, html, outer_html, attr, attrs, value, exists, count, visible, bounding_box, nested, or list"
        ))),
    }
}

fn parse_extract_field_map(
    val: Value,
    depth: usize,
    label: &str,
) -> Result<BTreeMap<String, ExtractField>> {
    if depth > MAX_EXTRACT_DEPTH + 1 {
        return Err(invalid_arg(format!(
            "extract nesting depth exceeds maximum of {MAX_EXTRACT_DEPTH}"
        )));
    }
    let Value::Object(map) = val else {
        return Err(invalid_arg(format!(
            "{label} must be an object mapping field names to field specs"
        )));
    };
    let mut out = BTreeMap::new();
    for (name, raw_field) in map {
        let field_label = format!("{label}.{name}");
        let field = parse_extract_field(raw_field, depth, &field_label)?;
        out.insert(name, field);
    }
    Ok(out)
}

fn parse_extract_field(val: Value, depth: usize, label: &str) -> Result<ExtractField> {
    let Value::Object(mut map) = val else {
        return Err(invalid_arg(format!("{label} must be an object")));
    };
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "selector" | "kind" | "attribute" | "all" | "limit" | "fields"
        ) {
            return Err(invalid_arg(format!(
                "unknown key {key:?} in {label}; expected selector, kind, attribute, all, limit, or fields"
            )));
        }
    }
    let selector = parse_opt_string(
        map.remove("selector").filter(|v| !v.is_null()),
        &format!("{label}.selector"),
    )?;
    let kind = match parse_opt_string(
        map.remove("kind").filter(|v| !v.is_null()),
        &format!("{label}.kind"),
    )? {
        None => ExtractFieldKind::Text,
        Some(raw) => parse_extract_field_kind(&raw)?,
    };
    let attribute = parse_opt_string(
        map.remove("attribute").filter(|v| !v.is_null()),
        &format!("{label}.attribute"),
    )?;
    let all = parse_opt_bool(
        map.remove("all").filter(|v| !v.is_null()),
        &format!("{label}.all"),
    )?
    .unwrap_or(false);
    let limit = parse_opt_usize(
        map.remove("limit").filter(|v| !v.is_null()),
        &format!("{label}.limit"),
    )?;
    let fields = match map.remove("fields").filter(|v| !v.is_null()) {
        None => None,
        Some(raw) => Some(parse_extract_field_map(
            raw,
            depth + 1,
            &format!("{label}.fields"),
        )?),
    };
    Ok(ExtractField {
        selector,
        kind,
        attribute,
        all,
        limit,
        fields,
    })
}

/// Parse and validate a JS `ExtractSpec` accepting camelCase and snake_case
/// top-level keys (`baseSelector`/`base_selector`, `offset`, `limit`, `frame`,
/// `fields`).
pub(crate) fn parse_extract_spec(
    val: Value,
    forced_frame: Option<&FrameTarget>,
) -> Result<ExtractSpec> {
    let Value::Object(mut map) = val else {
        return Err(invalid_arg("extract spec must be an object"));
    };
    for key in map.keys() {
        if !matches!(
            key.as_str(),
            "baseSelector" | "base_selector" | "offset" | "limit" | "frame" | "fields"
        ) {
            return Err(invalid_arg(format!(
                "unknown key {key:?} in extract spec; expected baseSelector, offset, limit, frame, or fields"
            )));
        }
    }
    let base_selector = parse_opt_string(
        take_alias(&mut map, "baseSelector", "base_selector", "extract spec")?,
        "extract.baseSelector",
    )?;
    let offset = parse_opt_usize(
        map.remove("offset").filter(|v| !v.is_null()),
        "extract.offset",
    )?
    .unwrap_or(0);
    let limit = parse_opt_usize(
        map.remove("limit").filter(|v| !v.is_null()),
        "extract.limit",
    )?;
    let mut frame = match map.remove("frame").filter(|v| !v.is_null()) {
        None => None,
        Some(raw) => Some(parse_frame_target(raw)?),
    };
    if let Some(target) = forced_frame {
        if frame.is_some() {
            return Err(invalid_arg(
                "cannot specify 'frame' inside a frame-scoped extract spec",
            ));
        }
        frame = Some(target.clone());
    }
    let raw_fields = map
        .remove("fields")
        .filter(|v| !v.is_null())
        .ok_or_else(|| invalid_arg("extract spec must define a 'fields' object"))?;
    let fields = parse_extract_field_map(raw_fields, 1, "extract.fields")?;
    let spec = ExtractSpec {
        base_selector,
        offset,
        limit,
        frame,
        fields,
    };
    spec.validate()
        .map_err(|e| host_err_to_napi(HostError::Extract(e)))?;
    Ok(spec)
}

/// Convert optional JS `ClickOpts` into [`LocatorClickOptions`].
pub(crate) fn build_locator_click_options(
    options: Option<ClickOpts>,
) -> Result<LocatorClickOptions> {
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "click")?;
    let click_count = opts.click_count.unwrap_or(1);
    if click_count == 0 || click_count > 3 {
        return Err(invalid_arg("clickCount must be in 1..=3"));
    }
    Ok(LocatorClickOptions {
        button: parse_mouse_button(opts.button.as_deref())?,
        click_count: click_count as u8,
        humanize: opts.humanize.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

/// Convert optional JS `HoverOpts` into [`LocatorHoverOptions`].
pub(crate) fn build_locator_hover_options(
    options: Option<HoverOpts>,
) -> Result<LocatorHoverOptions> {
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "hover")?;
    Ok(LocatorHoverOptions {
        humanize: opts.humanize.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

/// Convert JS `text` + optional `TypeOpts` into [`LocatorTypeOptions`].
pub(crate) fn build_locator_type_options(
    text: String,
    options: Option<TypeOpts>,
) -> Result<LocatorTypeOptions> {
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "typeText")?;
    if let Some(w) = opts.wpm
        && (!w.is_finite() || w <= 0.0)
    {
        return Err(invalid_arg("wpm must be a positive finite number"));
    }
    Ok(LocatorTypeOptions {
        text,
        clear: opts.clear.unwrap_or(false),
        press_enter: opts.press_enter.unwrap_or(false),
        humanize: opts.humanize.unwrap_or(true),
        wpm: opts.wpm.map(|w| w as f32),
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

/// Convert JS `key` + optional `LocatorPressOpts` into [`LocatorPressOptions`].
pub(crate) fn build_locator_press_options(
    key: String,
    options: Option<LocatorPressOpts>,
) -> Result<LocatorPressOptions> {
    let k = validate_press_key(&key)?;
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "press")?;
    Ok(LocatorPressOptions {
        key: k,
        modifiers: parse_key_modifiers(opts.modifiers)?,
        repeat: parse_press_repeat(opts.repeat)?,
        humanize: opts.humanize.unwrap_or(true),
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

/// Convert JS `SelectOptionOpts` into [`LocatorSelectOptions`].
pub(crate) fn build_locator_select_options(opts: SelectOptionOpts) -> Result<LocatorSelectOptions> {
    let _ = parse_timeout_ms(opts.timeout_ms, "selectOption")?;
    let mut values = opts.values.unwrap_or_default();
    if let Some(v) = opts.value {
        values.push(v);
    }
    let mut labels = opts.labels.unwrap_or_default();
    if let Some(l) = opts.label {
        labels.push(l);
    }
    let mut indices: Vec<usize> = opts
        .indices
        .unwrap_or_default()
        .into_iter()
        .map(|i| i as usize)
        .collect();
    if let Some(i) = opts.index {
        indices.push(i as usize);
    }
    if values.is_empty() && labels.is_empty() && indices.is_empty() {
        return Err(invalid_arg(
            "provide at least one of value/values, label/labels, or index/indices",
        ));
    }
    Ok(LocatorSelectOptions {
        values,
        labels,
        indices,
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

/// Convert optional JS `LocatorWaitOpts` into [`LocatorWaitOptions`].
pub(crate) fn build_locator_wait_options(
    options: Option<LocatorWaitOpts>,
) -> Result<LocatorWaitOptions> {
    let opts = options.unwrap_or_default();
    let _ = parse_timeout_ms(opts.timeout_ms, "waitFor")?;
    let state = match opts
        .state
        .as_deref()
        .unwrap_or("attached")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "attached" => LocatorWaitState::Attached,
        "detached" => LocatorWaitState::Detached,
        "visible" => LocatorWaitState::Visible,
        "hidden" => LocatorWaitState::Hidden,
        other => {
            return Err(invalid_arg(format!(
                "invalid locator wait state {other:?}: expected 'attached', 'detached', 'visible', or 'hidden'"
            )));
        }
    };
    Ok(LocatorWaitOptions {
        state,
        timeout_ms: opts.timeout_ms.map(u64::from),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_flat_chained_and_frame_scoped_locator_queries() {
        let flat = parse_locator_query(
            json!({
                "selector": ".card",
                "nth": -1,
                "hasText": "Alpha",
                "visibleOnly": true,
                "strict": true
            }),
            None,
        )
        .unwrap();
        assert_eq!(flat.steps.len(), 1);
        assert_eq!(flat.steps[0].nth, Some(-1));
        assert_eq!(flat.steps[0].has_text.as_deref(), Some("Alpha"));
        assert!(flat.steps[0].visible_only);
        assert!(flat.strict);

        let chained = parse_locator_query(
            json!({
                "steps": [
                    { "selector": ".card", "has_text": "Beta" },
                    { "selector": ".tag", "nth": 0 }
                ],
                "frame": "iframe#same"
            }),
            None,
        )
        .unwrap();
        assert_eq!(chained.steps.len(), 2);
        assert_eq!(
            chained.frame.as_ref().and_then(|f| f.selector.as_deref()),
            Some("iframe#same")
        );

        let forced = FrameTarget::by_selector("iframe#cross")
            .normalized()
            .unwrap();
        let injected = parse_locator_query(json!(".btn"), Some(&forced)).unwrap();
        assert_eq!(injected.frame, Some(forced.clone()));
        assert!(
            parse_locator_query(
                json!({ "selector": ".btn", "frame": "iframe#other" }),
                Some(&forced)
            )
            .is_err()
        );
    }

    #[test]
    fn parses_element_handle_and_extract_spec() {
        let h =
            parse_element_handle(json!({ "id": 7, "nodeId": 42, "docEpoch": 3 }), None).unwrap();
        assert_eq!(h.id, 7);
        assert_eq!(h.node_id, 42);
        assert_eq!(h.doc_epoch, 3);

        let spec = parse_extract_spec(
            json!({
                "baseSelector": ".card",
                "offset": 1,
                "limit": 10,
                "fields": {
                    "title": { "selector": "h2", "kind": "text" },
                    "raw": { "selector": "h2", "kind": "rawText" },
                    "id": { "kind": "attr", "attribute": "data-id" },
                    "tags": {
                        "selector": ".tag",
                        "kind": "list",
                        "fields": {
                            "label": { "kind": "text" }
                        }
                    }
                }
            }),
            None,
        )
        .unwrap();
        assert_eq!(spec.base_selector.as_deref(), Some(".card"));
        assert_eq!(spec.offset, 1);
        assert_eq!(spec.limit, Some(10));
        assert_eq!(spec.fields["raw"].kind, ExtractFieldKind::RawText);
        assert_eq!(spec.fields["tags"].kind, ExtractFieldKind::List);
    }

    #[test]
    fn rejects_invalid_queries_handles_and_specs() {
        assert!(
            parse_locator_query(json!({ "steps": [{ "selector": "div" }], "nth": 0 }), None)
                .is_err()
        );
        assert!(parse_locator_query(json!({ "selector": "div", "bogus": true }), None).is_err());
        assert!(
            parse_element_handle(json!({ "id": -1, "nodeId": 1, "docEpoch": 1 }), None).is_err()
        );
        assert!(
            parse_extract_spec(json!({ "fields": { "a": { "kind": "attr" } } }), None).is_err()
        );
        assert!(
            build_locator_wait_options(Some(LocatorWaitOpts {
                state: Some("bogus".into()),
                timeout_ms: None
            }))
            .is_err()
        );
    }
}
