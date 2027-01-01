//! Async Promise-awaiting JavaScript evaluation ([`Page::evaluate_with_options`]).
//!
//! Keeps `page.rs` untouched (Δ ≤ 0) and uses zero `v8::Global`s and zero
//! JS-visible globals: any pending `v8::Promise` is stashed in a single
//! constant API-private `v8::Private` slot on `globalThis` (invisible to
//! `Reflect.ownKeys`, `Object.getOwnPropertyNames`, `Object.getOwnPropertySymbols`,
//! `for..in`, and `Proxy`) and deleted on every exit path.

use crate::js_runtime::webidl::builder::{delete_private, get_private, set_private};
use crate::page::Page;
use crate::page_persistence::V8DeadlineWatcher;
use deno_core::v8;
use std::time::{Duration, Instant};

/// Default wall-clock timeout for Promise-awaiting JavaScript evaluation
/// (used by CDP `Runtime.evaluate` with `awaitPromise: true` and host callers).
pub const DEFAULT_EVAL_TIMEOUT: Duration = Duration::from_secs(30);

/// Brief grace margin added to the async Promise poll loop's
/// `V8DeadlineWatcher` beyond the caller's `timeout` so benign idle pending
/// Promises exit cleanly via `rem.is_zero()` without needlessly firing
/// `terminate_execution()`, while CPU-bound async callbacks are still preempted.
const ASYNC_POLL_WATCHER_GRACE: Duration = Duration::from_millis(100);

/// Single constant API-private slot name on `globalThis` holding the pending
/// `v8::Promise` while `Page::evaluate_with_options` pumps the event loop.
/// Using a fixed key avoids interning unbounded `v8::Private::for_api` names
/// across long-lived sessions; `&mut Page` statically prevents concurrent calls.
const PENDING_EVAL_PROMISE_KEY: &str = "chromia::eval_pending_promise";

/// Returns `true` when an error message from [`Page::evaluate_with_options`]
/// or [`Page::evaluate_json_with_options`] represents a wall-clock timeout
/// while executing JS or awaiting a Promise.
pub fn is_eval_timeout_error(err: &str) -> bool {
    err.contains("evaluate timed out")
}

/// Resolve an optional evaluation timeout: explicit durations are preserved,
/// Promise-awaiting calls default to [`DEFAULT_EVAL_TIMEOUT`], and sync calls
/// without an explicit timeout use `Duration::ZERO` (no deadline watcher).
pub(crate) fn resolve_eval_timeout(await_promise: bool, timeout: Option<Duration>) -> Duration {
    match timeout {
        Some(d) => d,
        None if await_promise => DEFAULT_EVAL_TIMEOUT,
        None => Duration::ZERO,
    }
}

pub(crate) enum JsonConvertOutcome {
    Ok(serde_json::Value),
    Err(String),
    Terminated,
}

pub(crate) enum InitialEvalJsonOutcome {
    Settled(Result<serde_json::Value, String>),
    Pending,
    Terminated,
}

pub(crate) enum PollPromiseJsonOutcome {
    Pending,
    Fulfilled(serde_json::Value),
    Failed(String),
    Terminated,
}

/// Serialize a V8 value natively in C++ via `v8::json::stringify`, completely
/// bypassing any page-side `window.JSON.stringify` monkey-patching.
///
/// - `undefined` and non-JSON top-level values where `v8::json::stringify`
///   returns `None` without throwing (e.g., functions, symbols) map to
///   `serde_json::Value::Null`.
/// - Exceptions thrown during serialization (e.g., `BigInt`, circular
///   references, throwing getters or `.toJSON()`) return `Err(message)`.
/// - Execution termination (deadline watcher) returns `Terminated`.
pub(crate) fn v8_value_to_json(
    scope: &mut v8::PinScope<'_, '_>,
    val: v8::Local<'_, v8::Value>,
) -> JsonConvertOutcome {
    if val.is_undefined() {
        return JsonConvertOutcome::Ok(serde_json::Value::Null);
    }

    v8::tc_scope!(let tc, scope);
    match v8::json::stringify(tc, val) {
        Some(json_str) => {
            let raw = json_str.to_rust_string_lossy(tc);
            // V8's `v8::JSON::Stringify` returns the unquoted string `"undefined"`
            // for non-JSON top-level values (functions, symbols, or objects whose
            // `.toJSON()` returns `undefined`), whereas an actual JS string
            // `"undefined"` is serialized quoted as `"\"undefined\""`.
            if raw == "undefined" {
                return JsonConvertOutcome::Ok(serde_json::Value::Null);
            }
            match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(parsed) => JsonConvertOutcome::Ok(parsed),
                Err(e) => {
                    JsonConvertOutcome::Err(format!("failed to parse native V8 JSON output: {e}"))
                }
            }
        }
        None => {
            if tc.has_terminated() {
                return JsonConvertOutcome::Terminated;
            }
            if let Some(exc) = tc.exception() {
                return JsonConvertOutcome::Err(stringify_v8_value(tc, exc));
            }
            // Top-level function / symbol / undefined -> null per JSON semantics.
            JsonConvertOutcome::Ok(serde_json::Value::Null)
        }
    }
}

pub(crate) fn run_initial_eval_json(
    scope: &mut v8::PinScope<'_, '_>,
    stash_global: v8::Local<'_, v8::Object>,
    slot_key: &str,
    js: &str,
    await_promise: bool,
) -> InitialEvalJsonOutcome {
    delete_private(scope, stash_global, slot_key);

    let Some(source) = v8::String::new(scope, js) else {
        return InitialEvalJsonOutcome::Settled(Err("failed to create V8 string".to_string()));
    };

    v8::tc_scope!(let tc, scope);
    let Some(script) = v8::Script::compile(tc, source, None) else {
        if tc.has_terminated() {
            return InitialEvalJsonOutcome::Terminated;
        }
        let msg = tc
            .exception()
            .map(|exc| stringify_v8_value(tc, exc))
            .unwrap_or_else(|| "script compilation failed".to_string());
        return InitialEvalJsonOutcome::Settled(Err(msg));
    };

    let Some(val) = script.run(tc) else {
        if tc.has_terminated() {
            return InitialEvalJsonOutcome::Terminated;
        }
        let msg = tc
            .exception()
            .map(|exc| stringify_v8_value(tc, exc))
            .unwrap_or_else(|| "script execution failed".to_string());
        return InitialEvalJsonOutcome::Settled(Err(msg));
    };

    let value_to_serialize = if !await_promise {
        val
    } else if let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) {
        match promise.state() {
            v8::PromiseState::Fulfilled => promise.result(tc),
            v8::PromiseState::Rejected => {
                promise.mark_as_handled();
                let reason = promise.result(tc);
                return InitialEvalJsonOutcome::Settled(Err(stringify_v8_value(tc, reason)));
            }
            v8::PromiseState::Pending => {
                promise.mark_as_handled();
                set_private(tc, stash_global, slot_key, promise.into());
                return InitialEvalJsonOutcome::Pending;
            }
        }
    } else {
        val
    };

    match v8_value_to_json(tc, value_to_serialize) {
        JsonConvertOutcome::Ok(json_val) => InitialEvalJsonOutcome::Settled(Ok(json_val)),
        JsonConvertOutcome::Err(msg) => InitialEvalJsonOutcome::Settled(Err(msg)),
        JsonConvertOutcome::Terminated => InitialEvalJsonOutcome::Terminated,
    }
}

pub(crate) fn poll_stashed_promise_json(
    scope: &mut v8::PinScope<'_, '_>,
    slot_key: &str,
) -> PollPromiseJsonOutcome {
    let global = scope.get_current_context().global(scope);
    let Some(val) = get_private(scope, global, slot_key) else {
        return PollPromiseJsonOutcome::Failed("pending evaluation promise missing".to_string());
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) else {
        return PollPromiseJsonOutcome::Failed("pending evaluation slot invalid".to_string());
    };
    match promise.state() {
        v8::PromiseState::Pending => PollPromiseJsonOutcome::Pending,
        v8::PromiseState::Fulfilled => {
            let res = promise.result(scope);
            match v8_value_to_json(scope, res) {
                JsonConvertOutcome::Ok(json_val) => PollPromiseJsonOutcome::Fulfilled(json_val),
                JsonConvertOutcome::Err(msg) => PollPromiseJsonOutcome::Failed(msg),
                JsonConvertOutcome::Terminated => PollPromiseJsonOutcome::Terminated,
            }
        }
        v8::PromiseState::Rejected => {
            promise.mark_as_handled();
            let reason = promise.result(scope);
            PollPromiseJsonOutcome::Failed(stringify_v8_value(scope, reason))
        }
    }
}

enum InitialEvalOutcome {
    Settled(Result<String, String>),
    Pending,
    Terminated,
}

enum PollPromiseOutcome {
    Pending,
    Fulfilled(String),
    Rejected(String),
}

fn stringify_v8_value(scope: &mut v8::PinScope<'_, '_>, val: v8::Local<'_, v8::Value>) -> String {
    v8::tc_scope!(let tc, scope);
    if let Some(s) = val.to_string(tc) {
        return s.to_rust_string_lossy(tc);
    }
    tc.reset();
    if let Some(s) = val.to_detail_string(tc) {
        return s.to_rust_string_lossy(tc);
    }
    String::new()
}

fn clear_pending_promise(scope: &mut v8::PinScope<'_, '_>) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PENDING_EVAL_PROMISE_KEY);
}

fn run_initial_eval(
    scope: &mut v8::PinScope<'_, '_>,
    js: &str,
    await_promise: bool,
) -> InitialEvalOutcome {
    // Scrub any stale pending slot left by an externally cancelled future.
    clear_pending_promise(scope);

    let Some(source) = v8::String::new(scope, js) else {
        return InitialEvalOutcome::Settled(Err("failed to create V8 string".to_string()));
    };

    v8::tc_scope!(let tc, scope);
    let Some(script) = v8::Script::compile(tc, source, None) else {
        if tc.has_terminated() {
            return InitialEvalOutcome::Terminated;
        }
        let msg = tc
            .exception()
            .map(|exc| stringify_v8_value(tc, exc))
            .unwrap_or_else(|| "script compilation failed".to_string());
        return InitialEvalOutcome::Settled(Err(msg));
    };

    let Some(val) = script.run(tc) else {
        if tc.has_terminated() {
            return InitialEvalOutcome::Terminated;
        }
        let msg = tc
            .exception()
            .map(|exc| stringify_v8_value(tc, exc))
            .unwrap_or_else(|| "script execution failed".to_string());
        return InitialEvalOutcome::Settled(Err(msg));
    };

    if !await_promise {
        return InitialEvalOutcome::Settled(Ok(stringify_v8_value(tc, val)));
    }

    let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) else {
        return InitialEvalOutcome::Settled(Ok(stringify_v8_value(tc, val)));
    };

    match promise.state() {
        v8::PromiseState::Fulfilled => {
            let res = promise.result(tc);
            InitialEvalOutcome::Settled(Ok(stringify_v8_value(tc, res)))
        }
        v8::PromiseState::Rejected => {
            promise.mark_as_handled();
            let reason = promise.result(tc);
            InitialEvalOutcome::Settled(Err(stringify_v8_value(tc, reason)))
        }
        v8::PromiseState::Pending => {
            // Mark as handled because Rust is actively awaiting its settlement:
            // prevents deno_core's event loop from aborting with an unhandled
            // rejection before our poll loop observes `PromiseState::Rejected`.
            promise.mark_as_handled();
            let global = tc.get_current_context().global(tc);
            set_private(tc, global, PENDING_EVAL_PROMISE_KEY, promise.into());
            InitialEvalOutcome::Pending
        }
    }
}

fn poll_stashed_promise(scope: &mut v8::PinScope<'_, '_>) -> PollPromiseOutcome {
    let global = scope.get_current_context().global(scope);
    let Some(val) = get_private(scope, global, PENDING_EVAL_PROMISE_KEY) else {
        return PollPromiseOutcome::Rejected("pending evaluation promise missing".to_string());
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(val) else {
        return PollPromiseOutcome::Rejected("pending evaluation slot invalid".to_string());
    };
    match promise.state() {
        v8::PromiseState::Pending => PollPromiseOutcome::Pending,
        v8::PromiseState::Fulfilled => {
            let res = promise.result(scope);
            PollPromiseOutcome::Fulfilled(stringify_v8_value(scope, res))
        }
        v8::PromiseState::Rejected => {
            promise.mark_as_handled();
            let reason = promise.result(scope);
            PollPromiseOutcome::Rejected(stringify_v8_value(scope, reason))
        }
    }
}

impl Page {
    /// Delete any stashed pending-Promise `v8::Private` slot on `globalThis`.
    ///
    /// Called by host workers when an external cancellation (e.g. caller drop)
    /// drops an in-flight [`Page::evaluate_with_options`] future mid-`.await`
    /// so abandoned Promises do not stay rooted until the next evaluation.
    pub(crate) fn clear_pending_eval_promise(&mut self) {
        self.event_loop
            .runtime_mut()
            .with_scope(clear_pending_promise);
    }

    /// Evaluate JavaScript with optional Promise awaiting and a wall-clock
    /// timeout.
    ///
    /// - When `await_promise` is `false`, evaluates `js` synchronously (guarded
    ///   by a `V8DeadlineWatcher` bounded by `timeout` when non-zero) and
    ///   returns the stringified completion value immediately.
    /// - When `await_promise` is `true` and the completion value is a
    ///   `Promise`:
    ///   - Already `Fulfilled` → returns the stringified fulfillment value.
    ///   - Already `Rejected` → returns `Err` with the rejection reason.
    ///   - `Pending` → stashes the `v8::Promise` in a private `v8::Private`
    ///     slot on `globalThis`, pumps `event_loop.run_until_idle` and
    ///     `drain_cross_tab_events` until the Promise settles or `timeout`
    ///     expires, and always stops the deadline watcher, cancels
    ///     execution termination, and deletes the private slot before returning.
    /// - Never mutates `InternalPageState.js_terminated` on standalone eval
    ///   timeouts, so subsequent `evaluate` and `wait_for_spa` calls on the
    ///   same `Page` continue operating cleanly.
    pub async fn evaluate_with_options(
        &mut self,
        js: &str,
        await_promise: bool,
        timeout: Duration,
    ) -> Result<String, deno_core::error::AnyError> {
        if let Some(reason) = self.memory_error() {
            return Err(reason);
        }
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();

        let t0 = Instant::now();
        let sync_watcher = (!timeout.is_zero()).then(|| {
            V8DeadlineWatcher::new(self.event_loop.runtime_mut().isolate_handle(), timeout)
        });

        let initial = self
            .event_loop
            .runtime_mut()
            .with_scope(|scope| run_initial_eval(scope, js, await_promise));

        // Always stop the sync-phase watcher and cancel any termination
        // immediately so the isolate is recovered before returning or entering
        // the async Promise poll loop. Do NOT set `js_terminated = true` here:
        // that flag is strictly for mid-build/mid-nav React hydration aborts.
        let sync_fired = sync_watcher.is_some_and(V8DeadlineWatcher::stop_and_was_fired);
        self.event_loop.runtime_mut().cancel_terminate_execution();

        match initial {
            InitialEvalOutcome::Settled(res) => {
                return res.map_err(deno_core::error::AnyError::msg);
            }
            InitialEvalOutcome::Terminated => {
                let _ = sync_fired;
                return Err(deno_core::error::AnyError::msg(self.why_stopped(format!(
                    "evaluate timed out after {}ms",
                    timeout.as_millis()
                ))));
            }
            InitialEvalOutcome::Pending => {}
        }

        // Arm the async poll watcher with a brief grace margin beyond `timeout`
        // so benign idle pending Promises exit cleanly via `rem.is_zero()`
        // without firing `terminate_execution()`, while CPU-bound async timers
        // or microtasks are still preempted.
        let rem0 = timeout.saturating_sub(t0.elapsed());
        let mut async_watcher = (!rem0.is_zero()).then(|| {
            V8DeadlineWatcher::new(
                self.event_loop.runtime_mut().isolate_handle(),
                rem0.saturating_add(ASYNC_POLL_WATCHER_GRACE),
            )
        });

        let mut settled: Option<Result<String, String>> = None;

        loop {
            let rem = timeout.saturating_sub(t0.elapsed());
            let watcher_fired = async_watcher
                .as_ref()
                .is_some_and(V8DeadlineWatcher::was_fired);
            if rem.is_zero() || watcher_fired || self.memory_error().is_some() {
                break;
            }

            let tick_t0 = Instant::now();
            let step = Duration::from_millis(50).min(rem);
            crate::js_runtime::module_loader::set_document_url(&self.url);
            if let Err(e) = self.event_loop.run_until_idle(step).await {
                tracing::debug!(error = %e, "evaluate_with_options event loop error");
            }
            self.event_loop.runtime_mut().drain_cross_tab_events();

            match self
                .event_loop
                .runtime_mut()
                .with_scope(poll_stashed_promise)
            {
                PollPromiseOutcome::Fulfilled(val) => {
                    settled = Some(Ok(val));
                    break;
                }
                PollPromiseOutcome::Rejected(reason) => {
                    settled = Some(Err(reason));
                    break;
                }
                PollPromiseOutcome::Pending => {}
            }

            let tick_elapsed = tick_t0.elapsed();
            let rem_after = timeout.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(15) && !rem_after.is_zero() {
                let pause = Duration::from_millis(15)
                    .saturating_sub(tick_elapsed)
                    .min(rem_after);
                tokio::time::sleep(pause).await;
            } else {
                tokio::task::yield_now().await;
            }
        }

        // Always stop the watcher and cancel execution termination
        // BEFORE checking the final promise state and deleting the private slot.
        // Do NOT set `js_terminated = true` on standalone eval timeouts so
        // subsequent `wait_for_spa()` calls on this `Page` stay fully functional.
        let _async_fired = async_watcher
            .take()
            .is_some_and(V8DeadlineWatcher::stop_and_was_fired);
        self.event_loop.runtime_mut().cancel_terminate_execution();

        let final_outcome = self.event_loop.runtime_mut().with_scope(|scope| {
            let outcome = if let Some(res) = settled {
                Some(res)
            } else {
                match poll_stashed_promise(scope) {
                    PollPromiseOutcome::Fulfilled(val) => Some(Ok(val)),
                    PollPromiseOutcome::Rejected(reason) => Some(Err(reason)),
                    PollPromiseOutcome::Pending => None,
                }
            };
            clear_pending_promise(scope);
            outcome
        });

        match final_outcome {
            Some(Ok(val)) => Ok(val),
            Some(Err(reason)) => Err(deno_core::error::AnyError::msg(reason)),
            None => Err(deno_core::error::AnyError::msg(self.why_stopped(format!(
                "evaluate timed out awaiting Promise after {}ms",
                timeout.as_millis()
            )))),
        }
    }

    /// Evaluate JavaScript synchronously and serialize the result natively in
    /// V8 C++ (`v8::json::stringify`) into [`serde_json::Value`], bypassing any
    /// JS-side `window.JSON.stringify` monkey-patching and leaving zero leaked
    /// globals.
    pub fn evaluate_json(&mut self, js: &str) -> Result<serde_json::Value, String> {
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();

        match self.event_loop.runtime_mut().with_scope(|scope| {
            let global = scope.get_current_context().global(scope);
            run_initial_eval_json(scope, global, PENDING_EVAL_PROMISE_KEY, js, false)
        }) {
            InitialEvalJsonOutcome::Settled(res) => res,
            InitialEvalJsonOutcome::Terminated => Err("evaluate timed out".to_string()),
            InitialEvalJsonOutcome::Pending => {
                Err("unexpected pending Promise in synchronous evaluate_json".to_string())
            }
        }
    }

    /// Evaluate JavaScript with optional Promise awaiting and wall-clock
    /// timeout, serializing the completion value natively in V8 C++
    /// (`v8::json::stringify`) with zero JS wrapper strings or global leakage.
    pub async fn evaluate_json_with_options(
        &mut self,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<serde_json::Value, String> {
        if let Some(reason) = self.memory_error() {
            return Err(reason.to_string());
        }
        let effective_timeout = resolve_eval_timeout(await_promise, timeout);
        crate::js_runtime::module_loader::set_document_url(&self.url);
        self.event_loop.runtime_mut().drain_cross_tab_events();

        let t0 = Instant::now();
        let sync_watcher = (!effective_timeout.is_zero()).then(|| {
            V8DeadlineWatcher::new(
                self.event_loop.runtime_mut().isolate_handle(),
                effective_timeout,
            )
        });

        let initial = self.event_loop.runtime_mut().with_scope(|scope| {
            let global = scope.get_current_context().global(scope);
            run_initial_eval_json(scope, global, PENDING_EVAL_PROMISE_KEY, js, await_promise)
        });

        let _sync_fired = sync_watcher.is_some_and(V8DeadlineWatcher::stop_and_was_fired);
        self.event_loop.runtime_mut().cancel_terminate_execution();

        match initial {
            InitialEvalJsonOutcome::Settled(res) => return res,
            InitialEvalJsonOutcome::Terminated => {
                return Err(self.why_stopped(format!(
                    "evaluate timed out after {}ms",
                    effective_timeout.as_millis()
                )));
            }
            InitialEvalJsonOutcome::Pending => {}
        }

        let rem0 = effective_timeout.saturating_sub(t0.elapsed());
        let mut async_watcher = (!rem0.is_zero()).then(|| {
            V8DeadlineWatcher::new(
                self.event_loop.runtime_mut().isolate_handle(),
                rem0.saturating_add(ASYNC_POLL_WATCHER_GRACE),
            )
        });

        let mut settled: Option<Result<serde_json::Value, String>> = None;
        let mut terminated = false;

        loop {
            let rem = effective_timeout.saturating_sub(t0.elapsed());
            let watcher_fired = async_watcher
                .as_ref()
                .is_some_and(V8DeadlineWatcher::was_fired);
            if rem.is_zero() || watcher_fired || self.memory_error().is_some() {
                break;
            }

            let tick_t0 = Instant::now();
            let step = Duration::from_millis(50).min(rem);
            crate::js_runtime::module_loader::set_document_url(&self.url);
            if let Err(e) = self.event_loop.run_until_idle(step).await {
                tracing::debug!(error = %e, "evaluate_json_with_options event loop error");
            }
            self.event_loop.runtime_mut().drain_cross_tab_events();

            match self
                .event_loop
                .runtime_mut()
                .with_scope(|scope| poll_stashed_promise_json(scope, PENDING_EVAL_PROMISE_KEY))
            {
                PollPromiseJsonOutcome::Fulfilled(val) => {
                    settled = Some(Ok(val));
                    break;
                }
                PollPromiseJsonOutcome::Failed(reason) => {
                    settled = Some(Err(reason));
                    break;
                }
                PollPromiseJsonOutcome::Terminated => {
                    terminated = true;
                    break;
                }
                PollPromiseJsonOutcome::Pending => {}
            }

            let tick_elapsed = tick_t0.elapsed();
            let rem_after = effective_timeout.saturating_sub(t0.elapsed());
            if tick_elapsed < Duration::from_millis(15) && !rem_after.is_zero() {
                let pause = Duration::from_millis(15)
                    .saturating_sub(tick_elapsed)
                    .min(rem_after);
                tokio::time::sleep(pause).await;
            } else {
                tokio::task::yield_now().await;
            }
        }

        let async_fired = async_watcher
            .take()
            .is_some_and(V8DeadlineWatcher::stop_and_was_fired);
        self.event_loop.runtime_mut().cancel_terminate_execution();

        let final_outcome = self.event_loop.runtime_mut().with_scope(|scope| {
            let outcome = if let Some(res) = settled {
                Some(res)
            } else if terminated || async_fired {
                None
            } else {
                match poll_stashed_promise_json(scope, PENDING_EVAL_PROMISE_KEY) {
                    PollPromiseJsonOutcome::Fulfilled(val) => Some(Ok(val)),
                    PollPromiseJsonOutcome::Failed(reason) => Some(Err(reason)),
                    PollPromiseJsonOutcome::Terminated | PollPromiseJsonOutcome::Pending => None,
                }
            };
            clear_pending_promise(scope);
            outcome
        });

        match final_outcome {
            Some(Ok(val)) => Ok(val),
            Some(Err(reason)) => Err(reason),
            None => Err(self.why_stopped(format!(
                "evaluate timed out awaiting Promise after {}ms",
                effective_timeout.as_millis()
            ))),
        }
    }

    /// Why a script has no result: it needed too much memory, or else too much
    /// time.
    fn why_stopped(&mut self, timed_out: String) -> String {
        let reason = self.memory_error();
        reason.map_or(timed_out, |reason| reason.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn evaluate_with_options_sync_and_promise_cases() {
        let mut page = Page::from_html("<html><body><div id='x'>hi</div></body></html>", None)
            .await
            .unwrap();

        // Non-Promise value with await_promise=false and true.
        assert_eq!(
            page.evaluate_with_options("21 * 2", false, Duration::from_secs(2))
                .await
                .unwrap(),
            "42"
        );
        assert_eq!(
            page.evaluate_with_options(
                "document.getElementById('x').textContent",
                true,
                Duration::from_secs(2)
            )
            .await
            .unwrap(),
            "hi"
        );

        // Already-fulfilled Promise.
        assert_eq!(
            page.evaluate_with_options("Promise.resolve('instant')", true, Duration::from_secs(2))
                .await
                .unwrap(),
            "instant"
        );

        // Already-rejected Promise.
        let rej = page
            .evaluate_with_options(
                "Promise.reject(new Error('immediate-fail'))",
                true,
                Duration::from_secs(2),
            )
            .await
            .unwrap_err();
        assert!(
            rej.to_string().contains("immediate-fail"),
            "unexpected rejection: {rej}"
        );

        // Async timer-backed Promise resolution.
        assert_eq!(
            page.evaluate_with_options(
                "new Promise(r => setTimeout(() => r('delayed-ok'), 35))",
                true,
                Duration::from_secs(3),
            )
            .await
            .unwrap(),
            "delayed-ok"
        );

        // Async IIFE returning JSON string.
        assert_eq!(
            page.evaluate_with_options(
                "(async () => { await new Promise(r => setTimeout(r, 20)); return JSON.stringify({ok: true}); })()",
                true,
                Duration::from_secs(3),
            )
            .await
            .unwrap(),
            r#"{"ok":true}"#
        );

        // Async timer-backed Promise rejection.
        let async_rej = page
            .evaluate_with_options(
                "new Promise((_, rej) => setTimeout(() => rej(new Error('async-boom')), 25))",
                true,
                Duration::from_secs(3),
            )
            .await
            .unwrap_err();
        assert!(
            async_rej.to_string().contains("async-boom"),
            "unexpected async rejection: {async_rej}"
        );

        // Pending Promise timeout + clean isolate recovery (must NOT poison js_terminated).
        let timed = page
            .evaluate_with_options("new Promise(() => {})", true, Duration::from_millis(120))
            .await
            .unwrap_err();
        assert!(
            is_eval_timeout_error(&timed.to_string()),
            "expected timeout error, got: {timed}"
        );
        assert!(
            !page.event_loop().runtime_mut().is_js_terminated(),
            "standalone Promise eval timeout must not set js_terminated"
        );

        // Sync infinite loop timeout + clean isolate recovery (must NOT poison js_terminated).
        let spin_timed = page
            .evaluate_with_options("while (true) {}", false, Duration::from_millis(120))
            .await
            .unwrap_err();
        assert!(
            is_eval_timeout_error(&spin_timed.to_string()),
            "expected spin timeout error, got: {spin_timed}"
        );
        assert!(
            !page.event_loop().runtime_mut().is_js_terminated(),
            "standalone sync eval timeout must not set js_terminated"
        );

        // Subsequent wait_for_spa() on the same Page must pump normally after eval timeouts.
        page.evaluate(
            "setTimeout(() => { const d = document.createElement('div'); d.id = 'post-eval-ok'; document.body.appendChild(d); }, 40);",
        )
        .unwrap();
        let wait_opts = crate::SpaWaitOptions {
            wait_for_selector: Some("#post-eval-ok".to_string()),
            ..Default::default()
        };
        page.wait_for_spa(&wait_opts, Duration::from_secs(2))
            .await
            .expect("wait_for_spa must succeed on Page after standalone eval timeouts");

        // Explicit pending-slot cleanup helper is safe and leaves zero leaked globals.
        page.clear_pending_eval_promise();
        assert_eq!(
            page.evaluate_with_options("100 + 23", true, Duration::from_secs(2))
                .await
                .unwrap(),
            "123"
        );
        let leaked = page
            .evaluate(
                "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia') || String(k).includes('eval_pending')).length",
            )
            .unwrap();
        assert_eq!(leaked, "0");
    }
}
