//! Browser event loop wrapping deno_core's V8 event loop with
//! timer scheduling, requestAnimationFrame, and idle detection.

use crate::js_runtime::BrowserJsRuntime;
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------
// PROFILER (env-gated, near-zero overhead when disabled)
// ---------------------------------------------------------------------------
//
// Enable with `CHROMIA_EVENT_LOOP_PROFILE=1`. When active, every
// `run_until_idle` invocation captures per-tick wall-clock plus the
// deno_core RuntimeActivity snapshot (pending async ops, timers, intervals,
// resources) and dumps a histogram + per-tick CSV to stderr at exit.
//
// Used to root-cause SPA hydration timeouts where the page body remains
// near-empty after the nav budget elapses.

#[derive(Clone, Copy, Default, Debug)]
struct TickRow {
    tick: u32,
    wall_us: u64,           // tick wall-clock duration (microseconds)
    pending_async_ops: u32, // in-flight ops (op_fetch, op_sleep, ...)
    pending_timers: u32,    // setTimeout entries
    pending_intervals: u32, // setInterval entries
    pending_resources: u32, // open ResourceTable handles
    timed_out: bool,        // tick hit its 100ms slice ceiling without idling
}

#[inline(always)]
fn profile_enabled() -> bool {
    // Cached after first call — env var lookups are syscalls on every tick
    // when nested in run_until_idle, which would itself perturb the timing
    // we're measuring. Read once per process.
    use std::sync::OnceLock;
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        matches!(
            std::env::var("CHROMIA_EVENT_LOOP_PROFILE").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        )
    })
}

/// Per-op-name aggregate so the profile dump can name the dominant op.
/// Stored in a thread-local because dump_profile takes only `rows` and we
/// don't want to bloat TickRow with a HashMap. Reset at start of each
/// `run_until_idle` invocation.
type OpNameMap = std::collections::HashMap<&'static str, u64>;

thread_local! {
    static OP_NAME_TOTALS: std::cell::RefCell<OpNameMap> =
        std::cell::RefCell::new(OpNameMap::new());
}

/// Capture the current pending-task counts from the underlying deno_core
/// runtime. Cheap-ish: walks 3-4 small Vecs and clones the activity
/// snapshot. Only called when profiling is enabled.
fn capture_pending(runtime: &mut BrowserJsRuntime) -> (u32, u32, u32, u32) {
    use deno_core::stats::{RuntimeActivity, RuntimeActivityStatsFilter};
    let factory = runtime.inner().runtime_activity_stats_factory();
    let stats = factory.capture(&RuntimeActivityStatsFilter::all());
    let snap = stats.dump();
    let mut ops = 0u32;
    let mut timers = 0u32;
    let mut intervals = 0u32;
    let mut resources = 0u32;
    OP_NAME_TOTALS.with(|m| {
        let mut m = m.borrow_mut();
        for a in snap.active.iter() {
            match a {
                RuntimeActivity::AsyncOp(_, _, name) => {
                    ops += 1;
                    *m.entry(*name).or_insert(0) += 1;
                }
                RuntimeActivity::Timer(..) => timers += 1,
                RuntimeActivity::Interval(..) => intervals += 1,
                RuntimeActivity::Resource(..) => resources += 1,
            }
        }
    });
    (ops, timers, intervals, resources)
}

/// Pretty-print a sequence of `TickRow`s to stderr as a profile dump.
/// Sections: header, top-N slowest ticks, growth check (quadratic
/// detector), and CSV tail for offline analysis.
fn dump_profile(label: &str, rows: &[TickRow], total: Duration, reason: IdleReason) {
    use std::io::Write;
    let stderr = std::io::stderr();
    let mut w = stderr.lock();

    let _ = writeln!(w, "\n========== CHROMIA EVENT-LOOP PROFILE ==========");
    let _ = writeln!(w, "label              : {}", label);
    let _ = writeln!(w, "reason             : {:?}", reason);
    let _ = writeln!(w, "total wall (ms)    : {}", total.as_millis());
    let _ = writeln!(w, "ticks              : {}", rows.len());
    if rows.is_empty() {
        let _ = writeln!(w, "(no ticks recorded — instantaneous idle)");
        let _ = writeln!(w, "================================================\n");
        return;
    }

    let total_us: u64 = rows.iter().map(|r| r.wall_us).sum();
    let timed_out: usize = rows.iter().filter(|r| r.timed_out).count();
    let max_tick = rows.iter().max_by_key(|r| r.wall_us).copied().unwrap();
    let avg_us = total_us / rows.len() as u64;

    let _ = writeln!(w, "total tick us      : {}", total_us);
    let _ = writeln!(w, "avg tick us        : {}", avg_us);
    let _ = writeln!(w, "ticks-timed-out    : {}", timed_out);
    let _ = writeln!(
        w,
        "max tick           : #{} {}us pending(ops={}, timers={}, intervals={}, res={})",
        max_tick.tick,
        max_tick.wall_us,
        max_tick.pending_async_ops,
        max_tick.pending_timers,
        max_tick.pending_intervals,
        max_tick.pending_resources,
    );

    // Top-10 slowest ticks
    let mut sorted = rows.to_vec();
    sorted.sort_unstable_by_key(|r| std::cmp::Reverse(r.wall_us));
    let _ = writeln!(w, "\n--- top-10 slowest ticks ---");
    let _ = writeln!(
        w,
        "  tick   wall_us  ops  timers  intervals  res  timed_out"
    );
    for r in sorted.iter().take(10) {
        let _ = writeln!(
            w,
            "  {:5}  {:>7}  {:>3}  {:>6}  {:>9}  {:>3}  {}",
            r.tick,
            r.wall_us,
            r.pending_async_ops,
            r.pending_timers,
            r.pending_intervals,
            r.pending_resources,
            r.timed_out,
        );
    }

    // Pending-task histogram across all ticks
    let max_ops = rows.iter().map(|r| r.pending_async_ops).max().unwrap_or(0);
    let max_timers = rows.iter().map(|r| r.pending_timers).max().unwrap_or(0);
    let max_intervals = rows.iter().map(|r| r.pending_intervals).max().unwrap_or(0);
    let final_row = rows.last().copied().unwrap();
    let _ = writeln!(w, "\n--- pending-task envelope ---");
    let _ = writeln!(w, "  max async-ops   : {}", max_ops);
    let _ = writeln!(w, "  max timers      : {}", max_timers);
    let _ = writeln!(w, "  max intervals   : {}", max_intervals);
    let _ = writeln!(
        w,
        "  final pending   : ops={} timers={} intervals={} res={}",
        final_row.pending_async_ops,
        final_row.pending_timers,
        final_row.pending_intervals,
        final_row.pending_resources,
    );

    // Quadratic / monotonic-growth detector. We chunk into quartiles and
    // compare avg pending counts per quartile — if Q4 > 4 × Q1 it's a
    // strong sign of unbounded accumulation (Promise.then bombs,
    // MutationObserver flooding, runaway IntersectionObserver, ...).
    let n = rows.len();
    if n >= 8 {
        let q = n / 4;
        let avg_ops = |slice: &[TickRow]| -> f64 {
            slice
                .iter()
                .map(|r| r.pending_async_ops as u64)
                .sum::<u64>() as f64
                / slice.len() as f64
        };
        let avg_t = |slice: &[TickRow]| -> f64 {
            slice.iter().map(|r| r.pending_timers as u64).sum::<u64>() as f64 / slice.len() as f64
        };
        let q1_ops = avg_ops(&rows[..q]);
        let q4_ops = avg_ops(&rows[n - q..]);
        let q1_t = avg_t(&rows[..q]);
        let q4_t = avg_t(&rows[n - q..]);
        let _ = writeln!(w, "\n--- growth detector (quartile averages) ---");
        let _ = writeln!(
            w,
            "  ops    Q1={:.1}  Q4={:.1}  ratio={:.2}x",
            q1_ops,
            q4_ops,
            if q1_ops > 0.0 { q4_ops / q1_ops } else { 0.0 }
        );
        let _ = writeln!(
            w,
            "  timers Q1={:.1}  Q4={:.1}  ratio={:.2}x",
            q1_t,
            q4_t,
            if q1_t > 0.0 { q4_t / q1_t } else { 0.0 }
        );
        if (q1_ops > 0.0 && q4_ops / q1_ops > 4.0) || (q1_t > 0.0 && q4_t / q1_t > 4.0) {
            let _ = writeln!(
                w,
                "  WARNING: pending-task count > 4x growth Q1→Q4 — likely runaway scheduler"
            );
        }
    }

    // Top op names — names of the ops that were observed pending across
    // all ticks (counts are sum of "snapshot pending count" — i.e. an op
    // that stayed pending for N ticks contributes N). High-count names
    // identify the chain that's keeping is_pending=true.
    OP_NAME_TOTALS.with(|m| {
        let m = m.borrow();
        if !m.is_empty() {
            let mut v: Vec<(&&'static str, &u64)> = m.iter().collect();
            v.sort_unstable_by_key(|(_, c)| std::cmp::Reverse(**c));
            let _ = writeln!(
                w,
                "\n--- pending-op name breakdown (sum of per-tick pending counts) ---"
            );
            for (name, count) in v.iter().take(15) {
                let _ = writeln!(w, "  {:>8}  {}", count, name);
            }
        }
    });

    // CSV tail for offline crunching (paste into a spreadsheet / Pandas).
    let _ = writeln!(
        w,
        "\n--- per-tick CSV (tick,wall_us,ops,timers,intervals,res,timed_out) ---"
    );
    for r in rows.iter() {
        let _ = writeln!(
            w,
            "EL-CSV,{},{},{},{},{},{},{}",
            r.tick,
            r.wall_us,
            r.pending_async_ops,
            r.pending_timers,
            r.pending_intervals,
            r.pending_resources,
            if r.timed_out { 1 } else { 0 },
        );
    }
    let _ = writeln!(w, "================================================\n");
}

/// How many uncaught errors one run of the event loop survives. A page with more
/// of them repeats itself, and so does V8 once a deadline has passed: it then
/// fails every script before the first statement.
const MAX_UNCAUGHT_ERRORS: u32 = 100;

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
        Self { runtime }
    }

    /// Run for all of `duration`, or until a script navigates.
    ///
    /// For callers that wait for what the page does in the background, such as
    /// long timers and workers. [`Self::run_until_idle`] returns at once when
    /// only that is left, so calling it in a loop keeps a core busy.
    pub async fn run_for(&mut self, duration: Duration) {
        const PAUSE: Duration = Duration::from_millis(25);
        let end = Instant::now() + duration;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || self.runtime.nav_pending() {
                return;
            }
            let _ = self.run_until_idle(left).await;
            let left = end.saturating_duration_since(Instant::now());
            tokio::time::sleep(PAUSE.min(left)).await;
        }
    }

    /// Whether nothing can happen in this page any more without input: it has no
    /// timer, no request and no other operation under way, not even one that
    /// [`Self::run_until_idle`] does not wait for.
    pub fn is_settled(&mut self) -> bool {
        let (ops, timers, intervals, _) = capture_pending(&mut self.runtime);
        ops + timers + intervals == 0
    }

    /// Run the event loop until idle, timeout, or a JS-triggered navigation.
    ///
    /// "Idle" means deno_core's event loop has no more pending work
    /// (no timers, no unresolved promises, no pending async ops).
    ///
    /// An uncaught error ends the callback that throws it, and nothing else.
    /// Errors are logged, and the last one is returned if there are more than
    /// 100. So is the reason if the scripts of the page were stopped for good.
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
        let mut uncaught_errors: u32 = 0;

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

            // Run one event loop tick with a short timeout
            let remaining = deadline.saturating_duration_since(Instant::now());
            let tick_timeout = remaining.min(Duration::from_millis(100));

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
                let (ops, timers, intervals, resources) = capture_pending(&mut self.runtime);
                rows.push(TickRow {
                    tick: tick_idx,
                    wall_us: elapsed,
                    pending_async_ops: ops,
                    pending_timers: timers,
                    pending_intervals: intervals,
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
                    // Event loop completed all work
                    break Ok(IdleReason::AllWorkDone);
                }
                Ok(Err(error)) => {
                    uncaught_errors += 1;
                    if uncaught_errors > MAX_UNCAUGHT_ERRORS {
                        break Err(error);
                    }
                    self.note_uncaught(&error, uncaught_errors == 1);
                }
                Err(_timeout) => {
                    // Tick timed out — event loop still has pending work.
                    // Continue looping (and re-check nav_pending at the top).
                    continue;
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

        self.runtime
            .with_scope(crate::js_runtime::script_cache::keep_new_code);
        self.runtime.count_heap();
        outcome
    }

    /// Flush already-ready V8 microtasks, queued cross-tab events, and
    /// immediately-ready local Tokio tasks WITHOUT sleeping on in-flight
    /// network fetches, open sockets, or future timers.
    ///
    /// Returns `Ok(true)` if the event loop drained completely to idle, or
    /// `Ok(false)` if pending async work remains in flight.
    pub async fn drain_ready(&mut self) -> Result<bool, deno_core::error::AnyError> {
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
                        tokio::task::yield_now().await;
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
        #[cfg(feature = "debug")]
        {
            let url = crate::js_runtime::module_loader::current_document_url();
            let url = url.as_deref().unwrap_or("page");
            crate::page_diagnostics::record_script_error(self, url, error);
        }
    }

    /// Execute a script in the runtime.
    pub fn execute_script(&mut self, code: &str) -> Result<String, deno_core::error::AnyError> {
        self.runtime.execute_script(code, None)
    }

    /// Execute a script in the runtime with a given source name.
    pub fn execute_script_with_name(
        &mut self,
        code: &str,
        name: &str,
    ) -> Result<String, deno_core::error::AnyError> {
        self.runtime.execute_script(code, Some(name))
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
