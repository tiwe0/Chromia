//! Window-only Animation Frame & Idle Callback APIs:
//! `requestAnimationFrame`, `cancelAnimationFrame`,
//! `webkitRequestAnimationFrame`, `webkitCancelAnimationFrame`,
//! `requestIdleCallback`, `cancelIdleCallback`, and `IdleDeadline`.

use std::time::{Duration, Instant};

use deno_core::v8;

use super::{define_global_fn, sleep_and_attach, TimerRegistry, PRIV_RAF_CBS, PRIV_RIC_CBS};
use crate::js_runtime::webidl::builder::{
    get_or_create_global_private_map, get_prop, throw_type_error, try_get_opt_u32, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const RAF_MEAN_MS: f64 = 16.67;
const RAF_SIGMA_MS: f64 = 0.5;

/// Backing state for native `IdleDeadline` (`didTimeout`, `timeRemaining()`).
struct IdleDeadlineState {
    did_timeout: bool,
    deadline: Instant,
}

/// Register the `IdleDeadline` `v8::FunctionTemplate` (`[Exposed=Window]`).
pub(super) fn install_idle_deadline_interface(scope: &mut v8::PinScope) {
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

fn sample_raf_delay_ms(scope: &mut v8::PinScope) -> f64 {
    if let Some(rc) = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false)) {
        let g = rc.borrow_mut().next_gaussian();
        (RAF_MEAN_MS + g * RAF_SIGMA_MS).max(1.0)
    } else {
        RAF_MEAN_MS
    }
}

fn raf_jitter_sampler_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_double(sample_raf_delay_ms(scope));
}

/// Install `[Exposed=(Window,Worker)]` `requestAnimationFrame` &
/// `cancelAnimationFrame` (`DedicatedWorkerGlobalScope includes AnimationFrameProvider`).
pub(super) fn install_animation_frame_fns(scope: &mut v8::PinScope) {
    define_global_fn(
        scope,
        "requestAnimationFrame",
        request_animation_frame_cb,
        1,
        true,
    );
    define_global_fn(
        scope,
        "cancelAnimationFrame",
        cancel_animation_frame_cb,
        1,
        true,
    );
}

/// Install Window-only `webkitRequestAnimationFrame`,
/// `webkitCancelAnimationFrame`, `requestIdleCallback`, `cancelIdleCallback`,
/// and the `Symbol.for('__browser_oxide_raf_jitter_ms__')` test sampler.
pub(super) fn install_window_animation_and_idle(scope: &mut v8::PinScope) {
    define_global_fn(
        scope,
        "webkitRequestAnimationFrame",
        webkit_request_animation_frame_cb,
        1,
        true,
    );
    define_global_fn(
        scope,
        "webkitCancelAnimationFrame",
        webkit_cancel_animation_frame_cb,
        1,
        true,
    );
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

    // Expose RAF cadence jitter sampler on JS `Symbol.for(...)` so
    // `chrome_compat.rs::raf_cadence_jitter` can sample 1000 delays cleanly.
    // Note: use JS `Symbol.for` (not `v8::Symbol::for_global` which is Symbol::ForApi!).
    if let Some(sampler_fn) = v8::Function::builder(raf_jitter_sampler_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let global = scope.get_current_context().global(scope);
        if let Some(sym_ctor_val) = get_prop(scope, global, "Symbol") {
            if let Ok(sym_ctor) = v8::Local::<v8::Object>::try_from(sym_ctor_val) {
                if let Some(for_val) = get_prop(scope, sym_ctor, "for") {
                    if let Ok(for_fn) = v8::Local::<v8::Function>::try_from(for_val) {
                        if let Some(key_str) = v8_str(scope, "__browser_oxide_raf_jitter_ms__") {
                            if let Some(sym_val) =
                                for_fn.call(scope, sym_ctor.into(), &[key_str.into()])
                            {
                                if let Ok(sym) = v8::Local::<v8::Name>::try_from(sym_val) {
                                    let _ = global.define_own_property(
                                        scope,
                                        sym,
                                        sampler_fn.into(),
                                        v8::PropertyAttribute::READ_ONLY
                                            | v8::PropertyAttribute::DONT_ENUM,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn current_perf_now(scope: &mut v8::PinScope) -> f64 {
    let global = scope.get_current_context().global(scope);
    let Some(perf_val) = get_prop(scope, global, "performance") else {
        return 0.0;
    };
    let Ok(perf_obj) = v8::Local::<v8::Object>::try_from(perf_val) else {
        return 0.0;
    };
    let Some(now_val) = get_prop(scope, perf_obj, "now") else {
        return 0.0;
    };
    let Ok(now_fn) = v8::Local::<v8::Function>::try_from(now_val) else {
        return 0.0;
    };
    v8::tc_scope!(let tc, scope);
    now_fn
        .call(tc, perf_obj.into(), &[])
        .and_then(|v| v.number_value(tc))
        .unwrap_or(0.0)
}

fn schedule_raf_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method_name: &str,
) -> Option<u32> {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method_name}' on 'Window': 1 argument required, but only 0 present."
            ),
        );
        return None;
    }
    let Ok(cb) = v8::Local::<v8::Function>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method_name}' on 'Window': parameter 1 is not of type 'FrameRequestCallback'."
            ),
        );
        return None;
    };

    let (id, gen, delay_ms) = {
        let rc = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false))?;
        let mut reg = rc.borrow_mut();
        let id = reg.next_raf_id.max(1);
        reg.next_raf_id = id.checked_add(1).unwrap_or(1);
        reg.cancelled_rafs.remove(&id);
        let delay = (RAF_MEAN_MS + reg.next_gaussian() * RAF_SIGMA_MS)
            .max(1.0)
            .round() as i32;
        (id, reg.generation, delay)
    };

    if let Some(map) = get_or_create_global_private_map(scope, PRIV_RAF_CBS) {
        let id_key = v8::Integer::new_from_unsigned(scope, id);
        let _ = map.set(scope, id_key.into(), cb.into());
    }

    let payload = v8::Array::new(scope, 2);
    let id_v = v8::Integer::new_from_unsigned(scope, id);
    let gen_v = v8::Number::new(scope, gen as f64);
    payload.set_index(scope, 0, id_v.into());
    payload.set_index(scope, 1, gen_v.into());

    if let Some(on_fire) = v8::Function::builder(raf_fire_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let _ = sleep_and_attach(scope, delay_ms, false, on_fire);
    }
    Some(id)
}

fn raf_fire_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let id = payload
        .get_index(scope, 0)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let gen = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;

    let still_live = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)
        .map(|rc| {
            let reg = rc.borrow();
            reg.generation == gen && !reg.cancelled_rafs.contains(&id)
        })
        .unwrap_or(false);
    if !still_live {
        return;
    }

    let Some(map) = get_or_create_global_private_map(scope, PRIV_RAF_CBS) else {
        return;
    };
    let id_key = v8::Integer::new_from_unsigned(scope, id);
    let Some(cb_val) = map.get(scope, id_key.into()) else {
        return;
    };
    let _ = map.delete(scope, id_key.into());
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    let now = current_perf_now(scope);
    let ts = v8::Number::new(scope, now);
    let global = scope.get_current_context().global(scope);
    let _ = cb_fn.call(scope, global.into(), &[ts.into()]);
}

fn cancel_raf_impl<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    method_name: &str,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute '{method_name}' on 'Window': 1 argument required, but only 0 present."
            ),
        );
        return;
    }
    let Some(id) = args.get(0).uint32_value(scope) else {
        return;
    };
    if id == 0 {
        return;
    }
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        rc.borrow_mut().cancelled_rafs.insert(id);
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_RAF_CBS) {
        let id_key = v8::Integer::new_from_unsigned(scope, id);
        let _ = map.delete(scope, id_key.into());
    }
}

fn request_animation_frame_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = schedule_raf_impl(scope, &args, "requestAnimationFrame") {
        rv.set_uint32(id);
    }
}

fn webkit_request_animation_frame_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = schedule_raf_impl(scope, &args, "webkitRequestAnimationFrame") {
        rv.set_uint32(id);
    }
}

fn cancel_animation_frame_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    cancel_raf_impl(scope, &args, "cancelAnimationFrame");
}

fn webkit_cancel_animation_frame_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    cancel_raf_impl(scope, &args, "webkitCancelAnimationFrame");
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

    let (id, gen) = {
        let Some(rc) = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false)) else {
            return;
        };
        let mut reg = rc.borrow_mut();
        let id = reg.next_ric_id.max(1);
        reg.next_ric_id = id.checked_add(1).unwrap_or(1);
        reg.cancelled_rics.remove(&id);
        (id, reg.generation)
    };

    if let Some(map) = get_or_create_global_private_map(scope, PRIV_RIC_CBS) {
        let id_key = v8::Integer::new_from_unsigned(scope, id);
        let _ = map.set(scope, id_key.into(), cb.into());
    }

    let payload = v8::Array::new(scope, 2);
    let id_v = v8::Integer::new_from_unsigned(scope, id);
    let gen_v = v8::Number::new(scope, gen as f64);
    payload.set_index(scope, 0, id_v.into());
    payload.set_index(scope, 1, gen_v.into());

    if let Some(on_fire) = v8::Function::builder(ric_fire_cb)
        .length(0)
        .data(payload.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        let _ = sleep_and_attach(scope, 1, false, on_fire);
    }
    rv.set_uint32(id);
}

fn ric_fire_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(payload) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let id = payload
        .get_index(scope, 0)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(0);
    let gen = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;

    let still_live = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)
        .map(|rc| {
            let reg = rc.borrow();
            reg.generation == gen && !reg.cancelled_rics.contains(&id)
        })
        .unwrap_or(false);
    if !still_live {
        return;
    }

    let Some(map) = get_or_create_global_private_map(scope, PRIV_RIC_CBS) else {
        return;
    };
    let id_key = v8::Integer::new_from_unsigned(scope, id);
    let Some(cb_val) = map.get(scope, id_key.into()) else {
        return;
    };
    let _ = map.delete(scope, id_key.into());
    let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_val) else {
        return;
    };
    let deadline_state = IdleDeadlineState {
        did_timeout: false,
        deadline: Instant::now() + Duration::from_millis(50),
    };
    let deadline_arg: v8::Local<v8::Value> =
        WebIdlStore::new_instance(scope, InterfaceId::IdleDeadline, deadline_state)
            .map(Into::into)
            .unwrap_or_else(|| v8::undefined(scope).into());
    let global = scope.get_current_context().global(scope);
    let _ = cb_fn.call(scope, global.into(), &[deadline_arg]);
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
    if id == 0 {
        return;
    }
    if let Some(rc) = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope) {
        rc.borrow_mut().cancelled_rics.insert(id);
    }
    if let Some(map) = get_or_create_global_private_map(scope, PRIV_RIC_CBS) {
        let id_key = v8::Integer::new_from_unsigned(scope, id);
        let _ = map.delete(scope, id_key.into());
    }
}
