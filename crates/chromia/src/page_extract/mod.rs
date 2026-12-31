//! Native batch structured DOM extraction (`Page::extract`).
//!
//! Declaratively extracts single objects or multi-card item arrays (with
//! contextual scoping, nested objects/lists, attribute maps, form values,
//! visibility checks, and bounding boxes) directly from Chromia's V8/DOM/CSSOM
//! layer in pure Rust — **zero** JS `eval` / script compilation / string
//! templates and **zero** JS-visible globals.

mod dom_read;
mod engine;
mod text;

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::css_selectors::parse_selector_list;
use crate::page::Page;
use crate::page_frames::{FrameError, FrameTarget};
use crate::page_spa::V8ActionGuard;

/// Default wall-clock V8 execution deadline guarding [`Page::extract`] against
/// hostile spinning getters or monkey-patched DOM methods.
const EXTRACT_DISPATCH_DEADLINE: Duration = Duration::from_secs(10);

/// Maximum allowed nesting depth for `Nested` / `List` extraction specs.
pub const MAX_EXTRACT_DEPTH: usize = 8;
/// Maximum total number of fields across an entire [`ExtractSpec`] tree.
pub const MAX_EXTRACT_FIELDS: usize = 128;
/// Maximum number of extracted items (top-level + nested `List` / `all: true`)
/// allowed in a single [`Page::extract`] call.
pub const MAX_EXTRACT_ITEMS: usize = 10_000;

/// Extraction strategy for an individual [`ExtractField`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtractFieldKind {
    /// Human-visible text skipping `<script>`, `<style>`, `<noscript>`,
    /// `<template>`, `<head>`, `hidden`, and inline `display: none` subtrees.
    #[default]
    Text,
    /// Raw DOM `Node.textContent`.
    RawText,
    /// Serialized `Element.innerHTML`.
    Html,
    /// Serialized `Element.outerHTML`.
    OuterHtml,
    /// Single attribute value (`Element.getAttribute(attribute)`), or `null`.
    Attr,
    /// Map of all element attributes (`{ name: value }`).
    Attrs,
    /// Form control `.value` (`<input>`, `<textarea>`, `<select>`, etc.), or `null`.
    Value,
    /// Boolean indicating whether at least one element matched.
    Exists,
    /// Integer count of matched elements inside the current scope.
    Count,
    /// Boolean visibility (`isConnected` + computed style + non-zero bounding rect).
    Visible,
    /// Quantized `{ x, y, width, height }` object, or `null` when absent/hidden.
    BoundingBox,
    /// Single nested object extracted strictly within the first matched child
    /// (or `null` when absent).
    Nested,
    /// Array of nested objects extracted strictly within every matched child
    /// (`[]` when absent).
    List,
}

/// Declarative definition for one extracted field inside an [`ExtractSpec`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractField {
    /// Optional CSS selector queried strictly relative to the current scoped
    /// element (`None` extracts directly from the current scoped element).
    #[serde(default)]
    pub selector: Option<String>,
    /// Value extraction strategy (defaults to [`ExtractFieldKind::Text`]).
    #[serde(default)]
    pub kind: ExtractFieldKind,
    /// Required attribute name when `kind == ExtractFieldKind::Attr`.
    #[serde(default)]
    pub attribute: Option<String>,
    /// When `true` on scalar kinds, returns a JSON array for every matching
    /// sub-element inside the current scope (`[]` when none match).
    #[serde(default)]
    pub all: bool,
    /// Optional cap on returned entries for `all: true` or [`ExtractFieldKind::List`].
    #[serde(default)]
    pub limit: Option<usize>,
    /// Child field map required when `kind` is [`ExtractFieldKind::Nested`] or
    /// [`ExtractFieldKind::List`].
    #[serde(default)]
    pub fields: Option<BTreeMap<String, ExtractField>>,
}

impl ExtractField {
    /// Construct a scalar [`ExtractField`] for an optional relative selector.
    pub fn scalar(selector: Option<impl Into<String>>, kind: ExtractFieldKind) -> Self {
        Self {
            selector: selector.map(Into::into),
            kind,
            ..Default::default()
        }
    }

    /// Extract visible text from `selector` (or current element if `None`).
    pub fn text(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::Text)
    }

    /// Extract `textContent` from `selector` (or current element if `None`).
    pub fn raw_text(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::RawText)
    }

    /// Extract `innerHTML` from `selector` (or current element if `None`).
    pub fn html(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::Html)
    }

    /// Extract `outerHTML` from `selector` (or current element if `None`).
    pub fn outer_html(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::OuterHtml)
    }

    /// Extract a named attribute from `selector` (or current element if `None`).
    pub fn attr(selector: Option<impl Into<String>>, attribute: impl Into<String>) -> Self {
        Self {
            selector: selector.map(Into::into),
            kind: ExtractFieldKind::Attr,
            attribute: Some(attribute.into()),
            ..Default::default()
        }
    }

    /// Extract all attributes as a JSON object.
    pub fn attrs(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::Attrs)
    }

    /// Extract form `.value` from `selector` (or current element if `None`).
    pub fn value(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::Value)
    }

    /// Extract whether `selector` matches at least one element in scope.
    pub fn exists(selector: impl Into<String>) -> Self {
        Self::scalar(Some(selector), ExtractFieldKind::Exists)
    }

    /// Extract the number of elements matching `selector` in scope.
    pub fn count(selector: impl Into<String>) -> Self {
        Self::scalar(Some(selector), ExtractFieldKind::Count)
    }

    /// Extract visibility of `selector` (or current element if `None`).
    pub fn visible(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::Visible)
    }

    /// Extract quantized `{ x, y, width, height }` bounding box, or `null`.
    pub fn bounding_box(selector: Option<impl Into<String>>) -> Self {
        Self::scalar(selector, ExtractFieldKind::BoundingBox)
    }

    /// Extract a single nested object scoped to the first match of `selector`.
    pub fn nested(
        selector: Option<impl Into<String>>,
        fields: BTreeMap<String, ExtractField>,
    ) -> Self {
        Self {
            selector: selector.map(Into::into),
            kind: ExtractFieldKind::Nested,
            fields: Some(fields),
            ..Default::default()
        }
    }

    /// Extract a list of nested objects scoped to every match of `selector`.
    pub fn list(
        selector: Option<impl Into<String>>,
        fields: BTreeMap<String, ExtractField>,
    ) -> Self {
        Self {
            selector: selector.map(Into::into),
            kind: ExtractFieldKind::List,
            fields: Some(fields),
            ..Default::default()
        }
    }

    /// Toggle collecting values across all matching sub-elements (`all: true`).
    pub fn with_all(mut self, all: bool) -> Self {
        self.all = all;
        self
    }

    /// Cap the maximum number of items returned for `all: true` or `List`.
    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}

/// Top-level declarative batch extraction specification for [`Page::extract`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractSpec {
    /// When `Some(selector)`, extracts a JSON array of objects scoped to each
    /// matched element; when `None`, extracts a single object at document root.
    #[serde(default)]
    pub base_selector: Option<String>,
    /// Number of initial `base_selector` matches to skip (ignored when
    /// `base_selector` is `None`).
    #[serde(default)]
    pub offset: usize,
    /// Optional cap on returned items when `base_selector` is `Some(_)`.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Optional target `<iframe>` (same-origin, nested, `srcdoc`, or cross-origin).
    #[serde(default)]
    pub frame: Option<FrameTarget>,
    /// Named fields to extract for each matched item (or for the document root).
    pub fields: BTreeMap<String, ExtractField>,
}

impl ExtractSpec {
    /// Validate selectors, required attributes, nesting depth, field counts,
    /// and item caps upfront before touching V8.
    pub fn validate(&self) -> Result<(), ExtractError> {
        if let Some(base) = &self.base_selector {
            validate_selector(base, "base_selector")?;
        }
        if let Some(frame) = &self.frame {
            frame.validate()?;
        }
        if let Some(limit) = self.limit
            && limit > MAX_EXTRACT_ITEMS
        {
            return Err(ExtractError::LimitExceeded(format!(
                "limit {limit} exceeds maximum of {MAX_EXTRACT_ITEMS}"
            )));
        }
        if self.fields.is_empty() {
            return Err(ExtractError::InvalidSpec(
                "extract spec must define at least one field".to_string(),
            ));
        }

        let mut total_fields = 0usize;
        validate_field_map(&self.fields, 1, &mut total_fields)?;
        Ok(())
    }
}

fn validate_selector(raw: &str, label: &str) -> Result<(), ExtractError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ExtractError::InvalidSelector(format!(
            "{label} must be a non-empty CSS selector"
        )));
    }
    parse_selector_list(trimmed).map_err(|e| {
        ExtractError::InvalidSelector(format!("invalid CSS selector for {label} '{trimmed}': {e}"))
    })?;
    Ok(())
}

fn validate_field_map(
    fields: &BTreeMap<String, ExtractField>,
    depth: usize,
    total_fields: &mut usize,
) -> Result<(), ExtractError> {
    if depth > MAX_EXTRACT_DEPTH {
        return Err(ExtractError::LimitExceeded(format!(
            "extract nesting depth {depth} exceeds maximum of {MAX_EXTRACT_DEPTH}"
        )));
    }
    for (name, field) in fields {
        if name.trim().is_empty() {
            return Err(ExtractError::InvalidSpec(
                "extract field name must be non-empty".to_string(),
            ));
        }
        *total_fields = total_fields.saturating_add(1);
        if *total_fields > MAX_EXTRACT_FIELDS {
            return Err(ExtractError::LimitExceeded(format!(
                "extract field count exceeds maximum of {MAX_EXTRACT_FIELDS}"
            )));
        }
        if let Some(sel) = &field.selector {
            validate_selector(sel, &format!("field '{name}'"))?;
        }
        if let Some(limit) = field.limit
            && limit > MAX_EXTRACT_ITEMS
        {
            return Err(ExtractError::LimitExceeded(format!(
                "field '{name}' limit {limit} exceeds maximum of {MAX_EXTRACT_ITEMS}"
            )));
        }
        match field.kind {
            ExtractFieldKind::Attr => {
                let has_attr = field
                    .attribute
                    .as_deref()
                    .is_some_and(|a| !a.trim().is_empty());
                if !has_attr {
                    return Err(ExtractError::MissingAttribute {
                        field: name.clone(),
                    });
                }
                if field.fields.is_some() {
                    return Err(ExtractError::InvalidSpec(format!(
                        "scalar field '{name}' cannot define nested 'fields'"
                    )));
                }
            }
            ExtractFieldKind::Nested | ExtractFieldKind::List => {
                let Some(sub) = &field.fields else {
                    return Err(ExtractError::InvalidSpec(format!(
                        "field '{name}' with kind '{:?}' must define non-empty 'fields'",
                        field.kind
                    )));
                };
                if sub.is_empty() {
                    return Err(ExtractError::InvalidSpec(format!(
                        "field '{name}' with kind '{:?}' must define non-empty 'fields'",
                        field.kind
                    )));
                }
                validate_field_map(sub, depth + 1, total_fields)?;
            }
            _ => {
                if field.fields.is_some() {
                    return Err(ExtractError::InvalidSpec(format!(
                        "scalar field '{name}' cannot define nested 'fields'"
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Structured output returned by [`Page::extract`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractResult {
    /// Array of extracted objects when `base_selector` is `Some(_)`, or a
    /// single JSON object when `base_selector` is `None`.
    pub items: Value,
    /// Total number of elements matched by `base_selector` before `offset` and
    /// `limit` (`1` when `base_selector` is `None`).
    pub matched_count: usize,
    /// Number of top-level items returned (`1` when `base_selector` is `None`).
    pub returned_count: usize,
    /// `true` when additional matched items remained after applying `offset`
    /// and `limit` (or `MAX_EXTRACT_ITEMS`).
    pub truncated: bool,
}

/// Typed errors returned by [`Page::extract`].
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ExtractError {
    #[error("invalid selector: {0}")]
    InvalidSelector(String),
    #[error("field '{field}' has kind 'attr' but is missing a non-empty 'attribute' name")]
    MissingAttribute { field: String },
    #[error("invalid extract spec: {0}")]
    InvalidSpec(String),
    #[error("extract limit exceeded: {0}")]
    LimitExceeded(String),
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("extract engine error: {0}")]
    Engine(String),
}

impl Page {
    /// Execute a native, zero-eval batch structured DOM extraction against the
    /// main document or a targeted same-origin/cross-origin `<iframe>`.
    pub async fn extract(&mut self, spec: &ExtractSpec) -> Result<ExtractResult, ExtractError> {
        spec.validate()?;

        if let Some(target) = &spec.frame {
            let resolved = self.resolve_frame_async(target).await?;
            let guard = V8ActionGuard::new(
                self.frame_isolate_handle(&resolved),
                EXTRACT_DISPATCH_DEADLINE,
            );
            let res =
                self.with_frame_scope(&resolved, |scope| engine::extract_in_scope(scope, spec))?;
            let timed_out = guard.finish();
            self.cancel_frame_terminate(&resolved);
            if timed_out {
                return Err(ExtractError::Engine(format!(
                    "extract timed out after {}ms",
                    EXTRACT_DISPATCH_DEADLINE.as_millis()
                )));
            }
            return res;
        }

        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            EXTRACT_DISPATCH_DEADLINE,
        );
        let res = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| engine::extract_in_scope(scope, spec));
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().cancel_terminate_execution();
        if timed_out {
            return Err(ExtractError::Engine(format!(
                "extract timed out after {}ms",
                EXTRACT_DISPATCH_DEADLINE.as_millis()
            )));
        }
        res
    }
}
