//! High-level interaction API (`click`, `type_text`, `scroll`, `wait_for`) on
//! [`Page`], backed by the native Rust Σ-Λ humanize engine
//! (`stealth::humanize::actions`).

use crate::page::Page;
use crate::page_spa::{SpaWaitOptions, V8ActionGuard};
use crate::stealth::humanize::actions::{self, ActionError};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Maximum wall-clock timeout accepted by `wait_for`, `click`, and `type_text`.
pub const MAX_INTERACT_TIMEOUT_MS: u64 = 120_000;
/// Default timeout for [`Page::wait_for`] when `timeout_ms` is omitted.
pub const DEFAULT_WAIT_FOR_TIMEOUT_MS: u64 = 15_000;
/// Maximum byte length accepted by [`Page::type_text`] (`64 KiB`).
pub const MAX_TYPE_TEXT_LEN: usize = 65_536;

/// Character threshold above which `type_text` switches from per-character
/// keyboard synthesis to linear-bounded chunked trusted `InputEvent` dispatch.
const CHAR_BY_CHAR_LIMIT: usize = 512;
/// Maximum characters per bulk chunk when typing payloads above [`CHAR_BY_CHAR_LIMIT`].
const BULK_TYPE_CHUNK_CHARS: usize = 1_024;
/// Default per-action V8 dispatch guard preventing infinite-loop listeners from
/// wedging a tab worker indefinitely.
pub(crate) const ACTION_DISPATCH_DEADLINE: Duration = Duration::from_secs(10);

pub use crate::page_interact_advanced::{
    HoverOptions, HoverResult, KeyModifier, MAX_PRESS_REPEAT, PressOptions, PressResult,
    SelectOptionOptions, SelectOptionResult,
};

fn default_true() -> bool {
    true
}

fn default_click_count() -> u8 {
    1
}

/// Mouse button for [`ClickOptions`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    #[default]
    Left,
    Middle,
    Right,
}

impl MouseButton {
    fn to_dom_code(self) -> i32 {
        match self {
            Self::Left => 0,
            Self::Middle => 1,
            Self::Right => 2,
        }
    }
}

/// Parameters for [`Page::click`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClickOptions {
    pub selector: String,
    #[serde(default)]
    pub button: MouseButton,
    #[serde(default = "default_click_count")]
    pub click_count: u8,
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl ClickOptions {
    pub fn new(selector: impl Into<String>) -> Self {
        Self {
            selector: selector.into(),
            button: MouseButton::Left,
            click_count: 1,
            humanize: true,
            timeout_ms: None,
        }
    }
}

/// Result returned by [`Page::click`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ClickResult {
    pub clicked: bool,
    pub selector: String,
    pub x: f64,
    pub y: f64,
    pub tag_name: String,
    pub trajectory_points: usize,
    pub duration_ms: u64,
    pub navigated: bool,
}

/// Parameters for [`Page::type_text`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TypeOptions {
    pub selector: String,
    pub text: String,
    #[serde(default)]
    pub clear: bool,
    #[serde(default)]
    pub press_enter: bool,
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub wpm: Option<f32>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl TypeOptions {
    pub fn new(selector: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            selector: selector.into(),
            text: text.into(),
            clear: false,
            press_enter: false,
            humanize: true,
            wpm: None,
            timeout_ms: None,
        }
    }
}

/// Result returned by [`Page::type_text`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TypeResult {
    pub typed_chars: usize,
    pub selector: String,
    pub value_length: usize,
    pub duration_ms: u64,
    pub submitted: bool,
}

/// Parameters for [`Page::scroll`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScrollOptions {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub delta_x: f64,
    #[serde(default)]
    pub delta_y: f64,
    #[serde(default)]
    pub to_top: bool,
    #[serde(default)]
    pub to_bottom: bool,
    #[serde(default = "default_true")]
    pub humanize: bool,
}

impl Default for ScrollOptions {
    fn default() -> Self {
        Self {
            selector: None,
            delta_x: 0.0,
            delta_y: 0.0,
            to_top: false,
            to_bottom: false,
            humanize: true,
        }
    }
}

/// Result returned by [`Page::scroll`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScrollResult {
    pub scroll_x: f64,
    pub scroll_y: f64,
    pub max_scroll_y: f64,
    pub steps: usize,
    pub duration_ms: u64,
}

/// Parameters for [`Page::wait_for`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WaitForOptions {
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub function: Option<String>,
    #[serde(default)]
    pub network_idle_ms: Option<u64>,
    #[serde(default)]
    pub network_idle_max_inflight: Option<usize>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

/// Result returned by [`Page::wait_for`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WaitForResult {
    pub matched: bool,
    pub elapsed_ms: u64,
    pub reason: String,
}

/// Typed interaction errors mapped cleanly to [`crate::host::HostError`].
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum InteractError {
    #[error("{0}")]
    InvalidOptions(String),
    #[error("{0}")]
    ElementNotFound(String),
    #[error("{0}")]
    WaitTimeout(String),
    #[error("{0}")]
    Engine(String),
}

impl From<ActionError> for InteractError {
    fn from(err: ActionError) -> Self {
        match err {
            ActionError::InvalidSelector(msg) => Self::InvalidOptions(msg),
            ActionError::NotFound(msg) => Self::ElementNotFound(msg),
            ActionError::Engine(msg) => Self::Engine(msg),
        }
    }
}

pub(crate) fn validate_selector(selector: &str) -> Result<&str, InteractError> {
    let s = selector.trim();
    if s.is_empty() {
        return Err(InteractError::InvalidOptions(
            "selector must be non-empty".to_string(),
        ));
    }
    Ok(s)
}

pub(crate) fn validate_timeout_ms(
    timeout_ms: Option<u64>,
) -> Result<Option<Duration>, InteractError> {
    match timeout_ms {
        None => Ok(None),
        Some(0) => Err(InteractError::InvalidOptions(
            "timeout_ms must be greater than 0".to_string(),
        )),
        Some(ms) if ms > MAX_INTERACT_TIMEOUT_MS => Err(InteractError::InvalidOptions(format!(
            "timeout_ms must not exceed {MAX_INTERACT_TIMEOUT_MS}"
        ))),
        Some(ms) => Ok(Some(Duration::from_millis(ms))),
    }
}

impl Page {
    /// Wait for `selector` to exist when `timeout_ms` is configured.
    pub(crate) async fn await_selector_if_requested(
        &mut self,
        selector: &str,
        timeout: Option<Duration>,
    ) -> Result<(), InteractError> {
        let Some(budget) = timeout else {
            return Ok(());
        };
        let opts = SpaWaitOptions {
            wait_for_selector: Some(selector.to_string()),
            ..Default::default()
        };
        let was_terminated = self.event_loop.runtime_mut().is_js_terminated();
        let res = self.wait_for_spa(&opts, budget).await;
        if !was_terminated {
            self.event_loop.runtime_mut().set_js_terminated(false);
        }
        res.map_err(|_| {
            InteractError::ElementNotFound(format!(
                "element not found for selector '{selector}' within {}ms",
                budget.as_millis()
            ))
        })
    }

    pub(crate) fn pause_ambient_humanize(&mut self) {
        self.event_loop
            .runtime_mut()
            .with_scope(crate::stealth::humanize::pause_ambient_cycle);
    }

    pub(crate) async fn run_mouse_stroke(&mut self, x: f64, y: f64, width: f64) -> usize {
        let steps = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::plan_mouse_stroke(scope, x, y, width));
        let count = steps.len();
        for (px, py, mx, my, delay_ms) in steps {
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            self.event_loop
                .runtime_mut()
                .with_scope(|scope| actions::dispatch_move_step(scope, px, py, mx, my));
        }
        count
    }

    /// Click an element matching `opts.selector` using native Rust Σ-Λ mouse
    /// kinematics and trusted (`isTrusted === true`) pointer/mouse events.
    pub async fn click(&mut self, opts: &ClickOptions) -> Result<ClickResult, InteractError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.click_count == 0 || opts.click_count > 3 {
            return Err(InteractError::InvalidOptions(
                "click_count must be between 1 and 3".to_string(),
            ));
        }

        let started = Instant::now();
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.await_selector_if_requested(selector, timeout).await?;

        let dispatch_budget = if opts.humanize {
            timeout
                .unwrap_or(ACTION_DISPATCH_DEADLINE)
                .max(Duration::from_secs(2))
        } else {
            timeout.unwrap_or(ACTION_DISPATCH_DEADLINE)
        };
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            dispatch_budget,
        );

        let geom = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::resolve_target_geometry(scope, selector, opts.humanize))?;

        let trajectory_points = if opts.humanize && !guard.was_fired() {
            self.run_mouse_stroke(geom.x, geom.y, geom.width).await
        } else {
            0
        };

        let prev_nav = self.event_loop.runtime_mut().take_pending_navigation();
        let tag_name = if guard.was_fired() {
            String::new()
        } else {
            self.event_loop.runtime_mut().with_scope(|scope| {
                actions::dispatch_click_sequence(
                    scope,
                    selector,
                    geom.x,
                    geom.y,
                    opts.button.to_dom_code(),
                    opts.click_count,
                )
            })?
        };

        if !guard.was_fired() {
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(60))
                .await;
            self.await_pending_downloads(dispatch_budget).await;
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            if let Some(old) = prev_nav
                && !self.event_loop.runtime_mut().nav_pending()
            {
                self.event_loop.runtime_mut().set_pending_navigation(old);
            }
            return Err(InteractError::WaitTimeout(format!(
                "click event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }
        let navigated = self.event_loop.runtime_mut().nav_pending();
        if !navigated && let Some(old) = prev_nav {
            self.event_loop.runtime_mut().set_pending_navigation(old);
        }

        Ok(ClickResult {
            clicked: true,
            selector: selector.to_string(),
            x: geom.x,
            y: geom.y,
            tag_name,
            trajectory_points,
            duration_ms: started.elapsed().as_millis() as u64,
            navigated,
        })
    }

    /// Type `opts.text` into an `<input>`, `<textarea>`, or `[contenteditable]`
    /// matching `opts.selector` using CMU+Buffalo bigram keystroke timings and
    /// trusted keyboard/input events (compatible with React controlled inputs).
    pub async fn type_text(&mut self, opts: &TypeOptions) -> Result<TypeResult, InteractError> {
        let selector = validate_selector(&opts.selector)?;
        let timeout = validate_timeout_ms(opts.timeout_ms)?;
        if opts.text.len() > MAX_TYPE_TEXT_LEN {
            return Err(InteractError::InvalidOptions(format!(
                "text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"
            )));
        }
        if let Some(wpm) = opts.wpm
            && (!wpm.is_finite() || wpm <= 0.0)
        {
            return Err(InteractError::InvalidOptions(
                "wpm must be a finite positive number".to_string(),
            ));
        }

        let started = Instant::now();
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.await_selector_if_requested(selector, timeout).await?;

        let dispatch_budget = if opts.humanize {
            timeout
                .unwrap_or(ACTION_DISPATCH_DEADLINE)
                .max(Duration::from_secs(3))
        } else {
            timeout.unwrap_or(ACTION_DISPATCH_DEADLINE)
        };
        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            dispatch_budget,
        );

        let geom = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::resolve_target_geometry(scope, selector, opts.humanize))?;

        if opts.humanize && !geom.already_focused && !guard.was_fired() {
            let _ = self.run_mouse_stroke(geom.x, geom.y, geom.width).await;
            if !guard.was_fired() {
                let _ = self.event_loop.runtime_mut().with_scope(|scope| {
                    actions::dispatch_click_sequence(scope, selector, geom.x, geom.y, 0, 1)
                })?;
            }
        }

        let mut value_length = if guard.was_fired() {
            0
        } else {
            self.event_loop
                .runtime_mut()
                .with_scope(|scope| actions::prepare_type_target(scope, selector, opts.clear))?
        };

        let typed_chars = opts.text.chars().count();
        if !guard.was_fired() && typed_chars <= CHAR_BY_CHAR_LIMIT {
            let key_steps = self.event_loop.runtime_mut().with_scope(|scope| {
                actions::plan_keystrokes(scope, &opts.text, opts.wpm, opts.humanize)
            });
            for (idx, (ch, pre_ms, hold_ms)) in key_steps.into_iter().enumerate() {
                if guard.was_fired() {
                    break;
                }
                let wait_ms = pre_ms.saturating_add(hold_ms);
                if wait_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                } else if idx > 0 && idx % 16 == 0 {
                    tokio::task::yield_now().await;
                }
                if guard.was_fired() {
                    break;
                }
                value_length = self
                    .event_loop
                    .runtime_mut()
                    .with_scope(|scope| actions::dispatch_type_char(scope, selector, ch))?;
            }
        } else if !guard.was_fired() {
            for chunk in chunk_str_by_chars(&opts.text, BULK_TYPE_CHUNK_CHARS) {
                if guard.was_fired() {
                    break;
                }
                value_length = self
                    .event_loop
                    .runtime_mut()
                    .with_scope(|scope| actions::dispatch_type_chunk(scope, selector, chunk))?;
                tokio::task::yield_now().await;
            }
        }

        let submitted = if opts.press_enter && !guard.was_fired() {
            self.event_loop
                .runtime_mut()
                .with_scope(|scope| actions::dispatch_enter_and_submit(scope, selector))?
        } else {
            false
        };

        if !guard.was_fired() {
            let _ = self
                .event_loop
                .run_until_idle(Duration::from_millis(60))
                .await;
            self.await_pending_downloads(dispatch_budget).await;
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            return Err(InteractError::WaitTimeout(format!(
                "type_text event handler timed out after {}ms",
                dispatch_budget.as_millis()
            )));
        }

        Ok(TypeResult {
            typed_chars,
            selector: selector.to_string(),
            value_length,
            duration_ms: started.elapsed().as_millis() as u64,
            submitted,
        })
    }

    /// Scroll the window or a target container element (`opts.selector`) with
    /// inertia-curved trusted `wheel` and `scroll` events when `humanize: true`.
    pub async fn scroll(&mut self, opts: &ScrollOptions) -> Result<ScrollResult, InteractError> {
        if !opts.delta_x.is_finite() || !opts.delta_y.is_finite() {
            return Err(InteractError::InvalidOptions(
                "delta_x and delta_y must be finite numbers".to_string(),
            ));
        }
        if opts.to_top && opts.to_bottom {
            return Err(InteractError::InvalidOptions(
                "to_top and to_bottom cannot both be true".to_string(),
            ));
        }
        let selector = match opts.selector.as_deref() {
            Some(s) => Some(validate_selector(s)?),
            None => None,
        };

        let started = Instant::now();
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.pause_ambient_humanize();
        self.event_loop.runtime_mut().drain_cross_tab_events();

        let initial = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::read_scroll_metrics(scope, selector))?;

        let target_dx = opts.delta_x;
        let target_dy = if opts.to_top {
            -initial.scroll_y
        } else if opts.to_bottom {
            initial.max_scroll_y - initial.scroll_y
        } else {
            opts.delta_y
        };

        let steps = self.event_loop.runtime_mut().with_scope(|scope| {
            actions::plan_scroll_steps(scope, target_dx, target_dy, opts.humanize)
        });
        let step_count = steps.len();

        let guard = V8ActionGuard::new(
            self.event_loop.runtime_mut().isolate_handle(),
            ACTION_DISPATCH_DEADLINE,
        );
        for (dx, dy, sleep_ms) in steps {
            if guard.was_fired() {
                break;
            }
            if sleep_ms > 0 {
                tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
            }
            if guard.was_fired() {
                break;
            }
            self.event_loop
                .runtime_mut()
                .with_scope(|scope| actions::dispatch_scroll_step(scope, selector, dx, dy))?;
            if !guard.was_fired() {
                let _ = self
                    .event_loop
                    .run_until_idle(Duration::from_millis(15))
                    .await;
            }
        }
        let timed_out = guard.finish();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        if timed_out {
            return Err(InteractError::WaitTimeout(format!(
                "scroll event handler timed out after {}ms",
                ACTION_DISPATCH_DEADLINE.as_millis()
            )));
        }
        let final_metrics = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::read_scroll_metrics(scope, selector))?;

        Ok(ScrollResult {
            scroll_x: final_metrics.scroll_x,
            scroll_y: final_metrics.scroll_y,
            max_scroll_y: final_metrics.max_scroll_y,
            steps: step_count,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Wait until a CSS `selector`, JS `function`, and/or `network_idle_ms`
    /// predicate is satisfied on the live page without reloading or destroying
    /// the page on timeout.
    pub async fn wait_for(
        &mut self,
        opts: &WaitForOptions,
    ) -> Result<WaitForResult, InteractError> {
        let selector = match opts.selector.as_deref() {
            Some(s) => Some(validate_selector(s)?.to_string()),
            None => None,
        };
        let function = match opts.function.as_deref() {
            Some(f) if f.trim().is_empty() => {
                return Err(InteractError::InvalidOptions(
                    "function must be non-empty".to_string(),
                ));
            }
            Some(f) => Some(f.to_string()),
            None => None,
        };
        if let Some(0) = opts.network_idle_ms {
            return Err(InteractError::InvalidOptions(
                "network_idle_ms must be greater than 0".to_string(),
            ));
        }
        if selector.is_none() && function.is_none() && opts.network_idle_ms.is_none() {
            return Err(InteractError::InvalidOptions(
                "at least one of selector, function, or network_idle_ms must be set".to_string(),
            ));
        }
        let budget = validate_timeout_ms(opts.timeout_ms)?
            .unwrap_or_else(|| Duration::from_millis(DEFAULT_WAIT_FOR_TIMEOUT_MS));

        let spa_opts = SpaWaitOptions {
            wait_for_selector: selector.clone(),
            wait_for_function: function.clone(),
            wait_for_network_idle_ms: opts.network_idle_ms,
            network_idle_max_inflight: opts.network_idle_max_inflight,
        };
        let started = Instant::now();
        self.event_loop.runtime_mut().drain_cross_tab_events();
        let was_terminated = self.event_loop.runtime_mut().is_js_terminated();
        let wait_res = self.wait_for_spa_inner(&spa_opts, budget, true).await;
        if !was_terminated {
            self.event_loop.runtime_mut().set_js_terminated(false);
        }
        wait_res.map_err(|e| {
            let msg = e.to_string();
            let reason = msg
                .split_once('(')
                .and_then(|(_, rest)| rest.strip_suffix(')'))
                .map(str::trim)
                .unwrap_or("condition not met");
            InteractError::WaitTimeout(format!(
                "wait_for timed out after {}ms: {reason}",
                budget.as_millis()
            ))
        })?;
        self.event_loop.runtime_mut().drain_cross_tab_events();

        let mut matched_parts = Vec::new();
        if let Some(s) = selector {
            matched_parts.push(format!("selector '{s}'"));
        }
        if function.is_some() {
            matched_parts.push("function".to_string());
        }
        if let Some(ms) = opts.network_idle_ms {
            matched_parts.push(format!("network_idle({ms}ms)"));
        }
        Ok(WaitForResult {
            matched: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
            reason: matched_parts.join(" + "),
        })
    }

    /// Synchronous native Σ-Λ click helper backing legacy [`Page::human_click`].
    pub(crate) fn click_sync(
        &mut self,
        selector: &str,
    ) -> Result<String, deno_core::error::AnyError> {
        let sel = selector.trim();
        if sel.is_empty() {
            return Ok("element not found".to_string());
        }
        self.pause_ambient_humanize();
        let geom = match self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::resolve_target_geometry(scope, sel, true))
        {
            Ok(g) => g,
            Err(ActionError::NotFound(_)) => return Ok("element not found".to_string()),
            Err(e) => {
                return Err(deno_core::error::AnyError::msg(
                    InteractError::from(e).to_string(),
                ));
            }
        };
        self.event_loop
            .runtime_mut()
            .with_scope(|scope| {
                let steps = actions::plan_mouse_stroke(scope, geom.x, geom.y, geom.width);
                for (px, py, mx, my, _) in steps {
                    actions::dispatch_move_step(scope, px, py, mx, my);
                }
                actions::dispatch_click_sequence(scope, sel, geom.x, geom.y, 0, 1)
            })
            .map(|_| "clicked".to_string())
            .map_err(|e| deno_core::error::AnyError::msg(InteractError::from(e).to_string()))
    }

    /// Synchronous native Σ-Λ type helper backing legacy [`Page::human_type`].
    pub(crate) fn type_sync(
        &mut self,
        selector: &str,
        text: &str,
    ) -> Result<String, deno_core::error::AnyError> {
        let sel = selector.trim();
        if sel.is_empty() {
            return Ok("element not found".to_string());
        }
        self.pause_ambient_humanize();
        match self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| actions::prepare_type_target(scope, sel, false))
        {
            Ok(_) => {}
            Err(ActionError::NotFound(_)) => return Ok("element not found".to_string()),
            Err(e) => {
                return Err(deno_core::error::AnyError::msg(
                    InteractError::from(e).to_string(),
                ));
            }
        }
        if text.len() > MAX_TYPE_TEXT_LEN {
            return Err(deno_core::error::AnyError::msg(format!(
                "text length must not exceed {MAX_TYPE_TEXT_LEN} bytes"
            )));
        }
        let count = text.chars().count();
        if count <= CHAR_BY_CHAR_LIMIT {
            for ch in text.chars() {
                self.event_loop
                    .runtime_mut()
                    .with_scope(|scope| actions::dispatch_type_char(scope, sel, ch))
                    .map_err(|e| {
                        deno_core::error::AnyError::msg(InteractError::from(e).to_string())
                    })?;
            }
        } else {
            for chunk in chunk_str_by_chars(text, BULK_TYPE_CHUNK_CHARS) {
                self.event_loop
                    .runtime_mut()
                    .with_scope(|scope| actions::dispatch_type_chunk(scope, sel, chunk))
                    .map_err(|e| {
                        deno_core::error::AnyError::msg(InteractError::from(e).to_string())
                    })?;
            }
        }
        Ok(format!("typed {count} chars"))
    }
}

fn chunk_str_by_chars(s: &str, max_chars: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars_in_chunk = 0usize;
    for (byte_idx, _) in s.char_indices() {
        if chars_in_chunk == max_chars {
            out.push(&s[start..byte_idx]);
            start = byte_idx;
            chars_in_chunk = 0;
        }
        chars_in_chunk += 1;
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

#[cfg(test)]
#[path = "page_interact_tests.rs"]
mod tests;
