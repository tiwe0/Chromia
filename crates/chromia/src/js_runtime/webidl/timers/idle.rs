//! `requestIdleCallback()`, `cancelIdleCallback()` and `IdleDeadline`, which only
//! windows have.

use std::time::{Duration, Instant};

use deno_core::v8;

use super::{PRIV_RIC_CBS, TimerRegistry, define_global_fn, sleep_and_attach};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_or_create_global_private_map, throw_type_error, try_get_opt_u32,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use crate::js_runtime::webidl::window_env::is_closed;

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

    let (id, generation) = {
        let Some(rc) = WebIdlStore::clone_module_rc(scope, || TimerRegistry::new(false)) else {
            return;
        };
        let mut reg = rc.borrow_mut();
        let id = reg.next_ric_id.max(1);
        reg.next_ric_id = id.checked_add(1).unwrap_or(1);
        reg.cancelled_rics.remove(&id);
        (id, reg.generation)
    };
    if is_closed(scope) {
        rv.set_uint32(id);
        return;
    }

    if let Some(map) = get_or_create_global_private_map(scope, PRIV_RIC_CBS) {
        let id_key = v8::Integer::new_from_unsigned(scope, id);
        let _ = map.set(scope, id_key.into(), cb.into());
    }

    let payload = v8::Array::new(scope, 2);
    let id_v = v8::Integer::new_from_unsigned(scope, id);
    let gen_v = v8::Number::new(scope, generation as f64);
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
    let generation = payload
        .get_index(scope, 1)
        .and_then(|v| v.number_value(scope))
        .unwrap_or(-1.0) as u64;

    let still_live = WebIdlStore::try_clone_module_rc::<TimerRegistry>(scope)
        .map(|rc| {
            let reg = rc.borrow();
            reg.generation == generation && !reg.cancelled_rics.contains(&id)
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
