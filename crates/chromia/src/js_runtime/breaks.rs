//! Breaks between the tasks of a page, in which answers and timers come in.
//!
//! A page whose tasks follow each other, such as the slices of React's scheduler,
//! wakes itself at once. Tokio goes on with a task of a `LocalSet` 61 times before
//! it looks at the network and the clock, and `deno_core` runs several tasks of the
//! page each time. So an answer would have to wait for a second or more.

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::mem;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use futures_util::task::AtomicWaker;

/// How long a page works until there is a break.
const WORK: Duration = Duration::from_millis(4);

thread_local! {
    /// What the page does that this thread works for.
    static TURN: Cell<Turn> = const { Cell::new(Turn::Other) };
}

/// A turn of the event loop of a page.
#[derive(Clone, Copy)]
enum Turn {
    /// There is none, or nobody takes breaks.
    Other,
    Begun,
    /// Its first task has begun then.
    Tasks(Instant),
}

/// Whether the next task may run in this turn. The first one may. After a while the
/// others have to wait until there has been a break.
pub(super) fn has_time() -> bool {
    match TURN.get() {
        Turn::Other => true,
        Turn::Begun => {
            TURN.set(Turn::Tasks(Instant::now()));
            true
        }
        Turn::Tasks(began) => began.elapsed() < WORK,
    }
}

/// Counts how long a page has worked without a break.
#[derive(Default)]
pub(super) struct Breaks {
    worked: Duration,
}

impl Breaks {
    /// Do the work of one turn.
    pub(super) fn work<T>(&mut self, work: impl FnOnce() -> T) -> T {
        let began = Instant::now();
        let other = TURN.replace(Turn::Begun);
        let outcome = work();
        TURN.set(other);
        self.worked += began.elapsed();
        outcome
    }

    /// If it is time for a break, let Tokio look at the network and the clock, and run
    /// what comes of it, such as a request whose connection is there. What wakes this
    /// task in the meantime is not noted, so look at everything after the break.
    pub(super) async fn take_if_due(&mut self) {
        if self.worked >= WORK {
            for _ in 0..2 {
                tokio_looks().await;
            }
            self.worked = Duration::ZERO;
        }
    }
}

/// Wait until Tokio has looked at the network and the clock.
pub(crate) async fn tokio_looks() {
    let look = Arc::new(Look::default());
    let waker = Waker::from(Arc::clone(&look));
    // Tokio wakes a task that yields after it has looked. Its `yield_now()` ends
    // earlier if something else wakes the task, and the page has done that.
    let _ = pin!(tokio::task::yield_now()).poll(&mut Context::from_waker(&waker));
    poll_fn(|cx| look.poll(cx)).await;
}

#[derive(Default)]
struct Look {
    is_over: AtomicBool,
    task: AtomicWaker,
}

impl Look {
    fn poll(&self, cx: &Context<'_>) -> Poll<()> {
        self.task.register(cx.waker());
        if self.is_over.load(Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

impl Wake for Look {
    fn wake(self: Arc<Self>) {
        self.is_over.store(true, Ordering::Release);
        self.task.wake();
    }
}

/// Wait until something wakes this task.
pub(super) async fn until_woken() {
    let mut has_waited = false;
    poll_fn(|_| {
        if mem::replace(&mut has_waited, true) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}
