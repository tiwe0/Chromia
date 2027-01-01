//! `requestAnimationFrame()`: everything that a window has asked for runs in its
//! next frame, one after the other and with the same time.

use std::time::{Duration, Instant};

use deno_core::v8;

use super::tasks::{Action, Task, call};
use super::{TimerRegistry, clock, define_global_fn, is_busy};
use crate::js_runtime::webidl::builder::{get_private, set_private, throw_type_error};
use crate::js_runtime::webidl::performance::read_now_ms;
use crate::js_runtime::webidl::window_env::is_closed;

const MEAN_MS: f64 = 16.67;
const SIGMA_MS: f64 = 0.5;

/// What a window calls in its next frame, by number. There is a map as soon as
/// that frame is planned.
const PRIV_NEXT: &str = "__bo_next_frame__";
/// The same for the frame that runs right now.
const PRIV_CURRENT: &str = "__bo_current_frame__";

/// Install `requestAnimationFrame` and `cancelAnimationFrame`, which workers
/// have too.
pub(super) fn install(scope: &mut v8::PinScope) {
    define_global_fn(scope, "requestAnimationFrame", request_cb, 1, true);
    define_global_fn(scope, "cancelAnimationFrame", cancel_cb, 1, true);
}

/// Install the same with the names that only windows have.
pub(super) fn install_webkit_names(scope: &mut v8::PinScope) {
    define_global_fn(
        scope,
        "webkitRequestAnimationFrame",
        webkit_request_cb,
        1,
        true,
    );
    define_global_fn(
        scope,
        "webkitCancelAnimationFrame",
        webkit_cancel_cb,
        1,
        true,
    );
}

/// How long it takes until the next frame.
pub(super) fn sample_delay_ms(registry: &mut TimerRegistry) -> f64 {
    (MEAN_MS + registry.next_gaussian() * SIGMA_MS).max(1.0)
}

/// Forget what the window that `scope` is in has asked for.
pub(super) fn forget_all(scope: &mut v8::PinScope) {
    set_frame(scope, PRIV_NEXT, None);
    set_frame(scope, PRIV_CURRENT, None);
}

fn frame<'s>(scope: &mut v8::PinScope<'s, '_>, which: &str) -> Option<v8::Local<'s, v8::Map>> {
    let window = scope.get_current_context().global(scope);
    v8::Local::<v8::Map>::try_from(get_private(scope, window, which)?).ok()
}

fn set_frame(scope: &mut v8::PinScope, which: &str, callbacks: Option<v8::Local<v8::Map>>) {
    let window = scope.get_current_context().global(scope);
    let callbacks = match callbacks {
        Some(callbacks) => callbacks.into(),
        None => v8::undefined(scope).into(),
    };
    set_private(scope, window, which, callbacks);
}

fn request<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &str,
) -> Option<u32> {
    if args.length() < 1 {
        let message = format!(
            "Failed to execute '{method}' on 'Window': 1 argument required, but only 0 present."
        );
        throw_type_error(scope, &message);
        return None;
    }
    let Ok(callback) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        let message = format!(
            "Failed to execute '{method}' on 'Window': parameter 1 is not of type 'Function'."
        );
        throw_type_error(scope, &message);
        return None;
    };

    let registry = TimerRegistry::of(scope)?;
    let id = {
        let mut registry = registry.borrow_mut();
        registry.last_frame = registry.last_frame.checked_add(1).unwrap_or(1);
        registry.last_frame
    };
    if is_closed(scope) {
        return Some(id);
    }

    let planned = frame(scope, PRIV_NEXT);
    let callbacks = planned.unwrap_or_else(|| v8::Map::new(scope));
    let key = v8::Integer::new_from_unsigned(scope, id);
    callbacks.set(scope, key.into(), callback.into());
    if planned.is_none()
        && let Some(run) = v8::Function::builder(run_frame).build(scope)
    {
        set_frame(scope, PRIV_NEXT, Some(callbacks));
        let delay = sample_delay_ms(&mut registry.borrow_mut()).round() as u64;
        let now = Instant::now();
        let due = now + Duration::from_millis(delay);
        let chain = registry.borrow().chain_at(now);
        let busy = is_busy(scope, chain, due);
        let task = Task {
            action: Action::Call(v8::Global::new(scope, run)),
            chain: Some(chain),
        };
        clock::set(scope, &registry, due, busy, task);
    }
    Some(id)
}

/// Call what the window has asked for until now. What it asks for meanwhile is
/// for the frame after this one.
fn run_frame<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(callbacks) = frame(scope, PRIV_NEXT) else {
        return; // that of a page that is gone
    };
    set_frame(scope, PRIV_NEXT, None);
    set_frame(scope, PRIV_CURRENT, Some(callbacks));
    let now = read_now_ms(scope, 0.0);
    let now = v8::Number::new(scope, now).into();
    let receiver = v8::undefined(scope).into();
    let entries = callbacks.as_array(scope); // a key, its value, the next key, …
    for index in (0..entries.length()).step_by(2) {
        v8::scope!(let scope, scope);
        let Some(key) = entries.get_index(scope, index) else {
            continue;
        };
        // The one before may have cancelled it.
        let callback = callbacks.get(scope, key);
        let callback = callback.and_then(|value| v8::Local::<v8::Function>::try_from(value).ok());
        if let Some(callback) = callback
            && !call(scope, callback, receiver, &[now])
        {
            break;
        }
    }
    set_frame(scope, PRIV_CURRENT, None);
}

fn cancel<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &str,
) {
    if args.length() < 1 {
        let message = format!(
            "Failed to execute '{method}' on 'Window': 1 argument required, but only 0 present."
        );
        throw_type_error(scope, &message);
        return;
    }
    let Some(id) = args.get(0).uint32_value(scope) else {
        return;
    };
    let key = v8::Integer::new_from_unsigned(scope, id);
    for which in [PRIV_NEXT, PRIV_CURRENT] {
        if let Some(callbacks) = frame(scope, which) {
            callbacks.delete(scope, key.into());
        }
    }
}

fn request_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = request(scope, &args, "requestAnimationFrame") {
        rv.set_uint32(id);
    }
}

fn webkit_request_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = request(scope, &args, "webkitRequestAnimationFrame") {
        rv.set_uint32(id);
    }
}

fn cancel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    cancel(scope, &args, "cancelAnimationFrame");
}

fn webkit_cancel_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    cancel(scope, &args, "webkitCancelAnimationFrame");
}
