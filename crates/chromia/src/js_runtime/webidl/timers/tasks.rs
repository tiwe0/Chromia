//! The tasks of a page: each callback of a timer, a message or an event runs on
//! its own, and the microtasks that it leaves run before the next one.

use std::time::Instant;

use deno_core::{JsRuntime, V8TaskSpawner, v8};

use super::{PRIV_OP_TIMER_SLEEP, TimerRegistry, idle, timeouts};
use crate::js_runtime::webidl::store::WebIdlStore;

/// Something that the page does later.
pub(super) struct Task {
    pub(super) action: Action,
    /// The timers that have led to it, one after the other.
    pub(super) chain: Option<Chain>,
}

pub(super) enum Action {
    /// A function without parameters.
    Call(v8::Global<v8::Function>),
    /// The timer with this number, unless it has been cleared.
    Timer(i32),
    /// The idle callback with this number, likewise.
    Idle(u32),
}

impl Task {
    /// Whether a script of the page has asked for this, and not the engine.
    pub(super) fn is_of_page(&self) -> bool {
        !matches!(self.action, Action::Call(_))
    }
}

/// Timers that start each other, as in a loop that looks for something.
#[derive(Clone, Copy)]
pub(super) struct Chain {
    /// When the first one was started.
    pub(super) began: Instant,
    /// How many there are.
    pub(super) timers: u32,
}

impl Chain {
    /// With one more timer.
    pub(super) fn next(self) -> Self {
        Self {
            timers: self.timers.saturating_add(1),
            ..self
        }
    }
}

/// Call `callback` without arguments after the scripts that run now.
///
/// The event loop is not idle before that. Returns `false` if the isolate has
/// none, as in some unit tests.
pub fn schedule_macrotask(
    scope: &mut v8::PinScope<'_, '_>,
    callback: v8::Local<'_, v8::Function>,
) -> bool {
    let task = Task {
        action: Action::Call(v8::Global::new(scope, callback)),
        chain: None,
    };
    schedule(scope, task)
}

/// Like [`schedule_macrotask`].
pub(super) fn schedule(scope: &mut v8::PinScope, task: Task) -> bool {
    if WebIdlStore::get_captured_fn(scope, PRIV_OP_TIMER_SLEEP).is_none() {
        return false;
    }
    let tasks = {
        let op_state = JsRuntime::op_state_from(scope);
        let op_state = op_state.borrow();
        op_state.borrow::<V8TaskSpawner>().clone()
    };
    let Some(registry) = TimerRegistry::of(scope) else {
        return false;
    };
    registry.borrow_mut().tasks.push_back(task);
    // The page may have been replaced before this runs, and then its tasks are gone.
    tasks.spawn(move |scope| {
        let task = registry.borrow_mut().tasks.pop_front();
        if let Some(task) = task {
            registry.borrow_mut().chain = task.chain;
            match task.action {
                Action::Call(callback) => {
                    let callback = v8::Local::new(scope, callback);
                    let receiver = v8::undefined(scope).into();
                    call(scope, callback, receiver, &[]);
                }
                Action::Timer(id) => timeouts::ring(scope, &registry, id),
                Action::Idle(id) => idle::ring(scope, &registry, id),
            }
            registry.borrow_mut().chain = None;
        }
    });
    true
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
            // The event loop reports rejections that nobody handles.
            if let Some(promise) = v8::PromiseResolver::new(scope) {
                promise.reject(scope, error);
            }
        }
        was_ended
    };
    scope.perform_microtask_checkpoint();
    !was_ended
}
