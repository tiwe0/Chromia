//! The tasks of a page: each callback of a timer, a message or an event runs on
//! its own, and the microtasks that it leaves run before the next one.

use deno_core::{JsRuntime, V8TaskSpawner, v8};

use super::{PRIV_OP_TIMER_SLEEP, TimerRegistry};
use crate::js_runtime::webidl::store::WebIdlStore;

/// Call `callback` without arguments after the scripts that run now.
///
/// The event loop is not idle before that. Returns `false` if the isolate has
/// none, as in some unit tests.
pub fn schedule_macrotask(
    scope: &mut v8::PinScope<'_, '_>,
    callback: v8::Local<'_, v8::Function>,
) -> bool {
    if WebIdlStore::get_captured_fn(scope, PRIV_OP_TIMER_SLEEP).is_none() {
        return false;
    }
    let tasks = {
        let op_state = JsRuntime::op_state_from(scope);
        let op_state = op_state.borrow();
        op_state.borrow::<V8TaskSpawner>().clone()
    };
    let Some(registry) = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false)) else {
        return false;
    };
    let callback = v8::Global::new(scope, callback);
    registry.borrow_mut().tasks.push_back(callback);
    // The page may have been replaced before this runs, and then its tasks are gone.
    tasks.spawn(move |scope| {
        let callback = registry.borrow_mut().tasks.pop_front();
        if let Some(callback) = callback {
            run(scope, &callback);
            registry.borrow_mut().nesting = 0;
        }
    });
    true
}

/// As a native callback: run the function that is its data as a task.
pub(super) fn schedule_data_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(callback) = v8::Local::<v8::Function>::try_from(args.data()) {
        schedule_macrotask(scope, callback);
    }
}

fn run(scope: &mut v8::PinScope, callback: &v8::Global<v8::Function>) {
    let callback = v8::Local::new(scope, callback);
    call(scope, callback, &[]);
}

/// Call `callback` of a page, report the error that it throws, and run the
/// microtasks that it leaves. Returns false if it was ended because it ran for
/// too long.
pub(super) fn call(
    scope: &mut v8::PinScope,
    callback: v8::Local<v8::Function>,
    args: &[v8::Local<v8::Value>],
) -> bool {
    let was_ended = {
        let receiver = v8::undefined(scope).into();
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
