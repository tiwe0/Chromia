//! The clock of a page. All timers of an isolate share one sleep, which lasts
//! until the first of them is due, so a timer costs little, and nothing is left
//! of one that was cleared.
//!
//! The event loop does not know of this sleep. What it has to wait for is
//! [`Busy`], and a page that only has a timer for much later is idle.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::time::Instant;

use deno_core::{JsRuntime, V8TaskSpawner, unsync, v8};
use tokio::sync::watch;
use tokio::time::timeout_at;

use super::tasks::{self, Task};
use super::{Looks, TimerRegistry};
use crate::js_runtime::busy::Busy;
use crate::js_runtime::deliveries::tasks_of;
use crate::js_runtime::webidl::store::WebIdlStore;

/// The time of an alarm, and a number for those with the same time.
pub(super) type Key = (Instant, u64);

struct Alarm {
    task: Task,
    /// Keeps the event loop from being idle until the alarm rings.
    busy: Option<Busy>,
}

#[derive(Default)]
pub(super) struct Clock {
    alarms: BTreeMap<Key, Alarm>,
    next_number: u64,
    /// Tells [`run`] when the first alarm is due. There is none before the first
    /// alarm.
    sleep: Option<watch::Sender<Option<Instant>>>,
}

impl Clock {
    /// Forget the alarm `key` if there still is one.
    pub(super) fn cancel(&mut self, key: Key) {
        self.alarms.remove(&key);
        self.set_sleep();
    }

    /// How many alarms the page has set. Those of the engine only watch over work
    /// that is under way.
    pub(super) fn of_page(&self) -> usize {
        let alarms = self.alarms.values();
        alarms.filter(|alarm| alarm.task.is_of_page()).count()
    }

    /// Let the event loop go on for every timer that is due until `time`, and at least
    /// `looks` times for what comes of it. What belongs to no chain is work in the
    /// background of the engine.
    pub(super) fn wait_for_those_until(
        &mut self,
        time: Instant,
        looks: Looks,
        mut busy: impl FnMut() -> Busy,
    ) {
        for (_, alarm) in self.alarms.range_mut(..=(time, u64::MAX)) {
            if let Some(chain) = &mut alarm.task.chain {
                chain.looks = chain.looks.max(looks);
                alarm.busy.get_or_insert_with(&mut busy);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.alarms.clear();
        self.set_sleep();
    }

    fn first(&self) -> Option<Instant> {
        self.alarms.keys().next().map(|&(time, _)| time)
    }

    fn set_sleep(&self) {
        if let Some(sleep) = &self.sleep {
            let first = self.first();
            sleep.send_if_modified(|until| std::mem::replace(until, first) != first);
        }
    }

    /// The tasks that are due. The sleep has ended, and begins again.
    fn take_due(&mut self) -> Vec<Task> {
        let now = Instant::now();
        let mut due = Vec::new();
        while let Some(first) = self.alarms.first_entry()
            && first.key().0 <= now
        {
            due.push(first.remove().task);
        }
        if let Some(sleep) = &self.sleep {
            sleep.send_replace(self.first());
        }
        due
    }
}

/// Run `task` at `time`. If the page is `busy` with that, the event loop goes on
/// until then.
pub(super) fn set(
    scope: &mut v8::PinScope,
    registry: &RefCell<TimerRegistry>,
    time: Instant,
    busy: bool,
    mut task: Task,
) -> Key {
    // What nobody waits for leads to nothing that somebody waits for.
    if !busy && let Some(chain) = &mut task.chain {
        chain.looks = Looks::NONE;
    }
    let clock = &mut registry.borrow_mut().clock;
    if clock.sleep.is_none() {
        clock.sleep = Some(start(scope));
    }
    let state = JsRuntime::op_state_from(scope);
    let busy = busy.then(|| Busy::new(&mut state.borrow_mut()));
    let key = (time, clock.next_number);
    clock.next_number += 1;
    clock.alarms.insert(key, Alarm { task, busy });
    clock.set_sleep();
    key
}

fn start(scope: &mut v8::PinScope) -> watch::Sender<Option<Instant>> {
    let (sleep, until) = watch::channel(None);
    // There is a Tokio runtime at the latest when the event loop runs. Until then
    // this lies in the queue of the tasks, which it must not keep alive.
    tasks_of(scope).spawn(move |scope| {
        unsync::spawn(run(until, tasks_of(scope)));
    });
    sleep
}

/// Sleeps until the first alarm, lets it ring, and begins again. Ends with the
/// [`Clock`].
async fn run(mut until: watch::Receiver<Option<Instant>>, tasks: V8TaskSpawner) {
    loop {
        let time = *until.borrow_and_update();
        if let Some(time) = time {
            match timeout_at(time.into(), until.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => return,
                Err(_) => {
                    tasks.spawn(ring);
                }
            }
        }
        if until.changed().await.is_err() {
            return;
        }
    }
}

fn ring(scope: &mut v8::PinScope) {
    let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) else {
        return;
    };
    let due = registry.borrow_mut().clock.take_due();
    for task in due {
        tasks::schedule(scope, task);
    }
}
