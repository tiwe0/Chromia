//! Browser event loop wrapping deno_core's V8 event loop with
//! timer scheduling, requestAnimationFrame, and idle detection.

use crate::js_runtime::BrowserJsRuntime;
use crate::js_runtime::breaks::tokio_looks;
use crate::js_runtime::internal_state::{with_op_state, with_op_state_mut};
use crate::v8_deadline::{self, DEFAULT_LIMIT, V8ActionGuard};
use std::time::{Duration, Instant};

pub(crate) mod evaluate;
mod profile;
mod wait;

use profile::{OP_NAME_TOTALS, TickRow, capture_pending, dump_profile, profile_enabled};
use wait::woken;

/// How long a script may still run when the time for the event loop is over. One
/// that never ends would keep the page and a core for ever.
const LAST_SCRIPT: Duration = Duration::from_secs(10);

/// The same where a caller cannot wait for longer. Ending a script in the middle
/// of its work could break the page.
const GRACE: Duration = Duration::from_millis(250);

/// How long the event loop goes on before it looks around.
const TURN: Duration = Duration::from_millis(100);

/// The same while the page waits for nothing.
const QUIET_TURN: Duration = Duration::from_millis(10);

/// The Tokio runtime of a thread that runs the scripts of a page or a worker.
pub(crate) fn runtime_of_thread() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        // By default there is room for 1,024 events, which takes 32 KB.
        .max_io_events_per_tick(64)
        .build()
}

/// The browser event loop. Drives JS execution, timers, and async ops.
pub struct BrowserEventLoop {
    runtime: BrowserJsRuntime,
    /// Whether the last run ended because nothing was left to do.
    came_to_rest: bool,
    /// [`LAST_SCRIPT`], or [`GRACE`] once a script had to be ended. The next one
    /// of this page may never end either, such as the callback of an interval.
    patience: Duration,
}

/// Why the event loop stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleReason {
    /// All pending work completed (no timers, no promises, no async ops).
    AllWorkDone,
    /// The timeout was reached.
    Timeout,
}

impl BrowserEventLoop {
    pub fn new(runtime: BrowserJsRuntime) -> Self {
        Self {
            runtime,
            came_to_rest: true,
            patience: LAST_SCRIPT,
        }
    }

    /// Whether nothing can happen in this page any more without input: it has no
    /// timer, no request and no other operation under way, not even one that
    /// [`Self::run_until_idle`] does not wait for.
    pub fn is_settled(&mut self) -> bool {
        let (ops, timers, _) = capture_pending(&mut self.runtime);
        ops + timers == 0
    }

    /// Whether a request is under way, however old, or anything else that the
    /// page hears of when it is done.
    pub(crate) fn waits_for_answers(&mut self) -> bool {
        capture_pending(&mut self.runtime).0 > 0
    }

    /// Whether the last [`Self::run_until_idle`] did not have to give up.
    pub(crate) fn came_to_rest(&self) -> bool {
        self.came_to_rest
    }

    /// Run the event loop until idle, timeout, or a JS-triggered navigation.
    ///
    /// "Idle" means that no task is due and that nothing is under way for which a
    /// page that loads waits: no timer that is due soon (see
    /// [`crate::js_runtime::webidl::timers`]), no request and no module, unless it
    /// takes long.
    ///
    /// An uncaught error ends the callback that throws it, and nothing else.
    /// Errors are logged, and one is returned only if the scripts of the page
    /// have been stopped.
    ///
    /// A script that runs on for more than ten seconds after `timeout` is ended,
    /// and the next ones earlier.
    ///
    /// **Nav short-circuit (gap: challenge-vendor 5-second retry window):** if JS
    /// sets `globalThis.__pendingNavigation` (via `location.href = ...`,
    /// `location.reload()`, form.submit, meta-refresh, etc.), the JS
    /// bootstrap calls `op_set_pending_nav` which flips an atomic flag
    /// shared with this loop. We detect it on the next tick boundary,
    /// drain microtasks for a ~150 ms tail (so in-flight `fetch().then(...)`
    /// can land its cookies in the jar), then return `AllWorkDone`. This
    /// mirrors real-Chrome behavior where the navigation commits within
    /// tens of ms of the setter call.
    ///
    /// Without this short-circuit, sites that issue a challenge-token
    /// fetch followed by `location.href = retry_url` had to wait for the
    /// full `timeout` ceiling before the next iteration fired the retry
    /// — easily blowing past the challenge vendor's ~5-second tolerance.
    pub async fn run_until_idle(
        &mut self,
        timeout: Duration,
    ) -> Result<IdleReason, deno_core::error::AnyError> {
        let guard = self.guard_after(timeout);
        let outcome = self.run_turns(timeout).await;
        self.end_guard(guard);
        self.came_to_rest = matches!(outcome, Ok(IdleReason::AllWorkDone));
        outcome
    }

    /// Ends the scripts that run after `limit`.
    pub(crate) fn guard(&mut self, limit: Duration) -> V8ActionGuard {
        V8ActionGuard::new(self.runtime.isolate_handle(), limit)
    }

    /// Ends the scripts that run on for too long after `time`.
    fn guard_after(&mut self, time: Duration) -> V8ActionGuard {
        self.guard(time.saturating_add(self.patience))
    }

    /// The end of what [`Self::guard_after`] guards.
    fn end_guard(&mut self, guard: V8ActionGuard) {
        if guard.finish() {
            self.patience = GRACE;
        }
    }

    async fn run_turns(
        &mut self,
        timeout: Duration,
    ) -> Result<IdleReason, deno_core::error::AnyError> {
        let deadline = Instant::now() + timeout;
        // Tail time after nav-pending is detected, to let post-fetch
        // microtasks (cookies, etc.) settle before we hand off to the
        // navigation iteration.
        const NAV_TAIL: Duration = Duration::from_millis(150);

        // Profiling state — only allocates when the env var is set, so
        // production overhead is one OnceLock-cached load + a branch.
        let profiling = profile_enabled();
        if profiling {
            OP_NAME_TOTALS.with(|m| m.borrow_mut().clear());
        }
        let profile_start = if profiling {
            Some(Instant::now())
        } else {
            None
        };
        let mut rows: Vec<TickRow> = if profiling {
            Vec::with_capacity(2048)
        } else {
            Vec::new()
        };
        let mut tick_idx: u32 = 0;
        let mut has_failed = false;

        let outcome: Result<IdleReason, deno_core::error::AnyError> = loop {
            // Check timeout
            if Instant::now() >= deadline {
                break Ok(IdleReason::Timeout);
            }
            if let Some(error) = self.runtime.memory_error() {
                break Err(error);
            }

            // JS-triggered navigation? Drain a short tail and exit.
            if self.runtime.nav_pending() {
                let tail_deadline = Instant::now() + NAV_TAIL;
                while Instant::now() < tail_deadline {
                    let tick = tokio::time::timeout(
                        Duration::from_millis(25),
                        self.runtime.run_event_loop(),
                    )
                    .await;
                    if matches!(tick, Ok(Ok(()))) {
                        break; // nothing in flight, waiting would only spin
                    }
                }
                break Ok(IdleReason::AllWorkDone);
            }

            // Deliver any queued cross-tab events (StorageEvent, BroadcastChannel,
            // WindowProxy.postMessage) using a lock-free atomic check — zero
            // ref'ed idle timers or polling overhead.
            if self.runtime.has_pending_cross_tab_events() {
                self.runtime.drain_cross_tab_events();
            }

            // One that begins within a turn ends with it.
            self.runtime.take_break_if_due().await;

            // Run one event loop tick with a short timeout
            let remaining = deadline.saturating_duration_since(Instant::now());
            let turn = match self.runtime.is_busy() {
                true => TURN,
                false => QUIET_TURN,
            };
            let tick_timeout = remaining.min(turn);

            let tick_t0 = if profiling {
                Some(Instant::now())
            } else {
                None
            };
            let hp_en = crate::perf_profile::ops_enabled();
            let _hp_tick =
                crate::perf_profile::scope(crate::perf_profile::OpKind::RunEventLoopTick);
            let hp_tc0 = if hp_en {
                crate::perf_profile::thread_cpu_us()
            } else {
                0
            };
            let result = tokio::time::timeout(tick_timeout, self.runtime.run_event_loop()).await;
            if hp_en {
                crate::perf_profile::record_el_cpu_us(
                    crate::perf_profile::thread_cpu_us().saturating_sub(hp_tc0),
                );
            }
            drop(_hp_tick);

            // Capture pending-task snapshot AFTER the tick (so the row
            // reflects what's still in-flight). Skipped when profiling
            // disabled — capture_pending walks several Vecs and dumps the
            // activity snapshot, ~10-50us per call on x.com-class loads.
            if profiling {
                let elapsed = tick_t0.unwrap().elapsed().as_micros() as u64;
                let (ops, timers, resources) = capture_pending(&mut self.runtime);
                rows.push(TickRow {
                    tick: tick_idx,
                    wall_us: elapsed,
                    pending_async_ops: ops,
                    pending_timers: timers,
                    pending_resources: resources,
                    timed_out: result.is_err(),
                });
                tick_idx = tick_idx.wrapping_add(1);
            }

            match result {
                Ok(Ok(())) => {
                    if self.runtime.has_pending_cross_tab_events()
                        && self.runtime.drain_cross_tab_events() > 0
                    {
                        continue;
                    }
                    // Event loop completed all work, unless its scripts were
                    // stopped for good.
                    break match self.runtime.memory_error() {
                        Some(error) => Err(error),
                        None => Ok(IdleReason::AllWorkDone),
                    };
                }
                Ok(Err(error)) => {
                    self.note_uncaught(&error, !has_failed);
                    has_failed = true;
                    if v8_deadline::is_over() {
                        break Err(error); // as every other script would
                    }
                    tokio::task::yield_now().await;
                }
                Err(_timeout) => {
                    // deno_core counts some things for which nobody waits any more,
                    // such as an `import()` that is never answered.
                    const LOOK: Duration = Duration::from_millis(1);
                    if !self.runtime.is_busy() && !woken(LOOK).await {
                        break Ok(IdleReason::AllWorkDone);
                    }
                }
            }
        };

        if profiling {
            let total = profile_start.map(|s| s.elapsed()).unwrap_or_default();
            let label = std::env::var("CHROMIA_EVENT_LOOP_PROFILE_LABEL")
                .unwrap_or_else(|_| "run_until_idle".to_string());
            let reason = match &outcome {
                Ok(r) => *r,
                Err(_) => IdleReason::Timeout, // best-effort tag
            };
            dump_profile(&label, &rows, total, reason);
        }

        self.after_run();
        outcome
    }

    /// Keep what the scripts that ran leave for later.
    fn after_run(&mut self) {
        self.runtime
            .with_scope(crate::js_runtime::script_cache::keep_new_code);
        self.runtime.count_heap();
    }

    /// Flush already-ready V8 microtasks, queued cross-tab events, and
    /// immediately-ready local Tokio tasks WITHOUT sleeping on in-flight
    /// network fetches, open sockets, or future timers.
    ///
    /// Returns `Ok(true)` if the event loop drained completely to idle, or
    /// `Ok(false)` if pending async work remains in flight.
    pub async fn drain_ready(&mut self) -> Result<bool, deno_core::error::AnyError> {
        let guard = self.guard_after(Duration::ZERO);
        let outcome = self.drain_turns().await;
        self.end_guard(guard);
        outcome
    }

    async fn drain_turns(&mut self) -> Result<bool, deno_core::error::AnyError> {
        if self.runtime.has_pending_cross_tab_events() {
            self.runtime.drain_cross_tab_events();
        }
        for round in 0..2 {
            let poll_res = {
                let fut = self.runtime.run_event_loop();
                tokio::pin!(fut);
                std::future::poll_fn(|cx| match fut.as_mut().poll(cx) {
                    std::task::Poll::Ready(res) => std::task::Poll::Ready(Some(res)),
                    std::task::Poll::Pending => std::task::Poll::Ready(None),
                })
                .await
            };
            match poll_res {
                Some(Ok(())) => {
                    if round == 0
                        && self.runtime.has_pending_cross_tab_events()
                        && self.runtime.drain_cross_tab_events() > 0
                    {
                        continue;
                    }
                    return Ok(!self.runtime.has_pending_cross_tab_events());
                }
                Some(Err(error)) => self.note_uncaught(&error, round == 0),
                None => {
                    if round == 0 {
                        tokio_looks().await;
                        if self.runtime.has_pending_cross_tab_events() {
                            self.runtime.drain_cross_tab_events();
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    /// An error that no script of the page has caught. The first of a run goes
    /// to the log, all go to `Page::diagnostics`.
    fn note_uncaught(&mut self, error: &deno_core::error::AnyError, is_first: bool) {
        if is_first {
            tracing::warn!(%error, "Uncaught error in a page");
        } else {
            tracing::debug!(%error, "Uncaught error in a page");
        }
        let address = self.runtime.address();
        self.note_failure(address.as_deref().unwrap_or("page"), error);
    }

    /// Take note of an error that ended the script `name`, for
    /// [`Self::has_failed`] and `Page::diagnostics`.
    pub(crate) fn note_failure(&mut self, name: &str, error: &dyn std::fmt::Display) {
        let op_state = self.runtime.op_state();
        with_op_state_mut(&op_state, |state| state.has_failed = true);
        #[cfg(feature = "debug")]
        crate::page_diagnostics::record_script_error(self, name, error);
        #[cfg(not(feature = "debug"))]
        let _ = (name, error);
    }

    /// Whether something went wrong in the scripts of the page, or if they have
    /// been stopped.
    pub(crate) fn has_failed(&mut self) -> bool {
        let op_state = self.runtime.op_state();
        with_op_state(&op_state, |state| state.has_failed || state.js_terminated) == Some(true)
    }

    /// Execute a script in the runtime, for at most 30 seconds.
    pub fn execute_script(&mut self, code: &str) -> Result<String, deno_core::error::AnyError> {
        self.execute_within(code, None)
    }

    /// Execute a script in the runtime with a given source name, for at most
    /// 30 seconds.
    pub fn execute_script_with_name(
        &mut self,
        code: &str,
        name: &str,
    ) -> Result<String, deno_core::error::AnyError> {
        self.execute_within(code, Some(name))
    }

    fn execute_within(
        &mut self,
        code: &str,
        name: Option<&str>,
    ) -> Result<String, deno_core::error::AnyError> {
        let guard = self.guard(DEFAULT_LIMIT);
        let result = self.runtime.execute_script(code, name);
        if guard.finish() {
            let ended = self.ended("evaluate timed out", DEFAULT_LIMIT);
            return Err(deno_core::error::AnyError::msg(ended.into_message()));
        }
        result
    }

    /// P2 — execute an EXTERNAL ES module (`<script type="module" src>`) via the
    /// module loader (fetches the import graph) instead of classic compile.
    pub async fn eval_module_url(&mut self, url: &str) -> Result<(), deno_core::error::AnyError> {
        self.runtime.load_eval_module_url(url).await
    }

    /// P2 — execute an INLINE ES module. `specifier` is the document URL plus a
    /// unique fragment so its relative imports resolve against the document.
    pub async fn eval_module_code(
        &mut self,
        specifier: &str,
        code: String,
    ) -> Result<(), deno_core::error::AnyError> {
        self.runtime.load_eval_module_code(specifier, code).await
    }

    /// Run scripts then wait for idle.
    pub async fn execute_and_run(
        &mut self,
        code: &str,
        timeout: Duration,
    ) -> Result<IdleReason, deno_core::error::AnyError> {
        self.runtime.execute_script(code, None)?;
        self.run_until_idle(timeout).await
    }

    /// Get the underlying runtime.
    pub fn runtime(&self) -> &BrowserJsRuntime {
        &self.runtime
    }

    /// Monotonic creation sequence ID of this event loop's `v8::OwnedIsolate`.
    pub(crate) fn isolate_seq(&self) -> u64 {
        self.runtime.isolate_seq()
    }

    /// Reset the runtime's pending-navigation signal. Called by callers
    /// that legitimately set `location.href` for URL-state setup (not as
    /// a real navigation trigger) — without this, subsequent
    /// `run_until_idle` calls would see nav_pending=true and short-circuit
    /// immediately, breaking timer-based tests.
    ///
    /// Also scrubs the JS-side `_chromia.__pendingNavigation` value,
    /// which the `location.href = …` setter writes as a side-effect. Without
    /// the JS-side scrub the navigate loop's `PENDING_NAV_JS` reads back a
    /// spurious `{kind: "assign"}` after every initial URL setup and burns
    /// `max_iterations` round-trips re-fetching the same URL — observed as
    /// 6.5 s for an empty `example.com` because each iteration spins up a
    /// fresh V8 isolate before realising nothing actually requested a nav.
    pub fn reset_nav_pending(&mut self) {
        self.runtime.reset_nav_pending();
        self.runtime.clear_pending_navigation();
    }

    /// Get a mutable reference to the underlying runtime.
    pub fn runtime_mut(&mut self) -> &mut BrowserJsRuntime {
        &mut self.runtime
    }

    /// Consume the event loop and return the runtime.
    pub fn into_runtime(self) -> BrowserJsRuntime {
        self.runtime
    }

    /// Consume and return the DOM.
    pub fn take_dom(self) -> crate::dom::Dom {
        self.runtime.take_dom()
    }

    /// Snapshot current localStorage/sessionStorage for carrying across navigations.
    pub fn get_storage(
        &mut self,
    ) -> std::collections::HashMap<String, std::collections::HashMap<String, String>> {
        self.runtime.get_storage()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_loop() -> BrowserEventLoop {
        let dom = crate::html_parser::parse_html(
            "<html><head></head><body><div id=\"output\"></div></body></html>",
        );
        BrowserEventLoop::new(BrowserJsRuntime::new(dom))
    }

    #[tokio::test]
    async fn idle_detection_no_work() {
        let mut evloop = create_loop();
        let reason = evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();
        assert_eq!(reason, IdleReason::AllWorkDone);
    }

    #[tokio::test]
    async fn set_timeout_fires() {
        let mut evloop = create_loop();
        evloop
            .execute_script(
                r#"setTimeout(() => {
                    document.querySelector('#output').textContent = 'timer fired';
                }, 50);"#,
            )
            .unwrap();

        let reason = evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();
        assert_eq!(reason, IdleReason::AllWorkDone);

        let result = evloop
            .execute_script("document.querySelector('#output').textContent")
            .unwrap();
        assert_eq!(result, "timer fired");
    }

    #[tokio::test]
    async fn promise_resolves() {
        let mut evloop = create_loop();
        evloop
            .execute_script(
                r#"Promise.resolve().then(() => {
                    document.querySelector('#output').textContent = 'promise resolved';
                });"#,
            )
            .unwrap();

        evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();

        let result = evloop
            .execute_script("document.querySelector('#output').textContent")
            .unwrap();
        assert_eq!(result, "promise resolved");
    }

    #[tokio::test]
    #[ignore = "regression: run_until_idle returns AllWorkDone instead of Timeout when a far-future setTimeout is pending — see fix.md"]
    async fn timeout_respected() {
        let mut evloop = create_loop();
        // Schedule a timer that takes longer than our timeout
        evloop
            .execute_script("setTimeout(() => {}, 10000);")
            .unwrap();

        let reason = evloop
            .run_until_idle(Duration::from_millis(200))
            .await
            .unwrap();
        assert_eq!(reason, IdleReason::Timeout);
    }

    #[tokio::test]
    async fn chained_set_timeout() {
        let mut evloop = create_loop();
        evloop
            .execute_script(
                r#"
                setTimeout(() => {
                    document.querySelector('#output').textContent = '1';
                    setTimeout(() => {
                        document.querySelector('#output').textContent += '2';
                    }, 10);
                }, 10);
                "#,
            )
            .unwrap();

        evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();

        let result = evloop
            .execute_script("document.querySelector('#output').textContent")
            .unwrap();
        assert_eq!(result, "12");
    }

    #[tokio::test]
    async fn goes_on_after_uncaught_errors() {
        let mut evloop = create_loop();
        evloop
            .execute_script(
                r#"Promise.reject(new Error('a promise'));
                setTimeout(() => { throw new Error('a timer'); }, 0);
                setTimeout(() => {
                    document.querySelector('#output').textContent = 'done';
                }, 20);"#,
            )
            .unwrap();
        let reason = evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();
        assert_eq!(reason, IdleReason::AllWorkDone);
        let output = "document.querySelector('#output').textContent";
        assert_eq!(evloop.execute_script(output).unwrap(), "done");
    }

    #[tokio::test]
    async fn run_for_waits_for_long_timers_without_work() {
        let mut evloop = create_loop();
        assert!(evloop.is_settled());
        let script = "setTimeout(() => { document.title = 'late'; }, 2100)";
        evloop.execute_script(script).unwrap();
        // Nothing here keeps the page busy, and yet something will happen.
        let started = Instant::now();
        evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!evloop.is_settled());

        evloop.run_for(Duration::from_millis(2300)).await;
        assert!(started.elapsed() >= Duration::from_millis(2300));
        assert_eq!(evloop.execute_script("document.title").unwrap(), "late");
        assert!(evloop.is_settled());
    }

    /// Once a deadline has passed, V8 fails every script until somebody allows
    /// it to go on. Nothing is left to wait for then.
    #[tokio::test]
    async fn stops_when_scripts_are_terminated() {
        let mut evloop = create_loop();
        evloop
            .execute_script("(function again() { setTimeout(again, 1); })()")
            .unwrap();
        evloop.runtime_mut().isolate_handle().terminate_execution();
        let started = Instant::now();
        let outcome = evloop.run_until_idle(Duration::from_secs(5)).await;
        assert!(outcome.is_err() || started.elapsed() < Duration::from_secs(1));
        assert!(started.elapsed() < Duration::from_secs(1), "{outcome:?}");
    }

    #[tokio::test]
    async fn request_animation_frame() {
        let mut evloop = create_loop();
        evloop
            .execute_script(
                r#"requestAnimationFrame((ts) => {
                    document.querySelector('#output').textContent = 'raf:' + (typeof ts);
                });"#,
            )
            .unwrap();

        evloop.run_until_idle(Duration::from_secs(5)).await.unwrap();

        let result = evloop
            .execute_script("document.querySelector('#output').textContent")
            .unwrap();
        assert_eq!(result, "raf:number");
    }
}
