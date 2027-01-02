//! `requestIdleCallback()`, `cancelIdleCallback()` and `IdleDeadline`, which only
//! windows have.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use deno_core::v8;

use super::tasks::{self, Action, Task};
use super::{TimerRegistry, clock, define_global_fn, is_busy};
use crate::js_runtime::webidl::builder::{InterfaceBuilder, throw_type_error, try_get_opt_u32};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::window_env::is_closed;

/// What a page does when it has nothing else to do.
pub(super) struct IdleCallback {
    /// The one whose function was called.
    pub(super) window: v8::Global<v8::Context>,
    callback: v8::Global<v8::Function>,
}

/// Backing state for native `IdleDeadline` (`didTimeout`, `timeRemaining()`).
struct IdleDeadlineState {
    did_timeout: bool,
    deadline: Instant,
}

/// Register the `IdleDeadline` `v8::FunctionTemplate` (`[Exposed=Window]`).
pub(super) fn install_interface(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::IdleDeadline)
        .getter("didTimeout", idle_did_timeout_cb)
        .method("timeRemaining", idle_time_remaining_cb, 0)
        .finish();
}

fn idle_did_timeout_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(did_timeout) = WebIdlStore::with_state::<IdleDeadlineState, _>(
        scope,
        args.this().into(),
        InterfaceId::IdleDeadline,
        |s| s.did_timeout,
    ) {
        rv.set_bool(did_timeout);
    }
}

fn idle_time_remaining_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let remaining_ms = WebIdlStore::with_state::<IdleDeadlineState, _>(
        scope,
        args.this().into(),
        InterfaceId::IdleDeadline,
        |s| {
            let now = Instant::now();
            if now >= s.deadline {
                0.0
            } else {
                (s.deadline - now).as_secs_f64() * 1000.0
            }
        },
    )
    .unwrap_or(0.0);
    rv.set_double(remaining_ms);
}

/// Install `requestIdleCallback` and `cancelIdleCallback`, which only windows
/// have.
pub(super) fn install_functions(scope: &mut v8::PinScope) {
    define_global_fn(
        scope,
        "requestIdleCallback",
        request_idle_callback_cb,
        1,
        true,
    );
    define_global_fn(
        scope,
        "cancelIdleCallback",
        cancel_idle_callback_cb,
        1,
        true,
    );
}

fn request_idle_callback_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'requestIdleCallback' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'requestIdleCallback' on 'Window': parameter 1 is not of type 'IdleRequestCallback'.",
        );
        return;
    };
    if args.length() >= 2 && !args.get(1).is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            throw_type_error(
                scope,
                "Failed to execute 'requestIdleCallback' on 'Window': The provided value is not of type 'IdleRequestOptions'.",
            );
            return;
        };
        if try_get_opt_u32(scope, opts, "timeout").is_err() {
            return;
        }
    }

    let Some(registry) = TimerRegistry::of(scope) else {
        return;
    };
    let id = {
        let mut registry = registry.borrow_mut();
        registry.last_idle = registry.last_idle.checked_add(1).unwrap_or(1);
        registry.last_idle
    };
    rv.set_uint32(id);
    if is_closed(scope) {
        return;
    }
    let window = scope.get_current_context();
    let callback = IdleCallback {
        window: v8::Global::new(scope, window),
        callback: v8::Global::new(scope, cb),
    };
    registry.borrow_mut().idle.insert(id, callback);

    let now = Instant::now();
    let due = now + Duration::from_millis(1);
    let chain = registry.borrow().chain_at(now);
    let busy = is_busy(scope, chain, due);
    let task = Task {
        action: Action::Idle(id),
        chain: Some(chain),
    };
    clock::set(scope, &registry, due, busy, task);
}

/// Call the callback `id` if nobody has cancelled it.
pub(super) fn ring(scope: &mut v8::PinScope, registry: &RefCell<TimerRegistry>, id: u32) {
    let Some(idle) = registry.borrow_mut().idle.remove(&id) else {
        return;
    };
    let window = v8::Local::new(scope, &idle.window);
    let scope = &mut v8::ContextScope::new(scope, window);
    let deadline = IdleDeadlineState {
        did_timeout: false,
        deadline: Instant::now() + Duration::from_millis(50),
    };
    let deadline = WebIdlStore::new_instance(scope, InterfaceId::IdleDeadline, deadline);
    if let Some(deadline) = deadline {
        let callback = v8::Local::new(scope, &idle.callback);
        let receiver = v8::undefined(scope).into();
        tasks::call(scope, callback, receiver, &[deadline.into()]);
    }
}

fn cancel_idle_callback_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'cancelIdleCallback' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(id) = args.get(0).uint32_value(scope) else {
        return;
    };
    if let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        registry.borrow_mut().idle.remove(&id);
    }
}
