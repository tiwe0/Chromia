//! Wall-clock deadlines for JavaScript that does not yield.
//!
//! One thread serves every isolate in the process and sleeps until the earliest
//! deadline. Guarding a script therefore costs one map insert and one map
//! remove, and stopping a watcher never waits for a thread to wake up.
//!
//! V8 ends one call from native code. What called it goes on, for example with
//! the next listener of an event, and that may never end either. So after its
//! deadline a page is ended again and again, until its watcher is stopped.
//!
//! Scripts run in many places, even when we only read a property that the page
//! has defined. So each page also has a [`ScriptLimit`], for all scripts that
//! nobody has set a deadline for. To take note of them costs two writes to
//! memory, and the thread looks at the notes from time to time.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use deno_core::v8::IsolateHandle;

/// When a deadline expires, and a serial number that keeps keys unique.
type Key = (Instant, u64);

/// How long scripts can go on after their deadline until they are ended again.
const AGAIN: Duration = Duration::from_millis(10);

/// How long scripts may run if nobody has set a deadline for them.
pub(crate) const DEFAULT_LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct Script {
    isolate: IsolateHandle,
    /// The thread that runs it.
    thread: ThreadId,
}

/// Since when the scripts of an isolate run, in milliseconds of [`clock`].
#[derive(Default)]
struct Running(AtomicU64);

impl Running {
    /// No script runs.
    const NOT: u64 = 0;
    /// Scripts have run for too long and are ended.
    const TOO_LONG: u64 = 1;

    /// Returns `false` if there was a script running already.
    fn start(&self) -> bool {
        let now = clock();
        self.0
            .compare_exchange(Self::NOT, now, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    }

    /// Returns whether the scripts have run for too long.
    fn stop(&self) -> bool {
        self.0.swap(Self::NOT, Ordering::AcqRel) == Self::TOO_LONG
    }

    /// Whether scripts run that may not go on, as they have run for too long or
    /// as their isolate is ended.
    fn must_stop(&self, is_ended: bool) -> bool {
        match self.0.load(Ordering::Acquire) {
            Self::NOT => false,
            Self::TOO_LONG => true,
            _ => is_ended,
        }
    }

    /// Whether the scripts have run for longer than `limit`. That does not count
    /// if they have a deadline, which may be later.
    fn is_too_long(&self, limit: Duration, have_deadline: impl FnOnce() -> bool) -> bool {
        let since = self.0.load(Ordering::Acquire);
        if since <= Self::TOO_LONG {
            return since == Self::TOO_LONG;
        }
        // Both times are rounded down.
        clock().saturating_sub(since) > limit.as_millis() as u64
            && !have_deadline()
            && self
                .0
                .compare_exchange(since, Self::TOO_LONG, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
    }
}

/// Milliseconds since the first call, more than [`Running::TOO_LONG`].
fn clock() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + Running::TOO_LONG + 1
}

/// The isolate of a [`ScriptLimit`].
struct Limited {
    script: Script,
    running: Arc<Running>,
    /// None of its scripts may run any more.
    is_ended: bool,
}

/// Deadlines that have not been stopped.
struct Armed {
    /// Those to come, earliest first.
    scripts: BTreeMap<Key, Script>,
    /// Those that have passed, by their serial number.
    expired: BTreeMap<u64, Script>,
    /// All isolates with a limit, by their serial number.
    limited: BTreeMap<u64, Limited>,
    next_serial: u64,
    /// The process that the thread runs in, 0 before the first deadline. One
    /// that was forked from it has a copy of everything here but the thread.
    process: u32,
}

struct Watchdog {
    /// For scripts without a deadline.
    limit: Duration,
    armed: Mutex<Armed>,
    /// Signalled when a new deadline becomes the earliest one.
    earlier: Condvar,
}

static WATCHDOG: Watchdog = Watchdog::new(DEFAULT_LIMIT, 0);

impl Watchdog {
    const fn new(limit: Duration, process: u32) -> Self {
        Self {
            limit,
            armed: Mutex::new(Armed {
                scripts: BTreeMap::new(),
                expired: BTreeMap::new(),
                limited: BTreeMap::new(),
                next_serial: 0,
                process,
            }),
            earlier: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Armed> {
        self.armed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The deadlines and a new serial number. `None` if the thread is not there
    /// and the system refuses to start it. The next call tries again.
    fn with_thread(&'static self) -> Option<(MutexGuard<'static, Armed>, u64)> {
        let mut armed = self.lock();
        let process = std::process::id();
        if armed.process != process {
            // The isolates of the other process run there.
            armed.scripts.clear();
            armed.expired.clear();
            armed.limited.clear();
            let thread = std::thread::Builder::new().name("v8-deadline".to_string());
            if let Err(error) = thread.spawn(|| self.run()) {
                drop(armed);
                tracing::error!(%error, "no thread for V8 deadlines, a script runs without one");
                return None;
            }
            armed.process = process;
        }
        let serial = armed.next_serial;
        armed.next_serial += 1;
        Some((armed, serial))
    }

    fn arm(&'static self, expiry: Instant, script: Script) -> Option<Key> {
        let (mut armed, serial) = self.with_thread()?;
        let key = (expiry, serial);
        armed.scripts.insert(key, script);
        if armed.scripts.keys().next() == Some(&key) {
            self.earlier.notify_one();
        }
        Some(key)
    }

    fn add(&'static self, isolate: IsolateHandle, running: Arc<Running>) -> Option<u64> {
        let (mut armed, serial) = self.with_thread()?;
        if armed.limited.is_empty() {
            self.earlier.notify_one();
        }
        let limited = Limited {
            script: Script::of_this_thread(isolate),
            running,
            is_ended: false,
        };
        armed.limited.insert(serial, limited);
        Some(serial)
    }

    /// Disarm `key`. Returns `true` if it had already fired.
    fn disarm(&self, key: Key) -> bool {
        let mut armed = self.lock();
        armed.scripts.remove(&key).is_none() && armed.expired.remove(&key.1).is_some()
    }

    /// Let scripts of this thread go on that were ended, unless that was for good.
    fn let_go_on(&self, isolate: &IsolateHandle) {
        let thread = std::thread::current().id();
        // The thread may be about to end them once more.
        let armed = self.lock();
        isolate.cancel_terminate_execution();
        for Limited {
            script, is_ended, ..
        } in armed.limited.values()
        {
            if *is_ended && script.thread == thread {
                script.isolate.terminate_execution();
            }
        }
    }

    /// Let all deadlines of `thread` pass now, and end all its other scripts for
    /// good.
    fn expire(&self, thread: ThreadId) {
        let mut armed = self.lock();
        let Armed {
            scripts,
            expired,
            limited,
            ..
        } = &mut *armed;
        for ((_, serial), script) in scripts.extract_if(.., |_, script| script.thread == thread) {
            script.isolate.terminate_execution();
            expired.insert(serial, script);
        }
        for (&serial, limited) in limited {
            if limited.script.thread == thread {
                limited.end();
                expired.insert(serial, limited.script.clone());
            }
        }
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
                let ((_, serial), script) = first.remove_entry();
                armed.expired.insert(serial, script);
            }
            // Terminate under the lock: once `disarm` has returned, a watcher
            // cannot fire any more.
            for script in armed.expired.values() {
                script.isolate.terminate_execution();
            }
            let mut again = (!armed.expired.is_empty()).then_some(AGAIN);
            for Limited {
                script,
                running,
                is_ended,
            } in armed.limited.values()
            {
                let have_deadline = || armed.scripts.values().any(|s| s.thread == script.thread);
                if *is_ended || running.is_too_long(self.limit, have_deadline) {
                    script.isolate.terminate_execution();
                    again = Some(AGAIN);
                }
            }
            let look = (!armed.limited.is_empty()).then(|| self.limit / 6);

            let next = armed.scripts.keys().next().map(|&(expiry, _)| expiry);
            let again = again.or(look).map(|pause| now + pause);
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

impl Script {
    fn of_this_thread(isolate: IsolateHandle) -> Self {
        let thread = std::thread::current().id();
        Self { isolate, thread }
    }
}

impl Limited {
    fn end(&mut self) {
        self.is_ended = true;
        self.script.isolate.terminate_execution();
    }
}

/// End the scripts that `thread` runs now, as if their deadlines had passed, and
/// all later ones of the isolates that it has now.
pub(crate) fn end_scripts_of(thread: ThreadId) {
    WATCHDOG.expire(thread);
}

/// Let the scripts of `isolate` go on that were ended. This thread must run them.
/// Those that were ended for good stay so, without a moment in between.
pub(crate) fn let_go_on(isolate: &IsolateHandle) {
    WATCHDOG.let_go_on(isolate);
}

/// Whether a deadline of this thread has passed that has not been stopped yet.
/// All its scripts are ended until then.
pub(crate) fn is_over() -> bool {
    let thread = std::thread::current().id();
    let armed = WATCHDOG.lock();
    armed.expired.values().any(|script| script.thread == thread)
}

/// Whether native code that a script of this thread has called should stop, as
/// the script may not go on anyway. Another page of the thread, or a frame, may have
/// used up its memory: that does not count.
pub(crate) fn must_stop() -> bool {
    let thread = std::thread::current().id();
    let armed = WATCHDOG.lock();
    let must_stop = |limited: &Limited| limited.running.must_stop(limited.is_ended);
    armed.expired.values().any(|script| script.thread == thread)
        || armed
            .limited
            .values()
            .any(|limited| limited.script.thread == thread && must_stop(limited))
}

/// Tells native code that may take long when to stop. V8 cannot end it.
#[derive(Default)]
pub(crate) struct Patience {
    steps: u32,
}

impl Patience {
    /// Steps from one look to the next, as each takes a lock.
    const PAUSE: u32 = 256;

    /// To be asked at every step.
    pub(crate) fn is_over(&mut self) -> bool {
        self.steps = self.steps.wrapping_add(1);
        self.steps.is_multiple_of(Self::PAUSE) && must_stop()
    }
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
    /// For the scripts that this thread runs in `isolate`.
    pub(crate) fn new(isolate: IsolateHandle, deadline: Duration) -> Self {
        Self::of(Script::of_this_thread(isolate), deadline)
    }

    /// One that has passed already, for the scripts that `thread` runs in `isolate`.
    pub(crate) fn passed(thread: ThreadId, isolate: IsolateHandle) -> Self {
        Self::of(Script { isolate, thread }, Duration::ZERO)
    }

    fn of(script: Script, deadline: Duration) -> Self {
        let started_at = Instant::now();
        Self {
            started_at,
            deadline,
            key: started_at
                .checked_add(deadline)
                .and_then(|expiry| WATCHDOG.arm(expiry, script)),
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
    /// check and a following [`let_go_on`].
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

/// Ends the scripts of an isolate when they have run for [`DEFAULT_LIMIT`], unless
/// they have a deadline of their own. Exists as long as the isolate, and must be
/// created on the thread that runs it.
pub(crate) struct ScriptLimit {
    watchdog: &'static Watchdog,
    isolate: IsolateHandle,
    running: Arc<Running>,
    /// `None` if there is no thread that looks at the limit.
    serial: Option<u64>,
}

impl ScriptLimit {
    pub(crate) fn new(isolate: IsolateHandle) -> Self {
        Self::of(&WATCHDOG, isolate)
    }

    fn of(watchdog: &'static Watchdog, isolate: IsolateHandle) -> Self {
        let running = Arc::new(Running::default());
        let serial = watchdog.add(isolate.clone(), Arc::clone(&running));
        Self {
            watchdog,
            isolate,
            running,
            serial,
        }
    }

    /// Scripts may run from now on until the result is dropped. If that has been
    /// called before, the time counts from then.
    pub(crate) fn start(&self) -> RunningScripts {
        let is_first = self.running.start();
        RunningScripts {
            _started: is_first.then(|| Started {
                watchdog: self.watchdog,
                isolate: self.isolate.clone(),
                running: Arc::clone(&self.running),
            }),
        }
    }

    /// End the script that runs now and all later ones.
    pub(crate) fn end_for_good(&self) {
        let Some(serial) = self.serial else {
            self.isolate.terminate_execution();
            return;
        };
        if let Some(limited) = self.watchdog.lock().limited.get_mut(&serial) {
            limited.end();
        }
        self.watchdog.earlier.notify_one();
    }
}

impl Drop for ScriptLimit {
    fn drop(&mut self) {
        if let Some(serial) = self.serial {
            let mut armed = self.watchdog.lock();
            armed.limited.remove(&serial);
            armed.expired.remove(&serial);
        }
    }
}

/// See [`ScriptLimit::start`]. Empty within another one.
pub(crate) struct RunningScripts {
    _started: Option<Started>,
}

struct Started {
    watchdog: &'static Watchdog,
    isolate: IsolateHandle,
    running: Arc<Running>,
}

impl Drop for Started {
    fn drop(&mut self) {
        if self.running.stop() {
            tracing::warn!("a script without a deadline ran for too long and was ended");
            self.watchdog.let_go_on(&self.isolate);
        }
    }
}

/// Scoped RAII guard wrapping [`V8DeadlineWatcher`] for discrete interaction
/// actions (`click`, `type_text`, `scroll`). Stops the watcher and lets the
/// scripts go on ([`let_go_on`]) on both normal completion and async drop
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
            let_go_on(&self.isolate);
        }
        fired
    }
}

impl Drop for V8ActionGuard {
    fn drop(&mut self) {
        if let Some(w) = self.watcher.take()
            && w.stop_and_was_fired()
        {
            let_go_on(&self.isolate);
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
        static COPY: Watchdog = Watchdog::new(FAR, u32::MAX);
        with_runtime(|runtime, isolate| {
            let in_any_case = V8DeadlineWatcher::new(isolate.clone(), FAR);
            let started = Instant::now();
            let key = COPY.arm(started + SOON, Script::of_this_thread(isolate));
            assert!(runtime.execute_script("", "for (;;) {}").is_err());
            assert!(started.elapsed() < FAR / 2);
            assert!(key.is_some_and(|key| COPY.disarm(key)));
            assert!(!in_any_case.stop_and_was_fired());
        });
    }

    #[test]
    fn scripts_without_a_deadline_have_a_limit() {
        static STRICT: Watchdog = Watchdog::new(SOON, 0);
        with_runtime(|runtime, isolate| {
            let limit = ScriptLimit::of(&STRICT, isolate.clone());
            for _ in 0..2 {
                let started = Instant::now();
                let running = limit.start();
                drop(limit.start()); // counts as a part of the first one
                assert!(runtime.execute_script("", "for (;;) {}").is_err());
                assert!((SOON..FAR / 2).contains(&started.elapsed()));
                drop(running);
                assert!(runtime.execute_script("", "1 + 1").is_ok());
            }

            let for_long = "{ const end = Date.now() + 200; while (Date.now() < end) {} }";
            let running = limit.start();
            let key = STRICT.arm(Instant::now() + FAR, Script::of_this_thread(isolate));
            assert!(runtime.execute_script("", for_long).is_ok());
            assert!(key.is_some_and(|key| !STRICT.disarm(key)));
            drop(running);
        });
    }

    #[test]
    fn scripts_can_be_ended_for_good() {
        with_runtime(|runtime, isolate| {
            let limit = ScriptLimit::new(isolate.clone());
            assert!(runtime.execute_script("", "1 + 1").is_ok());
            limit.end_for_good();
            for _ in 0..3 {
                isolate.cancel_terminate_execution();
                let started = Instant::now();
                assert!(runtime.execute_script("", "for (;;) {}").is_err());
                assert!(started.elapsed() < FAR / 2);
            }
            // That means its own scripts, not those of other isolates.
            assert!(!must_stop());
            let running = limit.start();
            assert!(must_stop());
            drop(running);
            drop(limit);
            isolate.cancel_terminate_execution();
            assert!(runtime.execute_script("", "1 + 1").is_ok());
        });
    }

    /// Scripts that have used up their memory must not run for a moment, whatever
    /// else ends at the same time.
    #[test]
    fn scripts_that_are_ended_for_good_do_not_go_on() {
        static DOZING: Watchdog = Watchdog::new(FAR, 0);
        with_runtime(|runtime, isolate| {
            runtime.execute_script("", "var turns = 0").unwrap();
            let limit = ScriptLimit::of(&DOZING, isolate.clone());
            let let_go_on: [&dyn Fn(); 2] = [&|| DOZING.let_go_on(&isolate), &|| {
                let started = limit.start();
                limit.running.0.store(Running::TOO_LONG, Ordering::Release);
                drop(started);
            }];
            for let_go_on in let_go_on {
                DOZING.lock().limited.values_mut().for_each(Limited::end);
                let_go_on();
                let endless = "for (;;) turns++";
                assert!(runtime.execute_script("", endless).is_err());
            }
            drop(limit);
            isolate.cancel_terminate_execution();
            let did_not_run = "if (turns > 0) throw turns";
            runtime.execute_script("", did_not_run).unwrap();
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
        let orphan = orphan.expect("a watcher");
        let started = Instant::now();
        while !orphan.was_fired() && started.elapsed() < FAR / 2 {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(orphan.stop_and_was_fired());
    }
}
