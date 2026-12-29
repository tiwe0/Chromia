//! SPA hydration helpers: explicit post-navigation wait primitives
//! ([`SpaWaitOptions`] / [`Page::wait_for_spa`]), multi-module ES script
//! evaluation, and `document.currentScript` lifecycle wiring.

use crate::event_loop::BrowserEventLoop;
use crate::page::Page;
use crate::page_persistence::V8DeadlineWatcher;
use crate::script_runner::{self, ScriptInfo};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// Default wall-clock budget for [`Page::wait_for_spa`] when the caller did not
/// supply an explicit navigation budget.
pub const DEFAULT_SPA_WAIT_BUDGET: Duration = Duration::from_secs(15);

/// Explicit post-navigation wait conditions for client-rendered SPAs.
///
/// When passed to [`Page::navigate_with_client_state_budget_and_wait`] or
/// [`Page::wait_for_spa`], all specified (`Some`) conditions must be satisfied
/// before waiting completes.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SpaWaitOptions {
    /// Wait until `document.querySelector(selector) !== null`.
    #[serde(default)]
    pub wait_for_selector: Option<String>,
    /// Wait until evaluating this JS expression (or zero-arg function) returns
    /// a truthy value.
    #[serde(default)]
    pub wait_for_function: Option<String>,
    /// Wait until in-flight Rust network requests (`fetch`, sync scripts, XHR,
    /// ES module loads) AND JS pending dynamic scripts/modules remain zero
    /// continuously for at least this many milliseconds.
    #[serde(default)]
    pub wait_for_network_idle_ms: Option<u64>,
}

impl SpaWaitOptions {
    /// Returns `true` when no wait condition is configured.
    pub fn is_empty(&self) -> bool {
        self.wait_for_selector.is_none()
            && self.wait_for_function.is_none()
            && self.wait_for_network_idle_ms.is_none()
    }

    /// Returns `true` when an explicit DOM/JS readiness predicate (`selector`
    /// or `function`) is configured, meaning budget expiry MUST return a
    /// timeout error.
    pub(crate) fn has_explicit_predicate(&self) -> bool {
        self.wait_for_selector.is_some() || self.wait_for_function.is_some()
    }
}

/// Set or clear `document.currentScript` natively on `event_loop` via
/// `BrowserJsRuntime::set_current_script_node` (zero JS globals on `globalThis`).
///
/// Per HTML §4.12.1.1, classic `<script>` execution sets `currentScript` to
/// the running element wrapper and clears it back to `null` immediately
/// afterwards; `<script type="module">` keeps `currentScript === null`.
pub(crate) fn set_current_script(event_loop: &mut BrowserEventLoop, node_id: Option<u32>) {
    event_loop.runtime_mut().set_current_script_node(node_id);
}

/// Evaluate a `<script type="module">` (external or inline) using side-module
/// loading so 1st, 2nd, and Nth module scripts all execute cleanly in the same
/// V8 isolate. Bounded by `timeout` and wired into `#[cfg(feature = "debug")]`
/// script-error diagnostics.
pub(crate) async fn eval_module_script(
    event_loop: &mut BrowserEventLoop,
    doc_url: &str,
    script: &ScriptInfo,
    index: usize,
    code: String,
    timeout: Duration,
    label: &str,
) {
    if timeout.is_zero() {
        return;
    }
    crate::js_runtime::module_loader::set_document_url(doc_url);
    let name = script.src.as_deref().unwrap_or(doc_url);
    let specifier = if let Some(src) = &script.src {
        script_runner::resolve_module_specifier(doc_url, src, index)
    } else {
        format!("{doc_url}#oxide-mod-{index}")
    };
    let res = tokio::time::timeout(timeout, event_loop.eval_module_code(&specifier, code)).await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            tracing::warn!(script = %name, error = %e, "{label} ES module eval error");
            #[cfg(feature = "debug")]
            crate::page_diagnostics::record_script_error(event_loop, name, &e);
        }
        Err(_) => {
            tracing::warn!(script = %name, "{label} ES module eval timed out — continuing");
            #[cfg(feature = "debug")]
            crate::page_diagnostics::record_script_error(
                event_loop,
                name,
                &format!("ES module eval timed out ({}ms)", timeout.as_millis()),
            );
        }
    }
}

/// Evaluate a CSS selector predicate safely without string-interpolation issues.
fn check_selector_ready(event_loop: &mut BrowserEventLoop, selector: &str) -> bool {
    let Ok(sel_json) = serde_json::to_string(selector) else {
        return false;
    };
    let js = format!(
        "(function(sel){{try{{return document.querySelector(sel)!==null?'1':'0';}}catch(_){{return '0';}}}})({sel_json});"
    );
    event_loop
        .execute_script(&js)
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

/// Evaluate a JS readiness expression or zero-argument callback safely.
fn check_function_ready(event_loop: &mut BrowserEventLoop, expr: &str) -> bool {
    let Ok(expr_json) = serde_json::to_string(expr) else {
        return false;
    };
    let js = format!(
        "(function(src){{try{{const v=(0,eval)('('+src+')');return Boolean(typeof v==='function'?v():v)?'1':'0';}}catch(_){{try{{return Boolean((0,eval)(src))?'1':'0';}}catch(_2){{return '0';}}}}}})({expr_json});"
    );
    event_loop
        .execute_script(&js)
        .map(|v| v.trim() == "1")
        .unwrap_or(false)
}

/// Read the pending dynamic `<script>` / module counter directly from Rust
/// `InternalPageState.pending_scripts` (zero JS globals).
fn js_pending_script_count(event_loop: &mut BrowserEventLoop) -> usize {
    event_loop.runtime_mut().pending_scripts()
}

impl Page {
    /// Drain any queued CSP violations, dispatch `securitypolicyviolation`
    /// events on `document` and `window`, and return the captured entries
    /// purely in Rust (zero JS-visible `__drainCspViolations` global).
    pub fn drain_csp_violations(
        &mut self,
    ) -> Vec<crate::js_runtime::internal_state::CspViolationEntry> {
        self.event_loop
            .runtime_mut()
            .drain_and_dispatch_csp_violations()
    }

    /// Pump the page's event loop until all conditions configured in `opts`
    /// are satisfied or `budget` expires.
    ///
    /// - Returns `Ok(())` immediately if `opts.is_empty()`.
    /// - Installs a scoped `V8DeadlineWatcher` clamped to `budget` (always
    ///   dropped before `cancel_terminate_execution()` so the isolate is never
    ///   left poisoned).
    /// - If `wait_for_selector` or `wait_for_function` is configured and still
    ///   unsatisfied when `budget` expires, returns an explicit timeout error
    ///   (`"navigation timed out after ...ms (SPA wait condition not met: ...)"`).
    /// - If only `wait_for_network_idle_ms` is configured and `budget` expires
    ///   before a quiet window occurs (e.g. a page with continuous telemetry
    ///   beacons), finishes cleanly with `Ok(())` so already-rendered content
    ///   is preserved.
    pub async fn wait_for_spa(
        &mut self,
        opts: &SpaWaitOptions,
        budget: Duration,
    ) -> Result<(), deno_core::error::AnyError> {
        // Keep the thread-local active document URL aligned with this page so
        // dynamic `import(...)` never resolves against a sibling `Page` on the
        // same OS thread.
        crate::js_runtime::module_loader::set_document_url(&self.url);
        if opts.is_empty() {
            return Ok(());
        }

        let t0 = Instant::now();
        let watcher = (!budget.is_zero()).then(|| {
            V8DeadlineWatcher::new(self.event_loop.runtime_mut().isolate_handle(), budget)
        });
        let mut idle_since: Option<Instant> = None;

        let outcome = loop {
            crate::js_runtime::module_loader::set_document_url(&self.url);
            let active_rust = crate::js_runtime::extensions::fetch_ext::active_fetch_count();
            let active_js = js_pending_script_count(&mut self.event_loop);
            if active_rust == 0 && active_js == 0 {
                idle_since.get_or_insert_with(Instant::now);
            } else {
                idle_since = None;
            }

            let selector_ok = match opts.wait_for_selector.as_deref() {
                Some(sel) => check_selector_ready(&mut self.event_loop, sel),
                None => true,
            };
            let fn_ok = match opts.wait_for_function.as_deref() {
                Some(expr) => check_function_ready(&mut self.event_loop, expr),
                None => true,
            };
            let net_ok = match opts.wait_for_network_idle_ms {
                Some(idle_ms) => idle_since
                    .is_some_and(|since| since.elapsed() >= Duration::from_millis(idle_ms)),
                None => true,
            };

            if selector_ok && fn_ok && net_ok {
                break Ok(());
            }

            let rem = budget.saturating_sub(t0.elapsed());
            let watcher_fired = watcher.as_ref().is_some_and(V8DeadlineWatcher::was_fired);
            if watcher_fired {
                self.event_loop.runtime_mut().set_js_terminated(true);
            }
            if rem.is_zero() || watcher_fired || self.event_loop.runtime_mut().is_js_terminated() {
                if opts.has_explicit_predicate() && (!selector_ok || !fn_ok) {
                    let mut missing = Vec::new();
                    if !selector_ok && let Some(sel) = &opts.wait_for_selector {
                        missing.push(format!("selector '{sel}'"));
                    }
                    if !fn_ok {
                        missing.push("wait_for_function".to_string());
                    }
                    break Err(deno_core::error::AnyError::msg(format!(
                        "navigation timed out after {}ms (SPA wait condition not met: {})",
                        budget.as_millis(),
                        missing.join(", ")
                    )));
                }
                break Ok(());
            }

            let tick_t0 = Instant::now();
            let step = Duration::from_millis(50).min(rem);
            if let Err(e) = self.event_loop.run_until_idle(step).await {
                tracing::debug!(error = %e, "SPA wait event loop error");
                #[cfg(feature = "debug")]
                crate::page_diagnostics::record_script_error(&mut self.event_loop, "spa_wait", &e);
            }

            // Always yield back to Tokio's `LocalSet` scheduler on every tick so
            // sibling `select!` cancellation arms (`shutdown`, `reply.closed()`,
            // timeout) are never starved even under CPU contention, and pace
            // idle ticks to avoid busy-spinning when no JS timers are active.
            let tick_elapsed = tick_t0.elapsed();
            let rem_after = budget.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(20) && !rem_after.is_zero() {
                let pause = Duration::from_millis(20)
                    .saturating_sub(tick_elapsed)
                    .min(rem_after);
                tokio::time::sleep(pause).await;
            } else {
                tokio::task::yield_now().await;
            }
        };

        // Always stop & join the V8 deadline watcher BEFORE checking `fired`
        // and cancelling termination so the isolate is left clean.
        if watcher.is_some_and(V8DeadlineWatcher::stop_and_was_fired) {
            self.event_loop.runtime_mut().set_js_terminated(true);
        }
        self.event_loop.runtime_mut().cancel_terminate_execution();
        outcome
    }
}
