//! Native V8 `[Exposed=(Window,Worker)]` platform APIs (`431..=434`):
//! `Scheduler` (`globalThis.scheduler`), `ReportingObserver`,
//! `PressureObserver`, and `PressureRecord`.

use super::{define_global_accessor, make_resolved};
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, require_construct_call, set_private, throw_type_error, try_get_opt_f64,
    v8_str, InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_WIN_SCHEDULER: &str = "__chromia_win_scheduler__";

struct EmptyState;
struct PressureRecordState {
    source: String,
    state: String,
    time: f64,
}

/// Construct a native `PressureRecord` instance.
pub fn new_pressure_record<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    source: &str,
    state: &str,
    time: f64,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::PressureRecord,
        PressureRecordState {
            source: source.to_string(),
            state: state.to_string(),
            time,
        },
    )
}

fn noop_cb<'s>(
    _s: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

fn empty_array_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(v8::Array::new(scope, 0).into());
}

// ---------------------------------------------------------------------------
// Scheduler (`globalThis.scheduler`)
// ---------------------------------------------------------------------------

fn schedule_after_delay(scope: &mut v8::PinScope, task: v8::Local<v8::Function>, delay_ms: f64) {
    let global = scope.get_current_context().global(scope);
    if let Some(set_timeout) = get_prop(scope, global, "setTimeout")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    {
        let d = v8::Number::new(scope, delay_ms.max(0.0));
        v8::tc_scope!(let tc, scope);
        let _ = set_timeout.call(tc, global.into(), &[task.into(), d.into()]);
    } else {
        scope.enqueue_microtask(task);
    }
}

fn sched_task_runner_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(resolve) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        return;
    };
    let reject = arr
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok());
    let Some(cb) = arr
        .get_index(scope, 2)
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
    else {
        let u = v8::undefined(scope);
        let _ = resolve.call(scope, u.into(), &[u.into()]);
        return;
    };
    let undef = v8::undefined(scope);
    v8::tc_scope!(let tc, scope);
    match cb.call(tc, undef.into(), &[]) {
        Some(res) if !tc.has_caught() => {
            let _ = resolve.call(tc, undef.into(), &[res]);
        }
        _ => {
            if let (Some(rej), Some(ex)) = (reject, tc.exception()) {
                let _ = rej.call(tc, undef.into(), &[ex]);
            }
        }
    }
}

fn sched_post_task_exec_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let resolve = args.get(0);
    let reject = args.get(1);
    let Ok(cfg) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let cb = cfg
        .get_index(scope, 0)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let delay = cfg
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(0.0);
    let payload = v8::Array::new_with_elements(scope, &[resolve, reject, cb]);
    if let Some(task) = v8::Function::builder(sched_task_runner_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        schedule_after_delay(scope, task, delay);
    }
}

fn sched_yield_exec_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(resolve) = v8::Local::<v8::Function>::try_from(args.get(0)) {
        schedule_after_delay(scope, resolve, 0.0);
    }
}

fn new_promise_with_executor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    exec: v8::Local<'s, v8::Function>,
) -> Option<v8::Local<'s, v8::Value>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, "Promise")
        .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())?;
    ctor.new_instance(scope, &[exec.into()]).map(Into::into)
}

fn reject_with_val<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    err: v8::Local<'s, v8::Value>,
    rv: &mut v8::ReturnValue,
) {
    if let Some(resolver) = v8::PromiseResolver::new(scope) {
        let _ = resolver.reject(scope, err);
        rv.set(resolver.get_promise(scope).into());
    }
}

fn sched_post_task_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        if let Some(msg) = v8_str(
            scope,
            "Failed to execute 'postTask' on 'Scheduler': parameter 1 is not of type 'Function'.",
        ) {
            let err = v8::Exception::type_error(scope, msg);
            reject_with_val(scope, err, &mut rv);
        }
        return;
    };
    let delay = if args.length() >= 2 && !args.get(1).is_undefined() && !args.get(1).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(1)) else {
            if let Some(msg) = v8_str(
                scope,
                "Failed to execute 'postTask' on 'Scheduler': parameter 2 is not of type 'SchedulerPostTaskOptions'.",
            ) {
                let err = v8::Exception::type_error(scope, msg);
                reject_with_val(scope, err, &mut rv);
            }
            return;
        };
        let delay_res = {
            v8::tc_scope!(let tc, scope);
            match try_get_opt_f64(tc, opts, "delay") {
                Ok(v) => Ok(v),
                Err(()) => Err(tc.exception()),
            }
        };
        match delay_res {
            Ok(v) => v.filter(|n| n.is_finite() && *n > 0.0).unwrap_or(0.0),
            Err(exc) => {
                let err = exc.unwrap_or_else(|| v8::undefined(scope).into());
                reject_with_val(scope, err, &mut rv);
                return;
            }
        }
    } else {
        0.0
    };
    let d_val = v8::Number::new(scope, delay);
    let cfg = v8::Array::new_with_elements(scope, &[cb.into(), d_val.into()]);
    if let Some(exec) = v8::Function::builder(sched_post_task_exec_cb)
        .length(2)
        .data(cfg.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        if let Some(p) = new_promise_with_executor(scope, exec) {
            rv.set(p);
        }
    }
}

fn sched_yield_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(exec) = v8::Function::builder(sched_yield_exec_cb)
        .length(2)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        if let Some(p) = new_promise_with_executor(scope, exec) {
            rv.set(p);
        }
    }
}

fn global_scheduler_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_WIN_SCHEDULER) {
        if WebIdlStore::is_instance(scope, existing, InterfaceId::Scheduler) {
            rv.set(existing);
            return;
        }
    }
    if let Some(obj) = WebIdlStore::new_instance(scope, InterfaceId::Scheduler, EmptyState) {
        set_private(scope, global, PRIV_WIN_SCHEDULER, obj.into());
        rv.set(obj.into());
    }
}

// ---------------------------------------------------------------------------
// ReportingObserver, PressureObserver, PressureRecord
// ---------------------------------------------------------------------------

fn reporting_observer_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "ReportingObserver") {
        return;
    }
    if args.length() < 1 || !args.get(0).is_function() {
        throw_type_error(
            scope,
            "Failed to construct 'ReportingObserver': parameter 1 is not of type 'Function'.",
        );
        return;
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::ReportingObserver,
        EmptyState,
    );
}

fn pressure_observer_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "PressureObserver") {
        return;
    }
    if args.length() < 1 || !args.get(0).is_function() {
        throw_type_error(
            scope,
            "Failed to construct 'PressureObserver': parameter 1 is not of type 'Function'.",
        );
        return;
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::PressureObserver,
        EmptyState,
    );
}

fn pressure_observe_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let u = v8::undefined(scope);
    if let Some(p) = make_resolved(scope, u.into()) {
        rv.set(p.into());
    }
}

fn pressure_known_sources_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let arr = v8::Array::new(scope, 1);
    if let Some(cpu) = v8_str(scope, "cpu") {
        let _ = arr.set_index(scope, 0, cpu.into());
    }
    rv.set(arr.into());
}

fn pr_source_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let s = WebIdlStore::with_state::<PressureRecordState, _>(
        scope,
        args.this().into(),
        InterfaceId::PressureRecord,
        |st| st.source.clone(),
    )
    .unwrap_or_default();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn pr_state_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let s = WebIdlStore::with_state::<PressureRecordState, _>(
        scope,
        args.this().into(),
        InterfaceId::PressureRecord,
        |st| st.state.clone(),
    )
    .unwrap_or_default();
    if let Some(v) = v8_str(scope, &s) {
        rv.set(v.into());
    }
}

fn pr_time_get<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let t = WebIdlStore::with_state::<PressureRecordState, _>(
        scope,
        args.this().into(),
        InterfaceId::PressureRecord,
        |st| st.time,
    )
    .unwrap_or(0.0);
    rv.set_double(t);
}

fn pr_to_json_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let data = WebIdlStore::with_state::<PressureRecordState, _>(
        scope,
        args.this().into(),
        InterfaceId::PressureRecord,
        |st| (st.source.clone(), st.state.clone(), st.time),
    );
    let obj = v8::Object::new(scope);
    if let Some((src, st, time)) = data {
        if let (Some(k), Some(v)) = (v8_str(scope, "source"), v8_str(scope, &src)) {
            let _ = obj.set(scope, k.into(), v.into());
        }
        if let (Some(k), Some(v)) = (v8_str(scope, "state"), v8_str(scope, &st)) {
            let _ = obj.set(scope, k.into(), v.into());
        }
        if let Some(k) = v8_str(scope, "time") {
            let v = v8::Number::new(scope, time);
            let _ = obj.set(scope, k.into(), v.into());
        }
    }
    rv.set(obj.into());
}

pub(super) fn install_shared_templates(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Scheduler)
        .method("postTask", sched_post_task_cb, 1)
        .method("yield", sched_yield_cb, 0)
        .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::ReportingObserver,
        reporting_observer_ctor,
        1,
    )
    .method("observe", noop_cb, 0)
    .method("disconnect", noop_cb, 0)
    .method("takeRecords", empty_array_cb, 0)
    .finish();

    InterfaceBuilder::new(
        scope,
        InterfaceId::PressureObserver,
        pressure_observer_ctor,
        1,
    )
    .method("observe", pressure_observe_cb, 1)
    .method("unobserve", noop_cb, 1)
    .method("disconnect", noop_cb, 0)
    .method("takeRecords", empty_array_cb, 0)
    .static_getter("knownSources", pressure_known_sources_get)
    .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::PressureRecord)
        .getter("source", pr_source_get)
        .getter("state", pr_state_get)
        .getter("time", pr_time_get)
        .method("toJSON", pr_to_json_cb, 0)
        .finish();
}

pub(super) fn install_shared_context(scope: &mut v8::PinScope) {
    define_global_accessor(scope, "scheduler", global_scheduler_get, noop_cb, true);
}
