//! Waiting for something in a page while the page goes on.

use std::future::poll_fn;
use std::mem;
use std::pin::pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::time::sleep;

use super::{BrowserEventLoop, GRACE};
use crate::js_runtime::BrowserJsRuntime;
use crate::v8_deadline;

/// How often to look again if nothing happens in the page. Time passes, and
/// messages of other tabs do not wake us.
const LOOK_AGAIN: Duration = Duration::from_millis(25);

impl BrowserEventLoop {
    /// Go on with the page until `check` brings something, for `limit` at most.
    ///
    /// `check` is made at once, whenever something has happened in the page, and
    /// at the end. One that takes long is made less often, so that nine tenths
    /// of the time are left for the page. A script that never ends is for the
    /// caller to stop.
    pub(crate) async fn run_until<T>(
        &mut self,
        limit: Duration,
        mut check: impl FnMut(&mut BrowserJsRuntime) -> Option<T>,
    ) -> Option<T> {
        let found = check(&mut self.runtime);
        if found.is_some() {
            return found;
        }
        let started = Instant::now();
        let mut next_check = started;
        let mut has_failed = false;
        let found = loop {
            self.runtime.drain_cross_tab_events();
            let turn = self.runtime.run_what_is_due().await;
            if let Err(error) = &turn {
                self.note_uncaught(error, !has_failed);
                has_failed = true;
            }

            let now = Instant::now();
            let is_over = now - started >= limit
                || turn.is_err() && v8_deadline::is_over()
                || self.runtime.memory_error().is_some();
            let pause = if is_over || now >= next_check {
                let found = check(&mut self.runtime);
                if is_over || found.is_some() {
                    break found;
                }
                next_check = Instant::now() + now.elapsed() * 9;
                LOOK_AGAIN
            } else {
                next_check - now
            };

            if turn.is_ok() {
                woken(pause.min(limit.saturating_sub(started.elapsed()))).await;
            } else {
                // More may be due after an error.
                tokio::task::yield_now().await;
            }
        };
        self.after_run();
        found
    }

    /// Like [`Self::run_until`], for a caller that cannot wait for longer: scripts
    /// that go on after `limit` are ended.
    pub(crate) async fn wait_until<T>(
        &mut self,
        limit: Duration,
        mut check: impl FnMut(&mut BrowserJsRuntime) -> Option<T>,
    ) -> Option<T> {
        let guard = self.guard(limit.saturating_add(GRACE));
        let found = self.run_until(limit, &mut check).await;
        if guard.finish() && found.is_none() {
            // V8 has refused to run what the last check needs.
            let guard = self.guard(GRACE);
            let found = check(&mut self.runtime);
            guard.finish();
            return found;
        }
        found
    }

    /// Run for all of `duration`, or until a script navigates.
    ///
    /// For callers that wait for what the page does in the background, such as
    /// long timers and workers. [`Self::run_until_idle`] returns at once when
    /// only that is left, so calling it in a loop keeps a core busy.
    pub async fn run_for(&mut self, duration: Duration) {
        let guard = self.guard_after(duration);
        self.run_until(duration, |runtime| runtime.nav_pending().then_some(()))
            .await;
        self.end_guard(guard);
    }
}

/// Sleep until something happens that this task waits for, `limit` at most. Returns
/// whether something has.
pub(super) async fn woken(limit: Duration) -> bool {
    let mut is_over = pin!(sleep(limit));
    let mut has_slept = false;
    let wake = poll_fn(|cx| {
        if is_over.as_mut().poll(cx).is_ready() {
            Poll::Ready(false)
        } else if mem::replace(&mut has_slept, true) {
            Poll::Ready(true)
        } else {
            Poll::Pending
        }
    });
    wake.await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    fn event_loop() -> BrowserEventLoop {
        BrowserEventLoop::new(BrowserJsRuntime::new(parse_html("")))
    }

    fn title_is(title: &str) -> impl FnMut(&mut BrowserJsRuntime) -> Option<()> {
        move |runtime| {
            let now = runtime.execute_script("document.title", None).unwrap();
            (now == title).then_some(())
        }
    }

    const LONG: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn ends_when_it_has_happened() {
        let mut evloop = event_loop();
        let script = "setTimeout(() => { document.title = 'done'; }, 100);
            setInterval(() => {}, 10)";
        evloop.execute_script(script).unwrap();
        let started = Instant::now();
        let found = evloop.run_until(LONG, title_is("done")).await;
        assert!(found.is_some());
        assert!(started.elapsed() < Duration::from_millis(1000));
    }

    #[tokio::test]
    async fn waits_for_long_timers_without_work() {
        let mut evloop = event_loop();
        let script = "setTimeout(() => { document.title = 'late'; }, 2100)";
        evloop.execute_script(script).unwrap();
        let mut checks = 0;
        let limit = Duration::from_millis(1000);
        let found = evloop.run_until(limit, |_| -> Option<()> {
            checks += 1;
            None
        });
        assert!(found.await.is_none());
        assert!((10..100).contains(&checks), "{checks}");
        assert!(evloop.run_until(LONG, title_is("late")).await.is_some());
    }

    /// The page shall not wait for its own timers because we look at it.
    #[tokio::test]
    async fn slow_checks_leave_the_time_to_the_page() {
        let mut evloop = event_loop();
        let script = "var turns = 0;
            const { port1, port2 } = new MessageChannel();
            port1.onmessage = () => { turns++; port2.postMessage(0); };
            port2.postMessage(0);";
        evloop.execute_script(script).unwrap();
        let mut spent = Duration::ZERO;
        let started = Instant::now();
        let found = evloop.run_until(Duration::from_millis(1000), |_| -> Option<()> {
            let asked = Instant::now();
            std::thread::sleep(Duration::from_millis(5));
            spent += asked.elapsed();
            None
        });
        assert!(found.await.is_none());
        assert!(spent < started.elapsed() / 4, "{spent:?}");
        let turns: u32 = evloop.execute_script("turns").unwrap().parse().unwrap();
        assert!(turns > 100, "{turns}");
    }

    /// A page that goes on is waited for, however many of its scripts fail.
    #[tokio::test]
    async fn goes_on_when_every_script_fails() {
        let mut evloop = event_loop();
        let script = "let calls = 0;
            setInterval(() => {
                if (++calls === 200) document.title = 'late';
                throw new Error(calls);
            }, 0)";
        evloop.execute_script(script).unwrap();
        let limit = Duration::from_secs(30);
        assert!(evloop.run_until(limit, title_is("late")).await.is_some());
    }
}
