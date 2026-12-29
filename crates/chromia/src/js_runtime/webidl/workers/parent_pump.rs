//! Parent-side Worker/SharedWorker IPC ops (`spawn`, `post`, `terminate`),
//! async `ErrorEvent` dispatch, and event-driven `op_worker_await_message`
//! pump with 250ms idle grace-unref and warm-reuse generation guards.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::parent_workers::{SharedWorkerState, WorkerState, PRIV_SW_BRIDGE};
use super::{
    current_pump_generation, deserialize_wire_json, is_current_pump_generation,
    CORE_UNREF_OP_PROMISE, OP_WORKER_AWAIT_MSG, OP_WORKER_POST, OP_WORKER_SPAWN,
    OP_WORKER_TERMINATE,
};
use crate::js_runtime::webidl::builder::{get_private, get_prop, v8_str};
use crate::js_runtime::webidl::events;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) fn read_worker_id(
    scope: &v8::PinScope,
    obj: v8::Local<v8::Object>,
    is_shared: bool,
) -> i32 {
    if is_shared {
        WebIdlStore::with_state::<Rc<RefCell<SharedWorkerState>>, _>(
            scope,
            obj.into(),
            InterfaceId::SharedWorker,
            |rc| rc.borrow().id,
        )
        .unwrap_or(0)
    } else {
        WebIdlStore::with_state::<Rc<RefCell<WorkerState>>, _>(
            scope,
            obj.into(),
            InterfaceId::Worker,
            |rc| rc.borrow().id,
        )
        .unwrap_or(0)
    }
}

pub(super) fn clear_worker_id(
    scope: &v8::PinScope,
    obj: v8::Local<v8::Object>,
    is_shared: bool,
) -> i32 {
    if is_shared {
        WebIdlStore::with_state::<Rc<RefCell<SharedWorkerState>>, _>(
            scope,
            obj.into(),
            InterfaceId::SharedWorker,
            |rc| {
                let mut st = rc.borrow_mut();
                let old = st.id;
                st.id = 0;
                old
            },
        )
        .unwrap_or(0)
    } else {
        WebIdlStore::with_state::<Rc<RefCell<WorkerState>>, _>(
            scope,
            obj.into(),
            InterfaceId::Worker,
            |rc| {
                let mut st = rc.borrow_mut();
                let old = st.id;
                st.id = 0;
                old
            },
        )
        .unwrap_or(0)
    }
}

pub(super) fn call_terminate_op(scope: &mut v8::PinScope, wid: i32) {
    if wid <= 0 {
        return;
    }
    if let Some(term_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_TERMINATE) {
        let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
        let wv = v8::Integer::new(scope, wid);
        v8::tc_scope!(let tc, scope);
        let _ = term_op.call(tc, recv, &[wv.into()]);
    }
}

pub(super) fn call_post_op(scope: &mut v8::PinScope, wid: i32, payload_json: &str) {
    if wid <= 0 {
        return;
    }
    if let (Some(post_op), Some(pv)) = (
        WebIdlStore::get_captured_fn(scope, OP_WORKER_POST),
        v8_str(scope, payload_json),
    ) {
        let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
        let wv = v8::Integer::new(scope, wid);
        v8::tc_scope!(let tc, scope);
        let _ = post_op.call(tc, recv, &[wv.into(), pv.into()]);
    }
}

pub(super) fn spawn_worker_thread(
    scope: &mut v8::PinScope,
    script: &str,
    name: &str,
    is_module: bool,
    url: &str,
    is_shared: bool,
) -> i32 {
    let Some(spawn_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_SPAWN) else {
        return 0;
    };
    let (Some(sv), Some(nv), Some(uv)) = (
        v8_str(scope, script),
        v8_str(scope, name),
        v8_str(scope, url),
    ) else {
        return 0;
    };
    let mod_v = v8::Boolean::new(scope, is_module);
    let sh_v = v8::Boolean::new(scope, is_shared);
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    v8::tc_scope!(let tc, scope);
    spawn_op
        .call(
            tc,
            recv,
            &[sv.into(), nv.into(), mod_v.into(), uv.into(), sh_v.into()],
        )
        .and_then(|v| v.int32_value(tc))
        .unwrap_or(0)
}

pub(super) fn enqueue_error_event(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    msg: &str,
    filename: &str,
) {
    let (Some(mv), Some(fv)) = (v8_str(scope, msg), v8_str(scope, filename)) else {
        return;
    };
    let data = v8::Array::new_with_elements(scope, &[target.into(), mv.into(), fv.into()]);
    if let Some(cb) = v8::Function::builder(fire_worker_error_cb)
        .length(0)
        .data(data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        scope.enqueue_microtask(cb);
    }
}

fn fire_worker_error_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(target) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let msg = arr
        .get_index(scope, 1)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let filename = arr
        .get_index(scope, 2)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let ev = WebIdlStore::get_constructor(scope, InterfaceId::ErrorEvent)
        .and_then(|ctor| {
            let init = v8::Object::new(scope);
            if let Some(k) = v8_str(scope, "message") {
                let _ = init.set(scope, k.into(), msg);
            }
            if let Some(k) = v8_str(scope, "filename") {
                let _ = init.set(scope, k.into(), filename);
            }
            let ty = v8_str(scope, "error")?;
            v8::tc_scope!(let tc, scope);
            ctor.new_instance(tc, &[ty.into(), init.into()])
        })
        .or_else(|| events::new_event(scope, "error", false, false));
    if let Some(ev_obj) = ev {
        v8::tc_scope!(let tc, scope);
        let _ = events::dispatch_event_on(tc, target, ev_obj);
    }
}

fn worker_unref_timer_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let settled = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
        .and_then(|o| get_prop(scope, o, "done"))
        .map(|v| v.boolean_value(scope))
        .unwrap_or(true);
    let global = scope.get_current_context().global(scope);
    let keep_refed = get_prop(scope, global, "__keepLongTimersRefed")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if settled || keep_refed {
        return;
    }
    if let (Some(unref_fn), Some(p)) = (
        WebIdlStore::get_captured_fn(scope, CORE_UNREF_OP_PROMISE),
        arr.get_index(scope, 1),
    ) {
        let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
        v8::tc_scope!(let tc, scope);
        let _ = unref_fn.call(tc, recv, &[p]);
    }
}

fn worker_await_then_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(flag) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        if let Some(k) = v8_str(scope, "done") {
            let t = v8::Boolean::new(scope, true);
            let _ = flag.set(scope, k.into(), t.into());
        }
    }
    let gen_stale = arr
        .get_index(scope, 3)
        .and_then(|v| v.number_value(scope))
        .is_none_or(|g| !is_current_pump_generation(scope, g));
    if gen_stale {
        return;
    }
    let Some(worker_obj) = arr
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let is_shared = arr
        .get_index(scope, 2)
        .is_some_and(|v| v.boolean_value(scope));

    let raw = args.get(0);
    if !raw.is_string() {
        return;
    }
    let raw_str = raw.to_rust_string_lossy(scope);
    if raw_str.is_empty() || read_worker_id(scope, worker_obj, is_shared) <= 0 {
        return;
    }

    if let Some(data) = deserialize_wire_json(scope, &raw_str) {
        if is_shared {
            if let Some(bridge_port) = get_private(scope, worker_obj, PRIV_SW_BRIDGE)
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            {
                if let Some(post_fn) = get_prop(scope, bridge_port, "postMessage")
                    .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
                {
                    v8::tc_scope!(let tc, scope);
                    let _ = post_fn.call(tc, bridge_port.into(), &[data]);
                }
            }
        } else if let Some(me_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent)
        {
            if let Some(ev_type) = v8_str(scope, "message") {
                let init = v8::Object::new(scope);
                if let Some(k) = v8_str(scope, "data") {
                    let _ = init.set(scope, k.into(), data);
                }
                v8::tc_scope!(let tc, scope);
                if let Some(ev) = me_ctor.new_instance(tc, &[ev_type.into(), init.into()]) {
                    let _ = events::dispatch_event_on(tc, worker_obj, ev);
                }
            }
        }
    }

    start_parent_pump(scope, worker_obj, is_shared);
}

fn worker_await_catch_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Ok(flag) = v8::Local::<v8::Object>::try_from(args.data()) {
        if let Some(k) = v8_str(scope, "done") {
            let t = v8::Boolean::new(scope, true);
            let _ = flag.set(scope, k.into(), t.into());
        }
    }
}

pub(super) fn start_parent_pump(
    scope: &mut v8::PinScope,
    worker_obj: v8::Local<v8::Object>,
    is_shared: bool,
) {
    let wid = read_worker_id(scope, worker_obj, is_shared);
    if wid <= 0 {
        return;
    }
    let Some(await_op) = WebIdlStore::get_captured_fn(scope, OP_WORKER_AWAIT_MSG) else {
        return;
    };
    let recv: v8::Local<v8::Value> = v8::undefined(scope).into();
    let wid_v = v8::Integer::new(scope, wid);
    let p_val = {
        v8::tc_scope!(let tc, scope);
        await_op.call(tc, recv, &[wid_v.into()])
    };
    let Some(promise) = p_val.and_then(|v| v8::Local::<v8::Promise>::try_from(v).ok()) else {
        return;
    };

    let flag = v8::Object::new(scope);
    if let Some(k) = v8_str(scope, "done") {
        let f = v8::Boolean::new(scope, false);
        let _ = flag.set(scope, k.into(), f.into());
    }

    let global = scope.get_current_context().global(scope);
    let keep_refed = get_prop(scope, global, "__keepLongTimersRefed")
        .map(|v| v.boolean_value(scope))
        .unwrap_or(false);
    if !keep_refed && WebIdlStore::get_captured_fn(scope, CORE_UNREF_OP_PROMISE).is_some() {
        if let Some(bg) = get_prop(scope, global, "__bgSetTimeout")
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let timer_data = v8::Array::new_with_elements(scope, &[flag.into(), promise.into()]);
            if let Some(cb) = v8::Function::builder(worker_unref_timer_cb)
                .length(0)
                .data(timer_data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(scope)
            {
                let delay = v8::Integer::new(scope, 250);
                v8::tc_scope!(let tc, scope);
                let _ = bg.call(tc, global.into(), &[cb.into(), delay.into()]);
            }
        } else if let Some(unref_fn) = WebIdlStore::get_captured_fn(scope, CORE_UNREF_OP_PROMISE) {
            v8::tc_scope!(let tc, scope);
            let _ = unref_fn.call(tc, recv, &[promise.into()]);
        }
    }

    let shared_v = v8::Boolean::new(scope, is_shared);
    let gen_v = v8::Number::new(scope, current_pump_generation(scope) as f64);
    let then_data = v8::Array::new_with_elements(
        scope,
        &[
            flag.into(),
            worker_obj.into(),
            shared_v.into(),
            gen_v.into(),
        ],
    );
    if let (Some(on_ok), Some(on_err)) = (
        v8::Function::builder(worker_await_then_cb)
            .length(1)
            .data(then_data.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
        v8::Function::builder(worker_await_catch_cb)
            .length(1)
            .data(flag.into())
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope),
    ) {
        let _ = promise.then2(scope, on_ok, on_err);
    }
}
