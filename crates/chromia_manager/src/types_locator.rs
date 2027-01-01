//! Request and response DTOs for native `evaluate_json`, `extract`, `locator/*`,
//! and `handle/*` REST endpoints.

use chromia::host::{
    ElementHandle, FrameTarget, LocatorClickOptions, LocatorHoverOptions, LocatorPressOptions,
    LocatorQuery, LocatorSelectOptions, LocatorTypeOptions, LocatorWaitOptions,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Request body for `POST /api/v1/instances/{id}/evaluate_json` and
/// `POST /api/v1/instances/{id}/tabs/{tab_id}/evaluate_json`.
///
/// Accepts either `"script"` (matching `/evaluate`) or `"expression"`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluateJsonRequest {
    #[serde(alias = "expression")]
    pub script: String,
    /// When `true`, if the evaluated script returns a `Promise`, pump the event
    /// loop until it settles and serialize its resolved value natively in V8.
    #[serde(default, alias = "awaitPromise")]
    pub await_promise: bool,
    /// Optional evaluation timeout in milliseconds (`1..=120000`, default `30000`
    /// when `await_promise` is `true`).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Optional target `<iframe>` selector (omitted targets the main document).
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// Response body for `POST .../evaluate_json` and WebSocket `evaluate_json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluateJsonResponse {
    pub result: Value,
}

/// Response body for `POST .../locator/count` and WebSocket `locator_count`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorCountResponse {
    pub count: usize,
}

/// Response body for `POST .../handle/valid` and WebSocket `handle_is_valid`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandleValidResponse {
    pub valid: bool,
}

/// Request body for `POST .../locator/click`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorClickRequest {
    pub query: LocatorQuery,
    #[serde(flatten)]
    pub opts: LocatorClickOptions,
}

/// Request body for `POST .../locator/hover`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorHoverRequest {
    pub query: LocatorQuery,
    #[serde(flatten)]
    pub opts: LocatorHoverOptions,
}

/// Request body for `POST .../locator/type`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorTypeRequest {
    pub query: LocatorQuery,
    #[serde(flatten)]
    pub opts: LocatorTypeOptions,
}

/// Request body for `POST .../locator/press`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorPressRequest {
    pub query: LocatorQuery,
    #[serde(flatten)]
    pub opts: LocatorPressOptions,
}

/// Request body for `POST .../locator/select_option`.
///
/// Accepts both plural arrays (`values`, `labels`, `indices`) matching
/// [`LocatorSelectOptions`] and singular convenience fields (`value`, `label`,
/// `index`) plus optional `humanize` for wire compatibility.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorSelectOptionRequest {
    pub query: LocatorQuery,
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub indices: Vec<usize>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub humanize: Option<bool>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl LocatorSelectOptionRequest {
    /// Converts the wire payload into `(LocatorQuery, LocatorSelectOptions)`,
    /// merging any singular `value` / `label` / `index` into the plural lists.
    pub fn into_query_and_options(mut self) -> (LocatorQuery, LocatorSelectOptions) {
        if let Some(v) = self.value {
            self.values.push(v);
        }
        if let Some(l) = self.label {
            self.labels.push(l);
        }
        if let Some(i) = self.index {
            self.indices.push(i);
        }
        let opts = LocatorSelectOptions {
            values: self.values,
            labels: self.labels,
            indices: self.indices,
            timeout_ms: self.timeout_ms,
        };
        (self.query, opts)
    }
}

/// Request body for `POST .../locator/wait_for`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocatorWaitForRequest {
    pub query: LocatorQuery,
    #[serde(flatten)]
    pub opts: LocatorWaitOptions,
}

/// Request body for `POST .../handle/click`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandleClickRequest {
    pub handle: ElementHandle,
    #[serde(flatten)]
    pub opts: LocatorClickOptions,
}

/// Request body for `POST .../handle/hover`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandleHoverRequest {
    pub handle: ElementHandle,
    #[serde(flatten)]
    pub opts: LocatorHoverOptions,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chromia::host::MouseButton;

    #[test]
    fn evaluate_json_request_accepts_script_and_expression_aliases() {
        let by_script: EvaluateJsonRequest =
            serde_json::from_str(r#"{"script":"({a:1})","await_promise":true,"timeout_ms":4000}"#)
                .unwrap();
        assert_eq!(by_script.script, "({a:1})");
        assert!(by_script.await_promise);
        assert_eq!(by_script.timeout_ms, Some(4000));

        let by_expr: EvaluateJsonRequest =
            serde_json::from_str(r#"{"expression":"[1,2,3]","awaitPromise":true}"#).unwrap();
        assert_eq!(by_expr.script, "[1,2,3]");
        assert!(by_expr.await_promise);
    }

    #[test]
    fn locator_select_option_merges_singular_and_plural_fields() {
        let req: LocatorSelectOptionRequest = serde_json::from_str(
            r##"{"query":{"selector":"#country"},"value":"jp","labels":["Germany"],"index":2,"humanize":true,"timeout_ms":3000}"##,
        )
        .unwrap();
        let (query, opts) = req.into_query_and_options();
        assert_eq!(query.steps.len(), 1);
        assert_eq!(query.steps[0].selector, "#country");
        assert_eq!(opts.values, vec!["jp"]);
        assert_eq!(opts.labels, vec!["Germany"]);
        assert_eq!(opts.indices, vec![2]);
        assert_eq!(opts.timeout_ms, Some(3000));
    }

    #[test]
    fn locator_click_request_deserializes_flat_and_chained_queries() {
        let flat: LocatorClickRequest =
            serde_json::from_str(r##"{"query":{"selector":"button","strict":true}}"##).unwrap();
        assert_eq!(flat.query.steps.len(), 1);
        assert!(flat.query.strict);
        assert_eq!(flat.opts.button, MouseButton::Left);
        assert_eq!(flat.opts.click_count, 1);
        assert!(flat.opts.humanize);

        let chained: LocatorClickRequest = serde_json::from_str(
            r##"{"query":{"steps":[{"selector":".card","nth":1},{"selector":"a"}]},"click_count":2,"humanize":false}"##,
        )
        .unwrap();
        assert_eq!(chained.query.steps.len(), 2);
        assert_eq!(chained.query.steps[0].nth, Some(1));
        assert_eq!(chained.opts.click_count, 2);
        assert!(!chained.opts.humanize);
    }
}
