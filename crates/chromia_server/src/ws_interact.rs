//! WebSocket JSON-RPC handlers for high-level page and tab interactions
//! (`page.{click,type,scroll,wait_for,hover,press,select_option}` and
//! `tab.{click,type,scroll,wait_for,hover,press,select_option}`).

use crate::AppState;
use crate::error::ApiError;
use crate::routes::{
    click_instance_with_frame_impl, click_tab_with_frame_impl, hover_instance_with_frame_impl,
    hover_tab_with_frame_impl, press_instance_with_frame_impl, press_tab_with_frame_impl,
    scroll_instance_with_frame_impl, scroll_tab_with_frame_impl,
    select_option_instance_with_frame_impl, select_option_tab_with_frame_impl,
    type_instance_with_frame_impl, type_tab_with_frame_impl, wait_for_instance_with_frame_impl,
    wait_for_tab_with_frame_impl,
};
use crate::ws::{parse_params, require_tab_id, resolve_instance_id, to_json_value};
use chromia::host::{
    ClickOptions, FrameTarget, HoverOptions, PressOptions, ScrollOptions, SelectOptionOptions,
    TypeOptions, WaitForOptions,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct WsPageClickParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: ClickOptions,
}

#[derive(Debug, Deserialize)]
struct WsPageTypeParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: TypeOptions,
}

#[derive(Debug, Deserialize)]
struct WsPageScrollParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: ScrollOptions,
}

#[derive(Debug, Deserialize)]
struct WsPageWaitForParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: WaitForOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabClickParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: ClickOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabTypeParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: TypeOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabScrollParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: ScrollOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabWaitForParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: WaitForOptions,
}

#[derive(Debug, Deserialize)]
struct WsPageHoverParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: HoverOptions,
}

#[derive(Debug, Deserialize)]
struct WsPagePressParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: PressOptions,
}

#[derive(Debug, Deserialize)]
struct WsPageSelectOptionParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: SelectOptionOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabHoverParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: HoverOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabPressParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: PressOptions,
}

#[derive(Debug, Deserialize)]
struct WsTabSelectOptionParams {
    #[serde(default, alias = "id")]
    instance_id: Option<String>,
    #[serde(default)]
    tab_id: Option<String>,
    #[serde(default)]
    frame: Option<FrameTarget>,
    #[serde(flatten)]
    opts: SelectOptionOptions,
}

/// Attempts to dispatch a `page.{click,type,scroll,wait_for,hover,press,select_option}`
/// or `tab.{click,type,scroll,wait_for,hover,press,select_option}` WebSocket RPC method.
/// Returns `None` if `method` is not an interaction method.
pub(crate) async fn dispatch_interact_method(
    state: &AppState,
    bound_instance_id: Option<&str>,
    method: &str,
    params: Value,
) -> Option<Result<Value, ApiError>> {
    match method {
        "page.click" => Some(
            async {
                let p: WsPageClickParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = click_instance_with_frame_impl(state, &inst_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "page.type" => Some(
            async {
                let p: WsPageTypeParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = type_instance_with_frame_impl(state, &inst_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "page.scroll" => Some(
            async {
                let p: WsPageScrollParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp =
                    scroll_instance_with_frame_impl(state, &inst_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "page.wait_for" => Some(
            async {
                let p: WsPageWaitForParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp =
                    wait_for_instance_with_frame_impl(state, &inst_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.click" => Some(
            async {
                let p: WsTabClickParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    click_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.type" => Some(
            async {
                let p: WsTabTypeParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    type_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.scroll" => Some(
            async {
                let p: WsTabScrollParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    scroll_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.wait_for" => Some(
            async {
                let p: WsTabWaitForParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    wait_for_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "page.hover" => Some(
            async {
                let p: WsPageHoverParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = hover_instance_with_frame_impl(state, &inst_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "page.press" => Some(
            async {
                let p: WsPagePressParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = press_instance_with_frame_impl(state, &inst_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "page.select_option" => Some(
            async {
                let p: WsPageSelectOptionParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let resp = select_option_instance_with_frame_impl(state, &inst_id, p.opts, p.frame)
                    .await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.hover" => Some(
            async {
                let p: WsTabHoverParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    hover_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.press" => Some(
            async {
                let p: WsTabPressParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    press_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame).await?;
                to_json_value(resp)
            }
            .await,
        ),

        "tab.select_option" => Some(
            async {
                let p: WsTabSelectOptionParams = parse_params(params)?;
                let inst_id = resolve_instance_id(bound_instance_id, p.instance_id.as_deref())?;
                let tab_id = require_tab_id(p.tab_id.as_deref())?;
                let resp =
                    select_option_tab_with_frame_impl(state, &inst_id, &tab_id, p.opts, p.frame)
                        .await?;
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
    use chromia::host::MouseButton;
    use serde_json::json;

    #[test]
    fn ws_interact_param_structs_deserialize_with_defaults() {
        let click: WsPageClickParams =
            parse_params(json!({ "id": "inst-1", "selector": "#go" })).unwrap();
        assert_eq!(click.instance_id.as_deref(), Some("inst-1"));
        assert_eq!(click.opts.selector, "#go");
        assert_eq!(click.opts.button, MouseButton::Left);
        assert_eq!(click.opts.click_count, 1);
        assert!(click.opts.humanize);

        let typing: WsTabTypeParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-2",
            "selector": "input",
            "text": "hello",
            "clear": true,
            "press_enter": true
        }))
        .unwrap();
        assert_eq!(typing.tab_id.as_deref(), Some("tab-2"));
        assert_eq!(typing.opts.text, "hello");
        assert!(typing.opts.clear);
        assert!(typing.opts.press_enter);
        assert!(typing.opts.humanize);

        let scroll: WsTabScrollParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-1",
            "delta_y": 320.0
        }))
        .unwrap();
        assert_eq!(scroll.opts.delta_y, 320.0);
        assert!(scroll.opts.humanize);

        let wait: WsPageWaitForParams = parse_params(json!({
            "instance_id": "inst-1",
            "selector": "#done",
            "timeout_ms": 2500
        }))
        .unwrap();
        assert_eq!(wait.opts.selector.as_deref(), Some("#done"));
        assert_eq!(wait.opts.timeout_ms, Some(2500));

        let hover: WsPageHoverParams =
            parse_params(json!({ "id": "inst-1", "selector": ".menu" })).unwrap();
        assert_eq!(hover.opts.selector, ".menu");
        assert!(hover.opts.humanize);

        let press: WsTabPressParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-2",
            "key": "Control+A",
            "repeat": 2
        }))
        .unwrap();
        assert_eq!(press.tab_id.as_deref(), Some("tab-2"));
        assert_eq!(press.opts.key, "Control+A");
        assert_eq!(press.opts.repeat, 2);
        assert!(press.opts.humanize);

        let sel: WsTabSelectOptionParams = parse_params(json!({
            "instance_id": "inst-1",
            "tab_id": "tab-2",
            "selector": "#country",
            "values": ["us", "jp"]
        }))
        .unwrap();
        assert_eq!(sel.opts.selector, "#country");
        assert_eq!(sel.opts.values, vec!["us", "jp"]);
    }
}
