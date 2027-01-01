//! The clock of a page. All timers of an isolate share one op that sleeps until
//! the first of them is due, so a timer costs little, and nothing is left of one
//! that was cleared.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use deno_core::{ExternalOpsTracker, JsRuntime, OpState, V8TaskSpawner, v8};
use tokio::sync::Notify;

use super::tasks::{self, Task};
use super::{PRIV_OP_TIMER_SLEEP, PRIV_UNREF_OP, TimerRegistry};
use crate::js_runtime::webidl::store::WebIdlStore;

/// The time of an alarm, and a number for those with the same time.
pub(super) type Key = (Instant, u64);

struct Alarm {
    task: Task,
    _busy: Option<Busy>,
}

/// As long as there is one, the event loop is not idle.
struct Busy(ExternalOpsTracker);

impl Busy {
    fn new(work: &ExternalOpsTracker) -> Self {
        work.ref_op();
        Self(work.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.unref_op();
    }
}

/// What the op that sleeps looks at.
#[derive(Default)]
struct Sleep {
    until: Cell<Option<Instant>>,
    changed: Notify,
}

#[derive(Default)]
pub(super) struct Clock {
    alarms: BTreeMap<Key, Alarm>,
    next_number: u64,
    /// There is none before the first alarm.
    sleep: Option<Rc<Sleep>>,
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

    pub(super) fn clear(&mut self) {
        self.alarms.clear();
        self.set_sleep();
    }

    fn set_sleep(&self) {
        let until = self.alarms.keys().next().map(|&(time, _)| time);
        if let Some(sleep) = &self.sleep
            && sleep.until.replace(until) != until
        {
            sleep.changed.notify_one();
        }
    }

    /// The tasks that are due.
    fn take_due(&mut self) -> Vec<Task> {
        let now = Instant::now();
        let mut due = Vec::new();
        while let Some(first) = self.alarms.first_entry()
            && first.key().0 <= now
        {
            due.push(first.remove().task);
        }
        self.set_sleep();
        due
    }
}

/// Run `task` at `time`. If the page is `busy` with that, the event loop goes on
/// until then. Returns `None` if the isolate has no event loop.
pub(super) fn set(
    scope: &mut v8::PinScope,
    registry: &RefCell<TimerRegistry>,
    time: Instant,
    busy: bool,
    task: Task,
) -> Option<Key> {
    start(scope, registry)?;
    let _busy = busy.then(|| {
        let op_state = JsRuntime::op_state_from(scope);
        Busy::new(&op_state.borrow().external_ops_tracker)
    });
    let clock = &mut registry.borrow_mut().clock;
    let key = (time, clock.next_number);
    clock.next_number += 1;
    clock.alarms.insert(key, Alarm { task, _busy });
    clock.set_sleep();
    Some(key)
}

/// Start the op that sleeps, unless it is there.
fn start(scope: &mut v8::PinScope, registry: &RefCell<TimerRegistry>) -> Option<()> {
    if registry.borrow().clock.sleep.is_some() {
        return Some(());
    }
    let sleep = Rc::new(Sleep::default());
    {
        let op_state = JsRuntime::op_state_from(scope);
        op_state.borrow_mut().put(Rc::clone(&sleep));
    }
    let op = WebIdlStore::get_captured_fn(scope, PRIV_OP_TIMER_SLEEP)?;
    let receiver = v8::undefined(scope).into();
    let promise = op.call(scope, receiver, &[])?;
    // It sleeps for ever, and alone it is no reason to go on.
    let unref = WebIdlStore::get_captured_fn(scope, PRIV_UNREF_OP)?;
    unref.call(scope, receiver, &[promise])?;
    registry.borrow_mut().clock.sleep = Some(sleep);
    Some(())
}

/// Sleeps until the first alarm, schedules what is due, and begins again.
pub(crate) async fn run(state: Rc<RefCell<OpState>>) {
    let (sleep, tasks) = {
        let state = state.borrow();
        let sleep = Rc::clone(state.borrow::<Rc<Sleep>>());
        (sleep, state.borrow::<V8TaskSpawner>().clone())
    };
    loop {
        let changed = sleep.changed.notified();
        if let Some(until) = sleep.until.get() {
            tokio::select! {
                biased;
                () = changed => continue,
                () = tokio::time::sleep_until(until.into()) => {}
            }
            sleep.until.set(None);
            tasks.spawn(ring);
        } else {
            changed.await;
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
