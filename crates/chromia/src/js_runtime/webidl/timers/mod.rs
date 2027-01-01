//! Native V8 Timers & Microtask Queue (`[Exposed=(Window,Worker)]` for
//! `setTimeout`/`setInterval`/`clearTimeout`/`clearInterval`/`queueMicrotask`,
//! `[Exposed=Window]` only for `requestAnimationFrame`/`cancelAnimationFrame`/
//! `webkitRequestAnimationFrame`/`webkitCancelAnimationFrame`/
//! `requestIdleCallback`/`cancelIdleCallback`/`IdleDeadline`).
//!
//! Safety & GC invariants:
//! - Zero `unsafe`, zero `#[allow(`. Callbacks are only held by a `v8::Global`
//!   once they are due, see [`schedule_macrotask`].
//! - Pristine `Deno.core.ops.op_timer_sleep` & `Deno.core.unrefOpPromise` are
//!   captured into `v8::Private` slots on `globalThis` before
//!   `cleanup_bootstrap.js` deletes `Deno`, and propagated into child iframe
//!   realms via the entered context.
//! - Active timer/rAF/rIC JS callbacks & arguments live in per-context
//!   `v8::Private` `v8::Map`s and are removed immediately on cancel/fire/reset.
//! - Preserves `fe84b18` unref rules: `setTimeout` unrefs delays `>= 2000ms`
//!   unless `globalThis.__keepLongTimersRefed`; `setInterval` keeps only tick 0
//!   ref'ed (`< 2000ms`) and unrefs subsequent ticks unless `__keepLongTimersRefed`;
//!   `__bgSetTimeout` always unrefs.

mod animation_idle;
mod tasks;

pub use tasks::schedule_macrotask;

use std::collections::{HashSet, VecDeque};

use deno_core::{JsRuntime, v8};
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};

use super::builder::{
    clear_global_private_map, get_or_create_global_private_map, get_prop, throw_type_error,
    to_rust_string, v8_str,
};
use super::store::WebIdlStore;
use super::window_env::is_closed;
use crate::js_runtime::extensions::timer_ext::{TimerInfo, TimerState};

const UNREF_THRESHOLD_MS: i32 = 2000;

/// When more timers than this have started each other, or an interval has run
/// more often, the next one waits for at least [`MIN_NESTED_DELAY_MS`].
const MAX_NESTING: u32 = 5;
const MIN_NESTED_DELAY_MS: i32 = 4;

pub(super) const PRIV_OP_TIMER_SLEEP: &str = "__bo_timer_sleep_op__";
pub(super) const PRIV_UNREF_OP: &str = "__bo_timer_unref_op__";
pub(super) const PRIV_TIMER_CBS: &str = "__bo_timer_cbs__";
pub(super) const PRIV_RAF_CBS: &str = "__bo_raf_cbs__";
pub(super) const PRIV_RIC_CBS: &str = "__bo_ric_cbs__";

/// Per-isolate timer generation, ID counters, cancel sets, tasks that are due,
/// and seeded Box-Muller Gaussian RNG state for RAF cadence jitter.
pub(super) struct TimerRegistry {
    pub(super) generation: u64,
    pub(super) next_timer_id: i32,
    pub(super) next_internal_id: i32,
    pub(super) next_raf_id: u32,
    pub(super) next_ric_id: u32,
    pub(super) cancelled_timers: HashSet<i32>,
    pub(super) cancelled_rafs: HashSet<u32>,
    pub(super) cancelled_rics: HashSet<u32>,
    pub(super) gauss_spare: Option<f64>,
    pub(super) rng: StdRng,
    pub(super) is_worker: bool,
    /// How many timers in a row have led to the task that runs now.
    nesting: u32,
    /// The callbacks that run next, see [`schedule_macrotask`].
    tasks: VecDeque<v8::Global<v8::Function>>,
}

/// The delay of a timer that is started at this level of [`MAX_NESTING`].
fn nested_delay(delay_ms: i32, nesting: u32) -> i32 {
    delay_ms.max(if nesting > MAX_NESTING {
        MIN_NESTED_DELAY_MS
    } else {
        0
    })
}

impl TimerRegistry {
    pub(super) fn new(is_worker: bool) -> Self {
        let seed = std::env::var("CHROMIA_BEHAVIOR_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_else(rand::random::<u64>);
        Self {
            generation: 0,
            next_timer_id: 1,
            next_internal_id: -1,
            next_raf_id: 1,
            next_ric_id: 1,
            cancelled_timers: HashSet::new(),
            cancelled_rafs: HashSet::new(),
            cancelled_rics: HashSet::new(),
            gauss_spare: None,
            rng: StdRng::seed_from_u64(seed),
            is_worker,
            nesting: 0,
            tasks: VecDeque::new(),
        }
    }

    pub(super) fn alloc_timer_id(&mut self) -> i32 {
        let id = self.next_timer_id.max(1);
        self.next_timer_id = id.checked_add(1).unwrap_or(1);
        id
    }

    /// Allocate a negative internal ID (`-1, -2, ...`) disjoint from user
    /// `setTimeout`/`setInterval` IDs (`1, 2, ...`). Because `clearTimeout`
    /// ignores `id <= 0`, page JS cannot cancel internal browser macrotasks
    /// or observe internal timer activity via user timer ID gaps.
    pub(super) fn alloc_internal_id(&mut self) -> i32 {
        let id = if self.next_internal_id >= 0 {
            -1
        } else {
            self.next_internal_id
        };
        self.next_internal_id = if id == i32::MIN { -1 } else { id - 1 };
        id
    }

    pub(super) fn next_unit_f64(&mut self) -> f64 {
        self.rng.random::<f64>()
    }

    /// Gaussian sample (mean 0, σ 1) via Marsaglia polar Box-Muller transform.
    pub(super) fn next_gaussian(&mut self) -> f64 {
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

/// Register native timer functions & `IdleDeadline` into the current context.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(is_worker)) {
        rc.borrow_mut().is_worker = is_worker;
    }
    if !is_worker {
        animation_idle::install_idle_deadline_interface(scope);
    }
    install_timers_in_context(scope);
    WebIdlStore::register_context_hook(scope, install_timers_in_context);
}

/// Forget the timers and callbacks of the window that `scope` is in.
pub(crate) fn forget_all(scope: &mut v8::PinScope) {
    clear_global_private_map(scope, PRIV_TIMER_CBS);
    clear_global_private_map(scope, PRIV_RAF_CBS);
    clear_global_private_map(scope, PRIV_RIC_CBS);
}

/// Bump timer generation and clear all pending JS callback maps on warm reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        let mut reg = rc.borrow_mut();
        reg.generation = reg.generation.wrapping_add(1);
        reg.cancelled_timers.clear();
        reg.cancelled_rafs.clear();
        reg.cancelled_rics.clear();
        reg.tasks.clear();
    }
    forget_all(scope);

    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if let Some(ts) = borrowed.try_borrow_mut::<TimerState>() {
        ts.pending.clear();
        ts.cancelled.clear();
    }
}

/// Capture `Deno.core.ops.op_timer_sleep` & `Deno.core.unrefOpPromise` into
/// the isolate-wide [`WebIdlStore`] captured-fn registry so main, worker, and
/// same-origin/nested child iframe realms all resolve them reliably even when
/// entered directly from Rust after `Deno` is purged.
fn capture_deno_timer_ops(scope: &mut v8::PinScope) {
    WebIdlStore::capture_deno_op(scope, PRIV_OP_TIMER_SLEEP, "op_timer_sleep");
    WebIdlStore::capture_deno_core_fn(scope, PRIV_UNREF_OP, "unrefOpPromise");
}

pub(super) fn define_global_fn(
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

fn install_timers_in_context(scope: &mut v8::PinScope) {
    capture_deno_timer_ops(scope);

    // [Exposed=(Window,Worker)] — enumerable global methods matching Chrome 148
    // (HTML §10.1.3: DedicatedWorkerGlobalScope includes AnimationFrameProvider).
    define_global_fn(scope, "setTimeout", set_timeout_cb, 1, true);
    define_global_fn(scope, "setInterval", set_interval_cb, 1, true);
    define_global_fn(scope, "clearTimeout", clear_timeout_cb, 0, true);
    define_global_fn(scope, "clearInterval", clear_interval_cb, 0, true);
    define_global_fn(scope, "queueMicrotask", queue_microtask_cb, 1, true);
    animation_idle::install_animation_frame_fns(scope);

    let is_worker = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)
        .map(|rc| rc.borrow().is_worker)
        .unwrap_or(false);
    if !is_worker {
        animation_idle::install_window_animation_and_idle(scope);
    }
}

/// Sample one Gaussian RAF cadence delay (ms) natively in Rust.
pub fn sample_raf_jitter_ms(scope: &mut v8::PinScope) -> f64 {
    animation_idle::sample_raf_delay_ms(scope)
}

/// Cancel all pending timers, rAF, and rIC callbacks natively in Rust
/// (replaces legacy `globalThis.__cancelAllTimers`).
pub fn cancel_all_timers_native(scope: &mut v8::PinScope) {
    reset_for_reuse(scope);
}

/// Schedule an unref'd background timeout purely via Rust/`v8::Private`
/// (replaces legacy `globalThis.__bgSetTimeout` for background humanize and
/// worker pump loops).
pub fn schedule_bg_timeout(
    scope: &mut v8::PinScope<'_, '_>,
    cb: v8::Local<'_, v8::Function>,
    delay_ms: i32,
) -> Option<i32> {
    let clamped_delay = delay_ms.max(0);
    let extra_arr = v8::Array::new(scope, 0);
    let entry = v8::Array::new(scope, 2);
    entry.set_index(scope, 0, cb.into());
    entry.set_index(scope, 1, extra_arr.into());

    let (id, generation) = {
        let rc = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false))?;
        let mut reg = rc.borrow_mut();
        let id = reg.alloc_internal_id();
        (id, reg.generation)
    };

    if let Some(map) = get_or_create_global_private_map(scope, PRIV_TIMER_CBS) {
        let id_key = v8::Integer::new(scope, id);
        let _ = map.set(scope, id_key.into(), entry.into());
    }

    let tick = Tick {
        id,
        generation,
        is_interval: false,
        delay_ms: clamped_delay,
        nesting: 0,
    };
    if !schedule_timer_tick(scope, tick, true) {
        if let Some(map) = get_or_create_global_private_map(scope, PRIV_TIMER_CBS) {
            let id_key = v8::Integer::new(scope, id);
            let _ = map.delete(scope, id_key.into());
        }
        return None;
    }

    Some(id)
}

fn is_keep_long_timers_refed(scope: &mut v8::PinScope) -> bool {
    crate::js_runtime::internal_state::keep_long_timers_refed(scope)
}

/// Run `callback` as a task after `delay_ms`.
pub(super) fn sleep_and_attach(
    scope: &mut v8::PinScope,
    delay_ms: i32,
    force_unref: bool,
    callback: v8::Local<v8::Function>,
) -> bool {
    let global = scope.get_current_context().global(scope);
    let Some(sleep_fn) = WebIdlStore::get_captured_fn(scope, PRIV_OP_TIMER_SLEEP) else {
        return false;
    };
    let ms_val = v8::Integer::new(scope, delay_ms.max(0));
    let Some(res) = sleep_fn.call(scope, global.into(), &[ms_val.into()]) else {
        return false;
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(res) else {
        return false;
    };
    let should_unref =
        force_unref || (delay_ms >= UNREF_THRESHOLD_MS && !is_keep_long_timers_refed(scope));
    if should_unref && let Some(unref_fn) = WebIdlStore::get_captured_fn(scope, PRIV_UNREF_OP) {
        let _ = unref_fn.call(scope, global.into(), &[promise.into()]);
    }
    v8::Function::builder(tasks::schedule_data_cb)
        .data(callback.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
        .and_then(|on_due| promise.then(scope, on_due))
        .is_some()
}

fn compile_string_callback<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Function>> {
    if let Ok(fn_obj) = v8::Local::<v8::Function>::try_from(val) {
        return Some(fn_obj);
    }
    let code = to_rust_string(scope, val)?;
    let global = scope.get_current_context().global(scope);
    let fn_ctor_val = get_prop(scope, global, "Function")?;
    let fn_ctor = v8::Local::<v8::Function>::try_from(fn_ctor_val).ok()?;
    let code_v8 = v8_str(scope, &code)?;
    let compiled = fn_ctor.new_instance(scope, &[code_v8.into()])?;
    v8::Local::<v8::Function>::try_from(v8::Local::<v8::Value>::from(compiled)).ok()
}

/// One run of the callback of a timer.
#[derive(Clone, Copy)]
struct Tick {
    id: i32,
    generation: u64,
    is_interval: bool,
    delay_ms: i32,
    /// How many timers in a row lead to this run, including this one.
    nesting: u32,
}

impl Tick {
    fn to_v8<'s>(self, scope: &mut v8::PinScope<'s, '_>) -> v8::Local<'s, v8::Value> {
        let elements = [
            v8::Integer::new(scope, self.id).into(),
            v8::Number::new(scope, self.generation as f64).into(),
            v8::Boolean::new(scope, self.is_interval).into(),
            v8::Integer::new(scope, self.delay_ms).into(),
            v8::Integer::new_from_unsigned(scope, self.nesting).into(),
        ];
        v8::Array::new_with_elements(scope, &elements).into()
    }

    fn from_v8(scope: &mut v8::PinScope, value: v8::Local<v8::Value>) -> Option<Self> {
        let elements = v8::Local::<v8::Array>::try_from(value).ok()?;
        Some(Self {
            id: elements.get_index(scope, 0)?.int32_value(scope)?,
            generation: elements.get_index(scope, 1)?.number_value(scope)? as u64,
            is_interval: elements.get_index(scope, 2)?.boolean_value(scope),
            delay_ms: elements.get_index(scope, 3)?.int32_value(scope)?,
            nesting: elements.get_index(scope, 4)?.uint32_value(scope)?,
        })
    }
}

fn schedule_timer_tick(scope: &mut v8::PinScope, tick: Tick, force_unref: bool) -> bool {
    let data = tick.to_v8(scope);
    let Some(on_fire) = v8::Function::builder(timer_fire_cb)
        .length(0)
        .data(data)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return false;
    };
    if tick.delay_ms == 0 && !force_unref {
        // No clock is needed, which ticks only once per millisecond.
        return schedule_macrotask(scope, on_fire);
    }
    sleep_and_attach(scope, tick.delay_ms, force_unref, on_fire)
}

fn schedule_timer_common<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method_name: &str,
    is_interval: bool,
    force_unref: bool,
) -> Option<i32> {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method_name}' on 'Window': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let cb = compile_string_callback(scope, args.get(0))?;
    let raw_delay = if args.length() >= 2 && !args.get(1).is_undefined() {
        args.get(1).int32_value(scope)?
    } else {
        0
    };

    let extra_len = (args.length() - 2).max(0);
    let extra_arr = v8::Array::new(scope, extra_len);
    for i in 0..extra_len {
        extra_arr.set_index(scope, i as u32, args.get(i + 2));
    }

    let entry = v8::Array::new(scope, 2);
    entry.set_index(scope, 0, cb.into());
    entry.set_index(scope, 1, extra_arr.into());

    let tick = {
        let rc = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false))?;
        let mut reg = rc.borrow_mut();
        let id = reg.alloc_timer_id();
        reg.cancelled_timers.remove(&id);
        Tick {
            id,
            generation: reg.generation,
            is_interval,
            delay_ms: nested_delay(raw_delay, reg.nesting),
            nesting: reg.nesting.saturating_add(1),
        }
    };
    let id = tick.id;
    if is_closed(scope) {
        return Some(id);
    }

    if let Some(map) = get_or_create_global_private_map(scope, PRIV_TIMER_CBS) {
        let id_key = v8::Integer::new(scope, id);
        let _ = map.set(scope, id_key.into(), entry.into());
    }

    {
        let op_state = JsRuntime::op_state_from(scope);
        let mut borrowed = op_state.borrow_mut();
        if let Some(ts) = borrowed.try_borrow_mut::<TimerState>() {
            ts.cancelled.remove(&id);
            ts.pending.insert(
                id,
                TimerInfo {
                    delay_ms: tick.delay_ms as u64,
                    is_interval,
                },
            );
        }
    }

    schedule_timer_tick(scope, tick, force_unref);
    Some(id)
}

fn timer_fire_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::TimerFireCb);
    let Some(tick) = Tick::from_v8(scope, args.data()) else {
        return;
    };
    let Tick {
        id,
        generation,
        is_interval,
        ..
    } = tick;

    let still_live = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)
        .map(|rc| {
            let mut reg = rc.borrow_mut();
            // Until the end of this task, see `tasks::run`.
            reg.nesting = tick.nesting;
            reg.generation == generation && !reg.cancelled_timers.contains(&id)
        })
        .unwrap_or(false);
    if !still_live {
        return;
    }

    let Some(map) = get_or_create_global_private_map(scope, PRIV_TIMER_CBS) else {
        return;
    };
    let id_key = v8::Integer::new(scope, id);
    let Some(entry_val) = map.get(scope, id_key.into()) else {
        return;
    };
    let Ok(entry) = v8::Local::<v8::Array>::try_from(entry_val) else {
        return;
    };
    let Some(cb_val) = entry.get_index(scope, 0) else {
        return;
    };
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };

    let mut call_args = Vec::new();
    if let Some(args_val) = entry.get_index(scope, 1)
        && let Ok(args_arr) = v8::Local::<v8::Array>::try_from(args_val)
    {
        let len = args_arr.length();
        call_args.reserve(len as usize);
        for i in 0..len {
            if let Some(a) = args_arr.get_index(scope, i) {
                call_args.push(a);
            }
        }
    }

    if !is_interval {
        let _ = map.delete(scope, id_key.into());
        if id > 0 {
            let op_state = JsRuntime::op_state_from(scope);
            let mut borrowed = op_state.borrow_mut();
            if let Some(ts) = borrowed.try_borrow_mut::<TimerState>() {
                ts.pending.remove(&id);
            }
        }
    }

    let global = scope.get_current_context().global(scope);
    // Run callback inside a `TryCatch` so a throwing `setInterval` callback
    // still schedules subsequent ticks (WHATWG HTML §8.6) or cleans up
    // `PRIV_TIMER_CBS` / `TimerState.pending` if cancelled, before re-throwing.
    let caught_exc: Option<v8::Local<'s, v8::Value>> = {
        v8::tc_scope!(let tc, scope);
        if cb_fn.call(tc, global.into(), &call_args).is_none() {
            tc.exception()
        } else {
            None
        }
    };

    if is_interval {
        let still_live_after = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)
            .map(|rc| {
                let reg = rc.borrow();
                reg.generation == generation && !reg.cancelled_timers.contains(&id)
            })
            .unwrap_or(false);
        if still_live_after {
            // Preserve `fe84b18`: after tick 0, unref recurring interval ticks
            // when not on a challenge page so infinite <2000ms intervals do not
            // pin `run_until_idle` forever.
            let unref_next = !is_keep_long_timers_refed(scope);
            let next = Tick {
                delay_ms: nested_delay(tick.delay_ms, tick.nesting),
                nesting: tick.nesting.saturating_add(1),
                ..tick
            };
            schedule_timer_tick(scope, next, unref_next);
        } else {
            let _ = map.delete(scope, id_key.into());
            let op_state = JsRuntime::op_state_from(scope);
            let mut borrowed = op_state.borrow_mut();
            if let Some(ts) = borrowed.try_borrow_mut::<TimerState>() {
                ts.pending.remove(&id);
            }
        }
    }

    if let Some(exc) = caught_exc {
        scope.throw_exception(exc);
    }
}

fn set_timeout_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = schedule_timer_common(scope, &args, "setTimeout", false, false) {
        rv.set_int32(id);
    }
}

fn set_interval_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = schedule_timer_common(scope, &args, "setInterval", true, false) {
        rv.set_int32(id);
    }
}

fn clear_timer_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    if args.length() < 1 || args.get(0).is_null_or_undefined() {
        return;
    }
    let Some(id) = args.get(0).int32_value(scope) else {
        return;
    };
    if id <= 0 {
        return;
    }
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        rc.borrow_mut().cancelled_timers.insert(id);
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_TIMER_CBS) {
        let id_key = v8::Integer::new(scope, id);
        let _ = map.delete(scope, id_key.into());
    }
    let op_state = JsRuntime::op_state_from(scope);
    let mut borrowed = op_state.borrow_mut();
    if let Some(ts) = borrowed.try_borrow_mut::<TimerState>() {
        ts.cancelled.insert(id);
        ts.pending.remove(&id);
    }
}

fn clear_timeout_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    clear_timer_impl(scope, &args);
}

fn clear_interval_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    clear_timer_impl(scope, &args);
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
            "Failed to execute 'queueMicrotask' on 'Window': parameter 1 is not of type 'VoidFunction'.",
        );
        return;
    };
    scope.enqueue_microtask(cb);
}
