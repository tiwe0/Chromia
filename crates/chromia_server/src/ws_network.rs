//! WebSocket JSON-RPC handlers for Wave A network interception, response
//! waiting, bandwidth metering, and direct HTTP requests
//! (`network.{set_rules,get_rules,captured,wait_for_response,stats}` and
//! `http.request`).

use crate::AppState;
use crate::error::ApiError;
use crate::routes::{
    api_request_impl, clear_network_cache_impl, get_captured_responses_impl,
    get_captured_ws_frames_impl, get_network_rules_impl, network_stats_impl,
    set_network_rules_impl, wait_for_response_impl, wait_for_ws_frame_impl,
};
use crate::ws::{parse_params, resolve_instance_id, to_json_value};
use chromia::host::{
    ApiRequestOptions, CaptureQuery, NetworkPolicy, NetworkRulesConfig, WaitForResponseOptions,
    WaitForWsFrameOptions, WsCaptureQuery,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize)]
struct WsNetworkInstanceParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
}

/// Supports both nested `{ instance_id, rules: { capture_rules, policy } }` and
/// flat `{ instance_id, capture_rules, policy }`.
#[derive(Debug, Deserialize)]
struct WsSetNetworkRulesParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    rules: Option<NetworkRulesConfig>,
    #[serde(flatten)]
    flat: NetworkRulesConfig,
}

impl WsSetNetworkRulesParams {
    fn into_config(self) -> Result<NetworkRulesConfig, ApiError> {
        let flat_present = !self.flat.capture_rules.is_empty()
            || !self.flat.ws_capture_rules.is_empty()
            || self.flat.policy != NetworkPolicy::default();
        match (self.rules, flat_present) {
            (Some(_), true) => Err(ApiError::bad_request(
                "conflicting_rules",
                "provide either nested 'rules' or top-level 'capture_rules'/'ws_capture_rules'/'policy', not both",
            )),
            (Some(nested), false) => Ok(nested),
            (None, _) => Ok(self.flat),
        }
    }
}

#[derive(Debug, Deserialize)]
struct WsCapturedParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    query: CaptureQuery,
}

#[derive(Debug, Deserialize)]
struct WsWaitForResponseParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    opts: WaitForResponseOptions,
}

#[derive(Debug, Deserialize)]
struct WsCapturedFramesParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    query: WsCaptureQuery,
}

#[derive(Debug, Deserialize)]
struct WsWaitForWsFrameParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    opts: WaitForWsFrameOptions,
}

#[derive(Debug, Deserialize)]
struct WsHttpRequestParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(flatten)]
    opts: ApiRequestOptions,
}

/// Attempts to dispatch a `network.*` or `http.request` WebSocket RPC method.
/// Returns `None` if `method` is not a Wave A network/request method.
pub(crate) async fn dispatch_network_method(
    state: &AppState,
    bound_instance_id: Option<&str>,
    method: &str,
    params: Value,
) -> Option<Result<Value, ApiError>> {
    match method {
        "network.set_rules" => Some(
            async {
                let p: WsSetNetworkRulesParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let config = p.into_config()?;
                let resp = set_network_rules_impl(state, &inst_id, config).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.get_rules" => Some(
            async {
                let p: WsNetworkInstanceParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = get_network_rules_impl(state, &inst_id).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.captured" => Some(
            async {
                let p: WsCapturedParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = get_captured_responses_impl(state, &inst_id, p.query).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.wait_for_response" => Some(
            async {
                let p: WsWaitForResponseParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = wait_for_response_impl(state, &inst_id, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.ws_captured" => Some(
            async {
                let p: WsCapturedFramesParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = get_captured_ws_frames_impl(state, &inst_id, p.query).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.wait_for_ws_frame" => Some(
            async {
                let p: WsWaitForWsFrameParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = wait_for_ws_frame_impl(state, &inst_id, p.opts).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.stats" => Some(
            async {
                let p: WsNetworkInstanceParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = network_stats_impl(state, &inst_id).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "network.clear_cache" => Some(
            async {
                let p: WsNetworkInstanceParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = clear_network_cache_impl(state, &inst_id).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "http.request" => Some(
            async {
                let p: WsHttpRequestParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = api_request_impl(state, &inst_id, p.opts).await?;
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
    use chromia::host::{ApiHeaderMode, ResourceType, UrlPattern, WsDirectionFilter};
    use serde_json::json;

    #[test]
    fn ws_network_param_structs_deserialize_both_shapes_and_defaults() {
        let flat: WsSetNetworkRulesParams = parse_params(json!({
            "id": "inst-1",
            "policy": { "block_resource_types": ["image", "font"] },
            "capture_rules": [{
                "id": "api",
                "url_pattern": { "substring": "/api/" }
            }]
        }))
        .unwrap();
        assert_eq!(flat.instance_id.as_deref(), Some("inst-1"));
        let flat_cfg = flat.into_config().unwrap();
        assert_eq!(flat_cfg.capture_rules.len(), 1);
        assert_eq!(
            flat_cfg.policy.block_resource_types,
            vec![ResourceType::Image, ResourceType::Font]
        );

        let nested: WsSetNetworkRulesParams = parse_params(json!({
            "instance_id": "inst-2",
            "rules": {
                "capture_rules": [{
                    "id": "feed",
                    "url_pattern": { "glob": "*/feed*" }
                }]
            }
        }))
        .unwrap();
        let nested_cfg = nested.into_config().unwrap();
        assert_eq!(nested_cfg.capture_rules[0].id, "feed");

        let conflict: WsSetNetworkRulesParams = parse_params(json!({
            "instance_id": "inst-3",
            "rules": { "capture_rules": [] },
            "policy": { "block_resource_types": ["image"] }
        }))
        .unwrap();
        assert_eq!(
            conflict.into_config().unwrap_err().code(),
            "conflicting_rules"
        );

        let cap: WsCapturedParams = parse_params(json!({
            "instance_id": "inst-1",
            "rule_id": "api",
            "since_seq": 3,
            "drain": true,
            "limit": 10
        }))
        .unwrap();
        assert_eq!(cap.query.rule_id.as_deref(), Some("api"));
        assert_eq!(cap.query.since_seq, Some(3));
        assert!(cap.query.drain);
        assert_eq!(cap.query.limit, Some(10));

        let wait: WsWaitForResponseParams = parse_params(json!({
            "instance_id": "inst-1",
            "url_pattern": { "substring": "/items" },
            "status": 200,
            "timeout_ms": 5000
        }))
        .unwrap();
        assert_eq!(
            wait.opts.url_pattern,
            Some(UrlPattern::Substring("/items".to_string()))
        );
        assert_eq!(wait.opts.status, Some(200));
        assert_eq!(wait.opts.timeout_ms, Some(5000));

        let req: WsHttpRequestParams = parse_params(json!({
            "instance_id": "inst-1",
            "url": "http://127.0.0.1/api/v1/items"
        }))
        .unwrap();
        assert_eq!(req.opts.method, "GET");
        assert_eq!(req.opts.header_mode, ApiHeaderMode::Fetch);
        assert!(req.opts.follow_redirects);

        let ws_cap: WsCapturedFramesParams = parse_params(json!({
            "instance_id": "inst-1",
            "rule_id": "chat",
            "ws_id": 7,
            "direction": "inbound",
            "drain": true,
            "limit": 12
        }))
        .unwrap();
        assert_eq!(ws_cap.query.rule_id.as_deref(), Some("chat"));
        assert_eq!(ws_cap.query.ws_id, Some(7));
        assert_eq!(ws_cap.query.direction, Some(WsDirectionFilter::Inbound));
        assert!(ws_cap.query.drain);
        assert_eq!(ws_cap.query.limit, Some(12));

        let ws_wait: WsWaitForWsFrameParams = parse_params(json!({
            "instance_id": "inst-1",
            "url_pattern": { "substring": "/ws/feed" },
            "direction": "outbound",
            "payload_pattern": { "substring": "subscribe" },
            "timeout_ms": 4000
        }))
        .unwrap();
        assert_eq!(ws_wait.opts.direction, Some(WsDirectionFilter::Outbound));
        assert_eq!(
            ws_wait.opts.payload_pattern,
            Some(UrlPattern::Substring("subscribe".to_string()))
        );
        assert_eq!(ws_wait.opts.timeout_ms, Some(4000));
    }
}
