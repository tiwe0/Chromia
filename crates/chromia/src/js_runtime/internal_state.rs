//! Pure-Rust per-page internal runtime state stored in deno_core's `OpState`.
//!
//! Replaces all legacy JS-visible host bags and globals (`globalThis._chromia`,
//! `window.__scriptErrors`, `window.__cookieWrites`, `globalThis.__jsCookies`,
//! `globalThis.__keepLongTimersRefed`, `globalThis.__bo_input_events`, etc.)
//! so production and debug builds alike leave **zero** non-standard properties
//! on `globalThis` / `window`.
//!
//! Safety & GC invariants:
//! - Pure Rust POD types only (`0` V8 handles, `0` `v8::Global` cycles, `0` `unsafe`).
//! - All history buffers are strictly bounded (`VecDeque` with front eviction)
//!   so long-lived tabs never grow memory unboundedly.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use deno_core::{JsRuntime, OpState, v8};
use serde::{Deserialize, Serialize};

/// WHATWG HTML §7.2.5.1 transient user activation validity window (`5` seconds).
pub const USER_ACTIVATION_TRANSIENT_WINDOW: Duration = Duration::from_secs(5);

/// Maximum retained script error strings per page.
pub const MAX_INTERNAL_SCRIPT_ERRORS: usize = 512;
/// Maximum retained fetch/XHR log entries per page.
pub const MAX_INTERNAL_FETCH_LOG: usize = 512;
/// Maximum retained `document.cookie` write records per page.
pub const MAX_INTERNAL_COOKIE_WRITES: usize = 256;
/// Maximum retained performance resource timing entries per page.
pub const MAX_INTERNAL_PERF_ENTRIES: usize = 512;
/// Maximum retained CSP violation entries per page.
pub const MAX_INTERNAL_CSP_VIOLATIONS: usize = 256;

/// Single `fetch()` or `XMLHttpRequest` record captured natively in Rust.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InternalFetchLogEntry {
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub ok: Option<bool>,
    pub has_body: bool,
    pub duration_ms: Option<f64>,
    pub error: Option<String>,
    /// `"fetch"` or `"xhr"`.
    pub source: String,
    /// Optional lower-cased response headers captured for challenge/solver inspection.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub response_headers: HashMap<String, String>,
}

/// Single `document.cookie = ...` assignment record (never logs `GET document.cookie`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CookieWriteEntry {
    pub value: String,
    pub url: String,
}

/// Pending JS-requested navigation (`location.href`, `assign`, `replace`, `reload`,
/// form submission, or `<meta http-equiv="refresh">`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingNavigation {
    pub url: String,
    pub kind: String,
    #[serde(default = "default_nav_method")]
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
}

fn default_nav_method() -> String {
    "GET".to_string()
}

impl PendingNavigation {
    pub fn assign(url: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            kind: kind.into(),
            method: "GET".to_string(),
            body: None,
            content_type: None,
        }
    }

    pub fn form_submit(
        url: impl Into<String>,
        method: impl Into<String>,
        body: Option<String>,
        content_type: Option<String>,
    ) -> Self {
        Self {
            url: url.into(),
            kind: "form".to_string(),
            method: method.into(),
            body,
            content_type,
        }
    }
}

/// Performance resource timing record captured natively for `PerformanceObserver`
/// / `performance.getEntriesByType('resource')`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PerfResourceEntry {
    pub url: String,
    pub entry_type: String,
    pub start_time: f64,
    pub duration: f64,
    pub size: f64,
}

/// Content Security Policy violation record captured natively in Rust.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CspViolationEntry {
    pub blocked_uri: String,
    pub violated_directive: String,
    pub effective_directive: String,
    pub original_policy: String,
    pub source_file: String,
    pub line_number: u32,
    pub column_number: u32,
    pub status_code: u16,
    pub disposition: String,
}

/// Per-page pure-Rust internal state stored in deno_core's `OpState`.
#[derive(Debug, Clone)]
pub struct InternalPageState {
    pub script_errors: VecDeque<String>,
    /// Whether an error of a script was not caught, or written to the console as
    /// frameworks do with those that they catch.
    pub has_failed: bool,
    pub fetch_log: VecDeque<InternalFetchLogEntry>,
    pub cookie_writes: VecDeque<CookieWriteEntry>,
    /// JS-visible (`!HttpOnly`) document cookies mirrored from the Rust jar
    /// and updated synchronously on `document.cookie = ...`.
    /// Stored in a `BTreeMap` for deterministic `document.cookie` formatting.
    pub js_cookies: BTreeMap<String, String>,
    pub document_ready_state: String,
    /// Whether the document has fired `load`.
    pub is_loaded: bool,
    pub pending_navigation: Option<PendingNavigation>,
    pub pending_scripts: usize,
    pub perf_resource_entries: VecDeque<PerfResourceEntry>,
    pub csp_violations: VecDeque<CspViolationEntry>,
    pub keep_long_timers_refed: bool,
    /// Set to `true` whenever a `V8DeadlineWatcher` actually fired
    /// `terminate_execution()` on this isolate so callers avoid resuming
    /// corrupted mid-render React/JS execution contexts.
    pub js_terminated: bool,
    /// Sticky HTML5 user activation (`navigator.userActivation.hasBeenActive`).
    pub has_been_user_active: bool,
    /// Timestamp of the most recent trusted user gesture for the 5-second
    /// transient activation window (`navigator.userActivation.isActive`).
    pub last_user_activation: Option<Instant>,
}

impl Default for InternalPageState {
    fn default() -> Self {
        Self {
            script_errors: VecDeque::new(),
            has_failed: false,
            fetch_log: VecDeque::new(),
            cookie_writes: VecDeque::new(),
            js_cookies: BTreeMap::new(),
            document_ready_state: "loading".to_string(),
            is_loaded: false,
            pending_navigation: None,
            pending_scripts: 0,
            perf_resource_entries: VecDeque::new(),
            csp_violations: VecDeque::new(),
            keep_long_timers_refed: false,
            js_terminated: false,
            has_been_user_active: false,
            last_user_activation: None,
        }
    }
}

impl InternalPageState {
    /// Clear all per-document buffers and flags for warm isolate reuse.
    pub fn reset_for_reuse(&mut self) {
        self.script_errors.clear();
        self.has_failed = false;
        self.fetch_log.clear();
        self.cookie_writes.clear();
        self.js_cookies.clear();
        self.document_ready_state = "loading".to_string();
        self.is_loaded = false;
        self.pending_navigation = None;
        self.pending_scripts = 0;
        self.perf_resource_entries.clear();
        self.csp_violations.clear();
        self.keep_long_timers_refed = false;
        self.js_terminated = false;
        self.has_been_user_active = false;
        self.last_user_activation = None;
    }

    /// Record a trusted user gesture (sets sticky + refreshes 5s transient activation).
    pub fn record_user_activation(&mut self) {
        self.has_been_user_active = true;
        self.last_user_activation = Some(Instant::now());
    }

    /// Returns `true` if a trusted user gesture occurred within the 5-second
    /// HTML5 transient activation window.
    pub fn is_user_activation_active(&self) -> bool {
        self.last_user_activation
            .is_some_and(|t| t.elapsed() < USER_ACTIVATION_TRANSIENT_WINDOW)
    }

    /// Returns `true` if the document has ever received a trusted user gesture.
    pub fn has_been_user_active(&self) -> bool {
        self.has_been_user_active
    }

    pub fn push_script_error(&mut self, msg: String) {
        self.has_failed = true;
        if msg.is_empty() {
            return;
        }
        if self.script_errors.len() >= MAX_INTERNAL_SCRIPT_ERRORS {
            self.script_errors.pop_front();
        }
        self.script_errors.push_back(msg);
    }

    pub fn push_fetch_log(&mut self, entry: InternalFetchLogEntry) {
        if self.fetch_log.len() >= MAX_INTERNAL_FETCH_LOG {
            self.fetch_log.pop_front();
        }
        self.fetch_log.push_back(entry);
    }

    pub fn push_cookie_write(&mut self, value: String, url: String) {
        if self.cookie_writes.len() >= MAX_INTERNAL_COOKIE_WRITES {
            self.cookie_writes.pop_front();
        }
        self.cookie_writes
            .push_back(CookieWriteEntry { value, url });
    }

    pub fn push_perf_resource_entry(&mut self, entry: PerfResourceEntry) {
        if self.perf_resource_entries.len() >= MAX_INTERNAL_PERF_ENTRIES {
            self.perf_resource_entries.pop_front();
        }
        self.perf_resource_entries.push_back(entry);
    }

    pub fn push_csp_violation(&mut self, entry: CspViolationEntry) {
        if self.csp_violations.len() >= MAX_INTERNAL_CSP_VIOLATIONS {
            self.csp_violations.pop_front();
        }
        self.csp_violations.push_back(entry);
    }

    pub fn drain_csp_violations(&mut self) -> Vec<CspViolationEntry> {
        self.csp_violations.drain(..).collect()
    }

    pub fn format_js_cookies(&self) -> String {
        let mut out = String::new();
        for (i, (k, v)) in self.js_cookies.iter().enumerate() {
            if i > 0 {
                out.push_str("; ");
            }
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
        out
    }

    pub fn merge_js_cookies_str(&mut self, cookie_str: &str) {
        for pair in cookie_str.split(';') {
            let Some((raw_k, raw_v)) = pair.split_once('=') else {
                continue;
            };
            let k = raw_k.trim();
            let v = raw_v.trim();
            if !k.is_empty() {
                self.js_cookies.insert(k.to_string(), v.to_string());
            }
        }
    }

    pub fn replace_js_cookies(&mut self, cookies: HashMap<String, String>) {
        self.js_cookies.clear();
        for (k, v) in cookies {
            if !k.is_empty() {
                self.js_cookies.insert(k, v);
            }
        }
    }

    pub fn adjust_pending_scripts(&mut self, delta: i32) -> usize {
        if delta >= 0 {
            self.pending_scripts = self.pending_scripts.saturating_add(delta as usize);
        } else {
            self.pending_scripts = self
                .pending_scripts
                .saturating_sub(delta.unsigned_abs() as usize);
        }
        self.pending_scripts
    }

    /// Harvest lower-cased `x-kpsdk-*` headers from recorded fetch/XHR responses.
    pub fn harvest_kpsdk_headers(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for entry in &self.fetch_log {
            for (k, v) in &entry.response_headers {
                if k.starts_with("x-kpsdk") {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        out
    }
}

// ============================================================================
// OpState & PinScope Convenience Accessors (zero locks held across JS calls)
// ============================================================================

/// Read `InternalPageState` from an `OpState` cell without cloning the whole state.
pub fn with_op_state<R>(
    op_state: &Rc<RefCell<OpState>>,
    f: impl FnOnce(&InternalPageState) -> R,
) -> Option<R> {
    let borrowed = op_state.borrow();
    let state = borrowed.try_borrow::<InternalPageState>()?;
    Some(f(state))
}

/// Mutate `InternalPageState` in an `OpState` cell, lazily inserting defaults if absent.
pub fn with_op_state_mut<R>(
    op_state: &Rc<RefCell<OpState>>,
    f: impl FnOnce(&mut InternalPageState) -> R,
) -> R {
    let mut borrowed = op_state.borrow_mut();
    if !borrowed.has::<InternalPageState>() {
        borrowed.put(InternalPageState::default());
    }
    let state = borrowed.borrow_mut::<InternalPageState>();
    f(state)
}

/// Read `InternalPageState` from the active V8 isolate's `OpState`.
pub fn with_internal_state<R>(
    scope: &v8::PinScope,
    f: impl FnOnce(&InternalPageState) -> R,
) -> Option<R> {
    let op_state = JsRuntime::op_state_from(scope);
    with_op_state(&op_state, f)
}

/// Mutate `InternalPageState` from the active V8 isolate's `OpState`.
pub fn with_internal_state_mut<R>(
    scope: &v8::PinScope,
    f: impl FnOnce(&mut InternalPageState) -> R,
) -> R {
    let op_state = JsRuntime::op_state_from(scope);
    with_op_state_mut(&op_state, f)
}

pub fn push_script_error(scope: &v8::PinScope, msg: impl Into<String>) {
    with_internal_state_mut(scope, |s| s.push_script_error(msg.into()));
}

pub fn push_fetch_log(scope: &v8::PinScope, entry: InternalFetchLogEntry) {
    with_internal_state_mut(scope, |s| s.push_fetch_log(entry));
}

pub fn push_cookie_write(scope: &v8::PinScope, value: impl Into<String>, url: impl Into<String>) {
    with_internal_state_mut(scope, |s| s.push_cookie_write(value.into(), url.into()));
}

pub fn format_js_cookies(scope: &v8::PinScope) -> String {
    with_internal_state(scope, InternalPageState::format_js_cookies).unwrap_or_default()
}

pub fn set_js_cookie(scope: &v8::PinScope, name: impl Into<String>, value: impl Into<String>) {
    let name = name.into();
    if !name.is_empty() {
        with_internal_state_mut(scope, |s| {
            s.js_cookies.insert(name, value.into());
        });
    }
}

pub fn delete_js_cookie(scope: &v8::PinScope, name: &str) {
    with_internal_state_mut(scope, |s| {
        s.js_cookies.remove(name);
    });
}

pub fn merge_js_cookies_str(scope: &v8::PinScope, cookie_str: &str) {
    with_internal_state_mut(scope, |s| s.merge_js_cookies_str(cookie_str));
}

pub fn document_ready_state(scope: &v8::PinScope) -> String {
    with_internal_state(scope, |s| s.document_ready_state.clone())
        .unwrap_or_else(|| "loading".to_string())
}

pub fn set_document_ready_state(scope: &v8::PinScope, state: impl Into<String>) {
    with_internal_state_mut(scope, |s| s.document_ready_state = state.into());
}

pub fn set_pending_navigation(scope: &v8::PinScope, nav: PendingNavigation) {
    with_internal_state_mut(scope, |s| s.pending_navigation = Some(nav));
}

pub fn clear_pending_navigation(scope: &v8::PinScope) {
    with_internal_state_mut(scope, |s| s.pending_navigation = None);
}

pub fn take_pending_navigation(scope: &v8::PinScope) -> Option<PendingNavigation> {
    with_internal_state_mut(scope, |s| s.pending_navigation.take())
}

pub fn pending_scripts(scope: &v8::PinScope) -> usize {
    with_internal_state(scope, |s| s.pending_scripts).unwrap_or(0)
}

pub fn adjust_pending_scripts(scope: &v8::PinScope, delta: i32) -> usize {
    with_internal_state_mut(scope, |s| s.adjust_pending_scripts(delta))
}

pub fn set_pending_scripts(scope: &v8::PinScope, count: usize) {
    with_internal_state_mut(scope, |s| s.pending_scripts = count);
}

pub fn push_perf_resource_entry(scope: &v8::PinScope, entry: PerfResourceEntry) {
    with_internal_state_mut(scope, |s| s.push_perf_resource_entry(entry));
}

pub fn snapshot_perf_resource_entries(scope: &v8::PinScope) -> Vec<PerfResourceEntry> {
    with_internal_state(scope, |s| s.perf_resource_entries.iter().cloned().collect())
        .unwrap_or_default()
}

pub fn clear_perf_resource_entries(scope: &v8::PinScope) {
    with_internal_state_mut(scope, |s| s.perf_resource_entries.clear());
}

pub fn push_csp_violation(scope: &v8::PinScope, entry: CspViolationEntry) {
    with_internal_state_mut(scope, |s| s.push_csp_violation(entry));
}

pub fn drain_csp_violations(scope: &v8::PinScope) -> Vec<CspViolationEntry> {
    with_internal_state_mut(scope, InternalPageState::drain_csp_violations)
}

pub fn keep_long_timers_refed(scope: &v8::PinScope) -> bool {
    with_internal_state(scope, |s| s.keep_long_timers_refed).unwrap_or(false)
}

pub fn set_keep_long_timers_refed(scope: &v8::PinScope, keep: bool) {
    with_internal_state_mut(scope, |s| s.keep_long_timers_refed = keep);
}

pub fn is_js_terminated(scope: &v8::PinScope) -> bool {
    with_internal_state(scope, |s| s.js_terminated).unwrap_or(false)
}

pub fn set_js_terminated(scope: &v8::PinScope, terminated: bool) {
    with_internal_state_mut(scope, |s| s.js_terminated = terminated);
}

/// Record a trusted user activation gesture on the active page's `InternalPageState`.
pub fn record_user_activation(scope: &v8::PinScope) {
    with_internal_state_mut(scope, InternalPageState::record_user_activation);
}

/// Returns `true` when HTML5 transient user activation is active (< 5s since gesture).
pub fn is_user_activation_active(scope: &v8::PinScope) -> bool {
    with_internal_state(scope, InternalPageState::is_user_activation_active).unwrap_or(false)
}

/// Whether the document has fired `load`.
pub(crate) fn is_loaded(scope: &v8::PinScope) -> bool {
    with_internal_state(scope, |state| state.is_loaded).unwrap_or(false)
}

/// The document has fired `load`.
pub(crate) fn set_loaded(scope: &v8::PinScope) {
    with_internal_state_mut(scope, |state| state.is_loaded = true);
}

/// Returns `true` when HTML5 sticky user activation has been triggered on this document.
pub fn has_been_user_active(scope: &v8::PinScope) -> bool {
    with_internal_state(scope, InternalPageState::has_been_user_active).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_buffers_and_reset_work_cleanly() {
        let mut st = InternalPageState::default();
        for i in 0..(MAX_INTERNAL_SCRIPT_ERRORS + 10) {
            st.push_script_error(format!("err-{i}"));
        }
        assert_eq!(st.script_errors.len(), MAX_INTERNAL_SCRIPT_ERRORS);
        assert_eq!(st.script_errors.front().map(String::as_str), Some("err-10"));

        for i in 0..(MAX_INTERNAL_COOKIE_WRITES + 5) {
            st.push_cookie_write(format!("k={i}"), "https://example.com/".to_string());
        }
        assert_eq!(st.cookie_writes.len(), MAX_INTERNAL_COOKIE_WRITES);

        st.merge_js_cookies_str("b=2; a=1");
        assert_eq!(st.format_js_cookies(), "a=1; b=2");
        assert_eq!(st.adjust_pending_scripts(2), 2);
        assert_eq!(st.adjust_pending_scripts(-5), 0);

        st.js_terminated = true;
        st.keep_long_timers_refed = true;
        st.document_ready_state = "complete".to_string();
        st.pending_navigation = Some(PendingNavigation::assign("https://example.com/2", "assign"));
        assert!(!st.has_been_user_active());
        assert!(!st.is_user_activation_active());
        st.record_user_activation();
        assert!(st.has_been_user_active());
        assert!(st.is_user_activation_active());

        st.reset_for_reuse();
        assert!(st.script_errors.is_empty());
        assert!(st.cookie_writes.is_empty());
        assert!(st.js_cookies.is_empty());
        assert_eq!(st.document_ready_state, "loading");
        assert!(st.pending_navigation.is_none());
        assert_eq!(st.pending_scripts, 0);
        assert!(!st.keep_long_timers_refed);
        assert!(!st.js_terminated);
        assert!(!st.has_been_user_active());
        assert!(!st.is_user_activation_active());
    }
}
