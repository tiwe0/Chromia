//! Native V8 WebIDL Performance interfaces (W3C High Resolution Time,
//! Performance Timeline, User Timing, Resource Timing, Navigation Timing).
//!
//! Interfaces implemented in this module:
//! - `Performance` (inherits `EventTarget`)
//! - `PerformanceEntry`
//! - `PerformanceMark` (inherits `PerformanceEntry`)
//! - `PerformanceMeasure` (inherits `PerformanceEntry`)
//! - `PerformanceResourceTiming` (inherits `PerformanceEntry`)
//! - `PerformanceNavigationTiming` (inherits `PerformanceResourceTiming`, Window-only)
//! - `PerformanceObserver`
//! - `PerformanceObserverEntryList`

pub(crate) mod entries;
pub(crate) mod legacy_objects;
pub(crate) mod nav_metrics;
pub(crate) mod observer;
pub(crate) mod perf_object;
pub(crate) mod timeline;
pub(crate) mod timing_entries;
pub(crate) mod user_timing;

use crate::js_runtime::extensions::perf_ext::PerfState;
use crate::js_runtime::webidl::store::WebIdlStore;
use deno_core::{JsRuntime, v8};
use std::time::{SystemTime, UNIX_EPOCH};

/// Per-isolate pure-POD configuration for the native Performance subsystem.
#[derive(Default)]
pub(crate) struct PerfModuleConfig {
    pub is_worker: bool,
}

/// Register and install all native `Performance*` WebIDL interfaces and the
/// `globalThis.performance` singleton for the current realm.
///
/// When `is_worker` is `true`, Window-only `PerformanceNavigationTiming` and
/// Window-only `Performance.prototype` getters (`timing`, `navigation`,
/// `eventCounts`, `interactionCount`) are omitted so they never leak into
/// `DedicatedWorkerGlobalScope`.
pub fn install(scope: &mut v8::PinScope, is_worker: bool) {
    if let Some(cfg) = WebIdlStore::clone_module_rc(scope, || PerfModuleConfig { is_worker }) {
        cfg.borrow_mut().is_worker = is_worker;
    }

    entries::install(scope);
    timing_entries::install(scope, is_worker);
    observer::install(scope);
    perf_object::install(scope, is_worker);

    // Install the `globalThis.performance` singleton in the current context
    // AND register a per-context hook so child iframe realms receive their own
    // realm-distinct `Performance` instance.
    perf_object::install_performance_singleton(scope);
    WebIdlStore::register_context_hook(scope, perf_object::install_performance_singleton);
}

/// Clear transient per-document Performance state (user marks/measures,
/// resource timing buffer overrides, cached memory snapshot, and active
/// `PerformanceObserver`s) on warm page reuse.
pub fn reset_for_reuse(scope: &mut v8::PinScope) {
    observer::reset_for_reuse(scope);
    perf_object::reset_for_reuse(scope);
}

/// Returns whether this isolate was configured as a Worker realm.
pub(crate) fn is_worker_isolate(scope: &v8::PinScope) -> bool {
    WebIdlStore::try_clone_module_rc::<PerfModuleConfig>(scope)
        .map(|cfg| cfg.borrow().is_worker)
        .unwrap_or(false)
}

/// Coarsen a high-resolution millisecond timestamp to 0.1 ms (100 µs),
/// matching Chrome's non-COI timer coarsening (`TimeClamper`).
/// Uses `floor` so monotonic non-decreasing inputs remain monotonic.
pub(crate) fn coarsen_ms(raw_ms: f64) -> f64 {
    if !raw_ms.is_finite() || raw_ms <= 0.0 {
        return 0.0;
    }
    (raw_ms * 10.0).floor() / 10.0
}

/// Read the current monotonic high-resolution timestamp in milliseconds from
/// `PerfState` in `OpState`, coarsened to 0.1 ms (100 µs) to match Chrome,
/// falling back to `fallback_ms` in bare unit-test isolates without `PerfState`.
pub(crate) fn read_now_ms(scope: &mut v8::PinScope, fallback_ms: f64) -> f64 {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(perf) = op_state.try_borrow_mut::<PerfState>() {
        return coarsen_ms(perf.now_ms());
    }
    coarsen_ms(fallback_ms)
}

/// Compute the UNIX-epoch millisecond `timeOrigin` anchored to `PerfState`'s
/// monotonic clock (`system_unix_ms() - perf.now_ms()`) and quantized to 0.1 ms
/// so `performance.timeOrigin + performance.now() ≈ Date.now()` holds
/// identically in non-snapshot, snapshot-restore, worker, and bare isolates.
pub(crate) fn anchor_time_origin_ms(scope: &mut v8::PinScope) -> f64 {
    let wall = system_unix_ms();
    let elapsed = read_now_ms(scope, 0.0);
    coarsen_ms(wall - elapsed)
}

/// Current wall-clock UNIX epoch time in milliseconds.
pub(crate) fn system_unix_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// Deep-clone a JS value using `globalThis.structuredClone` when available
/// (matching W3C User Timing L3 `StructuredSerializeForStorage` for `detail`),
/// falling back to returning the original value cleanly.
pub(crate) fn structured_clone_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    if val.is_null_or_undefined()
        || val.is_boolean()
        || val.is_number()
        || val.is_string()
        || val.is_big_int()
    {
        return Some(val);
    }
    let global = scope.get_current_context().global(scope);
    let Some(sc_val) =
        crate::js_runtime::webidl::builder::get_prop(scope, global, "structuredClone")
    else {
        return Some(val);
    };
    let Ok(sc_fn) = v8::Local::<v8::Function>::try_from(sc_val) else {
        return Some(val);
    };
    sc_fn.call(scope, global.into(), &[val])
}

/// Exception-propagating dictionary property read: returns `Err(())` when a
/// getter throws (preserving the pending V8 exception), `Ok(None)` when
/// absent/`undefined`, and `Ok(Some(val))` otherwise.
pub(crate) fn try_get_prop<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<v8::Local<'s, v8::Value>>, ()> {
    let key_str = crate::js_runtime::webidl::builder::v8_str(scope, key).ok_or(())?;
    let val = obj.get(scope, key_str.into()).ok_or(())?;
    if val.is_undefined() {
        Ok(None)
    } else {
        Ok(Some(val))
    }
}

/// Exception-propagating optional `f64` dictionary read (`Err(())` on throwing
/// getter or throwing `ToNumber` such as `Symbol`).
pub(crate) fn try_get_opt_f64(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<f64>, ()> {
    let Some(val) = try_get_prop(scope, obj, key)? else {
        return Ok(None);
    };
    val.number_value(scope).map(Some).ok_or(())
}

/// Exception-propagating optional `bool` dictionary read (`Err(())` on throwing
/// getter).
pub(crate) fn try_get_opt_bool(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    key: &str,
) -> Result<Option<bool>, ()> {
    let Some(val) = try_get_prop(scope, obj, key)? else {
        return Ok(None);
    };
    Ok(Some(val.boolean_value(scope)))
}
