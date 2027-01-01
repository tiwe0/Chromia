//! WebSocket JSON-RPC handlers for native `evaluate_json`, `extract`,
//! `locator_*`, and `handle_*` methods (each supporting optional `tab_id`).

use crate::AppState;
use crate::error::ApiError;
use crate::routes::locator::{
    evaluate_json_impl, extract_impl, locator_click_impl, locator_count_impl, locator_hover_impl,
    locator_inspect_impl, locator_press_impl, locator_resolve_handle_impl,
    locator_scroll_into_view_impl, locator_select_option_impl, locator_type_impl,
    locator_wait_for_impl,
};
use crate::routes::locator_handle::{
    handle_click_impl, handle_hover_impl, handle_inspect_impl, handle_is_valid_impl,
    handle_scroll_into_view_impl,
};
use crate::types_locator::{EvaluateJsonRequest, LocatorSelectOptionRequest};
use crate::ws::{parse_params, resolve_instance_id, to_json_value};
use chromia::host::{
    ElementHandle, ExtractSpec, FrameTarget, LocatorClickOptions, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorTypeOptions, LocatorWaitOptions,
};
use serde::Deserialize;
use serde_json::Value;

fn normalize_optional_tab_id(tab_id: Option<&str>) -> Result<Option<String>, ApiError> {
    match tab_id {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Err(ApiError::bad_request(
                    "invalid_tab_id",
                    "tab_id cannot be empty or whitespace-only",
                ))
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct WsEvaluateJsonParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(alias = "expression")]
    script: String,
    #[serde(default, alias = "awaitPromise")]
    await_promise: bool,
    #[serde(default)]
    timeout_ms: Option<u64>,
    #[serde(default)]
    frame: Option<FrameTarget>,
}

#[derive(Debug, Deserialize)]
struct WsExtractParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    spec: Option<ExtractSpec>,
    #[serde(default)]
    base_selector: Option<String>,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(default)]
    fields: Option<std::collections::BTreeMap<String, chromia::host::ExtractField>>,
}

impl WsExtractParams {
    fn into_extract_spec(self) -> Result<ExtractSpec, ApiError> {
        let has_flat = self.fields.is_some()
            || self.base_selector.is_some()
            || self.limit.is_some()
            || self.frame.is_some()
            || self.offset != 0;
        match (self.spec, has_flat) {
            (Some(_), true) => Err(ApiError::bad_request(
                "invalid_params",
                "specify either nested 'spec' or top-level extract fields, not both",
            )),
            (Some(spec), false) => Ok(spec),
            (None, _) => {
                let fields = self.fields.ok_or_else(|| {
                    ApiError::bad_request(
                        "invalid_params",
                        "missing required 'fields' (or nested 'spec') parameter",
                    )
                })?;
                Ok(ExtractSpec {
                    base_selector: self.base_selector,
                    offset: self.offset,
                    limit: self.limit,
                    frame: self.frame,
                    fields,
                })
            }
        }
    }
}

/// Accepts either `{ instance_id?, tab_id?, query: LocatorQuery }` or flat
/// `{ instance_id?, tab_id?, selector/steps, nth?, has_text?, visible_only?, strict?, frame? }`.
#[derive(Debug, Deserialize)]
struct WsLocatorQueryParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    query: Option<LocatorQuery>,
    #[serde(flatten)]
    flat: LocatorQuery,
}

impl WsLocatorQueryParams {
    fn into_query(self) -> Result<LocatorQuery, ApiError> {
        let has_flat = !self.flat.steps.is_empty() || self.flat.strict || self.flat.frame.is_some();
        match (self.query, has_flat) {
            (Some(_), true) => Err(ApiError::bad_request(
                "invalid_params",
                "specify either nested 'query' or top-level locator fields, not both",
            )),
            (Some(q), false) => Ok(q),
            (None, _) => Ok(self.flat),
        }
    }
}

#[derive(Debug, Deserialize)]
struct WsLocatorClickParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    query: LocatorQuery,
    #[serde(flatten)]
    opts: LocatorClickOptions,
}

#[derive(Debug, Deserialize)]
struct WsLocatorHoverParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    query: LocatorQuery,
    #[serde(flatten)]
    opts: LocatorHoverOptions,
}

#[derive(Debug, Deserialize)]
struct WsLocatorTypeParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    query: LocatorQuery,
    #[serde(flatten)]
    opts: LocatorTypeOptions,
}

#[derive(Debug, Deserialize)]
struct WsLocatorPressParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    query: LocatorQuery,
    #[serde(flatten)]
    opts: LocatorPressOptions,
}

#[derive(Debug, Deserialize)]
struct WsLocatorSelectOptionParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(flatten)]
    req: LocatorSelectOptionRequest,
}

#[derive(Debug, Deserialize)]
struct WsLocatorWaitForParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    query: LocatorQuery,
    #[serde(flatten)]
    opts: LocatorWaitOptions,
}

#[derive(Debug, Deserialize)]
struct WsHandleParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    handle: ElementHandle,
}

#[derive(Debug, Deserialize)]
struct WsHandleClickParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    handle: ElementHandle,
    #[serde(flatten)]
    opts: LocatorClickOptions,
}

#[derive(Debug, Deserialize)]
struct WsHandleHoverParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    handle: ElementHandle,
    #[serde(flatten)]
    opts: LocatorHoverOptions,
}

/// Dispatches native `evaluate_json`, `extract`, `locator_*`, and `handle_*`
/// WebSocket JSON-RPC methods (each supporting optional `tab_id`).
/// Returns `None` if `method` does not belong to this group.
pub(crate) async fn dispatch_locator_method(
    state: &AppState,
    bound_instance_id: Option<&str>,
    method: &str,
    params: Value,
) -> Option<Result<Value, ApiError>> {
    match method {
        "evaluate_json" => Some(
            async {
                let p: WsEvaluateJsonParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp = evaluate_json_impl(
                    state,
                    &inst_id,
                    tab_id.as_deref(),
                    EvaluateJsonRequest {
                        script: p.script,
                        await_promise: p.await_promise,
                        timeout_ms: p.timeout_ms,
                        frame: p.frame,
                    },
                )
                .await?;
                to_json_value(resp)
            }
            .await,
        ),

        "extract" => Some(
            async {
                let p: WsExtractParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let spec = p.into_extract_spec()?;
                let resp = extract_impl(state, &inst_id, tab_id.as_deref(), spec).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_count" => Some(
            async {
                let p: WsLocatorQueryParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let query = p.into_query()?;
                let resp = locator_count_impl(state, &inst_id, tab_id.as_deref(), query).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_inspect" => Some(
            async {
                let p: WsLocatorQueryParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let query = p.into_query()?;
                let resp = locator_inspect_impl(state, &inst_id, tab_id.as_deref(), query).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_scroll_into_view" => Some(
            async {
                let p: WsLocatorQueryParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let query = p.into_query()?;
                let resp = locator_scroll_into_view_impl(state, &inst_id, tab_id.as_deref(), query)
                    .await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_click" => Some(
            async {
                let p: WsLocatorClickParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    locator_click_impl(state, &inst_id, tab_id.as_deref(), p.query, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_hover" => Some(
            async {
                let p: WsLocatorHoverParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    locator_hover_impl(state, &inst_id, tab_id.as_deref(), p.query, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_type" => Some(
            async {
                let p: WsLocatorTypeParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    locator_type_impl(state, &inst_id, tab_id.as_deref(), p.query, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_press" => Some(
            async {
                let p: WsLocatorPressParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    locator_press_impl(state, &inst_id, tab_id.as_deref(), p.query, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_select_option" => Some(
            async {
                let p: WsLocatorSelectOptionParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let (query, opts) = p.req.into_query_and_options();
                let resp =
                    locator_select_option_impl(state, &inst_id, tab_id.as_deref(), query, opts)
                        .await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_wait_for" => Some(
            async {
                let p: WsLocatorWaitForParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    locator_wait_for_impl(state, &inst_id, tab_id.as_deref(), p.query, p.opts)
                        .await?;
                to_json_value(resp)
            }
            .await,
        ),

        "locator_resolve_handle" => Some(
            async {
                let p: WsLocatorQueryParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let query = p.into_query()?;
                let resp =
                    locator_resolve_handle_impl(state, &inst_id, tab_id.as_deref(), query).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "handle_is_valid" => Some(
            async {
                let p: WsHandleParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    handle_is_valid_impl(state, &inst_id, tab_id.as_deref(), p.handle).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "handle_inspect" => Some(
            async {
                let p: WsHandleParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    handle_inspect_impl(state, &inst_id, tab_id.as_deref(), p.handle).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "handle_scroll_into_view" => Some(
            async {
                let p: WsHandleParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    handle_scroll_into_view_impl(state, &inst_id, tab_id.as_deref(), p.handle)
                        .await?;
                to_json_value(resp)
            }
            .await,
        ),

        "handle_click" => Some(
            async {
                let p: WsHandleClickParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    handle_click_impl(state, &inst_id, tab_id.as_deref(), p.handle, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "handle_hover" => Some(
            async {
                let p: WsHandleHoverParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = normalize_optional_tab_id(p.tab_id.as_deref())?;
                let resp =
                    handle_hover_impl(state, &inst_id, tab_id.as_deref(), p.handle, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ws_locator_params_parse_wrapped_and_flat_forms() {
        let eval_expr: WsEvaluateJsonParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-2",
            "expression": "({ok: true})",
            "awaitPromise": true
        }))
        .unwrap();
        assert_eq!(eval_expr.script, "({ok: true})");
        assert!(eval_expr.await_promise);
        assert_eq!(
            normalize_optional_tab_id(eval_expr.tab_id.as_deref()).unwrap(),
            Some("tab-2".to_string())
        );

        let wrapped_q: WsLocatorQueryParams = parse_params(json!({
            "instance_id": "inst-1",
            "query": { "selector": ".item", "strict": true }
        }))
        .unwrap();
        let q1 = wrapped_q.into_query().unwrap();
        assert_eq!(q1.steps.len(), 1);
        assert!(q1.strict);

        let flat_q: WsLocatorQueryParams = parse_params(json!({
            "instance_id": "inst-1",
            "selector": ".item",
            "nth": -1
        }))
        .unwrap();
        let q2 = flat_q.into_query().unwrap();
        assert_eq!(q2.steps[0].nth, Some(-1));

        let flat_ext: WsExtractParams = parse_params(json!({
            "instance_id": "inst-1",
            "base_selector": ".card",
            "fields": { "title": { "selector": "h2", "kind": "text" } }
        }))
        .unwrap();
        let spec = flat_ext.into_extract_spec().unwrap();
        assert_eq!(spec.base_selector.as_deref(), Some(".card"));
        assert!(spec.fields.contains_key("title"));

        let blank_tab = normalize_optional_tab_id(Some("   "));
        assert_eq!(blank_tab.unwrap_err().code(), "invalid_tab_id");
    }
}
