//! Unified same-origin & cross-origin `<iframe>` enumeration, target resolution,
//! and realm dispatch on [`Page`].
//!
//! Unifies BOTH Chromia iframe models transparently behind a single API:
//! - **Same-origin** (`srcdoc`, `about:blank`, and same-origin `http(s)` `src`,
//!   including arbitrarily nested same-origin frames): native child `v8::Context`
//!   realms hosted inside parent's V8 isolate via `iframe_realm::frame_bridge`
//!   (ZERO `v8::Global` strong roots, ZERO JS-visible globals).
//! - **Cross-origin** (distinct scheme/host/port or opaque origin `src`):
//!   isolated [`crate::iframe::ChildIframe`] V8 runtimes in `Page::children`.
//!
//! Tree discovery lives in `page_frames_tree`, evaluation/querying live
//! in `page_frames_eval`, and Σ-Λ interactions live in
//! `page_frames_actions`, keeping `page.rs` strictly untouched (Δ = 0).

use std::time::Duration;

use deno_core::v8;
use serde::{Deserialize, Serialize};

use crate::dom::node::NodeId;
use crate::event_loop::BrowserEventLoop;
use crate::js_runtime::internal_state::PendingNavigation;
use crate::js_runtime::webidl::dom::iframe_realm::frame_bridge::{self, FrameSrcClass};
use crate::page::Page;
use crate::page_frames_tree::{frame_matches_filters, make_frame_id, read_frame_rect};
use crate::page_interact::InteractError;
use crate::stealth::humanize::actions::ActionError;

/// Maximum `selector_chain` length accepted in [`FrameTarget`].
const MAX_SELECTOR_CHAIN_LEN: usize = 16;

/// Bounding rectangle of an `<iframe>` element in its parent viewport (CSS px).
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct FrameRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Live metadata snapshot describing one active `<iframe>` on a [`Page`].
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FrameInfo {
    /// Deterministic identifier (`"frame-<node_id>"`, or `"<parent>.<node_id>"`
    /// for nested frames).
    pub frame_id: String,
    /// Zero-based document-order (DFS pre-order) index in [`Page::list_frames`].
    pub index: usize,
    /// Value of the `name` attribute when non-empty.
    pub name: Option<String>,
    /// Value of the `id` attribute when non-empty.
    pub id_attr: Option<String>,
    /// Live frame URL (`location.href`, `"about:srcdoc"`, or resolved `src`).
    pub url: String,
    /// Raw `src` attribute when non-empty.
    pub src: Option<String>,
    /// `true` for same-origin / `srcdoc` / `about:blank` frames; `false` for
    /// cross-origin frames running in an isolated [`crate::iframe::ChildIframe`] V8 runtime.
    pub same_origin: bool,
    /// Parent frame's `frame_id`, or `None` for top-level iframes.
    pub parent_frame_id: Option<String>,
    /// Number of DOM elements currently inside the frame's document.
    pub element_count: usize,
    /// Bounding rectangle of this `<iframe>` in its parent's viewport.
    pub rect: FrameRect,
}

/// Selector specification identifying a target `<iframe>` on a [`Page`].
///
/// At least one targeting criterion (`frame_id`, `name`, `selector`,
/// `selector_chain`, `url_substring`, or `index`) MUST be specified. When
/// multiple criteria are supplied, all of them must match (AND semantics).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FrameTarget {
    #[serde(default)]
    pub frame_id: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub selector: Option<String>,
    /// CSS selector chain traversing nested iframes in order, e.g.
    /// `["iframe#outer", "iframe#inner"]`.
    #[serde(default)]
    pub selector_chain: Vec<String>,
    #[serde(default)]
    pub url_substring: Option<String>,
    #[serde(default)]
    pub index: Option<usize>,
}

impl FrameTarget {
    /// Target an iframe by its deterministic `frame_id` from [`Page::list_frames`].
    pub fn by_frame_id(frame_id: impl Into<String>) -> Self {
        Self {
            frame_id: Some(frame_id.into()),
            ..Default::default()
        }
    }

    /// Target an iframe by its HTML `name` attribute.
    pub fn by_name(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            ..Default::default()
        }
    }

    /// Target a top-level iframe by CSS selector in the parent document.
    pub fn by_selector(selector: impl Into<String>) -> Self {
        Self {
            selector: Some(selector.into()),
            ..Default::default()
        }
    }

    /// Target a nested iframe by traversing a chain of CSS selectors.
    pub fn by_selector_chain(chain: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            selector_chain: chain.into_iter().map(Into::into).collect(),
            ..Default::default()
        }
    }

    /// Target an iframe whose live URL or `src` contains `substring`.
    pub fn by_url_substring(substring: impl Into<String>) -> Self {
        Self {
            url_substring: Some(substring.into()),
            ..Default::default()
        }
    }

    /// Target an iframe by its zero-based DFS index in [`Page::list_frames`].
    pub fn by_index(index: usize) -> Self {
        Self {
            index: Some(index),
            ..Default::default()
        }
    }

    /// Validate and trim this target specification.
    pub fn normalized(&self) -> Result<Self, FrameError> {
        let trim_opt = |opt: &Option<String>, field: &str| -> Result<Option<String>, FrameError> {
            match opt {
                None => Ok(None),
                Some(raw) => {
                    let s = raw.trim();
                    if s.is_empty() {
                        Err(FrameError::InvalidTarget(format!(
                            "frame.{field} must be a non-empty string"
                        )))
                    } else {
                        Ok(Some(s.to_string()))
                    }
                }
            }
        };

        let frame_id = trim_opt(&self.frame_id, "frame_id")?;
        let name = trim_opt(&self.name, "name")?;
        let selector = trim_opt(&self.selector, "selector")?;
        let url_substring = trim_opt(&self.url_substring, "url_substring")?;

        if self.selector_chain.len() > MAX_SELECTOR_CHAIN_LEN {
            return Err(FrameError::InvalidTarget(format!(
                "frame.selector_chain must not exceed {MAX_SELECTOR_CHAIN_LEN} segments"
            )));
        }
        let mut selector_chain = Vec::with_capacity(self.selector_chain.len());
        for seg in &self.selector_chain {
            let trimmed = seg.trim();
            if trimmed.is_empty() {
                return Err(FrameError::InvalidTarget(
                    "frame.selector_chain entries must be non-empty CSS selectors".to_string(),
                ));
            }
            selector_chain.push(trimmed.to_string());
        }

        if selector.is_some() && !selector_chain.is_empty() {
            return Err(FrameError::InvalidTarget(
                "specify either frame.selector or frame.selector_chain, not both".to_string(),
            ));
        }

        if frame_id.is_none()
            && name.is_none()
            && selector.is_none()
            && selector_chain.is_empty()
            && url_substring.is_none()
            && self.index.is_none()
        {
            return Err(FrameError::InvalidTarget(
                "frame target must specify at least one of frame_id, name, selector, selector_chain, url_substring, or index".to_string(),
            ));
        }

        Ok(Self {
            frame_id,
            name,
            selector,
            selector_chain,
            url_substring,
            index: self.index,
        })
    }

    /// Validate that at least one valid target criterion is set.
    pub fn validate(&self) -> Result<(), FrameError> {
        self.normalized().map(|_| ())
    }

    /// Describe this target concisely for error diagnostics.
    pub(crate) fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(id) = &self.frame_id {
            parts.push(format!("frame_id='{id}'"));
        }
        if let Some(name) = &self.name {
            parts.push(format!("name='{name}'"));
        }
        if let Some(sel) = &self.selector {
            parts.push(format!("selector='{sel}'"));
        }
        if !self.selector_chain.is_empty() {
            parts.push(format!("selector_chain={:?}", self.selector_chain));
        }
        if let Some(sub) = &self.url_substring {
            parts.push(format!("url_substring='{sub}'"));
        }
        if let Some(idx) = self.index {
            parts.push(format!("index={idx}"));
        }
        parts.join(", ")
    }
}

/// Typed errors returned by [`Page`] iframe targeting operations.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum FrameError {
    #[error("{0}")]
    InvalidTarget(String),
    #[error("{0}")]
    FrameNotFound(String),
    #[error("{0}")]
    InvalidOptions(String),
    #[error("{0}")]
    ElementNotFound(String),
    #[error("{0}")]
    WaitTimeout(String),
    #[error("{0}")]
    EvaluateTimeout(String),
    #[error("{0}")]
    Engine(String),
}

impl From<InteractError> for FrameError {
    fn from(err: InteractError) -> Self {
        match err {
            InteractError::InvalidOptions(msg) => Self::InvalidOptions(msg),
            InteractError::ElementNotFound(msg) => Self::ElementNotFound(msg),
            InteractError::WaitTimeout(msg) => Self::WaitTimeout(msg),
            InteractError::Engine(msg) => Self::Engine(msg),
        }
    }
}

impl From<ActionError> for FrameError {
    fn from(err: ActionError) -> Self {
        match err {
            ActionError::InvalidSelector(msg) => Self::InvalidOptions(msg),
            ActionError::NotFound(msg) => Self::ElementNotFound(msg),
            ActionError::Engine(msg) => Self::Engine(msg),
        }
    }
}

/// Internal resolved handle pointing to either a same-origin native child
/// `v8::Context` or an isolated cross-origin [`crate::iframe::ChildIframe`].
#[derive(Debug, Clone)]
pub(crate) enum ResolvedFrame {
    SameOrigin {
        /// Ancestor-to-self `<iframe>` node IDs starting from the top-level document.
        iframe_chain: Vec<u32>,
        offset_x: f64,
        offset_y: f64,
        url: String,
    },
    CrossOrigin {
        child_idx: usize,
        offset_x: f64,
        offset_y: f64,
        url: String,
    },
}

/// RAII guard pushing a frame's URL as the thread-local ES module document URL
/// and restoring the exact prior `DOCUMENT_URL` on drop (nesting-safe).
pub(crate) struct DocUrlGuard {
    prev_url: Option<String>,
}

impl DocUrlGuard {
    pub(crate) fn push(frame_url: &str) -> Self {
        let prev_url = crate::js_runtime::module_loader::current_document_url();
        crate::js_runtime::module_loader::set_document_url(frame_url);
        Self { prev_url }
    }
}

impl Drop for DocUrlGuard {
    fn drop(&mut self) {
        crate::js_runtime::module_loader::set_document_url(self.prev_url.as_deref().unwrap_or(""));
    }
}

impl ResolvedFrame {
    pub(crate) fn viewport_offset(&self) -> (f64, f64) {
        match self {
            Self::SameOrigin {
                offset_x, offset_y, ..
            }
            | Self::CrossOrigin {
                offset_x, offset_y, ..
            } => (*offset_x, *offset_y),
        }
    }

    pub(crate) fn url(&self) -> &str {
        match self {
            Self::SameOrigin { url, .. } | Self::CrossOrigin { url, .. } => url,
        }
    }
}

impl Page {
    /// Enumerate all active `<iframe>` elements on the page synchronously
    /// without invoking blocking network fetches (unmaterialized nested/dynamic
    /// `http(s)` same-origin frames are reported without sync fetch; prefer
    /// [`Self::list_frames_async`] in async callers to prefetch the full tree).
    pub fn list_frames(&mut self) -> Vec<FrameInfo> {
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.discover_frames_sync()
            .into_iter()
            .map(|d| d.info)
            .collect()
    }

    /// Asynchronously prefetch any unmaterialized same-origin `<iframe>` tree
    /// (honoring `frame-src` CSP via the page's async `HttpClient`) and
    /// enumerate all active same-origin and cross-origin `<iframe>` elements.
    pub async fn list_frames_async(&mut self) -> Vec<FrameInfo> {
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();
        self.prefetch_unmaterialized_same_origin_tree().await;
        self.discover_frames_sync()
            .into_iter()
            .map(|d| d.info)
            .collect()
    }

    /// Cancel V8 execution termination on parent and all child isolates.
    pub(crate) fn cancel_all_frame_terminations(&mut self) {
        self.event_loop.runtime_mut().cancel_terminate_execution();
        for child in &mut self.children {
            child.event_loop.runtime_mut().cancel_terminate_execution();
        }
    }

    /// Resolve a [`FrameTarget`] to a concrete [`ResolvedFrame`] across both
    /// same-origin native realms and cross-origin [`crate::iframe::ChildIframe`] runtimes.
    pub(crate) async fn resolve_frame_async(
        &mut self,
        target: &FrameTarget,
    ) -> Result<ResolvedFrame, FrameError> {
        let norm = target.normalized()?;
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();

        if norm.selector.is_some() || !norm.selector_chain.is_empty() {
            let chain: Vec<String> = if let Some(ref s) = norm.selector {
                vec![s.clone()]
            } else {
                norm.selector_chain.clone()
            };
            let mut cur_doc_id = NodeId::DOCUMENT.to_raw();
            let mut cur_iframe_chain: Vec<u32> = Vec::new();
            let mut offset = (0.0_f64, 0.0_f64);
            let mut parent_fid: Option<String> = None;
            let mut final_fid = String::new();
            let mut final_cls: Option<FrameSrcClass> = None;

            for (idx, sel) in chain.iter().enumerate() {
                let is_last = idx + 1 == chain.len();
                let (nid, rect, cls) = self.event_loop.runtime_mut().with_scope(|scope| {
                    frame_bridge::with_same_origin_chain(scope, &cur_iframe_chain, |cs| {
                        let nid = frame_bridge::query_iframe_in_doc(cs, cur_doc_id, sel)
                            .map_err(FrameError::InvalidTarget)?;
                        let Some(nid) = nid else {
                            return Err(FrameError::FrameNotFound(format!(
                                "no iframe matched selector '{sel}' in {}",
                                parent_fid.as_deref().unwrap_or("main document")
                            )));
                        };
                        let rect = read_frame_rect(cs, nid);
                        let cls = frame_bridge::classify_iframe_node(cs, nid).ok_or_else(|| {
                            FrameError::FrameNotFound(format!(
                                "iframe '{sel}' could not be classified"
                            ))
                        })?;
                        Ok((nid, rect, cls))
                    })
                    .unwrap_or_else(|| {
                        Err(FrameError::FrameNotFound(format!(
                            "parent frame detached while resolving '{sel}'"
                        )))
                    })
                })?;

                offset = (offset.0 + rect.x, offset.1 + rect.y);
                let fid = make_frame_id(parent_fid.as_deref(), nid);
                if !is_last {
                    if !cls.is_same_origin() {
                        return Err(FrameError::FrameNotFound(format!(
                            "cannot traverse nested selector_chain through cross-origin frame '{sel}'"
                        )));
                    }
                    cur_doc_id = self
                        .ensure_same_origin_materialized_async(&cur_iframe_chain, nid, &cls)
                        .await?;
                    cur_iframe_chain.push(nid);
                    parent_fid = Some(fid);
                } else {
                    cur_iframe_chain.push(nid);
                    final_fid = fid;
                    final_cls = Some(cls);
                }
            }

            let cls = final_cls
                .ok_or_else(|| FrameError::FrameNotFound("empty selector chain".to_string()))?;
            let resolved = self
                .finalize_resolved(cur_iframe_chain, offset, &cls)
                .await?;
            if norm.frame_id.is_some()
                || norm.name.is_some()
                || norm.url_substring.is_some()
                || norm.index.is_some()
            {
                self.prefetch_unmaterialized_same_origin_tree().await;
                let frames = self.discover_frames_sync();
                let found = frames
                    .iter()
                    .find(|d| d.info.frame_id == final_fid)
                    .filter(|d| frame_matches_filters(&d.info, &norm));
                if found.is_none() {
                    return Err(FrameError::FrameNotFound(format!(
                        "frame not found matching {}",
                        norm.describe()
                    )));
                }
            }
            return Ok(resolved);
        }

        self.prefetch_unmaterialized_same_origin_tree().await;
        let frames = self.discover_frames_sync();
        let Some(matched) = frames
            .into_iter()
            .find(|d| frame_matches_filters(&d.info, &norm))
        else {
            return Err(FrameError::FrameNotFound(format!(
                "frame not found matching {}",
                norm.describe()
            )));
        };
        self.finalize_resolved(
            matched.iframe_chain,
            (matched.offset_x, matched.offset_y),
            &matched.src_class,
        )
        .await
    }

    async fn finalize_resolved(
        &mut self,
        iframe_chain: Vec<u32>,
        offset: (f64, f64),
        cls: &FrameSrcClass,
    ) -> Result<ResolvedFrame, FrameError> {
        let (&node_id, parent_chain) = iframe_chain
            .split_last()
            .ok_or_else(|| FrameError::FrameNotFound("empty frame chain".to_string()))?;
        if cls.is_same_origin() {
            let _ = self
                .ensure_same_origin_materialized_async(parent_chain, node_id, cls)
                .await?;
            let live_url = self
                .event_loop
                .runtime_mut()
                .with_scope(|scope| {
                    frame_bridge::with_same_origin_chain(scope, &iframe_chain, |cs| {
                        frame_bridge::read_live_href(cs)
                    })
                })
                .unwrap_or_else(|| cls.resolved_url().to_string());
            Ok(ResolvedFrame::SameOrigin {
                iframe_chain,
                offset_x: offset.0,
                offset_y: offset.1,
                url: live_url,
            })
        } else {
            let child_idx = self
                .ensure_cross_origin_child_idx(node_id, cls.resolved_url())
                .await?;
            let live_url = self.children[child_idx]
                .event_loop
                .runtime_mut()
                .with_scope(frame_bridge::read_live_href);
            let url = if !live_url.is_empty() && live_url != "about:blank" {
                live_url
            } else {
                self.children[child_idx].url.clone()
            };
            Ok(ResolvedFrame::CrossOrigin {
                child_idx,
                offset_x: offset.0,
                offset_y: offset.1,
                url,
            })
        }
    }

    /// Execute closure `f` inside `resolved`'s live V8 context with
    /// thread-local `DOCUMENT_URL` bound to `resolved.url()` for the duration.
    pub(crate) fn with_frame_scope<R>(
        &mut self,
        resolved: &ResolvedFrame,
        f: impl FnOnce(&mut v8::PinScope<'_, '_>) -> R,
    ) -> Result<R, FrameError> {
        let _url_guard = DocUrlGuard::push(resolved.url());
        match resolved {
            ResolvedFrame::SameOrigin { iframe_chain, .. } => self
                .event_loop
                .runtime_mut()
                .with_scope(|scope| frame_bridge::with_same_origin_chain(scope, iframe_chain, f))
                .ok_or_else(|| {
                    FrameError::FrameNotFound(format!(
                        "same-origin frame chain {:?} is no longer attached",
                        iframe_chain
                    ))
                }),
            ResolvedFrame::CrossOrigin { child_idx, .. } => {
                let child = self.children.get_mut(*child_idx).ok_or_else(|| {
                    FrameError::FrameNotFound("cross-origin frame no longer exists".to_string())
                })?;
                Ok(child.event_loop.runtime_mut().with_scope(f))
            }
        }
    }

    pub(crate) fn frame_isolate_handle(&mut self, resolved: &ResolvedFrame) -> v8::IsolateHandle {
        match resolved {
            ResolvedFrame::SameOrigin { .. } => self.event_loop.runtime_mut().isolate_handle(),
            ResolvedFrame::CrossOrigin { child_idx, .. } => self.children[*child_idx]
                .event_loop
                .runtime_mut()
                .isolate_handle(),
        }
    }

    pub(crate) fn cancel_frame_terminate(&mut self, resolved: &ResolvedFrame) {
        match resolved {
            ResolvedFrame::SameOrigin { .. } => {
                self.event_loop.runtime_mut().cancel_terminate_execution();
            }
            ResolvedFrame::CrossOrigin { child_idx, .. } => {
                if let Some(child) = self.children.get_mut(*child_idx) {
                    child.event_loop.runtime_mut().cancel_terminate_execution();
                }
            }
        }
    }

    /// The event loop that `frame` runs in, or the page itself for `None`, and
    /// the way from there to the frame if they share their scripts.
    pub(crate) fn event_loop_of<'a>(
        &mut self,
        frame: Option<&'a ResolvedFrame>,
    ) -> Option<(&mut BrowserEventLoop, &'a [u32])> {
        match frame {
            None => Some((&mut self.event_loop, &[])),
            Some(ResolvedFrame::SameOrigin { iframe_chain, .. }) => {
                Some((&mut self.event_loop, iframe_chain))
            }
            Some(ResolvedFrame::CrossOrigin { child_idx, .. }) => {
                let child = self.children.get_mut(*child_idx)?;
                Some((&mut child.event_loop, &[]))
            }
        }
    }

    pub(crate) async fn pump_frame_event_loop(&mut self, resolved: &ResolvedFrame, step: Duration) {
        let _url_guard = DocUrlGuard::push(resolved.url());
        match resolved {
            ResolvedFrame::SameOrigin { .. } => {
                if let Err(e) = self.event_loop.run_until_idle(step).await {
                    tracing::debug!(error = %e, "same-origin frame event loop error");
                }
                self.event_loop.runtime_mut().drain_cross_tab_events();
            }
            ResolvedFrame::CrossOrigin { child_idx, .. } => {
                if let Some(child) = self.children.get_mut(*child_idx)
                    && let Err(e) = child.event_loop.run_until_idle(step).await
                {
                    tracing::debug!(error = %e, "cross-origin frame event loop error");
                }
            }
        }
    }

    pub(crate) fn take_frame_pending_nav(
        &mut self,
        resolved: &ResolvedFrame,
    ) -> Option<PendingNavigation> {
        match resolved {
            ResolvedFrame::SameOrigin { .. } => {
                self.event_loop.runtime_mut().take_pending_navigation()
            }
            ResolvedFrame::CrossOrigin { child_idx, .. } => self
                .children
                .get_mut(*child_idx)
                .and_then(|c| c.event_loop.runtime_mut().take_pending_navigation()),
        }
    }

    pub(crate) fn frame_nav_pending(&mut self, resolved: &ResolvedFrame) -> bool {
        match resolved {
            ResolvedFrame::SameOrigin { .. } => self.event_loop.runtime_mut().nav_pending(),
            ResolvedFrame::CrossOrigin { child_idx, .. } => self
                .children
                .get_mut(*child_idx)
                .is_some_and(|c| c.event_loop.runtime_mut().nav_pending()),
        }
    }

    pub(crate) fn set_frame_pending_nav(
        &mut self,
        resolved: &ResolvedFrame,
        nav: PendingNavigation,
    ) {
        match resolved {
            ResolvedFrame::SameOrigin { .. } => {
                self.event_loop.runtime_mut().set_pending_navigation(nav);
            }
            ResolvedFrame::CrossOrigin { child_idx, .. } => {
                if let Some(c) = self.children.get_mut(*child_idx) {
                    c.event_loop.runtime_mut().set_pending_navigation(nav);
                }
            }
        }
    }
}
