//! SPA hydration helpers: explicit post-navigation wait primitives
//! ([`SpaWaitOptions`] / [`Page::wait_for_spa`]), build/wait budget resolution,
//! multi-module ES script evaluation, and `document.currentScript` lifecycle
//! wiring.

use crate::event_loop::{BrowserEventLoop, IdleReason};
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::module_document::ModuleDocument;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl;
use crate::page::Page;
use crate::page_persistence::NavBudget;
use crate::page_wait::Conditions;
use crate::script_runner::{self, ScriptInfo};
use crate::v8_deadline;
pub(crate) use crate::v8_deadline::{V8ActionGuard, V8DeadlineWatcher};
use deno_core::error::AnyError;
use serde::{Deserialize, Serialize};
use std::time::Duration;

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

/// How long [`Page::wait_for_spa`] may take after a page has been built.
pub(crate) fn time_for_wait(budget: Option<&NavBudget>) -> Duration {
    let elapsed = budget.map(NavBudget::elapsed).unwrap_or_default();
    compute_spa_wait_budget(budget.map(NavBudget::total), elapsed)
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

/// Run a page whose own scripts have run until it is quiet, for at most `limit`. It
/// may go on for the time of a `wait` after that.
///
/// Its document counts as loaded early enough for what its `load` listeners begin:
/// an application that is started there is what the caller wants to see. What is
/// still missing then may come later.
pub(crate) async fn come_to_rest(
    event_loop: &mut BrowserEventLoop,
    limit: Duration,
    wait: Option<Duration>,
) -> Result<IdleReason, AnyError> {
    /// What is left for the `load` listeners, or half of the time.
    const AFTER_LOAD: Duration = Duration::from_millis(1500);
    let in_all = limit + wait.unwrap_or_default();
    let for_load = in_all.saturating_sub(AFTER_LOAD).max(in_all / 2);
    event_loop.runtime_mut().wait_for_load_at_most(for_load);

    let end = event_loop.run_until_idle(limit).await;
    let runtime = event_loop.runtime_mut();
    let is_over = wait.is_none() && !runtime.nav_pending() && !v8_deadline::is_over();
    // Scripts that have left no time in between may still have kept it from that.
    if is_over && runtime.wait_no_longer_for_load() {
        event_loop.drain_ready().await?;
    }
    end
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

/// Prepare a new runtime for its first document, before any script of the page
/// runs: set its address and take note of the globals that the page finds, for
/// [`Page::reset_for_reuse`] to delete all others.
pub(crate) fn begin_first_document(event_loop: &mut BrowserEventLoop, url: &str) {
    set_location(event_loop, url);
    event_loop.runtime_mut().mark_globals_baseline();
}

/// Prepare a runtime for another document: set its address and, if the last
/// one was a secure context and this is none or the other way round, its
/// interfaces. Otherwise they stay as the scripts have left them.
pub(crate) fn begin_next_document(event_loop: &mut BrowserEventLoop, url: &str) {
    let is_secure = crate::page::is_secure_url(url);
    let runtime = event_loop.runtime_mut();
    let op_state = runtime.op_state();
    {
        let state = op_state.borrow();
        let dom = &state.borrow::<DomState>().dom;
        state.borrow::<ModuleDocument>().enter(dom, Some(url));
    }
    let was_secure = op_state
        .borrow_mut()
        .try_borrow_mut::<StealthState>()
        .map(|state| std::mem::replace(&mut state.is_secure_context, is_secure));
    if was_secure != Some(is_secure) {
        runtime.with_scope(|scope| webidl::apply_secure_context(scope, is_secure));
    }
    set_location(event_loop, url);
}

/// Set the address of the document without loading it. What the last document
/// has asked for does not count any more.
pub(crate) fn set_location(event_loop: &mut BrowserEventLoop, url: &str) {
    event_loop.runtime_mut().with_scope(|scope| {
        webidl::navigation::set_context_location_url(scope, url);
    });
    event_loop.reset_nav_pending();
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
/// V8 isolate, within `timeout`.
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
            event_loop.note_failure(name, &e);
        }
        Err(_) => {
            tracing::warn!(script = %name, "{label} ES module eval timed out — continuing");
            let message = format!("ES module eval timed out ({}ms)", timeout.as_millis());
            event_loop.note_failure(name, &message);
        }
    }
}

/// Whether an answer holds a document that takes the place of the page that has
/// led to it. A file to keep does not, and neither does one without content.
pub(crate) fn brings_document(answer: &crate::net::Response) -> bool {
    !matches!(answer.status, 204 | 205)
        && !crate::net::is_download_response(answer.status, &answer.headers)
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

    /// Go on with a page that has just been loaded until it meets the conditions
    /// in `opts`, for `budget` at most.
    ///
    /// - Returns `Ok(())` immediately if `opts.is_empty()`.
    /// - A missing element or function is an error that names it
    ///   (`"navigation timed out after ...ms (SPA wait condition not met: ...)"`).
    /// - A network that does not become quiet is none, as some pages never stop
    ///   to send beacons, and what they show is there.
    /// - Scripts that run when the time is over are ended. Later waits of the
    ///   same navigation end at once then.
    pub async fn wait_for_spa(
        &mut self,
        opts: &SpaWaitOptions,
        budget: Duration,
    ) -> Result<(), deno_core::error::AnyError> {
        self.wait_as_told(opts, budget, false)
            .await
            .unwrap_or(Ok(()))
    }

    /// Like [`Self::wait_for_spa`], for a navigation that goes on to the next
    /// document: `None` as soon as the page wants to go there.
    pub(crate) async fn wait_or_leave(
        &mut self,
        opts: &SpaWaitOptions,
        budget: Duration,
    ) -> Option<Result<(), deno_core::error::AnyError>> {
        self.wait_as_told(opts, budget, true).await
    }

    async fn wait_as_told(
        &mut self,
        opts: &SpaWaitOptions,
        budget: Duration,
        may_leave: bool,
    ) -> Option<Result<(), deno_core::error::AnyError>> {
        if opts.is_empty() {
            return Some(Ok(()));
        }
        let _phase = crate::perf_profile::PhaseGuard::start("wait_for_spa");
        let mut conditions = Conditions::after_navigation(opts);
        let isolate = self.event_loop.runtime_mut().isolate_handle();
        let guard = V8ActionGuard::new(isolate, budget);
        let met = self.event_loop.run_until(budget, |runtime| {
            if may_leave && runtime.nav_pending() {
                return Some(None);
            }
            let met = runtime.with_scope(|scope| conditions.check(scope));
            let is_over = met.is_none() && runtime.is_js_terminated();
            if is_over { Some(None) } else { met.map(Some) }
        });
        let mut met = met.await.flatten();
        let runtime = self.event_loop.runtime_mut();
        if guard.finish() {
            runtime.set_js_terminated(true);
            // V8 may have refused to run what the last check needs.
            met = met.or_else(|| runtime.with_scope(|scope| conditions.check(scope)));
        }
        if may_leave && runtime.nav_pending() {
            return None;
        }
        runtime.flush_cpu_profile("spa_wait_done", false);
        crate::perf_profile::dump("spa_wait_done");

        let missing = match met {
            Some(Ok(())) => return Some(Ok(())),
            Some(Err(error)) => error.to_string(),
            None if !opts.has_explicit_predicate() => return Some(Ok(())),
            None => conditions.names(false).join(", "),
        };
        Some(Err(deno_core::error::AnyError::msg(format!(
            "navigation timed out after {}ms (SPA wait condition not met: {missing})",
            budget.as_millis(),
        ))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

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
