//! Pure-Rust V8/DOM/CSSOM batch extraction orchestration for [`super::Page::extract`].
//!
//! Zero JS script compilation, zero `eval`, zero string-interpolated scripts,
//! zero `v8::Global` handles, and zero JS-visible globals. Every item iteration
//! runs inside its own nested `v8::scope!` (`HandleScope`) so temporary V8
//! handles are reclaimed per item.

use std::collections::BTreeMap;

use deno_core::v8;
use serde_json::{Map, Value};

use super::dom_read::{
    check_not_terminated, is_element_visible, query_all_on, query_first_on, read_all_attributes,
    read_attribute, read_opt_string_prop, read_visible_bounding_box, read_visible_text,
    safe_get_prop,
};
use super::{
    ExtractError, ExtractField, ExtractFieldKind, ExtractResult, ExtractSpec, MAX_EXTRACT_ITEMS,
};

/// Tracks cumulative extracted items across top-level rows, nested `List`s,
/// and `all: true` arrays to guarantee bounded memory.
struct ExtractBudget {
    items: usize,
}

impl ExtractBudget {
    fn new() -> Self {
        Self { items: 0 }
    }

    fn consume(&mut self, count: usize) -> Result<(), ExtractError> {
        let next = self.items.saturating_add(count);
        if next > MAX_EXTRACT_ITEMS {
            return Err(ExtractError::LimitExceeded(format!(
                "total extracted items ({next}) exceeds maximum of {MAX_EXTRACT_ITEMS}"
            )));
        }
        self.items = next;
        Ok(())
    }
}

/// Entry point executing a validated [`ExtractSpec`] inside the active V8 context.
pub(super) fn extract_in_scope(
    scope: &mut v8::PinScope<'_, '_>,
    spec: &ExtractSpec,
) -> Result<ExtractResult, ExtractError> {
    check_not_terminated(scope)?;
    let global = scope.get_current_context().global(scope);
    let doc = safe_get_prop(scope, global, "document")?
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .ok_or_else(|| ExtractError::Engine("document unavailable".to_string()))?;

    let mut budget = ExtractBudget::new();

    if let Some(base_sel) = &spec.base_selector {
        let all_matches = query_all_on(scope, doc, base_sel.trim())?;
        let matched_count = all_matches.len();
        let start = spec.offset.min(matched_count);
        let remaining = matched_count.saturating_sub(start);
        let eff_limit = spec
            .limit
            .unwrap_or(MAX_EXTRACT_ITEMS)
            .min(MAX_EXTRACT_ITEMS);
        let take_count = remaining.min(eff_limit);
        let truncated = remaining > take_count;

        budget.consume(take_count)?;

        let mut rows = Vec::with_capacity(take_count);
        for el in all_matches.into_iter().skip(start).take(take_count) {
            v8::scope!(let row_scope, scope);
            let map = extract_field_map(row_scope, el, Some(el), &spec.fields, &mut budget)?;
            rows.push(Value::Object(map));
        }

        Ok(ExtractResult {
            items: Value::Array(rows),
            matched_count,
            returned_count: take_count,
            truncated,
        })
    } else {
        let doc_el = safe_get_prop(scope, doc, "documentElement")?
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
        budget.consume(1)?;
        v8::scope!(let root_scope, scope);
        let map = extract_field_map(root_scope, doc, doc_el, &spec.fields, &mut budget)?;
        Ok(ExtractResult {
            items: Value::Object(map),
            matched_count: 1,
            returned_count: 1,
            truncated: false,
        })
    }
}

fn extract_field_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query_root: v8::Local<'s, v8::Object>,
    self_el: Option<v8::Local<'s, v8::Object>>,
    fields: &BTreeMap<String, ExtractField>,
    budget: &mut ExtractBudget,
) -> Result<Map<String, Value>, ExtractError> {
    let mut out = Map::with_capacity(fields.len());
    for (name, field) in fields {
        check_not_terminated(scope)?;
        let val = extract_field(scope, query_root, self_el, field, budget)?;
        out.insert(name.clone(), val);
    }
    Ok(out)
}

fn extract_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query_root: v8::Local<'s, v8::Object>,
    self_el: Option<v8::Local<'s, v8::Object>>,
    field: &ExtractField,
    budget: &mut ExtractBudget,
) -> Result<Value, ExtractError> {
    match field.kind {
        ExtractFieldKind::Exists => {
            let found = match &field.selector {
                Some(sel) => query_first_on(scope, query_root, sel.trim())?.is_some(),
                None => self_el.is_some(),
            };
            Ok(Value::Bool(found))
        }
        ExtractFieldKind::Count => {
            let count = match &field.selector {
                Some(sel) => query_all_on(scope, query_root, sel.trim())?.len(),
                None => usize::from(self_el.is_some()),
            };
            Ok(Value::Number(count.into()))
        }
        ExtractFieldKind::Nested => {
            let Some(sub_fields) = &field.fields else {
                return Err(ExtractError::InvalidSpec(
                    "nested field missing 'fields'".to_string(),
                ));
            };
            let target = match &field.selector {
                Some(sel) => query_first_on(scope, query_root, sel.trim())?,
                None => self_el,
            };
            match target {
                Some(el) => {
                    v8::scope!(let nested_scope, scope);
                    let map = extract_field_map(nested_scope, el, Some(el), sub_fields, budget)?;
                    Ok(Value::Object(map))
                }
                None => Ok(Value::Null),
            }
        }
        ExtractFieldKind::List => {
            let Some(sub_fields) = &field.fields else {
                return Err(ExtractError::InvalidSpec(
                    "list field missing 'fields'".to_string(),
                ));
            };
            let targets = match &field.selector {
                Some(sel) => query_all_on(scope, query_root, sel.trim())?,
                None => self_el.into_iter().collect(),
            };
            let cap = field
                .limit
                .unwrap_or(MAX_EXTRACT_ITEMS)
                .min(MAX_EXTRACT_ITEMS);
            let take_count = targets.len().min(cap);
            budget.consume(take_count)?;

            let mut arr = Vec::with_capacity(take_count);
            for el in targets.into_iter().take(take_count) {
                v8::scope!(let item_scope, scope);
                let map = extract_field_map(item_scope, el, Some(el), sub_fields, budget)?;
                arr.push(Value::Object(map));
            }
            Ok(Value::Array(arr))
        }
        _ if field.all => {
            let targets = match &field.selector {
                Some(sel) => query_all_on(scope, query_root, sel.trim())?,
                None => self_el.into_iter().collect(),
            };
            let cap = field
                .limit
                .unwrap_or(MAX_EXTRACT_ITEMS)
                .min(MAX_EXTRACT_ITEMS);
            let take_count = targets.len().min(cap);
            budget.consume(take_count)?;

            let mut arr = Vec::with_capacity(take_count);
            for el in targets.into_iter().take(take_count) {
                v8::scope!(let item_scope, scope);
                arr.push(extract_scalar(item_scope, el, field)?);
            }
            Ok(Value::Array(arr))
        }
        _ => {
            let target = match &field.selector {
                Some(sel) => query_first_on(scope, query_root, sel.trim())?,
                None => self_el,
            };
            match target {
                Some(el) => extract_scalar(scope, el, field),
                None => Ok(missing_scalar_default(field.kind)),
            }
        }
    }
}

fn missing_scalar_default(kind: ExtractFieldKind) -> Value {
    match kind {
        ExtractFieldKind::Exists | ExtractFieldKind::Visible => Value::Bool(false),
        ExtractFieldKind::Count => Value::Number(0usize.into()),
        ExtractFieldKind::List => Value::Array(Vec::new()),
        _ => Value::Null,
    }
}

fn extract_scalar<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    field: &ExtractField,
) -> Result<Value, ExtractError> {
    match field.kind {
        ExtractFieldKind::Text => Ok(Value::String(read_visible_text(scope, el)?)),
        ExtractFieldKind::RawText => Ok(read_opt_string_prop(scope, el, "textContent")?
            .map(Value::String)
            .unwrap_or(Value::Null)),
        ExtractFieldKind::Html => Ok(read_opt_string_prop(scope, el, "innerHTML")?
            .map(Value::String)
            .unwrap_or(Value::Null)),
        ExtractFieldKind::OuterHtml => Ok(read_opt_string_prop(scope, el, "outerHTML")?
            .map(Value::String)
            .unwrap_or(Value::Null)),
        ExtractFieldKind::Attr => {
            let Some(attr_name) = field.attribute.as_deref().map(str::trim) else {
                return Ok(Value::Null);
            };
            Ok(read_attribute(scope, el, attr_name)?
                .map(Value::String)
                .unwrap_or(Value::Null))
        }
        ExtractFieldKind::Attrs => Ok(Value::Object(read_all_attributes(scope, el)?)),
        ExtractFieldKind::Value => Ok(read_opt_string_prop(scope, el, "value")?
            .map(Value::String)
            .unwrap_or(Value::Null)),
        ExtractFieldKind::Visible => Ok(Value::Bool(is_element_visible(scope, el)?)),
        ExtractFieldKind::BoundingBox => match read_visible_bounding_box(scope, el)? {
            Some((x, y, width, height)) => Ok(serde_json::json!({
                "x": x,
                "y": y,
                "width": width,
                "height": height,
            })),
            None => Ok(Value::Null),
        },
        ExtractFieldKind::Exists => Ok(Value::Bool(true)),
        ExtractFieldKind::Count => Ok(Value::Number(1usize.into())),
        ExtractFieldKind::Nested | ExtractFieldKind::List => Ok(Value::Null),
    }
}
