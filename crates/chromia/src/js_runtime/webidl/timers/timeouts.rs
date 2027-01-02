//! `setTimeout()`, `setInterval()` and what clears them.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use deno_core::v8;

use super::clock::{self, Key};
use super::tasks::{self, Action, Chain, Task};
use super::{TimerRegistry, define_global_fn, is_busy};
use crate::js_runtime::internal_state::keep_long_timers_refed;
use crate::js_runtime::webidl::builder::throw_type_error;
use crate::js_runtime::webidl::store::WebIdlStore;
use crate::js_runtime::webidl::window_env::is_closed;

/// When more timers than this have started each other, or an interval has run
/// more often, the next one waits for at least [`MIN_NESTED_DELAY_MS`].
const MAX_NESTING: u32 = 5;
const MIN_NESTED_DELAY_MS: i32 = 4;

/// A timer that a page has started.
pub(super) struct Timer {
    /// The one whose function was called.
    pub(super) window: v8::Global<v8::Context>,
    handler: Handler,
    args: Vec<v8::Global<v8::Value>>,
    chain: Chain,
    /// When it is due, and the delay until the next time.
    interval: Option<(Instant, i32)>,
    /// Where it is in the clock, unless it is due.
    pub(super) alarm: Option<Key>,
}

/// What a timer does.
#[derive(Clone)]
enum Handler {
    Function(v8::Global<v8::Function>),
    Code(v8::Global<v8::String>),
}

pub(super) fn install(scope: &mut v8::PinScope) {
    define_global_fn(scope, "setTimeout", set_timeout_cb, 1, true);
    define_global_fn(scope, "setInterval", set_interval_cb, 1, true);
    define_global_fn(scope, "clearTimeout", clear_timeout_cb, 0, true);
    define_global_fn(scope, "clearInterval", clear_interval_cb, 0, true);
}

/// Throws the message of Chrome, which says more than that of V8, if `value` is
/// a symbol.
fn refuse_symbol(
    scope: &mut v8::PinScope,
    value: v8::Local<v8::Value>,
    method: &str,
    kind: &str,
) -> Option<()> {
    if !value.is_symbol() {
        return Some(());
    }
    let message = format!(
        "Failed to execute '{method}' on 'Window': Cannot convert a Symbol value to a {kind}"
    );
    throw_type_error(scope, &message);
    None
}

/// The delay of the last timer of `chain`.
fn nested_delay(delay_ms: i32, chain: Chain) -> i32 {
    let is_deep = chain.timers > MAX_NESTING + 1;
    delay_ms.max(if is_deep { MIN_NESTED_DELAY_MS } else { 0 })
}

pub(super) fn later(time: Instant, delay_ms: i32) -> Instant {
    time + Duration::from_millis(delay_ms.max(0) as u64)
}

/// Run the timer `id` after `delay_ms`.
fn wait(
    scope: &mut v8::PinScope,
    registry: &RefCell<TimerRegistry>,
    id: i32,
    due: Instant,
    busy: bool,
) {
    let Some(chain) = registry.borrow().timers.get(&id).map(|timer| timer.chain) else {
        return;
    };
    let task = Task {
        action: Action::Timer(id),
        chain: Some(chain),
    };
    let alarm = Some(clock::set(scope, registry, due, busy, task));
    if let Some(timer) = registry.borrow_mut().timers.get_mut(&id) {
        timer.alarm = alarm;
    }
}

fn start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method: &str,
    repeats: bool,
) -> Option<i32> {
    if args.length() < 1 {
        let message = format!(
            "Failed to execute '{method}' on 'Window': 1 argument required, but only 0 present."
        );
        throw_type_error(scope, &message);
        return None;
    }
    let handler = match v8::Local::<v8::Function>::try_from(args.get(0)) {
        Ok(function) => Handler::Function(v8::Global::new(scope, function)),
        Err(_) => {
            refuse_symbol(scope, args.get(0), method, "string")?;
            let code = args.get(0).to_string(scope)?;
            Handler::Code(v8::Global::new(scope, code))
        }
    };
    let delay_ms = match args.get(1) {
        delay if delay.is_undefined() => 0,
        delay => {
            refuse_symbol(scope, delay, method, "number")?;
            delay.int32_value(scope)?
        }
    };
    let registry = TimerRegistry::of(scope)?;
    let id = {
        let mut registry = registry.borrow_mut();
        registry.last_timer = registry.last_timer.checked_add(1).unwrap_or(1);
        registry.last_timer
    };
    if is_closed(scope) {
        return Some(id);
    }

    let now = Instant::now();
    let chain = registry.borrow().chain_at(now).next();
    let delay_ms = nested_delay(delay_ms, chain);
    let due = later(now, delay_ms);
    let window = scope.get_current_context();
    let timer = Timer {
        window: v8::Global::new(scope, window),
        handler,
        args: (2..args.length())
            .map(|i| v8::Global::new(scope, args.get(i)))
            .collect(),
        chain,
        interval: repeats.then_some((due, delay_ms)),
        alarm: None,
    };
    registry.borrow_mut().timers.insert(id, timer);
    if delay_ms <= 0 {
        // No clock is needed, which ticks only once per millisecond.
        let task = Task {
            action: Action::Timer(id),
            chain: Some(chain),
        };
        tasks::schedule(scope, task);
    } else {
        let busy = is_busy(scope, chain, due);
        wait(scope, &registry, id, due, busy);
    }
    Some(id)
}

/// Run the timer `id` if nobody has cleared it.
pub(super) fn ring(scope: &mut v8::PinScope, registry: &RefCell<TimerRegistry>, id: i32) {
    let timer = {
        let mut registry = registry.borrow_mut();
        match registry.timers.get_mut(&id) {
            None => return,
            Some(Timer { interval: None, .. }) => registry.timers.remove(&id),
            Some(timer) => Some(Timer {
                window: timer.window.clone(),
                handler: timer.handler.clone(),
                args: timer.args.clone(),
                ..*timer
            }),
        }
    };
    let Some(timer) = timer else { return };
    if let Some((due, delay_ms)) = timer.interval {
        repeat(scope, registry, id, due, delay_ms);
    }

    let window = v8::Local::new(scope, &timer.window);
    let scope = &mut v8::ContextScope::new(scope, window);
    let function = match &timer.handler {
        Handler::Function(function) => Some(v8::Local::new(scope, function)),
        Handler::Code(_) => v8::Function::builder(run_code).build(scope),
    };
    let args: Vec<v8::Local<v8::Value>> = match &timer.handler {
        Handler::Function(_) => {
            let args = timer.args.iter();
            args.map(|arg| v8::Local::new(scope, arg)).collect()
        }
        Handler::Code(code) => vec![v8::Local::new(scope, code).into()],
    };
    if let Some(function) = function {
        let receiver = window.global(scope).into();
        tasks::call(scope, function, receiver, &args);
    }
}

/// Plan the next run of an interval that was due at `due`. It keeps its rhythm,
/// and leaves out the runs that it has missed.
fn repeat(
    scope: &mut v8::PinScope,
    registry: &RefCell<TimerRegistry>,
    id: i32,
    due: Instant,
    delay_ms: i32,
) {
    let now = Instant::now();
    let due = {
        let mut registry = registry.borrow_mut();
        let Some(timer) = registry.timers.get_mut(&id) else {
            return;
        };
        timer.chain = timer.chain.next();
        let delay_ms = nested_delay(delay_ms, timer.chain);
        let late =
            (now - due).as_nanos() % Duration::from_millis(delay_ms.max(1) as u64).as_nanos();
        let due = later(now, delay_ms) - Duration::from_nanos(late as u64);
        timer.interval = Some((due, delay_ms));
        due
    };
    // A page may still be loading until the first run, but not after it.
    let busy = keep_long_timers_refed(scope);
    wait(scope, registry, id, due, busy);
}

/// The handler of `setTimeout('code')`: run the code as a script of its own.
fn run_code<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let code = args.get(0).to_string(scope);
    let script = code.and_then(|code| v8::Script::compile(scope, code, None));
    script.and_then(|script| script.run(scope));
}

fn set_timeout_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = start(scope, &args, "setTimeout", false) {
        rv.set_int32(id);
    }
}

fn set_interval_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = start(scope, &args, "setInterval", true) {
        rv.set_int32(id);
    }
}

fn clear_timeout_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    clear(scope, args.get(0), "clearTimeout");
}

fn clear_interval_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    clear(scope, args.get(0), "clearInterval");
}

/// Both clear both kinds of timers.
fn clear(scope: &mut v8::PinScope, id: v8::Local<v8::Value>, method: &str) {
    let id = refuse_symbol(scope, id, method, "number").and_then(|()| id.int32_value(scope));
    let Some(id) = id else {
        return;
    };
    if let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        let mut registry = registry.borrow_mut();
        if let Some(timer) = registry.timers.remove(&id)
            && let Some(alarm) = timer.alarm
        {
            registry.clock.cancel(alarm);
        }
    }
}
