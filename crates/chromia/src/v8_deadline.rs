//! Wall-clock deadlines for JavaScript that does not yield.
//!
//! One thread serves every isolate in the process and sleeps until the earliest
//! deadline. Guarding a script therefore costs one map insert and one map
//! remove, and stopping a watcher never waits for a thread to wake up.
//!
//! V8 ends one call from native code. What called it goes on, for example with
//! the next listener of an event, and that may never end either. So after its
//! deadline a page is ended again and again, until its watcher is stopped.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use deno_core::v8::IsolateHandle;

/// When a deadline expires, and a serial number that keeps keys unique.
type Key = (Instant, u64);

/// How long scripts can go on after their deadline until they are ended again.
const AGAIN: Duration = Duration::from_millis(10);

struct Script {
    isolate: IsolateHandle,
    /// The thread that runs it.
    thread: ThreadId,
}

/// Deadlines that have not been stopped.
struct Armed {
    /// Those to come, earliest first.
    scripts: BTreeMap<Key, Script>,
    /// Those that have passed.
    expired: BTreeMap<Key, Script>,
    next_serial: u64,
    /// The process that the thread runs in, 0 before the first deadline. One
    /// that was forked from it has a copy of everything here but the thread.
    process: u32,
}

struct Watchdog {
    armed: Mutex<Armed>,
    /// Signalled when a new deadline becomes the earliest one.
    earlier: Condvar,
}

static WATCHDOG: Watchdog = Watchdog::of_process(0);

impl Watchdog {
    const fn of_process(process: u32) -> Self {
        Self {
            armed: Mutex::new(Armed {
                scripts: BTreeMap::new(),
                expired: BTreeMap::new(),
                next_serial: 0,
                process,
            }),
            earlier: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Armed> {
        self.armed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` if the thread is not there and the system refuses to start it. The
    /// next call tries again.
    fn arm(&'static self, expiry: Instant, isolate: IsolateHandle) -> Option<Key> {
        let mut armed = self.lock();
        let process = std::process::id();
        if armed.process != process {
            // The isolates of the other process run there.
            armed.scripts.clear();
            armed.expired.clear();
            let thread = std::thread::Builder::new().name("v8-deadline".to_string());
            if let Err(error) = thread.spawn(|| self.run()) {
                drop(armed);
                tracing::error!(%error, "no thread for V8 deadlines, a script runs without one");
                return None;
            }
            armed.process = process;
        }

        let key = (expiry, armed.next_serial);
        armed.next_serial += 1;
        let thread = std::thread::current().id();
        armed.scripts.insert(key, Script { isolate, thread });
        if armed.scripts.keys().next() == Some(&key) {
            self.earlier.notify_one();
        }
        Some(key)
    }

    /// Disarm `key`. Returns `true` if it had already fired.
    fn disarm(&self, key: Key) -> bool {
        let mut armed = self.lock();
        armed.scripts.remove(&key).is_none() && armed.expired.remove(&key).is_some()
    }

    /// Let all deadlines of `thread` pass now.
    fn expire(&self, thread: ThreadId) {
        let mut armed = self.lock();
        let passed = armed
            .scripts
            .extract_if(.., |_, script| script.thread == thread);
        let passed: Vec<_> = passed.collect();
        for (_, script) in &passed {
            script.isolate.terminate_execution();
        }
        armed.expired.extend(passed);
        self.earlier.notify_one();
    }

    /// The thread. It must not run code of others, such as a subscriber of log
    /// messages: if that panicked or waited, no deadline would fire any more.
    fn run(&self) {
        let mut armed = self.lock();
        loop {
            let now = Instant::now();
            while let Some(first) = armed.scripts.first_entry()
                && first.key().0 <= now
            {
                let (key, script) = first.remove_entry();
                armed.expired.insert(key, script);
            }
            // Terminate under the lock: once `disarm` has returned, a watcher
            // cannot fire any more.
            for script in armed.expired.values() {
                script.isolate.terminate_execution();
            }

            let next = armed.scripts.keys().next().map(|&(expiry, _)| expiry);
            let again = (!armed.expired.is_empty()).then(|| now + AGAIN);
            armed = match next.into_iter().chain(again).min() {
                Some(expiry) => {
                    self.earlier
                        .wait_timeout(armed, expiry.saturating_duration_since(now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .earlier
                    .wait(armed)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

/// End the scripts that `thread` runs now, as if their deadlines had passed.
pub(crate) fn end_scripts_of(thread: ThreadId) {
    WATCHDOG.expire(thread);
}

/// Whether a deadline of this thread has passed that has not been stopped yet.
/// All its scripts are ended until then.
pub(crate) fn is_over() -> bool {
    let thread = std::thread::current().id();
    let armed = WATCHDOG.lock();
    armed.expired.values().any(|script| script.thread == thread)
}

/// RAII guard that fires `terminate_execution` on a V8 isolate after a
/// deadline expires, unless stopped or dropped first.
///
/// Used by `Page` navigation builds, drain iterations, `wait_for_spa`, and
/// `evaluate_with_options` to bound how long CPU-bound JS can run without
/// yielding to Tokio.
pub(crate) struct V8DeadlineWatcher {
    started_at: Instant,
    deadline: Duration,
    /// `None` once stopped, and if the watcher was never armed, because its
    /// deadline is too far away for the clock or there is no thread.
    key: Option<Key>,
}

impl V8DeadlineWatcher {
    pub(crate) fn new(isolate: IsolateHandle, deadline: Duration) -> Self {
        let started_at = Instant::now();
        Self {
            started_at,
            deadline,
            key: started_at
                .checked_add(deadline)
                .and_then(|expiry| WATCHDOG.arm(expiry, isolate)),
        }
    }

    /// Remaining wall time before this watcher fires `terminate_execution()`.
    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_sub(self.started_at.elapsed())
    }

    /// Returns `true` iff this watcher has already fired `terminate_execution()`
    /// (for non-blocking mid-loop checks while the watcher is still running).
    pub(crate) fn was_fired(&self) -> bool {
        self.key
            .is_some_and(|key| !WATCHDOG.lock().scripts.contains_key(&key))
    }

    /// Stop the watcher and report whether it had fired. Once this returns, it
    /// can no longer terminate the isolate, so there is no window between the
    /// check and a following `cancel_terminate_execution()`.
    pub(crate) fn stop_and_was_fired(mut self) -> bool {
        let fired = self.key.take().is_some_and(|key| WATCHDOG.disarm(key));
        if fired {
            tracing::debug!(deadline = ?self.deadline, "V8 deadline expired, execution terminated");
        }
        fired
    }
}

impl Drop for V8DeadlineWatcher {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            WATCHDOG.disarm(key);
        }
    }
}

/// Scoped RAII guard wrapping [`V8DeadlineWatcher`] for discrete interaction
/// actions (`click`, `type_text`, `scroll`). Stops the watcher and calls
/// `cancel_terminate_execution()` on both normal completion and async drop
/// without poisoning `InternalPageState.js_terminated`.
pub(crate) struct V8ActionGuard {
    watcher: Option<V8DeadlineWatcher>,
    isolate: IsolateHandle,
}

impl V8ActionGuard {
    pub(crate) fn new(isolate: IsolateHandle, deadline: Duration) -> Self {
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
    use super::*;
    use crate::js_runtime::runtime::ensure_tokio_context;
    use deno_core::{JsRuntime, RuntimeOptions};

    const FAR: Duration = Duration::from_secs(10);
    const SOON: Duration = Duration::from_millis(50);

    fn with_runtime(test: impl FnOnce(&mut JsRuntime, IsolateHandle)) {
        let _tokio = ensure_tokio_context();
        let mut runtime = JsRuntime::new(RuntimeOptions::default());
        let isolate = runtime.v8_isolate().thread_safe_handle();
        test(&mut runtime, isolate);
    }

    /// Every `evaluate`, click and navigation arms a watcher, runs some
    /// JavaScript and stops the watcher, so stopping must not wait.
    #[test]
    fn stopping_is_immediate() {
        with_runtime(|_, isolate| {
            let mut stopping = Duration::ZERO;
            for _ in 0..50 {
                let watcher = V8DeadlineWatcher::new(isolate.clone(), FAR);
                std::thread::sleep(Duration::from_millis(1)); // the script runs
                let started = Instant::now();
                assert!(!watcher.stop_and_was_fired());
                stopping += started.elapsed();
            }
            assert!(stopping < Duration::from_millis(100), "took {stopping:?}");
        });
    }

    #[test]
    fn terminates_a_script_that_never_yields() {
        with_runtime(|runtime, isolate| {
            let watcher = V8DeadlineWatcher::new(isolate.clone(), SOON);
            assert!(runtime.execute_script("", "for (;;) {}").is_err());
            assert!(watcher.was_fired());
            assert!(watcher.stop_and_was_fired());

            isolate.cancel_terminate_execution();
            assert!(runtime.execute_script("", "1 + 1").is_ok());
        });
    }

    #[test]
    fn ends_every_script_until_it_is_stopped() {
        with_runtime(|runtime, isolate| {
            let watcher = V8DeadlineWatcher::new(isolate.clone(), SOON);
            let started = Instant::now();
            for _ in 0..5 {
                assert!(runtime.execute_script("", "for (;;) {}").is_err());
                isolate.cancel_terminate_execution(); // as V8 does at times
            }
            assert!(started.elapsed() < FAR / 2);
            assert!(watcher.stop_and_was_fired());

            isolate.cancel_terminate_execution();
            let script = "const end = Date.now() + 50; while (Date.now() < end) {}";
            assert!(runtime.execute_script("", script).is_ok());
        });
    }

    #[test]
    fn scripts_of_a_thread_can_be_ended() {
        with_runtime(|runtime, isolate| {
            let watcher = V8DeadlineWatcher::new(isolate, FAR);
            let thread = std::thread::current().id();
            let started = Instant::now();
            let other = std::thread::spawn(move || {
                end_scripts_of(std::thread::current().id());
                std::thread::sleep(SOON);
                end_scripts_of(thread);
                started.elapsed()
            });
            assert!(runtime.execute_script("", "for (;;) {}").is_err());
            let took = started.elapsed();
            assert!(took < FAR / 2);
            assert!(took >= SOON && other.join().is_ok_and(|ended| ended >= SOON));
            assert!(watcher.stop_and_was_fired());
        });
    }

    #[test]
    fn a_stopped_watcher_never_fires() {
        with_runtime(|runtime, isolate| {
            assert!(!V8DeadlineWatcher::new(isolate.clone(), SOON).stop_and_was_fired());
            drop(V8DeadlineWatcher::new(isolate, SOON));
            std::thread::sleep(SOON * 2);
            assert!(runtime.execute_script("", "1 + 1").is_ok());
        });
    }

    #[test]
    fn an_earlier_deadline_overtakes_one_already_armed() {
        with_runtime(|runtime, isolate| {
            let far = V8DeadlineWatcher::new(isolate.clone(), FAR);
            let soon = V8DeadlineWatcher::new(isolate, SOON);
            let started = Instant::now();
            assert!(runtime.execute_script("", "for (;;) {}").is_err());
            assert!(started.elapsed() < FAR / 2);
            assert!(soon.stop_and_was_fired());
            assert!(!far.stop_and_was_fired());
        });
    }

    /// As in a process that was forked after the first deadline, for example by
    /// `multiprocessing` in Python.
    #[test]
    fn starts_a_thread_in_each_process() {
        static COPY: Watchdog = Watchdog::of_process(u32::MAX);
        with_runtime(|runtime, isolate| {
            let in_any_case = V8DeadlineWatcher::new(isolate.clone(), FAR);
            let started = Instant::now();
            let key = COPY.arm(started + SOON, isolate);
            assert!(runtime.execute_script("", "for (;;) {}").is_err());
            assert!(started.elapsed() < FAR / 2);
            assert!(key.is_some_and(|key| COPY.disarm(key)));
            assert!(!in_any_case.stop_and_was_fired());
        });
    }

    #[test]
    fn accepts_a_deadline_beyond_the_clock() {
        with_runtime(|_, isolate| {
            let watcher = V8DeadlineWatcher::new(isolate, Duration::MAX);
            assert!(!watcher.was_fired());
            assert!(watcher.remaining() > FAR);
            assert!(!watcher.stop_and_was_fired());
        });
    }

    /// A page can be dropped while its deadline is still armed.
    #[test]
    fn outlives_the_isolate() {
        let mut orphan = None;
        with_runtime(|_, isolate| orphan = Some(V8DeadlineWatcher::new(isolate, SOON)));
        std::thread::sleep(SOON * 2);
        assert!(orphan.is_some_and(V8DeadlineWatcher::stop_and_was_fired));
    }
}
