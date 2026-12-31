//! Native stateless Playwright-inspired `Locator`, ABA-proof / navigation-proof
//! [`ElementHandle`], and pure-Rust/V8 DOM inspection & Σ-Λ interaction actions
//! on [`Page`].
//!
//! All selector resolution, text/visibility/layout inspection, handle tracking,
//! and synthetic trusted-event dispatch execute natively in Rust/V8 with ZERO
//! JS `eval`, ZERO `unsafe`, ZERO `v8::Global`, and ZERO JS-visible globals.

mod actions;
pub(crate) mod handle;
pub(crate) mod resolve;

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::page::Page;
use crate::page_frames::{FrameError, FrameTarget};
use crate::page_interact::MouseButton;
use crate::page_interact_advanced::KeyModifier;

/// Maximum number of chained [`LocatorStep`]s accepted in a [`LocatorQuery`].
pub const MAX_LOCATOR_STEPS: usize = 16;

fn default_true() -> bool {
    true
}

fn default_click_count() -> u8 {
    1
}

fn default_repeat() -> u8 {
    1
}

/// One CSS resolution + optional filtering step inside a [`LocatorQuery`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocatorStep {
    pub selector: String,
    #[serde(default)]
    pub nth: Option<i32>,
    #[serde(default)]
    pub has_text: Option<String>,
    #[serde(default)]
    pub visible_only: bool,
}

impl LocatorStep {
    /// Construct a single selector step with default filters.
    pub fn new(selector: impl Into<String>) -> Self {
        Self {
            selector: selector.into(),
            nth: None,
            has_text: None,
            visible_only: false,
        }
    }
}

/// Stateless chained element locator supporting CSS scoping, negative `nth`
/// indexing (`-1` = last), `has_text`, `visible_only`, Playwright-style
/// `strict` mode, and transparent same-origin / cross-origin `frame` targeting.
///
/// Accepts both chained `{ "steps": [...], "strict": ..., "frame": ... }` and
/// flat `{ "selector": "...", "nth": ..., "has_text": ..., "visible_only": ..., "strict": ..., "frame": ... }`
/// JSON representations during deserialization.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct LocatorQuery {
    pub steps: Vec<LocatorStep>,
    #[serde(default)]
    pub strict: bool,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

#[derive(Deserialize)]
struct RawLocatorQuery {
    #[serde(default)]
    steps: Option<Vec<LocatorStep>>,
    #[serde(default)]
    selector: Option<String>,
    #[serde(default)]
    nth: Option<i32>,
    #[serde(default)]
    has_text: Option<String>,
    #[serde(default)]
    visible_only: bool,
    #[serde(default)]
    strict: bool,
    #[serde(default)]
    frame: Option<FrameTarget>,
}

impl<'de> Deserialize<'de> for LocatorQuery {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = RawLocatorQuery::deserialize(deserializer)?;
        let has_flat_filter = raw.nth.is_some() || raw.has_text.is_some() || raw.visible_only;
        let steps = match (raw.steps, raw.selector) {
            (Some(steps), None) => {
                if has_flat_filter {
                    return Err(serde::de::Error::custom(
                        "flat filters (`nth`, `has_text`, `visible_only`) cannot be combined with `steps`",
                    ));
                }
                steps
            }
            (None, Some(selector)) => vec![LocatorStep {
                selector,
                nth: raw.nth,
                has_text: raw.has_text,
                visible_only: raw.visible_only,
            }],
            (Some(steps), Some(selector)) => {
                if !steps.is_empty() {
                    return Err(serde::de::Error::custom(
                        "specify either `steps` or flat `selector`, not both",
                    ));
                }
                vec![LocatorStep {
                    selector,
                    nth: raw.nth,
                    has_text: raw.has_text,
                    visible_only: raw.visible_only,
                }]
            }
            (None, None) => {
                if has_flat_filter {
                    return Err(serde::de::Error::custom("flat filters require `selector`"));
                }
                Vec::new()
            }
        };
        Ok(Self {
            steps,
            strict: raw.strict,
            frame: raw.frame,
        })
    }
}

impl LocatorQuery {
    /// Start a new locator query targeting `selector`.
    pub fn new(selector: impl Into<String>) -> Self {
        Self {
            steps: vec![LocatorStep::new(selector)],
            strict: false,
            frame: None,
        }
    }

    /// Chain a scoped sub-locator evaluated relative to each current match.
    pub fn locator(mut self, selector: impl Into<String>) -> Self {
        self.steps.push(LocatorStep::new(selector));
        self
    }

    /// Select the `index`-th match of the current step (negative indices count
    /// from the end, e.g. `-1` selects the last match).
    pub fn nth(mut self, index: i32) -> Self {
        if let Some(last) = self.steps.last_mut() {
            last.nth = Some(index);
        }
        self
    }

    /// Select the first match (`nth(0)`) of the current step.
    pub fn first(self) -> Self {
        self.nth(0)
    }

    /// Select the last match (`nth(-1)`) of the current step.
    pub fn last(self) -> Self {
        self.nth(-1)
    }

    /// Filter the current step to elements whose visible text contains `text`.
    pub fn has_text(mut self, text: impl Into<String>) -> Self {
        if let Some(last) = self.steps.last_mut() {
            last.has_text = Some(text.into());
        }
        self
    }

    /// Filter the current step to visible elements when `visible_only` is `true`.
    pub fn visible_only(mut self, visible_only: bool) -> Self {
        if let Some(last) = self.steps.last_mut() {
            last.visible_only = visible_only;
        }
        self
    }

    /// Enable or disable Playwright-style strict mode (error when `> 1` matches).
    pub fn strict(mut self, strict: bool) -> Self {
        self.strict = strict;
        self
    }

    /// Scope this locator to a target same-origin or cross-origin `<iframe>`.
    pub fn in_frame(mut self, target: FrameTarget) -> Self {
        self.frame = Some(target);
        self
    }

    /// Validate query shape, step selectors, step depth cap, and optional frame.
    pub fn validate(&self) -> Result<(), LocatorError> {
        if self.steps.is_empty() {
            return Err(LocatorError::InvalidQuery(
                "locator query must contain at least one step".to_string(),
            ));
        }
        if self.steps.len() > MAX_LOCATOR_STEPS {
            return Err(LocatorError::InvalidQuery(format!(
                "locator query must not exceed {MAX_LOCATOR_STEPS} steps"
            )));
        }
        for (idx, step) in self.steps.iter().enumerate() {
            let sel = step.selector.trim();
            if sel.is_empty() {
                return Err(LocatorError::InvalidQuery(format!(
                    "locator step {idx} selector must be non-empty"
                )));
            }
            if crate::css_selectors::parse_selector_list(sel).is_err() {
                return Err(LocatorError::InvalidQuery(format!(
                    "locator step {idx} has invalid CSS selector '{sel}'"
                )));
            }
        }
        if let Some(ref frame) = self.frame {
            frame.validate()?;
        }
        Ok(())
    }

    /// Human-readable description of the chained query for diagnostics.
    pub fn describe(&self) -> String {
        self.steps
            .iter()
            .map(|s| {
                let mut part = s.selector.trim().to_string();
                if s.visible_only {
                    part.push_str("[visible]");
                }
                if let Some(ref t) = s.has_text {
                    part.push_str(&format!("[has_text={t:?}]"));
                }
                if let Some(n) = s.nth {
                    part.push_str(&format!(".nth({n})"));
                }
                part
            })
            .collect::<Vec<_>>()
            .join(" >> ")
    }
}

/// Element bounding rectangle in top-level viewport coordinates (CSS px).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct BoundingBox {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Rich pure-Rust DOM/CSSOM/layout inspection snapshot of one element.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ElementInfo {
    pub tag_name: String,
    pub text: String,
    pub raw_text: String,
    pub html: String,
    pub outer_html: String,
    pub value: Option<String>,
    pub attributes: BTreeMap<String, String>,
    pub visible: bool,
    pub attached: bool,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub bounding_box: Option<BoundingBox>,
}

/// Outcome of [`Page::locator_scroll_into_view`] / [`Page::handle_scroll_into_view`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScrollIntoViewResult {
    pub scrolled: bool,
    pub bounding_box: Option<BoundingBox>,
}

/// Short-lived ABA-proof and navigation-proof reference to a resolved live DOM
/// element backed by private V8 identity stamps (zero `v8::Global`, zero JS
/// visibility).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ElementHandle {
    pub id: u64,
    pub node_id: u32,
    pub doc_epoch: u64,
    #[serde(default)]
    pub frame: Option<FrameTarget>,
}

/// Options for [`Page::locator_click`] and [`Page::handle_click`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocatorClickOptions {
    #[serde(default)]
    pub button: MouseButton,
    #[serde(default = "default_click_count")]
    pub click_count: u8,
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl Default for LocatorClickOptions {
    fn default() -> Self {
        Self {
            button: MouseButton::Left,
            click_count: 1,
            humanize: true,
            timeout_ms: None,
        }
    }
}

/// Options for [`Page::locator_hover`] and [`Page::handle_hover`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocatorHoverOptions {
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl Default for LocatorHoverOptions {
    fn default() -> Self {
        Self {
            humanize: true,
            timeout_ms: None,
        }
    }
}

/// Options for [`Page::locator_type`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LocatorTypeOptions {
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

impl LocatorTypeOptions {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            clear: false,
            press_enter: false,
            humanize: true,
            wpm: None,
            timeout_ms: None,
        }
    }
}

/// Options for [`Page::locator_press`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocatorPressOptions {
    pub key: String,
    #[serde(default)]
    pub modifiers: Vec<KeyModifier>,
    #[serde(default = "default_repeat")]
    pub repeat: u8,
    #[serde(default = "default_true")]
    pub humanize: bool,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl LocatorPressOptions {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            modifiers: Vec::new(),
            repeat: 1,
            humanize: true,
            timeout_ms: None,
        }
    }
}

/// Options for [`Page::locator_select_option`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocatorSelectOptions {
    #[serde(default)]
    pub values: Vec<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub indices: Vec<usize>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl LocatorSelectOptions {
    pub fn by_value(value: impl Into<String>) -> Self {
        Self {
            values: vec![value.into()],
            ..Default::default()
        }
    }

    pub fn by_label(label: impl Into<String>) -> Self {
        Self {
            labels: vec![label.into()],
            ..Default::default()
        }
    }

    pub fn by_index(index: usize) -> Self {
        Self {
            indices: vec![index],
            ..Default::default()
        }
    }
}

/// Target lifecycle/visibility state awaited by [`Page::locator_wait_for`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LocatorWaitState {
    #[default]
    Attached,
    Detached,
    Visible,
    Hidden,
}

/// Options for [`Page::locator_wait_for`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocatorWaitOptions {
    #[serde(default)]
    pub state: LocatorWaitState,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

impl LocatorWaitOptions {
    pub fn attached() -> Self {
        Self {
            state: LocatorWaitState::Attached,
            timeout_ms: None,
        }
    }

    pub fn detached() -> Self {
        Self {
            state: LocatorWaitState::Detached,
            timeout_ms: None,
        }
    }

    pub fn visible() -> Self {
        Self {
            state: LocatorWaitState::Visible,
            timeout_ms: None,
        }
    }

    pub fn hidden() -> Self {
        Self {
            state: LocatorWaitState::Hidden,
            timeout_ms: None,
        }
    }

    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = Some(timeout_ms);
        self
    }
}

/// Typed errors returned by [`Page`] locator and [`ElementHandle`] APIs.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum LocatorError {
    #[error("{0}")]
    InvalidQuery(String),
    #[error("{0}")]
    InvalidOptions(String),
    #[error("{0}")]
    NotFound(String),
    #[error("strict mode violation: locator '{selector}' matched {count} elements")]
    StrictModeViolation { count: usize, selector: String },
    #[error("stale element handle: {0}")]
    StaleElement(String),
    #[error("{0}")]
    WaitTimeout(String),
    #[error("{0}")]
    Frame(#[from] FrameError),
    #[error("{0}")]
    Engine(String),
}

impl Page {
    /// Count all elements matching `query` (returns `0` when none match).
    pub async fn locator_count(&mut self, query: &LocatorQuery) -> Result<usize, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.with_locator_scope(&realm, |scope| {
            resolve::resolve_locator_all(scope, query).map(|v| v.len())
        })?
    }

    /// Inspect full DOM, CSSOM, form-control, and layout metadata of the
    /// element matching `query` (enforcing `strict` mode when enabled).
    pub async fn locator_inspect(
        &mut self,
        query: &LocatorQuery,
    ) -> Result<ElementInfo, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        let offset = realm.viewport_offset();
        self.with_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            Ok(resolve::inspect_element(scope, el, offset))
        })?
    }

    /// Read clean visible text of the element matching `query`.
    pub async fn locator_text(&mut self, query: &LocatorQuery) -> Result<String, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.with_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            Ok(resolve::extract_element_visible_text(scope, el))
        })?
    }

    /// Read an HTML attribute value (`None` if absent) on the element matching
    /// `query`.
    pub async fn locator_get_attribute(
        &mut self,
        query: &LocatorQuery,
        name: &str,
    ) -> Result<Option<String>, LocatorError> {
        query.validate()?;
        let attr = name.trim();
        if attr.is_empty() {
            return Err(LocatorError::InvalidOptions(
                "attribute name must be non-empty".to_string(),
            ));
        }
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.with_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            Ok(resolve::read_element_attribute(scope, el, attr))
        })?
    }

    /// Read the viewport-space [`BoundingBox`] of the element matching `query`,
    /// returning `Ok(None)` when absent, hidden (`display: none`), or zero-sized.
    pub async fn locator_bounding_box(
        &mut self,
        query: &LocatorQuery,
    ) -> Result<Option<BoundingBox>, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        let offset = realm.viewport_offset();
        self.with_locator_scope(&realm, |scope| {
            let Some(el) = resolve::resolve_locator_opt(scope, query)? else {
                return Ok(None);
            };
            Ok(resolve::read_element_bounding_box(scope, el, offset))
        })?
    }

    /// Return `true` iff the element matching `query` exists, is connected,
    /// has visible computed CSS (`display`/`visibility`/`opacity`/`hidden`),
    /// and has positive bounding box area. Returns `Ok(false)` on 0 matches.
    pub async fn locator_is_visible(&mut self, query: &LocatorQuery) -> Result<bool, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        self.with_locator_scope(&realm, |scope| {
            let Some(el) = resolve::resolve_locator_opt(scope, query)? else {
                return Ok(false);
            };
            Ok(resolve::is_element_visible(scope, el))
        })?
    }

    /// Scroll the element matching `query` into the viewport if off-screen.
    pub async fn locator_scroll_into_view(
        &mut self,
        query: &LocatorQuery,
    ) -> Result<ScrollIntoViewResult, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        let offset = realm.viewport_offset();
        self.with_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            Ok(resolve::scroll_element_into_view(scope, el, offset))
        })?
    }

    /// Resolve `query` to a short-lived ABA-proof and navigation-proof
    /// [`ElementHandle`].
    pub async fn locator_resolve_handle(
        &mut self,
        query: &LocatorQuery,
    ) -> Result<ElementHandle, LocatorError> {
        query.validate()?;
        let realm = self.resolve_locator_realm(query.frame.as_ref()).await?;
        let frame = query.frame.clone();
        self.with_locator_scope(&realm, |scope| {
            let el = resolve::resolve_locator_one(scope, query)?;
            handle::mint_element_handle(scope, el, frame)
        })?
    }

    /// Return `true` iff `handle` still satisfies all 4 liveness invariants
    /// (document epoch, live cached wrapper, ABA handle ID, `isConnected`).
    pub async fn handle_is_valid(&mut self, handle: &ElementHandle) -> Result<bool, LocatorError> {
        let realm = match self.resolve_locator_realm(handle.frame.as_ref()).await {
            Ok(r) => r,
            Err(LocatorError::Frame(FrameError::FrameNotFound(_))) => return Ok(false),
            Err(e) => return Err(e),
        };
        match self.with_locator_scope(&realm, |scope| {
            handle::validate_element_handle(scope, handle).is_ok()
        }) {
            Ok(valid) => Ok(valid),
            Err(LocatorError::Frame(FrameError::FrameNotFound(_))) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Inspect full DOM/CSSOM/layout metadata of a live [`ElementHandle`],
    /// returning [`LocatorError::StaleElement`] if detached, replaced, or navigated.
    pub async fn handle_inspect(
        &mut self,
        handle: &ElementHandle,
    ) -> Result<ElementInfo, LocatorError> {
        let realm = self.resolve_locator_realm(handle.frame.as_ref()).await?;
        let offset = realm.viewport_offset();
        self.with_locator_scope(&realm, |scope| {
            let el = handle::validate_element_handle(scope, handle)?;
            Ok(resolve::inspect_element(scope, el, offset))
        })?
    }

    /// Scroll a live [`ElementHandle`] into the viewport if off-screen.
    pub async fn handle_scroll_into_view(
        &mut self,
        handle: &ElementHandle,
    ) -> Result<ScrollIntoViewResult, LocatorError> {
        let realm = self.resolve_locator_realm(handle.frame.as_ref()).await?;
        let offset = realm.viewport_offset();
        self.with_locator_scope(&realm, |scope| {
            let el = handle::validate_element_handle(scope, handle)?;
            Ok(resolve::scroll_element_into_view(scope, el, offset))
        })?
    }
}
