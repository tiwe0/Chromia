//! Pure-Rust V8/DOM/CSSOM batch extraction orchestration for [`super::Page::extract`].
//!
//! Zero JS script compilation, zero `eval`, zero string-interpolated scripts,
//! zero `v8::Global` handles, and zero JS-visible globals. Every item iteration
//! runs inside its own nested `v8::scope!` (`HandleScope`) so temporary V8
//! handles are reclaimed per item.
//!
//! The visible texts are read at the end, all at once: most of them stand below the
//! same ancestors, whose styles are then looked up only once.

use std::collections::BTreeMap;

use deno_core::v8;
use serde_json::Value;

use super::dom_read::{
    check_not_terminated, is_element_visible, query_all_on, query_first_on, read_all_attributes,
    read_attribute, read_opt_string_prop, read_visible_bounding_box, read_visible_texts,
};
use super::{
    ExtractError, ExtractField, ExtractFieldKind, ExtractResult, ExtractSpec, MAX_EXTRACT_ITEMS,
};
use crate::js_runtime::webidl::dom::wrapper::{document_of_window, try_node_id, wrap_node};

/// A part of the result in which the visible texts are still missing.
enum Part {
    Value(Value),
    /// The next one of the texts.
    Text,
    Object(Vec<(String, Part)>),
    Array(Vec<Part>),
}

impl Part {
    /// Put in the `texts` in the order in which they were asked for.
    fn with_texts(self, texts: &mut impl Iterator<Item = String>) -> Value {
        match self {
            Self::Value(value) => value,
            Self::Text => Value::String(texts.next().unwrap_or_default()),
            Self::Object(fields) => {
                let fields = fields.into_iter();
                Value::Object(fields.map(|(k, v)| (k, v.with_texts(texts))).collect())
            }
            Self::Array(items) => {
                let items = items.into_iter();
                Value::Array(items.map(|item| item.with_texts(texts)).collect())
            }
        }
    }
}

impl From<Value> for Part {
    fn from(value: Value) -> Self {
        Self::Value(value)
    }
}

/// Tracks cumulative extracted items across top-level rows, nested `List`s,
/// and `all: true` arrays to guarantee bounded memory.
struct ExtractBudget {
    items: usize,
    /// The elements whose visible text is wanted, one for each [`Part::Text`].
    texts: Vec<u32>,
}

impl ExtractBudget {
    fn new() -> Self {
        Self {
            items: 0,
            texts: Vec::new(),
        }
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
    let doc = document_of_window(scope);
    let doc = wrap_node(scope, doc)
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
            let row = extract_field_map(row_scope, el, Some(el), &spec.fields, &mut budget)?;
            rows.push(row);
        }

        let texts = read_visible_texts(scope, &budget.texts)?;
        Ok(ExtractResult {
            items: Part::Array(rows).with_texts(&mut texts.into_iter()),
            matched_count,
            returned_count: take_count,
            truncated,
        })
    } else {
        let doc_el = query_first_on(scope, doc, ":root")?;
        budget.consume(1)?;
        v8::scope!(let root_scope, scope);
        let item = extract_field_map(root_scope, doc, doc_el, &spec.fields, &mut budget)?;
        let texts = read_visible_texts(root_scope, &budget.texts)?;
        Ok(ExtractResult {
            items: item.with_texts(&mut texts.into_iter()),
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
) -> Result<Part, ExtractError> {
    let mut out = Vec::with_capacity(fields.len());
    for (name, field) in fields {
        check_not_terminated(scope)?;
        let val = extract_field(scope, query_root, self_el, field, budget)?;
        out.push((name.clone(), val));
    }
    Ok(Part::Object(out))
}

fn extract_field<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    query_root: v8::Local<'s, v8::Object>,
    self_el: Option<v8::Local<'s, v8::Object>>,
    field: &ExtractField,
    budget: &mut ExtractBudget,
) -> Result<Part, ExtractError> {
    match field.kind {
        ExtractFieldKind::Exists => {
            let found = match &field.selector {
                Some(sel) => query_first_on(scope, query_root, sel.trim())?.is_some(),
                None => self_el.is_some(),
            };
            Ok(Value::Bool(found).into())
        }
        ExtractFieldKind::Count => {
            let count = match &field.selector {
                Some(sel) => query_all_on(scope, query_root, sel.trim())?.len(),
                None => usize::from(self_el.is_some()),
            };
            Ok(Value::Number(count.into()).into())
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
                    extract_field_map(nested_scope, el, Some(el), sub_fields, budget)
                }
                None => Ok(Value::Null.into()),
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
                let item = extract_field_map(item_scope, el, Some(el), sub_fields, budget)?;
                arr.push(item);
            }
            Ok(Part::Array(arr))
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
                arr.push(extract_scalar(item_scope, el, field, budget)?);
            }
            Ok(Part::Array(arr))
        }
        _ => {
            let target = match &field.selector {
                Some(sel) => query_first_on(scope, query_root, sel.trim())?,
                None => self_el,
            };
            match target {
                Some(el) => extract_scalar(scope, el, field, budget),
                None => Ok(missing_scalar_default(field.kind).into()),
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
    budget: &mut ExtractBudget,
) -> Result<Part, ExtractError> {
    if field.kind == ExtractFieldKind::Text
        && let Some(node) = try_node_id(scope, el.into())
    {
        budget.texts.push(node);
        return Ok(Part::Text);
    }
    let value: Result<_, ExtractError> = match field.kind {
        ExtractFieldKind::Text => {
            let text = read_opt_string_prop(scope, el, "textContent")?.unwrap_or_default();
            Ok(Value::String(text.trim().to_string()))
        }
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
                return Ok(Value::Null.into());
            };
            Ok(read_attribute(scope, el, attr_name)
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
    };
    value.map(Part::from)
}
