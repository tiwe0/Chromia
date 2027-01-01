//! Condvar-backed V8 execution deadline watcher ([`V8DeadlineWatcher`]) and
//! RAII action guard ([`V8ActionGuard`]).
//!
//! Uses `Arc<(Mutex<bool>, Condvar)>` so normal fast-path cancellation wakes
//! and joins the watcher thread in microseconds rather than sleeping through a
//! fixed polling quantum, while still guaranteeing race-free
//! `terminate_execution()` preemption on runaway JavaScript.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// RAII guard that fires `terminate_execution` on a V8 isolate after a
/// deadline expires, unless cancelled/dropped first.
///
/// Used by `Page` navigation builds, drain iterations, `wait_for_spa`,
/// `evaluate_with_options`, `evaluate_json_with_options`, and discrete
/// interaction/extract actions to bound how long CPU-bound JS can run without
/// yielding to Tokio.
pub(crate) struct V8DeadlineWatcher {
    state: Arc<(Mutex<bool>, Condvar)>,
    fired: Arc<AtomicBool>,
    started_at: Instant,
    deadline: Duration,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl V8DeadlineWatcher {
    pub(crate) fn new(isolate: deno_core::v8::IsolateHandle, deadline: Duration) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let fired = Arc::new(AtomicBool::new(false));
        let started_at = Instant::now();
        let state_clone = Arc::clone(&state);
        let fired_clone = Arc::clone(&fired);
        let handle = std::thread::spawn(move || {
            let (lock, cvar) = &*state_clone;
            let mut cancelled = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if *cancelled {
                    return;
                }
                let remaining = deadline.saturating_sub(started_at.elapsed());
                if remaining.is_zero() {
                    break;
                }
                let (guard, _) = cvar
                    .wait_timeout(cancelled, remaining)
                    .unwrap_or_else(|e| e.into_inner());
                cancelled = guard;
            }
            if !*cancelled {
                fired_clone.store(true, Ordering::Release);
                // Release mutex before invoking V8 C++ FFI.
                drop(cancelled);
                tracing::debug!(
                    deadline_ms = deadline.as_millis(),
                    "[V8DeadlineWatcher] deadline expired — firing terminate_execution"
                );
                let ok = isolate.terminate_execution();
                tracing::debug!(ok, "[V8DeadlineWatcher] terminate_execution returned");
            }
        });
        Self {
            state,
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
        self.fired.load(Ordering::Acquire)
    }

    fn cancel_and_join(&mut self) {
        if let Some(h) = self.handle.take() {
            let (lock, cvar) = &*self.state;
            {
                let mut cancelled = lock.lock().unwrap_or_else(|e| e.into_inner());
                *cancelled = true;
            }
            cvar.notify_one();
            let _ = h.join();
        }
    }

    /// Stop and join the watcher thread BEFORE checking whether it fired
    /// `terminate_execution()`, eliminating any check-before-drop race window.
    pub(crate) fn stop_and_was_fired(mut self) -> bool {
        self.cancel_and_join();
        self.fired.load(Ordering::Acquire)
    }
}

impl Drop for V8DeadlineWatcher {
    fn drop(&mut self) {
        self.cancel_and_join();
    }
}

/// Scoped RAII guard wrapping [`V8DeadlineWatcher`] for discrete interaction
/// actions (`click`, `type_text`, `scroll`, `extract`, frame evals). Stops/joins
/// the watcher and calls `cancel_terminate_execution()` on both normal
/// completion and async drop without poisoning `InternalPageState.js_terminated`.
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

#[cfg(test)]
mod tests {
    use super::{V8ActionGuard, V8DeadlineWatcher};
    use crate::js_runtime::BrowserJsRuntime;
    use std::time::{Duration, Instant};

    #[test]
    fn condvar_cancel_wakes_immediately_without_20ms_sleep() {
        let dom = crate::html_parser::parse_html("<html><body></body></html>");
        let mut rt = BrowserJsRuntime::new(dom);
        let handle = rt.isolate_handle();

        // Warm one watcher, then assert immediate cancel stays well under 5ms
        // (and 10 consecutive cycles never hit 10 x 20ms = 200ms).
        let warm = V8DeadlineWatcher::new(handle.clone(), Duration::from_secs(5));
        assert!(!warm.stop_and_was_fired());

        let t_single = Instant::now();
        let watcher = V8DeadlineWatcher::new(handle.clone(), Duration::from_secs(5));
        assert!(!watcher.stop_and_was_fired());
        let single_elapsed = t_single.elapsed();
        assert!(
            single_elapsed < Duration::from_millis(5),
            "expected V8DeadlineWatcher::stop_and_was_fired < 5ms, got {single_elapsed:?}"
        );

        let t_batch = Instant::now();
        for _ in 0..10 {
            let guard = V8ActionGuard::new(handle.clone(), Duration::from_secs(5));
            assert!(!guard.finish());
        }
        let batch_elapsed = t_batch.elapsed();
        assert!(
            batch_elapsed < Duration::from_millis(40),
            "expected 10 V8ActionGuard cycles < 40ms, got {batch_elapsed:?}"
        );
    }

    #[test]
    fn runaway_infinite_loop_still_preempts_within_deadline_and_recovers() {
        let dom = crate::html_parser::parse_html("<html><body></body></html>");
        let mut rt = BrowserJsRuntime::new(dom);
        let handle = rt.isolate_handle();

        let t0 = Instant::now();
        let watcher = V8DeadlineWatcher::new(handle, Duration::from_millis(60));
        let res = rt.execute_script("while (true) {}", None);
        let fired = watcher.stop_and_was_fired();
        rt.cancel_terminate_execution();
        let elapsed = t0.elapsed();

        assert!(res.is_err(), "infinite loop must terminate with error");
        assert!(fired, "watcher must report fired=true on runaway loop");
        assert!(
            elapsed < Duration::from_millis(500),
            "infinite loop should preempt near 60ms deadline, took {elapsed:?}"
        );

        // Isolate must remain healthy after cancel_terminate_execution().
        let after = rt
            .execute_script("21 * 2", None)
            .expect("isolate recovers after preemption");
        assert_eq!(after, "42");
    }
}
