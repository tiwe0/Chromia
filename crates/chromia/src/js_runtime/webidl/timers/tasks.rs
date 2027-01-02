//! The tasks of a page: each callback of a timer, a message or an event runs on
//! its own, and the microtasks that it leaves run before the next one.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use deno_core::v8;

use super::{Looks, TimerRegistry, idle, timeouts};
use crate::js_runtime::deliveries::tasks_of;
use crate::js_runtime::{breaks, uncaught};

/// Something that the page does later.
pub(super) struct Task {
    pub(super) action: Action,
    /// The timers that have led to it, one after the other.
    pub(super) chain: Option<Chain>,
}

pub(super) enum Action {
    /// A function without parameters.
    Call(v8::Global<v8::Function>),
    /// Something that the engine does in the main window.
    Engine(fn(&mut v8::PinScope)),
    /// The timer with this number, unless it has been cleared.
    Timer(i32),
    /// The idle callback with this number, likewise.
    Idle(u32),
}

impl Task {
    /// Whether a script of the page has asked for this, and not the engine.
    pub(super) fn is_of_page(&self) -> bool {
        !matches!(self.action, Action::Call(_) | Action::Engine(_))
    }
}

/// Timers that start each other, as in a loop that looks for something. Messages and
/// requests may stand between them.
#[derive(Clone, Copy)]
pub(super) struct Chain {
    /// When the first one was started, or later by as long as requests have taken.
    pub(super) began: Instant,
    /// How many have started each other without anything between them.
    pub(super) timers: u32,
    /// For what comes of it.
    pub(super) looks: Looks,
}

impl Chain {
    pub(super) fn new(began: Instant) -> Self {
        Self {
            began,
            timers: 0,
            looks: Looks::ALL,
        }
    }

    /// With one more timer.
    pub(super) fn next(self) -> Self {
        Self {
            timers: self.timers.saturating_add(1),
            ..self
        }
    }
}

/// Call `callback` without arguments after the scripts that run now. The event loop is
/// not idle before that.
pub fn schedule_macrotask(scope: &mut v8::PinScope<'_, '_>, callback: v8::Local<'_, v8::Function>) {
    let registry = TimerRegistry::of(scope);
    let chain = registry.and_then(|registry| registry.borrow().chain);
    let task = Task {
        action: Action::Call(v8::Global::new(scope, callback)),
        chain: chain.map(|chain| Chain { timers: 0, ..chain }),
    };
    schedule(scope, task);
}

/// Like [`schedule_macrotask`].
pub(super) fn schedule(scope: &mut v8::PinScope, task: Task) {
    if let Some(registry) = TimerRegistry::of(scope) {
        registry.borrow_mut().tasks.push_back(task);
        tasks_of(scope).spawn(run_next);
    }
}

/// Run the task that is due next, unless the page needs a break.
fn run_next(scope: &mut v8::PinScope) {
    let Some(registry) = TimerRegistry::of(scope) else {
        return;
    };
    if breaks::has_time() {
        return run_first(scope, &registry);
    }
    let put_off = {
        let mut registry = registry.borrow_mut();
        registry.put_off += 1;
        registry.put_off
    };
    if put_off == 1 {
        tasks_of(scope).spawn(go_on);
    }
}

/// Run those that had to wait, as many as there is time for.
fn go_on(scope: &mut v8::PinScope) {
    let Some(registry) = TimerRegistry::of(scope) else {
        return;
    };
    while registry.borrow().put_off > 0 {
        if !breaks::has_time() {
            return tasks_of(scope).spawn(go_on);
        }
        registry.borrow_mut().put_off -= 1;
        run_first(scope, &registry);
    }
}

/// If the page has been replaced in the meantime, its tasks are gone.
fn run_first(scope: &mut v8::PinScope, registry: &Rc<RefCell<TimerRegistry>>) {
    let Some(task) = registry.borrow_mut().tasks.pop_front() else {
        return;
    };
    registry.borrow_mut().chain = task.chain;
    match task.action {
        Action::Call(callback) => {
            let callback = v8::Local::new(scope, callback);
            let receiver = v8::undefined(scope).into();
            call(scope, callback, receiver, &[]);
        }
        Action::Engine(act) => {
            act(scope);
            scope.perform_microtask_checkpoint();
        }
        Action::Timer(id) => timeouts::ring(scope, registry, id),
        Action::Idle(id) => idle::ring(scope, registry, id),
    }
    registry.borrow_mut().chain = None;
}

/// Call `callback` of a page, report the error that it throws, and run the
/// microtasks that it leaves. Returns false if it was ended because it ran for
/// too long.
pub(super) fn call(
    scope: &mut v8::PinScope,
    callback: v8::Local<v8::Function>,
    receiver: v8::Local<v8::Value>,
    args: &[v8::Local<v8::Value>],
) -> bool {
    let was_ended = {
        v8::tc_scope!(let scope, scope);
        let was_ended = callback.call(scope, receiver, args).is_none() && scope.has_terminated();
        if !was_ended && let Some(error) = scope.exception() {
            scope.reset();
            uncaught::report(scope, error);
        }
        was_ended
    };
    scope.perform_microtask_checkpoint();
    !was_ended
}
