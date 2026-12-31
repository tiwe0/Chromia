//! SPA hydration helpers: explicit post-navigation wait primitives
//! ([`SpaWaitOptions`] / [`Page::wait_for_spa`]), build/wait budget resolution,
//! multi-module ES script evaluation, and `document.currentScript` lifecycle
//! wiring.

use crate::event_loop::BrowserEventLoop;
use crate::page::Page;
use crate::page_persistence::NavBudget;
use crate::script_runner::{self, ScriptInfo};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// RAII guard that fires `terminate_execution` on a V8 isolate after a
/// deadline expires, unless dropped first.
///
/// Used by `Page` navigation builds, drain iterations, `wait_for_spa`, and
/// `evaluate_with_options` to bound how long CPU-bound JS can run without
/// yielding to Tokio. Polls cancellation at ≤20 ms granularity so both drop
/// cleanup and tight explicit budgets respond promptly.
pub(crate) struct V8DeadlineWatcher {
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    fired: std::sync::Arc<std::sync::atomic::AtomicBool>,
    started_at: Instant,
    deadline: Duration,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl V8DeadlineWatcher {
    pub(crate) fn new(isolate: deno_core::v8::IsolateHandle, deadline: Duration) -> Self {
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let started_at = Instant::now();
        let cancel_clone = cancel.clone();
        let fired_clone = fired.clone();
        let handle = std::thread::spawn(move || {
            while started_at.elapsed() < deadline {
                if cancel_clone.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                let step = deadline
                    .saturating_sub(started_at.elapsed())
                    .min(Duration::from_millis(20));
                std::thread::sleep(step);
            }
            if !cancel_clone.load(std::sync::atomic::Ordering::Acquire) {
                fired_clone.store(true, std::sync::atomic::Ordering::Release);
                tracing::debug!(
                    deadline_ms = deadline.as_millis(),
                    "[V8DeadlineWatcher] deadline expired — firing terminate_execution"
                );
                let ok = isolate.terminate_execution();
                tracing::debug!(ok, "[V8DeadlineWatcher] terminate_execution returned");
            }
        });
        Self {
            cancel,
            fired,
            started_at,
            deadline,
            handle: Some(handle),
        }
    }

    /// Remaining wall time before this watcher fires `terminate_execution()`.
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_sub(self.started_at.elapsed())
    }

    /// Returns `true` iff this watcher has already fired `terminate_execution()`
    /// (for non-blocking mid-loop checks while the watcher is still running).
    pub(crate) fn was_fired(&self) -> bool {
        self.fired.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Stop and join the watcher thread BEFORE checking whether it fired
    /// `terminate_execution()`, eliminating any check-before-drop race window.
    pub(crate) fn stop_and_was_fired(mut self) -> bool {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        self.fired.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Drop for V8DeadlineWatcher {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// Scoped RAII guard wrapping [`V8DeadlineWatcher`] for discrete interaction
/// actions (`click`, `type_text`, `scroll`). Stops/joins the watcher and calls
/// `cancel_terminate_execution()` on both normal completion and async drop
/// without poisoning `InternalPageState.js_terminated`.
pub(crate) struct V8ActionGuard {
    watcher: Option<V8DeadlineWatcher>,
    isolate: deno_core::v8::IsolateHandle,
}

impl V8ActionGuard {
    pub(crate) fn new(isolate: deno_core::v8::IsolateHandle, deadline: Duration) -> Self {
        let watcher = V8DeadlineWatcher::new(isolate.clone(), deadline);
        Self {
            watcher: Some(watcher),
            isolate,
        }
    }

    pub(crate) fn was_fired(&self) -> bool {
        self.watcher
            .as_ref()
            .is_some_and(V8DeadlineWatcher::was_fired)
    }

    pub(crate) fn finish(mut self) -> bool {
        let fired = self
            .watcher
            .take()
            .is_some_and(V8DeadlineWatcher::stop_and_was_fired);
        if fired {
            self.isolate.cancel_terminate_execution();
        }
        fired
    }
}

impl Drop for V8ActionGuard {
    fn drop(&mut self) {
        if let Some(w) = self.watcher.take()
            && w.stop_and_was_fired()
        {
            self.isolate.cancel_terminate_execution();
        }
    }
}

/// Default wall-clock budget for [`Page::wait_for_spa`] when the caller did not
/// supply an explicit navigation budget.
pub const DEFAULT_SPA_WAIT_BUDGET: Duration = Duration::from_secs(15);

/// Headroom reserved below an explicit outer `nav_budget` so
/// [`Page::wait_for_spa`] completes its final DOM re-check and returns cleanly
/// (preserving partial pages) before an outer `tokio::time::timeout` cancels
/// the navigation future.
pub const SPA_WAIT_BUDGET_HEADROOM: Duration = Duration::from_millis(350);

/// Default build-phase V8 deadline when neither `CHROMIA_BUILD_BUDGET_MS` nor
/// an explicit caller navigation budget is provided.
pub(crate) const DEFAULT_BUILD_BUDGET: Duration = Duration::from_millis(25_000);

/// Compute the wall-clock budget for [`Page::wait_for_spa`] from an optional
/// outer `nav_budget` and elapsed time since navigation began.
///
/// Always reserves up to [`SPA_WAIT_BUDGET_HEADROOM`] (350 ms) — or 50% of
/// remaining time for tight sub-700 ms budgets — for **both** idle-only and
/// explicit-predicate waits so `wait_for_spa` finishes before an outer timeout
/// drops the `Page`.
pub(crate) fn compute_spa_wait_budget(nav_budget: Option<Duration>, elapsed: Duration) -> Duration {
    match nav_budget {
        Some(total) => {
            let rem = total.saturating_sub(elapsed);
            rem.saturating_sub(SPA_WAIT_BUDGET_HEADROOM).max(rem / 2)
        }
        None => DEFAULT_SPA_WAIT_BUDGET,
    }
}

/// Resolve the build-phase [`V8DeadlineWatcher`] deadline using an injected
/// environment lookup closure (pure and race-free for tests).
///
/// Precedence:
/// 1. Explicit `CHROMIA_BUILD_BUDGET_MS` env override (valid `u64 > 0`):
///    honored directly, clamped to `explicit_budget.remaining()` if an explicit
///    caller navigation budget is active.
/// 2. Explicit caller navigation budget (`Some(b)` without env override):
///    uses `rem.saturating_sub(500ms)` when `rem >= 2s` (and `rem` directly
///    for shorter budgets) so a 45s/60s explicit caller timeout is never
///    silently truncated down to 25s, while reserving 500 ms for clean
///    teardown before an outer timeout drops the future.
/// 3. Neither set: falls back to [`DEFAULT_BUILD_BUDGET`] (25 s).
pub(crate) fn resolve_build_watcher_deadline_with_lookup(
    explicit_budget: Option<&NavBudget>,
    lookup: impl Fn(&str) -> Option<String>,
) -> Duration {
    let env_override = lookup("CHROMIA_BUILD_BUDGET_MS")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
        .map(Duration::from_millis);

    match (env_override, explicit_budget) {
        (Some(env_cap), Some(b)) => b.clamp_timeout(env_cap),
        (Some(env_cap), None) => env_cap,
        (None, Some(b)) => {
            let rem = b.remaining();
            if rem >= Duration::from_secs(2) {
                rem.saturating_sub(Duration::from_millis(500))
            } else {
                rem
            }
        }
        (None, None) => DEFAULT_BUILD_BUDGET,
    }
}

/// Resolve the build-phase [`V8DeadlineWatcher`] deadline from the process
/// environment and optional explicit caller navigation budget.
pub(crate) fn resolve_build_watcher_deadline(explicit_budget: Option<&NavBudget>) -> Duration {
    resolve_build_watcher_deadline_with_lookup(explicit_budget, |k| std::env::var(k).ok())
}

/// Margin kept between an async Tokio `run_until_idle` drain timeout and the
/// surrounding `V8DeadlineWatcher` deadline so idle Tokio waits (e.g. an open
/// long-poll `fetch()`) finish cleanly before the watcher fires
/// `terminate_execution()`. Only CPU-bound JS that refuses to yield to Tokio
/// will cross the margin and trip the watcher.
const DRAIN_WATCHER_MARGIN: Duration = Duration::from_millis(250);

/// Compute the `run_until_idle` drain cap at the end of page build.
///
/// - Never exceeds `watcher_remaining - 250ms` so an open long-poll `fetch()`
///   cannot trip `_build_watcher` while V8 is idle in Tokio.
/// - When the caller supplied explicit [`SpaWaitOptions`] (`has_spa_wait`),
///   caps the pre-wait build drain to `200ms` (enough for `DOMContentLoaded`,
///   `load`, microtasks, and fast initial API calls) so background long-poll
///   fetches hand off promptly to [`Page::wait_for_spa`].
pub(crate) fn resolve_build_drain_timeout(
    explicit_budget: Option<&NavBudget>,
    watcher_remaining: Option<Duration>,
    has_spa_wait: bool,
) -> Duration {
    let base_cap = if has_spa_wait {
        Duration::from_millis(200)
    } else {
        Duration::from_secs(8)
    };
    let capped = crate::page_persistence::clamp_optional_budget(explicit_budget, base_cap);
    match watcher_remaining {
        Some(rem) => capped.min(rem.saturating_sub(DRAIN_WATCHER_MARGIN)),
        None => capped,
    }
}

/// Compute the per-iteration `run_until_idle` drain timeout inside the
/// navigation loop.
///
/// When explicit [`SpaWaitOptions`] are active on a non-challenge page, caps
/// the pre-wait iteration drain to `150ms` so [`Page::wait_for_spa`] drives
/// readiness (including `network_idle_max_inflight` and `wait_for_selector`)
/// instead of letting a background heartbeat fetch burn the navigation budget.
/// Under an explicit budget, also guarantees at least `250ms` margin below the
/// iteration watcher deadline.
pub(crate) fn resolve_iter_drain_timeout(
    budget: &NavBudget,
    watcher_remaining: Duration,
    fast_handoff_to_spa_wait: bool,
) -> Duration {
    let mut drain = budget.iteration_drain_timeout();
    if fast_handoff_to_spa_wait {
        drain = drain.min(Duration::from_millis(150));
    }
    if budget.is_explicit() {
        drain = drain.min(watcher_remaining.saturating_sub(DRAIN_WATCHER_MARGIN));
    }
    drain
}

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
    /// Wait until in-flight critical network requests (subresources, ES module
    /// loads, sync scripts, sync XHR) AND JS pending dynamic scripts/modules
    /// remain zero AND short-lived non-SSE JS `fetch()` requests stay at or
    /// below `network_idle_max_inflight` (default `0`) continuously for at
    /// least this many milliseconds.
    #[serde(default)]
    pub wait_for_network_idle_ms: Option<u64>,
    /// Maximum number of short-lived, non-SSE JS `fetch()` requests tolerated
    /// during `wait_for_network_idle_ms` (default `None` → `0`, i.e. strict
    /// `networkidle0`; pass `Some(2)` for Puppeteer-style `networkidle2`).
    ///
    /// Critical subresources and pending dynamic `<script>` elements always
    /// require `0`, while SSE (`Accept: text/event-stream`) and long-poll
    /// fetches open ≥ 5 s are always exempt.
    #[serde(default)]
    pub network_idle_max_inflight: Option<usize>,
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

/// Scan `<meta http-equiv="refresh" content="N;url=...">` tags and schedule
/// a pending navigation via native `location.assign(target)` (recorded in
/// pure-Rust `InternalPageState.pending_navigation`). Shared by cold and warm
/// navigation build paths.
pub(crate) fn scan_meta_refresh(event_loop: &mut BrowserEventLoop) {
    let _ = event_loop.execute_script(
        r#"(function() {
            const metas = document.getElementsByTagName('meta');
            for (let i = 0; i < metas.length; i++) {
                const m = metas[i];
                const equiv = String(m.getAttribute('http-equiv') || '').toLowerCase();
                if (equiv !== 'refresh') continue;
                const content = String(m.getAttribute('content') || '');
                const match = content.match(/^\s*(\d+)(?:\s*[;,]\s*url\s*=\s*(.+))?$/i);
                if (!match) continue;
                const delay = parseInt(match[1], 10) || 0;
                const target = ((match[2] || '').trim()).replace(/^['"]|['"]$/g, '') || location.href;
                setTimeout(() => { location.assign(target); }, delay * 1000);
                break;
            }
        })();"#,
    );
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
    ///   stopped & joined via `stop_and_was_fired()` BEFORE cancelling
    ///   termination and performing a final selector/function re-check so
    ///   late-arriving DOM mutations are never masked by a terminated isolate).
    /// - If `wait_for_selector` or `wait_for_function` is configured and still
    ///   unsatisfied after the final re-check, returns an explicit timeout
    ///   error (`"navigation timed out after ...ms (SPA wait condition not met: ...)"`).
    /// - If only `wait_for_network_idle_ms` is configured and `budget` expires
    ///   before a quiet window occurs (e.g. a page with continuous telemetry
    ///   beacons), finishes cleanly with `Ok(())` so already-rendered content
    ///   is preserved.
    pub async fn wait_for_spa(
        &mut self,
        opts: &SpaWaitOptions,
        budget: Duration,
    ) -> Result<(), deno_core::error::AnyError> {
        self.wait_for_spa_inner(opts, budget, false).await
    }

    /// Internal SPA wait driver. When `strict_network_idle` is `true` (used by
    /// [`Page::wait_for`]), budget expiry with an unsatisfied
    /// `wait_for_network_idle_ms` returns an explicit timeout error instead of
    /// falling back to `Ok(())`.
    pub(crate) async fn wait_for_spa_inner(
        &mut self,
        opts: &SpaWaitOptions,
        budget: Duration,
        strict_network_idle: bool,
    ) -> Result<(), deno_core::error::AnyError> {
        // Keep the thread-local active document URL aligned with this page so
        // dynamic `import(...)` never resolves against a sibling `Page` on the
        // same OS thread.
        crate::js_runtime::module_loader::set_document_url(&self.url);
        if opts.is_empty() {
            return Ok(());
        }

        let t0 = Instant::now();
        let prof = crate::perf_profile::is_enabled();
        let mut _p_spa = crate::perf_profile::PhaseGuard::start("wait_for_spa");
        let mut spa_ticks = 0u64;
        let mut spa_drain_us = 0u64;
        let mut spa_sleep_us = 0u64;
        let mut spa_check_us = 0u64;
        let max_inflight = opts.network_idle_max_inflight.unwrap_or(0);
        let mut watcher = (!budget.is_zero()).then(|| {
            V8DeadlineWatcher::new(self.event_loop.runtime_mut().isolate_handle(), budget)
        });
        let mut idle_since: Option<Instant> = None;

        let outcome = loop {
            crate::js_runtime::module_loader::set_document_url(&self.url);
            let active_resources =
                crate::js_runtime::extensions::fetch_ext::active_resource_count();
            let active_short_fetches =
                crate::js_runtime::extensions::fetch_ext::active_short_lived_fetch_count(
                    crate::js_runtime::extensions::fetch_ext::LONG_POLL_EXEMPT_AGE,
                );
            let active_js = js_pending_script_count(&mut self.event_loop);
            if active_resources == 0 && active_js == 0 && active_short_fetches <= max_inflight {
                idle_since.get_or_insert_with(Instant::now);
            } else {
                idle_since = None;
            }

            let chk_t0 = prof.then(Instant::now);
            let selector_ok = match opts.wait_for_selector.as_deref() {
                Some(sel) => check_selector_ready(&mut self.event_loop, sel),
                None => true,
            };
            let fn_ok = match opts.wait_for_function.as_deref() {
                Some(expr) => check_function_ready(&mut self.event_loop, expr),
                None => true,
            };
            if let Some(t) = chk_t0 {
                spa_check_us += t.elapsed().as_micros() as u64;
            }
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
                // Stop & join the deadline watcher and cancel execution
                // termination BEFORE performing one final synchronous DOM/JS
                // predicate re-check so a boundary termination never masks an
                // already-rendered selector or predicate.
                if watcher
                    .take()
                    .is_some_and(V8DeadlineWatcher::stop_and_was_fired)
                {
                    self.event_loop.runtime_mut().set_js_terminated(true);
                }
                self.event_loop.runtime_mut().cancel_terminate_execution();

                let final_selector_ok = match opts.wait_for_selector.as_deref() {
                    Some(sel) => check_selector_ready(&mut self.event_loop, sel),
                    None => true,
                };
                let final_fn_ok = match opts.wait_for_function.as_deref() {
                    Some(expr) => check_function_ready(&mut self.event_loop, expr),
                    None => true,
                };
                let final_net_ok = match opts.wait_for_network_idle_ms {
                    Some(idle_ms) => idle_since
                        .is_some_and(|since| since.elapsed() >= Duration::from_millis(idle_ms)),
                    None => true,
                };
                let failed_explicit =
                    opts.has_explicit_predicate() && (!final_selector_ok || !final_fn_ok);
                let failed_strict_net = strict_network_idle && !final_net_ok;
                if failed_explicit || failed_strict_net {
                    let mut missing = Vec::new();
                    if !final_selector_ok && let Some(sel) = &opts.wait_for_selector {
                        missing.push(format!("selector '{sel}'"));
                    }
                    if !final_fn_ok {
                        missing.push("wait_for_function".to_string());
                    }
                    if failed_strict_net && let Some(ms) = opts.wait_for_network_idle_ms {
                        missing.push(format!("network_idle({ms}ms)"));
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
            spa_ticks += 1;
            let step = Duration::from_millis(50).min(rem);
            if let Err(e) = self.event_loop.run_until_idle(step).await {
                tracing::debug!(error = %e, "SPA wait event loop error");
                #[cfg(feature = "debug")]
                crate::page_diagnostics::record_script_error(&mut self.event_loop, "spa_wait", &e);
            }
            let tick_elapsed = tick_t0.elapsed();
            if prof {
                spa_drain_us += tick_elapsed.as_micros() as u64;
            }

            // Always yield back to Tokio's `LocalSet` scheduler on every tick so
            // sibling `select!` cancellation arms (`shutdown`, `reply.closed()`,
            // timeout) are never starved even under CPU contention, and pace
            // idle ticks to avoid busy-spinning when no JS timers are active.
            let rem_after = budget.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(20) && !rem_after.is_zero() {
                let pause = Duration::from_millis(20)
                    .saturating_sub(tick_elapsed)
                    .min(rem_after);
                let sl_t0 = prof.then(Instant::now);
                tokio::time::sleep(pause).await;
                if let Some(t) = sl_t0 {
                    spa_sleep_us += t.elapsed().as_micros() as u64;
                }
            } else {
                tokio::task::yield_now().await;
            }
        };

        // Always stop & join any remaining V8 deadline watcher BEFORE checking
        // `fired` and cancelling termination so the isolate is left clean.
        if watcher
            .take()
            .is_some_and(V8DeadlineWatcher::stop_and_was_fired)
        {
            self.event_loop.runtime_mut().set_js_terminated(true);
        }
        self.event_loop.runtime_mut().cancel_terminate_execution();
        _p_spa.set_detail_with(|| {
            format!(
                "ticks={spa_ticks} drain={:.1}ms sleep={:.1}ms check={:.1}ms",
                spa_drain_us as f64 / 1000.0,
                spa_sleep_us as f64 / 1000.0,
                spa_check_us as f64 / 1000.0
            )
        });
        drop(_p_spa);
        self.event_loop
            .runtime_mut()
            .flush_cpu_profile("spa_wait_done", false);
        crate::perf_profile::dump("spa_wait_done");
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_watcher_deadline_unclamps_large_explicit_budget() {
        // Explicit 60s caller budget with no env override must NOT be truncated to 25s.
        let large = NavBudget::new(
            Instant::now(),
            Some(Duration::from_secs(60)),
            Duration::from_secs(30),
        );
        let d = resolve_build_watcher_deadline_with_lookup(Some(&large), |_| None);
        assert!(
            d > Duration::from_secs(55) && d <= Duration::from_millis(59_500),
            "expected ~59.5s build deadline for 60s explicit budget, got {d:?}"
        );

        // Explicit 45s caller budget with explicit env override clamps to env value.
        let d_env = resolve_build_watcher_deadline_with_lookup(Some(&large), |k| {
            (k == "CHROMIA_BUILD_BUDGET_MS").then(|| "12000".to_string())
        });
        assert_eq!(d_env, Duration::from_secs(12));

        // Explicit env override larger than explicit caller budget still clamps to caller budget.
        let small = NavBudget::new(
            Instant::now(),
            Some(Duration::from_secs(5)),
            Duration::from_secs(30),
        );
        let d_clamped = resolve_build_watcher_deadline_with_lookup(Some(&small), |k| {
            (k == "CHROMIA_BUILD_BUDGET_MS").then(|| "40000".to_string())
        });
        assert!(
            d_clamped <= Duration::from_secs(5) && d_clamped >= Duration::from_secs(4),
            "expected clamp to 5s explicit budget, got {d_clamped:?}"
        );

        // No explicit budget + no env override preserves legacy 25s default.
        assert_eq!(
            resolve_build_watcher_deadline_with_lookup(None, |_| None),
            DEFAULT_BUILD_BUDGET
        );

        // No explicit budget + env override uses env value; zero/invalid falls back to default.
        assert_eq!(
            resolve_build_watcher_deadline_with_lookup(None, |k| {
                (k == "CHROMIA_BUILD_BUDGET_MS").then(|| "18000".to_string())
            }),
            Duration::from_secs(18)
        );
        assert_eq!(
            resolve_build_watcher_deadline_with_lookup(None, |k| {
                (k == "CHROMIA_BUILD_BUDGET_MS").then(|| "0".to_string())
            }),
            DEFAULT_BUILD_BUDGET
        );
    }

    #[test]
    fn compute_spa_wait_budget_reserves_350ms_headroom() {
        assert_eq!(
            compute_spa_wait_budget(None, Duration::from_secs(2)),
            DEFAULT_SPA_WAIT_BUDGET
        );
        assert_eq!(
            compute_spa_wait_budget(Some(Duration::from_secs(10)), Duration::from_secs(2)),
            Duration::from_millis(7_650)
        );
        // Tight sub-700ms remainder keeps 50% headroom so wait_for_spa still runs and beats outer timeout.
        assert_eq!(
            compute_spa_wait_budget(Some(Duration::from_millis(400)), Duration::ZERO),
            Duration::from_millis(200)
        );
        assert_eq!(
            compute_spa_wait_budget(Some(Duration::from_secs(2)), Duration::from_secs(5)),
            Duration::ZERO
        );
    }

    #[test]
    fn spa_wait_options_serde_defaults_network_idle_max_inflight() {
        let legacy_json = r##"{"wait_for_selector":"#app","wait_for_network_idle_ms":500}"##;
        let opts: SpaWaitOptions = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(opts.wait_for_selector.as_deref(), Some("#app"));
        assert_eq!(opts.wait_for_network_idle_ms, Some(500));
        assert_eq!(opts.network_idle_max_inflight, None);

        let with_cap_json = r#"{"wait_for_network_idle_ms":400,"network_idle_max_inflight":2}"#;
        let opts2: SpaWaitOptions = serde_json::from_str(with_cap_json).unwrap();
        assert_eq!(opts2.network_idle_max_inflight, Some(2));
        assert!(!opts2.is_empty());
    }

    #[tokio::test]
    async fn wait_for_spa_ignores_sse_and_respects_max_inflight() {
        let mut page = Page::from_html("<html><body><div id='ok'>ready</div></body></html>", None)
            .await
            .unwrap();

        // An open SSE stream must NOT block wait_for_network_idle_ms.
        let _sse = crate::js_runtime::extensions::fetch_ext::track_active_js_fetch(true);
        let t0 = Instant::now();
        let opts = SpaWaitOptions {
            wait_for_network_idle_ms: Some(40),
            ..Default::default()
        };
        page.wait_for_spa(&opts, Duration::from_secs(2))
            .await
            .expect("SSE stream must not stall networkidle");
        assert!(
            t0.elapsed() < Duration::from_millis(800),
            "SSE networkidle took unexpectedly long: {:?}",
            t0.elapsed()
        );
        drop(_sse);

        // One active short-lived JS fetch is tolerated when network_idle_max_inflight = Some(1).
        let _bg = crate::js_runtime::extensions::fetch_ext::track_active_js_fetch(false);
        let t1 = Instant::now();
        let opts_tolerate = SpaWaitOptions {
            wait_for_network_idle_ms: Some(40),
            network_idle_max_inflight: Some(1),
            ..Default::default()
        };
        page.wait_for_spa(&opts_tolerate, Duration::from_secs(2))
            .await
            .expect("network_idle_max_inflight=1 must tolerate 1 JS fetch");
        assert!(
            t1.elapsed() < Duration::from_millis(800),
            "network_idle_max_inflight=1 took unexpectedly long: {:?}",
            t1.elapsed()
        );
        drop(_bg);
    }
}
