//! WebSocket JSON-RPC handlers for iframe enumeration (`page.frames` and
//! `tab.frames`).

use serde::Deserialize;
use serde_json::Value;

use crate::AppState;
use crate::error::ApiError;
use crate::routes::{list_frames_instance_impl, list_frames_tab_impl};
use crate::ws::{parse_params, require_tab_id, resolve_instance_id, to_json_value};

#[derive(Debug, Default, Deserialize)]
struct WsPageFramesParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WsTabFramesParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
}

/// Attempts to dispatch `page.frames` or `tab.frames`. Returns `None` if
/// `method` is not a frame-enumeration method.
pub(crate) async fn dispatch_frame_method(
    state: &AppState,
    bound_instance_id: Option<&str>,
    method: &str,
    params: Value,
) -> Option<Result<Value, ApiError>> {
    match method {
        "page.frames" => Some(
            async {
                let p: WsPageFramesParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = list_frames_instance_impl(state, &inst_id).await?;
                to_json_value(resp)
            }
            .await,
        ),
        "tab.frames" => Some(
            async {
                let p: WsTabFramesParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp = list_frames_tab_impl(state, &inst_id, &tab_id).await?;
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
    fn ws_frame_param_structs_deserialize_defaults() {
        let p: WsPageFramesParams = parse_params(json!({ "id": "inst-1" })).unwrap();
        assert_eq!(p.instance_id.as_deref(), Some("inst-1"));

        let t: WsTabFramesParams =
            parse_params(json!({ "instance_id": "inst-1", "tab_id": "tab-2" })).unwrap();
        assert_eq!(t.instance_id.as_deref(), Some("inst-1"));
        assert_eq!(t.tab_id.as_deref(), Some("tab-2"));
    }
}
