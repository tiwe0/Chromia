//! WHATWG DOM §2.9 event dispatch algorithm for native `EventTarget`.
//!
//! Handles capture, target, and bubble phases across DOM trees, `on<type>`
//! event-handler IDL attributes, `once` removal prior to invocation,
//! mid-dispatch mutation safety, re-entrant `InvalidStateError` rejection,
//! and cycle-free `v8::Private` storage for `target` / `currentTarget` /
//! `composedPath`.

use super::target::{
    is_listener_active, remove_listener_by_id, resolve_event_target_key, snapshot_listeners,
    try_dom_node_id,
};
use super::{EventState, PRIV_EV_CURRENT_TARGET, PRIV_EV_PATH, PRIV_EV_TARGET, mark_event_trusted};
use crate::js_runtime::webidl::builder::{
    delete_private, get_prop, set_private, throw_dom_exception, throw_type_error, was_ended,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

pub(crate) fn report_listener_exception(scope: &mut v8::PinScope, exc: v8::Local<v8::Value>) {
    let msg = exc
        .to_string(scope)
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_else(|| "Uncaught event listener error".to_string());
    crate::js_runtime::internal_state::push_script_error(scope, msg);
}

fn fire_listeners_on(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_obj: v8::Local<v8::Object>,
    event_state: &Rc<RefCell<EventState>>,
    event_type: &str,
    capture_filter: Option<bool>,
    js_listener_us: &mut u64,
) {
    let prof = crate::perf_profile::ops_enabled();
    if capture_filter != Some(true) && !event_state.borrow().stop_immediate_propagation {
        let on_name = format!("on{event_type}");
        if let Some(handler_val) = get_prop(scope, target, &on_name)
            && let Ok(handler_fn) = v8::Local::<v8::Function>::try_from(handler_val)
        {
            v8::tc_scope!(let tc, scope);
            let t0 = prof.then(std::time::Instant::now);
            let res = handler_fn.call(tc, target.into(), &[event_obj.into()]);
            if let Some(t) = t0 {
                *js_listener_us += t.elapsed().as_micros() as u64;
            }
            if was_ended(tc) {
                return;
            }
            if tc.has_caught() {
                if let Some(exc) = tc.exception() {
                    report_listener_exception(tc, exc);
                }
            } else if let Some(v) = res
                && v.is_boolean()
                && !v.boolean_value(tc)
            {
                let mut st = event_state.borrow_mut();
                if st.cancelable {
                    st.default_prevented = true;
                }
            }
        }
    }

    let Some(target_key) = resolve_event_target_key(scope, target) else {
        return;
    };
    let snapshot = snapshot_listeners(scope, target, target_key, event_type, capture_filter);
    for (lid, cb_obj, once) in snapshot {
        if event_state.borrow().stop_immediate_propagation {
            break;
        }
        if !is_listener_active(scope, target_key, lid) {
            continue;
        }
        if once {
            remove_listener_by_id(scope, target_key, lid, Some(target));
        }
        if let Ok(cb_fn) = v8::Local::<v8::Function>::try_from(cb_obj) {
            v8::tc_scope!(let tc, scope);
            let t0 = prof.then(std::time::Instant::now);
            let _ = cb_fn.call(tc, target.into(), &[event_obj.into()]);
            if let Some(t) = t0 {
                *js_listener_us += t.elapsed().as_micros() as u64;
            }
            if was_ended(tc) {
                return;
            }
            if tc.has_caught()
                && let Some(exc) = tc.exception()
            {
                report_listener_exception(tc, exc);
            }
        } else if let Some(he_val) = get_prop(scope, cb_obj, "handleEvent")
            && let Ok(he_fn) = v8::Local::<v8::Function>::try_from(he_val)
        {
            v8::tc_scope!(let tc, scope);
            let t0 = prof.then(std::time::Instant::now);
            let _ = he_fn.call(tc, cb_obj.into(), &[event_obj.into()]);
            if let Some(t) = t0 {
                *js_listener_us += t.elapsed().as_micros() as u64;
            }
            if was_ended(tc) {
                return;
            }
            if tc.has_caught()
                && let Some(exc) = tc.exception()
            {
                report_listener_exception(tc, exc);
            }
        }
    }
}

/// Dispatch an event that the browser itself has made. Returns whether nobody
/// has canceled it.
pub(crate) fn fire(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event: v8::Local<v8::Object>,
) -> bool {
    mark_event_trusted(scope, event.into());
    dispatch_event_on(scope, target, event).unwrap_or(true)
}

/// Core WHATWG DOM §2.9 dispatch algorithm usable from `dispatchEvent` and
/// directly from Rust (`AbortSignal`, `FileReader`, etc.).
pub fn dispatch_event_on(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    event_obj: v8::Local<v8::Object>,
) -> Option<bool> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomDispatchEvent);
    let ev_t0 = crate::perf_profile::ops_enabled().then(std::time::Instant::now);
    let mut js_listener_us = 0u64;
    let Some(ev_state) =
        WebIdlStore::clone_rc::<EventState>(scope, event_obj.into(), InterfaceId::Event)
    else {
        throw_type_error(
            scope,
            "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.",
        );
        return None;
    };

    let (event_type, bubbles) = {
        let mut st = ev_state.borrow_mut();
        if st.dispatching {
            throw_dom_exception(
                scope,
                "The event is already being dispatched.",
                "InvalidStateError",
            );
            return None;
        }
        st.dispatching = true;
        st.stop_propagation = false;
        st.stop_immediate_propagation = false;
        (st.event_type.clone(), st.bubbles)
    };

    let mut path_locals: Vec<v8::Local<v8::Object>> = vec![target];
    if try_dom_node_id(scope, target).is_some() {
        let mut cur = target;
        for _ in 0..256 {
            let Some(parent_val) = get_prop(scope, cur, "parentNode") else {
                break;
            };
            if parent_val.is_null() || parent_val.is_undefined() {
                break;
            }
            let Ok(parent_obj) = v8::Local::<v8::Object>::try_from(parent_val) else {
                break;
            };
            if parent_obj == cur {
                break;
            }
            path_locals.push(parent_obj);
            cur = parent_obj;
        }
    }

    let path_arr = v8::Array::new(scope, path_locals.len() as i32);
    for (i, &obj) in path_locals.iter().enumerate() {
        path_arr.set_index(scope, i as u32, obj.into());
    }
    set_private(scope, event_obj, PRIV_EV_TARGET, target.into());
    set_private(scope, event_obj, PRIV_EV_PATH, path_arr.into());

    if path_locals.len() > 1 {
        for &node in path_locals[1..].iter().rev() {
            if ev_state.borrow().stop_propagation {
                break;
            }
            set_private(scope, event_obj, PRIV_EV_CURRENT_TARGET, node.into());
            ev_state.borrow_mut().event_phase = 1;
            fire_listeners_on(
                scope,
                node,
                event_obj,
                &ev_state,
                &event_type,
                Some(true),
                &mut js_listener_us,
            );
        }
    }

    if !ev_state.borrow().stop_propagation {
        set_private(scope, event_obj, PRIV_EV_CURRENT_TARGET, target.into());
        ev_state.borrow_mut().event_phase = 2;
        fire_listeners_on(
            scope,
            target,
            event_obj,
            &ev_state,
            &event_type,
            None,
            &mut js_listener_us,
        );
    }

    if bubbles && path_locals.len() > 1 {
        for &node in &path_locals[1..] {
            if ev_state.borrow().stop_propagation {
                break;
            }
            set_private(scope, event_obj, PRIV_EV_CURRENT_TARGET, node.into());
            ev_state.borrow_mut().event_phase = 3;
            fire_listeners_on(
                scope,
                node,
                event_obj,
                &ev_state,
                &event_type,
                Some(false),
                &mut js_listener_us,
            );
        }
    }

    delete_private(scope, event_obj, PRIV_EV_CURRENT_TARGET);
    delete_private(scope, event_obj, PRIV_EV_PATH);
    let not_canceled = {
        let mut st = ev_state.borrow_mut();
        st.event_phase = 0;
        st.dispatching = false;
        !st.default_prevented
    };
    if not_canceled {
        let global = scope.get_current_context().global(scope);
        if target == global && event_type == "unhandledrejection" {
            let reason = get_prop(scope, event_obj, "reason")
                .and_then(|v| v.to_string(scope))
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_default();
            let trimmed: String = reason.chars().take(200).collect();
            crate::js_runtime::internal_state::push_script_error(
                scope,
                format!("REJECT:{trimmed}"),
            );
        } else if target == global && event_type == "error" {
            let msg = get_prop(scope, event_obj, "message")
                .and_then(|v| v.to_string(scope))
                .map(|s| s.to_rust_string_lossy(scope))
                .unwrap_or_default();
            if !msg.is_empty() {
                let trimmed: String = msg.chars().take(400).collect();
                crate::js_runtime::internal_state::push_script_error(scope, trimmed);
            }
        }
    }
    if let Some(t0) = ev_t0 {
        crate::perf_profile::record_event_dispatch(
            &event_type,
            t0.elapsed().as_micros() as u64,
            js_listener_us,
        );
    }
    Some(not_canceled)
}

pub(super) fn et_dispatch_event<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if resolve_event_target_key(scope, this).is_none() {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'dispatchEvent' on 'EventTarget': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Ok(ev_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.",
        );
        return;
    };
    if let Some(res) = dispatch_event_on(scope, this, ev_obj) {
        rv.set_bool(res);
    }
}
