//! Everything that a page does later: timers, animation frames, idle callbacks
//! and microtasks.
//!
//! `clock` knows when something is due, and `tasks` runs it then, one task
//! after the other. A page may still be loading while it waits for a timer, so
//! the event loop goes on for those that are due soon, see `is_busy`.
//!
//! The `TimerRegistry` holds callbacks until they have run or are cancelled,
//! or until the window that they belong to is gone.

mod animation_frame;
mod clock;
mod idle;
mod tasks;
mod timeouts;

pub use tasks::schedule_macrotask;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use deno_core::{JsRuntime, v8};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

use self::clock::Clock;
use self::idle::IdleCallback;
use self::tasks::{Action, Chain, Task};
use self::timeouts::Timer;
use super::builder::{throw_type_error, v8_str};
use super::store::WebIdlStore;
use crate::js_runtime::busy::Busy;
use crate::js_runtime::internal_state::keep_long_timers_refed;

/// What the windows of an isolate, or a worker, do later.
struct TimerRegistry {
    clock: Clock,
    timers: HashMap<i32, Timer>,
    last_timer: i32,
    idle: HashMap<u32, IdleCallback>,
    last_idle: u32,
    last_frame: u32,
    /// What is due, the next one first.
    tasks: VecDeque<Task>,
    /// The timers that have led to the task that runs now.
    chain: Option<Chain>,
    gauss_spare: Option<f64>,
    rng: StdRng,
}

impl TimerRegistry {
    fn new() -> Self {
        let seed = std::env::var("CHROMIA_BEHAVIOR_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_else(rand::random::<u64>);
        Self {
            clock: Clock::default(),
            timers: HashMap::new(),
            last_timer: 0,
            idle: HashMap::new(),
            last_idle: 0,
            last_frame: 0,
            tasks: VecDeque::new(),
            chain: None,
            gauss_spare: None,
            rng: StdRng::seed_from_u64(seed),
        }
    }

    fn of(scope: &mut v8::PinScope) -> Option<Rc<RefCell<Self>>> {
        WebIdlStore::clone_module_rc(scope, Self::new)
    }

    /// The chain of what is started at `now`, without it.
    fn chain_at(&self, now: Instant) -> Chain {
        self.chain.unwrap_or(Chain::new(now))
    }

    fn next_unit_f64(&mut self) -> f64 {
        self.rng.random::<f64>()
    }

    /// Gaussian sample (mean 0, σ 1) via Marsaglia polar Box-Muller transform.
    fn next_gaussian(&mut self) -> f64 {
        if let Some(spare) = self.gauss_spare.take() {
            return spare;
        }
        loop {
            let u = self.next_unit_f64() * 2.0 - 1.0;
            let v = self.next_unit_f64() * 2.0 - 1.0;
            let s = u * u + v * v;
            if s > 0.0 && s < 1.0 {
                let mul = (-2.0 * s.ln() / s).sqrt();
                self.gauss_spare = Some(v * mul);
                return u * mul;
            }
        }
    }
}

/// Whether the event loop goes on for something that `chain` leads to at `due`.
///
/// A page that is loading may wait for it, but not if that takes two seconds or
/// more, counted from the first of the timers that start each other. So neither
/// a reminder in a minute nor an animation that never ends keeps the page from
/// being loaded, nor does one that asks a server every second. Some pages say that
/// they need all of them.
fn is_busy(scope: &v8::PinScope, chain: Chain, due: Instant) -> bool {
    const LOADING: Duration = Duration::from_secs(2);
    due.saturating_duration_since(chain.began) < LOADING || keep_long_timers_refed(scope)
}

/// What a page has asked for, such as the answer to a request. It goes on with the
/// chain of timers that has led there, as if it had come at once.
pub(crate) struct Cause {
    /// How old the chain was when the page asked.
    age: Duration,
    /// When it began, as seen from the first answer.
    began: Cell<Option<Instant>>,
}

impl Cause {
    /// The task that runs now.
    pub(crate) fn of(scope: &mut v8::PinScope) -> Self {
        let registry = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope);
        let chain = registry.and_then(|registry| registry.borrow().chain);
        Self {
            age: chain.map_or(Duration::ZERO, |chain| chain.began.elapsed()),
            began: Cell::new(None),
        }
    }

    /// Do `work`, to which this has led.
    pub(crate) fn go_on(&self, scope: &mut v8::PinScope, work: impl FnOnce(&mut v8::PinScope)) {
        let began = self
            .began
            .get()
            .unwrap_or_else(|| Instant::now() - self.age);
        self.began.set(Some(began));
        let set_chain = |scope: &mut v8::PinScope, chain| {
            if let Some(registry) = TimerRegistry::of(scope) {
                registry.borrow_mut().chain = chain;
            }
        };
        set_chain(scope, Some(Chain::new(began)));
        work(scope);
        set_chain(scope, None);
    }
}

/// Something has come that the page has waited for. Scripts that look for it from
/// time to time get the chance to see it: the event loop goes on for what is due
/// soon, also if it would not count any more, see [`is_busy`].
pub(crate) fn wait_for_next_look(scope: &mut v8::PinScope) {
    const SOON: Duration = Duration::from_millis(250);
    let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) else {
        return;
    };
    let state = JsRuntime::op_state_from(scope);
    let mut state = state.borrow_mut();
    let clock = &mut registry.borrow_mut().clock;
    clock.wait_for_those_until(Instant::now() + SOON, || Busy::new(&mut state));
}

/// Define the functions in the current window or worker.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if is_worker {
        install_in_realm(scope);
    } else {
        idle::install_interface(scope);
        install_in_window(scope);
        WebIdlStore::register_context_hook(scope, install_in_window);
    }
}

fn install_in_realm(scope: &mut v8::PinScope) {
    timeouts::install(scope);
    remove_microtasks_of_deno(scope);
    define_global_fn(scope, "queueMicrotask", queue_microtask_cb, 1, true);
    animation_frame::install(scope);
}

fn install_in_window(scope: &mut v8::PinScope) {
    install_in_realm(scope);
    animation_frame::install_webkit_names(scope);
    idle::install_functions(scope);
}

/// Deno covers the `queueMicrotask()` of V8 with its own. Scripts would find the
/// lower one after `delete`, and workers after ours has moved to the prototype.
fn remove_microtasks_of_deno(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(name) = v8_str(scope, "queueMicrotask") {
        for _ in 0..2 {
            let _ = global.delete(scope, name.into());
        }
    }
}

fn define_global_fn(
    scope: &mut v8::PinScope,
    name: &str,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
    length: i32,
    enumerable: bool,
) {
    let Some(fn_obj) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(k) = v8_str(scope, name) else {
        return;
    };
    fn_obj.set_name(k);
    let global = scope.get_current_context().global(scope);
    let attr = if enumerable {
        v8::PropertyAttribute::NONE
    } else {
        v8::PropertyAttribute::DONT_ENUM
    };
    let _ = global.define_own_property(scope, k.into(), fn_obj.into(), attr);
}

/// Forget what the window that `scope` is in does later.
pub(crate) fn forget_all(scope: &mut v8::PinScope) {
    animation_frame::forget_all(scope);
    let window = scope.get_current_context();
    if let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        let mut registry = registry.borrow_mut();
        let TimerRegistry { timers, clock, .. } = &mut *registry;
        timers.retain(|_, timer| {
            let stays = timer.window != window;
            if !stays && let Some(alarm) = timer.alarm {
                clock.cancel(alarm);
            }
            stays
        });
        registry
            .idle
            .retain(|_, callback| callback.window != window);
    }
}

/// Forget everything, as another page follows in this isolate.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    animation_frame::forget_all(scope);
    if let Some(registry) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        let mut registry = registry.borrow_mut();
        registry.clock.clear();
        registry.timers.clear();
        registry.idle.clear();
        registry.tasks.clear();
        registry.chain = None;
    }
}

/// How much there is to do later.
pub fn pending(scope: &mut v8::PinScope) -> usize {
    let registry = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope);
    registry.map_or(0, |registry| {
        let registry = registry.borrow();
        registry.clock.of_page() + registry.tasks.len()
    })
}

/// Sample one Gaussian RAF cadence delay (ms) natively in Rust.
pub fn sample_raf_jitter_ms(scope: &mut v8::PinScope) -> f64 {
    let registry = TimerRegistry::of(scope);
    registry.map_or(0.0, |registry| {
        animation_frame::sample_delay_ms(&mut registry.borrow_mut())
    })
}

/// Call `callback` after `delay_ms`. The event loop goes on until then as it does
/// for a timer that a script has started.
pub fn schedule_timeout(
    scope: &mut v8::PinScope<'_, '_>,
    callback: v8::Local<'_, v8::Function>,
    delay_ms: i32,
) {
    let Some(registry) = TimerRegistry::of(scope) else {
        return;
    };
    let now = Instant::now();
    let due = timeouts::later(now, delay_ms);
    let chain = registry.borrow().chain_at(now).next();
    let busy = is_busy(scope, chain, due);
    let task = Task {
        action: Action::Call(v8::Global::new(scope, callback)),
        chain: Some(chain),
    };
    clock::set(scope, &registry, due, busy, task);
}

/// The same, but nobody waits for it.
pub fn schedule_bg_timeout(
    scope: &mut v8::PinScope<'_, '_>,
    callback: v8::Local<'_, v8::Function>,
    delay_ms: i32,
) {
    let Some(registry) = TimerRegistry::of(scope) else {
        return;
    };
    let due = timeouts::later(Instant::now(), delay_ms);
    let task = Task {
        action: Action::Call(v8::Global::new(scope, callback)),
        chain: None,
    };
    clock::set(scope, &registry, due, false, task);
}

/// Do `act` in the main window after the scripts that run now.
pub(crate) fn act_next(scope: &mut v8::PinScope, act: fn(&mut v8::PinScope)) {
    let task = Task {
        action: Action::Engine(act),
        chain: None,
    };
    tasks::schedule(scope, task);
}

/// Something that the engine does later, see [`act_at`].
pub(crate) struct Alarm(clock::Key);

/// Do `act` in the main window at `time`. The event loop goes on until then.
pub(crate) fn act_at(
    scope: &mut v8::PinScope,
    time: Instant,
    act: fn(&mut v8::PinScope),
) -> Option<Alarm> {
    let registry = TimerRegistry::of(scope)?;
    let task = Task {
        action: Action::Engine(act),
        chain: None,
    };
    Some(Alarm(clock::set(scope, &registry, time, true, task)))
}

/// Do not do any more what `alarm` stands for.
pub(crate) fn cancel(scope: &mut v8::PinScope, alarm: Alarm) {
    if let Some(registry) = TimerRegistry::of(scope) {
        registry.borrow_mut().clock.cancel(alarm.0);
    }
}

fn queue_microtask_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'queueMicrotask' on 'Window': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'Function'.",
        );
        return;
    };
    scope.enqueue_microtask(cb);
}
