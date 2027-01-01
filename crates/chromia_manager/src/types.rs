//! Versioned JSON request and response DTOs for REST and WebSocket endpoints.

use crate::error::{ErrorDetail, redact_optional_proxy, redact_proxy_urls_in_text};
use chromia::host::{
    BandwidthSnapshot, CapturedExchange, CapturedWsFrame, FrameTarget, InstanceInfo,
    NetworkRulesConfig, PageSnapshot, ResourceType, SubresourceCacheStats, TabInfo,
};
use chromia::net::geo_probe::GeoInfo;
use chromia::profile_store::{PersistedState, ProfileConfig};
use chromia::stealth::StealthProfile;
use chromia::stealth::generator::GeneratorConstraints;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// Deserialize a JSON field distinguishing omitted (`None`), explicit `null` (`Some(None)`),
/// and a present value (`Some(Some(T))`).
fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Response for `GET /health`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub active_instances: usize,
    pub max_instances: usize,
    pub debug_enabled: bool,
    /// Credential-redacted server-wide default proxy URL, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_proxy: Option<String>,
}

/// Request body for `POST /api/v1/profiles`.
///
/// Provide at most one fingerprint source among `generate`, `preset`, or `fingerprint`.
/// If none is supplied, a coherent Bayesian fingerprint is generated with default constraints.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateProfileRequest {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub generate: Option<GeneratorConstraints>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default, alias = "profile")]
    pub fingerprint: Option<StealthProfile>,
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub auto_calibrate_geo: bool,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// Request body for `PUT /api/v1/profiles/{id}`.
///
/// Omitted fields remain unchanged. Set `"proxy": null` or `"notes": null` to clear them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateProfileRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub proxy: Option<Option<String>>,
    #[serde(default)]
    pub auto_calibrate_geo: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub notes: Option<Option<String>>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub fingerprint: Option<StealthProfile>,
}

/// API representation of a saved profile with proxy credentials redacted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileView {
    pub id: String,
    pub name: String,
    pub seed: u64,
    pub fingerprint: StealthProfile,
    pub proxy: Option<String>,
    pub auto_calibrate_geo: bool,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl From<ProfileConfig> for ProfileView {
    fn from(mut cfg: ProfileConfig) -> Self {
        let proxy = redact_optional_proxy(cfg.proxy.as_deref());
        cfg.fingerprint.proxy = redact_optional_proxy(cfg.fingerprint.proxy.as_deref());
        Self {
            id: cfg.id,
            name: cfg.name,
            seed: cfg.seed,
            fingerprint: cfg.fingerprint,
            proxy,
            auto_calibrate_geo: cfg.auto_calibrate_geo,
            notes: cfg.notes,
            tags: cfg.tags,
            created_at: cfg.created_at,
            updated_at: cfg.updated_at,
        }
    }
}

/// Response body for `GET /api/v1/profiles`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileListResponse {
    pub profiles: Vec<ProfileView>,
    pub total: usize,
}

/// Response body for `DELETE /api/v1/profiles/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeleteProfileResponse {
    pub deleted: bool,
    pub profile_id: String,
}

/// Response body for `PUT /api/v1/profiles/{id}/state`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileStateSavedResponse {
    pub saved: bool,
    pub profile_id: String,
    pub cookies: usize,
    pub local_storage_origins: usize,
    pub indexed_db_origins: usize,
}

/// Request body for `POST /api/v1/instances` and WebSocket `instance.create`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateInstanceApiRequest {
    #[serde(default, alias = "id")]
    pub instance_id: Option<String>,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub generate: Option<GeneratorConstraints>,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default, alias = "profile")]
    pub fingerprint: Option<StealthProfile>,
    #[serde(default)]
    pub proxy: Option<String>,
    /// Explicitly opt this instance out of the server's default/system proxy.
    #[serde(default)]
    pub direct: Option<bool>,
    #[serde(default)]
    pub auto_calibrate_geo: Option<bool>,
    #[serde(default)]
    pub geo_probe_url: Option<String>,
    #[serde(default)]
    pub geo_probe_endpoints: Option<Vec<String>>,
    #[serde(default)]
    pub initial_state: Option<PersistedState>,
    #[serde(default)]
    pub max_tabs: Option<usize>,
    /// Optional initial network capture and policy ruleset (blocking + mock responses).
    #[serde(default)]
    pub network_rules: Option<NetworkRulesConfig>,
    /// Shorthand resource types to block on launch (merged into `network_rules.policy.block_resource_types`).
    #[serde(default)]
    pub block_resource_types: Vec<ResourceType>,
    /// Opt out of the per-instance cross-tab immutable subresource cache (enabled by default).
    #[serde(default)]
    pub disable_subresource_cache: bool,
}

/// API representation of a running browser instance (proxy credentials always redacted).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceView {
    pub id: String,
    pub profile_id: Option<String>,
    pub proxy: Option<String>,
    pub geo: Option<GeoInfo>,
    pub timezone: String,
    pub language: String,
    pub languages: Vec<String>,
    pub user_agent: String,
    pub current_url: Option<String>,
    pub verdict: Option<String>,
    #[serde(default)]
    pub active_tab_id: Option<String>,
    #[serde(default)]
    pub tab_count: usize,
    /// Cumulative network bandwidth and request counters for this instance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bandwidth: Option<BandwidthSnapshot>,
    pub created_at: String,
}

impl From<InstanceInfo> for InstanceView {
    fn from(info: InstanceInfo) -> Self {
        let proxy = redact_optional_proxy(info.proxy.as_deref());
        Self {
            id: info.instance_id,
            profile_id: info.profile_id,
            proxy,
            geo: info.geo,
            timezone: info.timezone,
            language: info.language,
            languages: info.languages,
            user_agent: info.user_agent,
            current_url: info.current_url,
            verdict: info.verdict,
            active_tab_id: info.active_tab_id,
            tab_count: info.tab_count,
            bandwidth: info.bandwidth,
            created_at: info.created_at,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Request body for `POST /api/v1/instances/{id}/tabs` and WebSocket `tab.create`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTabApiRequest {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub activate: bool,
    #[serde(default)]
    pub max_iterations: Option<u8>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub wait_for_selector: Option<String>,
    #[serde(default)]
    pub wait_for_function: Option<String>,
    #[serde(default)]
    pub wait_for_network_idle_ms: Option<u64>,
    /// Optional maximum tolerated short-lived non-SSE `fetch()` requests during
    /// `wait_for_network_idle_ms` (default `0`; e.g. `2` for `networkidle2`).
    #[serde(default)]
    pub network_idle_max_inflight: Option<usize>,
}

impl Default for CreateTabApiRequest {
    fn default() -> Self {
        Self {
            url: None,
            name: None,
            activate: true,
            max_iterations: None,
            timeout_ms: None,
            wait_for_selector: None,
            wait_for_function: None,
            wait_for_network_idle_ms: None,
            network_idle_max_inflight: None,
        }
    }
}

/// API representation of a single browser tab inside an instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabView {
    pub tab_id: String,
    pub url: Option<String>,
    pub title: Option<String>,
    pub verdict: Option<String>,
    pub name: Option<String>,
    pub opener_tab_id: Option<String>,
    pub active: bool,
    pub closed: bool,
    pub created_at: String,
}

impl From<TabInfo> for TabView {
    fn from(info: TabInfo) -> Self {
        Self {
            tab_id: info.tab_id,
            url: info.url.map(|u| redact_proxy_urls_in_text(&u)),
            title: info.title,
            verdict: info.verdict,
            name: info.name,
            opener_tab_id: info.opener_tab_id,
            active: info.active,
            closed: info.closed,
            created_at: info.created_at,
        }
    }
}

/// Response body for `GET /api/v1/instances/{id}/tabs` and WebSocket `tab.list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabListResponse {
    pub instance_id: String,
    pub active_tab_id: Option<String>,
    pub tabs: Vec<TabView>,
    pub total: usize,
}

/// Response body for `DELETE /api/v1/instances/{id}/tabs/{tab_id}` and WebSocket `tab.close`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloseTabResponse {
    pub closed: bool,
    pub instance_id: String,
    pub tab_id: String,
}

/// Response body for `GET /api/v1/instances` and WebSocket `instance.list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceListResponse {
    pub instances: Vec<InstanceView>,
    pub total: usize,
}

/// Request body for `POST /api/v1/instances/{id}/navigate` and
/// `POST /api/v1/instances/{id}/tabs/{tab_id}/navigate`, and the parameters of
/// WebSocket `page.navigate` and `tab.navigate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateRequest {
    pub url: String,
    #[serde(default)]
    pub max_iterations: Option<u8>,
    /// Optional per-request navigation timeout in milliseconds (`>= 1`).
    /// When omitted, falls back to `ServerConfig::default_nav_timeout_ms`.
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Optional CSS selector to wait for (`document.querySelector(sel) !== null`) after initial load.
    #[serde(default)]
    pub wait_for_selector: Option<String>,
    /// Optional JavaScript expression to poll until truthy after initial load.
    #[serde(default)]
    pub wait_for_function: Option<String>,
    /// Optional network/script idle quiet window in milliseconds (`1..=30000`).
    #[serde(default)]
    pub wait_for_network_idle_ms: Option<u64>,
    /// Optional maximum tolerated short-lived non-SSE `fetch()` requests during
    /// `wait_for_network_idle_ms` (default `0`; e.g. `2` for `networkidle2`).
    #[serde(default)]
    pub network_idle_max_inflight: Option<usize>,
    /// Whether `html` of the response holds the page (default), or nothing.
    #[serde(default = "default_true")]
    pub include_html: bool,
    /// Whether `text` of the response holds the text of the page (default), or
    /// nothing.
    #[serde(default = "default_true")]
    pub include_text: bool,
}

/// Response body for `POST /api/v1/instances/{id}/navigate` and WebSocket `page.navigate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NavigateResponse {
    pub url: String,
    pub title: String,
    pub html: String,
    pub text: String,
    pub verdict: String,
    pub is_challenge: bool,
}

impl From<PageSnapshot> for NavigateResponse {
    fn from(snap: PageSnapshot) -> Self {
        Self {
            url: snap.url,
            title: snap.title,
            html: snap.html,
            text: snap.text,
            verdict: snap.verdict,
            is_challenge: snap.is_challenge,
        }
    }
}

/// Request body for `POST /api/v1/instances/{id}/evaluate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluateRequest {
    pub script: String,
    /// When `true`, if the evaluated script returns a `Promise`, pump the event
    /// loop until it settles and return its resolved string value.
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

/// Response body for `POST /api/v1/instances/{id}/evaluate` and WebSocket `page.evaluate`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluateResponse {
    pub result: String,
}

/// Request body for `POST /api/v1/instances/{id}/query`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryRequest {
    pub selector: String,
    /// Optional target `<iframe>` selector (omitted targets the main document).
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// Response body for `POST /api/v1/instances/{id}/query` and WebSocket `page.query`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueryResponse {
    pub text: Option<String>,
}

/// Response body for `POST /api/v1/instances/{id}/state/save` and WebSocket `state.save`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveStateResponse {
    pub saved: bool,
    pub instance_id: String,
    pub profile_id: String,
    pub cookies: usize,
    pub local_storage_origins: usize,
    pub indexed_db_origins: usize,
}

/// Response body for `POST /api/v1/instances/{id}/state/import` and WebSocket `state.import`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportStateResponse {
    pub imported: bool,
    pub instance_id: String,
}

/// Query parameters for `DELETE /api/v1/instances/{id}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DestroyInstanceQuery {
    #[serde(default)]
    pub save_state: Option<bool>,
}

/// Response body for `DELETE /api/v1/instances/{id}` and WebSocket `instance.destroy`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DestroyInstanceResponse {
    pub destroyed: bool,
    pub instance_id: String,
    pub state_saved: bool,
}

/// Response body for `GET`/`PUT /api/v1/instances/{id}/network/rules` and WebSocket
/// `network.get_rules` / `network.set_rules`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkRulesResponse {
    pub instance_id: String,
    pub rules: NetworkRulesConfig,
}

/// Response body for `GET /api/v1/instances/{id}/network/captured` and WebSocket
/// `network.captured`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedResponsesList {
    pub instance_id: String,
    pub exchanges: Vec<CapturedExchange>,
    pub total: usize,
}

/// Response body for `GET /api/v1/instances/{id}/network/ws/captured` and
/// WebSocket `network.ws_captured`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapturedWsFramesList {
    pub instance_id: String,
    pub frames: Vec<CapturedWsFrame>,
    pub total: usize,
}

/// Response body for `GET /api/v1/instances/{id}/network/stats` and WebSocket
/// `network.stats`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkStatsResponse {
    pub instance_id: String,
    #[serde(flatten)]
    pub stats: BandwidthSnapshot,
    /// Per-instance immutable subresource cache metrics (`None` when disabled via
    /// `disable_subresource_cache: true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subresource_cache: Option<SubresourceCacheStats>,
}

/// Response body for `DELETE /api/v1/instances/{id}/network/cache` and WebSocket
/// `network.clear_cache`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClearNetworkCacheResponse {
    pub cleared: bool,
    pub instance_id: String,
}

/// WebSocket JSON RPC request envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsRequest {
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default = "default_empty_object")]
    pub params: Value,
}

fn default_empty_object() -> Value {
    Value::Object(serde_json::Map::new())
}

/// WebSocket JSON RPC response envelope.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WsResponse {
    pub id: Option<Value>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorDetail>,
}

impl WsResponse {
    pub fn ok(id: Option<Value>, result: impl Serialize) -> Self {
        match serde_json::to_value(result) {
            Ok(val) => Self {
                id,
                ok: true,
                result: Some(val),
                error: None,
            },
            Err(err) => Self::err(
                id,
                ErrorDetail {
                    code: "serialization_error".to_string(),
                    message: err.to_string(),
                },
            ),
        }
    }

    pub fn err(id: Option<Value>, error: ErrorDetail) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_profile_distinguishes_omitted_null_and_value() {
        let omitted: UpdateProfileRequest = serde_json::from_str("{}").unwrap();
        assert_eq!(omitted.proxy, None);

        let cleared: UpdateProfileRequest = serde_json::from_str(r#"{"proxy": null}"#).unwrap();
        assert_eq!(cleared.proxy, Some(None));

        let set: UpdateProfileRequest =
            serde_json::from_str(r#"{"proxy": "socks5://127.0.0.1:1080"}"#).unwrap();
        assert_eq!(set.proxy, Some(Some("socks5://127.0.0.1:1080".to_string())));
    }

    #[test]
    fn evaluate_request_deserializes_await_promise_alias_and_timeout() {
        let default_req: EvaluateRequest = serde_json::from_str(r#"{"script":"1+1"}"#).unwrap();
        assert!(!default_req.await_promise);
        assert_eq!(default_req.timeout_ms, None);

        let snake: EvaluateRequest = serde_json::from_str(
            r#"{"script":"Promise.resolve(1)","await_promise":true,"timeout_ms":5000}"#,
        )
        .unwrap();
        assert!(snake.await_promise);
        assert_eq!(snake.timeout_ms, Some(5000));

        let camel: EvaluateRequest =
            serde_json::from_str(r#"{"script":"Promise.resolve(2)","awaitPromise":true}"#).unwrap();
        assert!(camel.await_promise);
        assert_eq!(camel.timeout_ms, None);
    }

    #[test]
    fn navigate_request_deserializes_network_idle_max_inflight() {
        let nav: NavigateRequest = serde_json::from_str(
            r#"{"url":"http://127.0.0.1/","wait_for_network_idle_ms":300,"network_idle_max_inflight":2}"#,
        )
        .unwrap();
        assert_eq!(nav.wait_for_network_idle_ms, Some(300));
        assert_eq!(nav.network_idle_max_inflight, Some(2));
        assert!(nav.include_html && nav.include_text);
    }
}
