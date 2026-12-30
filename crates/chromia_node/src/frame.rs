//! Wave IV `NativeFrame` locator class and iframe enumeration helpers for
//! same-origin, nested, `srcdoc`, and cross-origin `<iframe>` targeting inside
//! `NativeBrowser`, `NativeTab`, and `NativePage`.

use std::sync::Arc;

use chromia::host::{
    ClickOptions, FrameTarget, HoverOptions, PressOptions, ScrollOptions, TypeOptions,
    WaitForOptions,
};
use napi::Result;
use napi_derive::napi;
use serde_json::{Map, Value};

use crate::convert::{
    ClickOpts, EvaluateOptions, HoverOpts, PressOpts, ScrollOpts, SelectOptionOpts,
    SetInputFilesOpts, TypeOpts, WaitForOpts, build_query_html_js, build_select_option_options,
    parse_key_modifiers, parse_mouse_button, parse_press_repeat, parse_timeout_ms, to_json_value,
    validate_press_key,
};
use crate::errors::{display_to_napi, host_err_to_napi, invalid_arg};
use crate::files::exec_frame_set_input_files;
use crate::runtime::BrowserSession;

fn take_opt_target_alias(
    map: &mut Map<String, Value>,
    camel: &str,
    snake: &str,
) -> Result<Option<Value>> {
    let a = map.remove(camel).filter(|v| !v.is_null());
    let b = map.remove(snake).filter(|v| !v.is_null());
    match (a, b) {
        (Some(_), Some(_)) => Err(invalid_arg(format!(
            "frame target cannot specify both '{camel}' and '{snake}'"
        ))),
        (Some(v), None) | (None, Some(v)) => Ok(Some(v)),
        (None, None) => Ok(None),
    }
}

fn parse_opt_string(val: Option<Value>, field: &str) -> Result<Option<String>> {
    match val {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(invalid_arg(format!("frame.{field} must be a string"))),
    }
}

/// Validate and normalize a JS `FrameTarget` argument accepting either a CSS
/// selector string shorthand or an object with `{ frameId, name, selector,
/// selectorChain, urlSubstring, index }` (rejecting unknown or conflicting keys).
pub(crate) fn parse_frame_target(val: Value) -> Result<FrameTarget> {
    let raw = match val {
        Value::String(selector) => FrameTarget::by_selector(selector),
        Value::Object(mut map) => {
            for key in map.keys() {
                if !matches!(
                    key.as_str(),
                    "frameId"
                        | "frame_id"
                        | "name"
                        | "selector"
                        | "selectorChain"
                        | "selector_chain"
                        | "urlSubstring"
                        | "url_substring"
                        | "index"
                ) {
                    return Err(invalid_arg(format!(
                        "unknown key {key:?} in frame target; expected frameId, name, selector, selectorChain, urlSubstring, or index"
                    )));
                }
            }
            let frame_id = parse_opt_string(
                take_opt_target_alias(&mut map, "frameId", "frame_id")?,
                "frameId",
            )?;
            let name = parse_opt_string(map.remove("name").filter(|v| !v.is_null()), "name")?;
            let selector =
                parse_opt_string(map.remove("selector").filter(|v| !v.is_null()), "selector")?;
            let url_substring = parse_opt_string(
                take_opt_target_alias(&mut map, "urlSubstring", "url_substring")?,
                "urlSubstring",
            )?;
            let selector_chain =
                match take_opt_target_alias(&mut map, "selectorChain", "selector_chain")? {
                    None => Vec::new(),
                    Some(Value::Array(items)) => {
                        let mut chain = Vec::with_capacity(items.len());
                        for item in items {
                            match item {
                                Value::String(s) => chain.push(s),
                                _ => {
                                    return Err(invalid_arg(
                                        "frame.selectorChain entries must be strings",
                                    ));
                                }
                            }
                        }
                        chain
                    }
                    Some(_) => {
                        return Err(invalid_arg(
                            "frame.selectorChain must be an array of CSS selector strings",
                        ));
                    }
                };
            let index = match map.remove("index").filter(|v| !v.is_null()) {
                None => None,
                Some(Value::Number(n)) => {
                    let u = n
                        .as_u64()
                        .ok_or_else(|| invalid_arg("frame.index must be a non-negative integer"))?;
                    let idx = usize::try_from(u)
                        .map_err(|_| invalid_arg("frame.index exceeds platform usize"))?;
                    Some(idx)
                }
                Some(_) => return Err(invalid_arg("frame.index must be a non-negative integer")),
            };

            FrameTarget {
                frame_id,
                name,
                selector,
                selector_chain,
                url_substring,
                index,
            }
        }
        _ => {
            return Err(invalid_arg(
                "frame target must be a CSS selector string or a FrameTarget object",
            ));
        }
    };

    raw.normalized().map_err(|e| invalid_arg(e.to_string()))
}

/// Shared async iframe enumeration helper for `NativeBrowser`, `NativeTab`, and
/// `NativePage`.
pub(crate) async fn exec_list_frames(
    session: Arc<BrowserSession>,
    tab_id: Option<String>,
) -> Result<Value> {
    session.ensure_open()?;
    let frames = match tab_id {
        Some(tid) => session
            .handle
            .tab_list_frames(&tid)
            .await
            .map_err(host_err_to_napi)?,
        None => session
            .handle
            .list_frames()
            .await
            .map_err(host_err_to_napi)?,
    };
    to_json_value(&frames)
}

/// Locator targeting a specific same-origin, nested, `srcdoc`, or cross-origin
/// `<iframe>` on a `NativeBrowser`, `NativeTab`, or `NativePage`.
#[napi]
pub struct NativeFrame {
    pub(crate) session: Arc<BrowserSession>,
    pub(crate) tab_id: Option<String>,
    pub(crate) target: FrameTarget,
}

#[napi]
impl NativeFrame {
    /// Evaluate JavaScript inside this targeted iframe.
    #[napi]
    pub async fn evaluate(&self, js: String, options: Option<EvaluateOptions>) -> Result<String> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let timeout = parse_timeout_ms(opts.timeout_ms, "evaluate")?;
        let await_promise = opts.await_promise.unwrap_or(false);
        let target = self.target.clone();
        match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_evaluate_with_options(tid, target, &js, await_promise, timeout)
                .await
                .map_err(host_err_to_napi),
            None => self
                .session
                .handle
                .frame_evaluate_with_options(target, &js, await_promise, timeout)
                .await
                .map_err(host_err_to_napi),
        }
    }

    /// Return `document.querySelector(selector)?.textContent` inside this iframe.
    #[napi]
    pub async fn query_text(&self, selector: String) -> Result<Option<String>> {
        self.session.ensure_open()?;
        if selector.trim().is_empty() {
            return Err(invalid_arg("selector cannot be empty"));
        }
        let target = self.target.clone();
        match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_query_text(tid, target, &selector)
                .await
                .map_err(host_err_to_napi),
            None => self
                .session
                .handle
                .frame_query_text(target, &selector)
                .await
                .map_err(host_err_to_napi),
        }
    }

    /// Return `document.querySelector(selector)?.outerHTML` inside this iframe.
    #[napi]
    pub async fn query_html(&self, selector: String) -> Result<Option<String>> {
        self.session.ensure_open()?;
        let js = build_query_html_js(&selector)?;
        let target = self.target.clone();
        let raw = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_evaluate_with_options(tid, target, &js, false, None)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_evaluate_with_options(target, &js, false, None)
                .await
                .map_err(host_err_to_napi)?,
        };
        serde_json::from_str::<Option<String>>(&raw).map_err(display_to_napi)
    }

    /// Click an element matching `selector` inside this iframe via native Σ-Λ.
    #[napi]
    pub async fn click(&self, selector: String, options: Option<ClickOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let _ = parse_timeout_ms(opts.timeout_ms, "click")?;
        let click_count = opts.click_count.unwrap_or(1);
        if click_count == 0 || click_count > 3 {
            return Err(invalid_arg("clickCount must be in 1..=3"));
        }
        let host_opts = ClickOptions {
            selector,
            button: parse_mouse_button(opts.button.as_deref())?,
            click_count: click_count as u8,
            humanize: opts.humanize.unwrap_or(true),
            timeout_ms: opts.timeout_ms.map(u64::from),
        };
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_click(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_click(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Type text into an element matching `selector` inside this iframe.
    #[napi]
    pub async fn type_text(
        &self,
        selector: String,
        text: String,
        options: Option<TypeOpts>,
    ) -> Result<Value> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let _ = parse_timeout_ms(opts.timeout_ms, "typeText")?;
        if let Some(w) = opts.wpm
            && (!w.is_finite() || w <= 0.0)
        {
            return Err(invalid_arg("wpm must be a positive finite number"));
        }
        let host_opts = TypeOptions {
            selector,
            text,
            clear: opts.clear.unwrap_or(false),
            press_enter: opts.press_enter.unwrap_or(false),
            humanize: opts.humanize.unwrap_or(true),
            wpm: opts.wpm.map(|w| w as f32),
            timeout_ms: opts.timeout_ms.map(u64::from),
        };
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_type_text(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_type_text(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Scroll this iframe's window or a scrollable container inside it.
    #[napi]
    pub async fn scroll(&self, options: Option<ScrollOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let host_opts = ScrollOptions {
            selector: opts.selector,
            delta_x: opts.delta_x.unwrap_or(0.0),
            delta_y: opts.delta_y.unwrap_or(0.0),
            to_top: opts.to_top.unwrap_or(false),
            to_bottom: opts.to_bottom.unwrap_or(false),
            humanize: opts.humanize.unwrap_or(true),
        };
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_scroll(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_scroll(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Wait for a selector, JS predicate, and/or network idle inside this iframe.
    #[napi]
    pub async fn wait_for(&self, options: Option<WaitForOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let opts = options.unwrap_or_default();
        let _ = parse_timeout_ms(opts.timeout_ms, "waitFor")?;
        let host_opts = WaitForOptions {
            selector: opts.selector,
            function: opts.function,
            network_idle_ms: opts.network_idle_ms.map(u64::from),
            network_idle_max_inflight: opts.network_idle_max_inflight.map(|v| v as usize),
            timeout_ms: opts.timeout_ms.map(u64::from),
        };
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_wait_for(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_wait_for(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Hover an element matching `selector` inside this iframe via native Σ-Λ.
    #[napi]
    pub async fn hover(&self, selector: String, options: Option<HoverOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let sel = selector.trim();
        if sel.is_empty() {
            return Err(invalid_arg("selector cannot be empty"));
        }
        let opts = options.unwrap_or_default();
        let _ = parse_timeout_ms(opts.timeout_ms, "hover")?;
        let host_opts = HoverOptions {
            selector: sel.to_string(),
            humanize: opts.humanize.unwrap_or(true),
            timeout_ms: opts.timeout_ms.map(u64::from),
        };
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_hover(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_hover(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Press a key or shortcut chord inside this iframe.
    #[napi]
    pub async fn press(&self, key: String, options: Option<PressOpts>) -> Result<Value> {
        self.session.ensure_open()?;
        let k = validate_press_key(&key)?;
        let opts = options.unwrap_or_default();
        let _ = parse_timeout_ms(opts.timeout_ms, "press")?;
        let host_opts = PressOptions {
            key: k,
            selector: opts.selector,
            modifiers: parse_key_modifiers(opts.modifiers)?,
            repeat: parse_press_repeat(opts.repeat)?,
            humanize: opts.humanize.unwrap_or(true),
            timeout_ms: opts.timeout_ms.map(u64::from),
        };
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_press(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_press(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Select one or more enabled `<option>` elements inside a `<select>` in this iframe.
    #[napi]
    pub async fn select_option(
        &self,
        selector: String,
        options: SelectOptionOpts,
    ) -> Result<Value> {
        self.session.ensure_open()?;
        let host_opts = build_select_option_options(&selector, options)?;
        let target = self.target.clone();
        let res = match &self.tab_id {
            Some(tid) => self
                .session
                .handle
                .tab_frame_select_option(tid, target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
            None => self
                .session
                .handle
                .frame_select_option(target, host_opts)
                .await
                .map_err(host_err_to_napi)?,
        };
        to_json_value(&res)
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `selector` inside this iframe.
    #[napi]
    pub async fn set_input_files(
        &self,
        selector: String,
        files: Value,
        options: Option<SetInputFilesOpts>,
    ) -> Result<Value> {
        exec_frame_set_input_files(
            Arc::clone(&self.session),
            self.tab_id.clone(),
            self.target.clone(),
            selector,
            files,
            options,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_frame_target_accepts_string_and_valid_objects() {
        let by_str = parse_frame_target(json!("iframe#checkout")).unwrap();
        assert_eq!(by_str.selector.as_deref(), Some("iframe#checkout"));

        let by_camel = parse_frame_target(json!({
            "frameId": "frame-12",
            "selectorChain": ["iframe#outer", "iframe#inner"],
            "urlSubstring": "/pay",
            "index": 1
        }))
        .unwrap();
        assert_eq!(by_camel.frame_id.as_deref(), Some("frame-12"));
        assert_eq!(
            by_camel.selector_chain,
            vec!["iframe#outer", "iframe#inner"]
        );
        assert_eq!(by_camel.url_substring.as_deref(), Some("/pay"));
        assert_eq!(by_camel.index, Some(1));

        let by_snake = parse_frame_target(json!({ "url_substring": "auth" })).unwrap();
        assert_eq!(by_snake.url_substring.as_deref(), Some("auth"));
    }

    #[test]
    fn parse_frame_target_rejects_empty_unknown_and_conflicting_fields() {
        assert!(parse_frame_target(json!({})).is_err());
        assert!(parse_frame_target(json!("   ")).is_err());
        assert!(parse_frame_target(json!({ "unknown": "x" })).is_err());
        assert!(parse_frame_target(json!({ "frameId": "a", "frame_id": "b" })).is_err());
        assert!(parse_frame_target(json!({ "index": -1 })).is_err());
        assert!(parse_frame_target(json!({ "index": 1.5 })).is_err());
        assert!(parse_frame_target(json!({ "selectorChain": [123] })).is_err());
    }
}
