//! Parent-side Worker/SharedWorker IPC ops (`spawn`, `post`, `terminate`),
//! async `ErrorEvent` dispatch, and the messages that come from a worker.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::parent_workers::{PRIV_SW_BRIDGE, SharedWorkerState, WorkerState};
use super::{OP_WORKER_POST, OP_WORKER_SPAWN, OP_WORKER_TERMINATE, deserialize_wire_json};
use crate::js_runtime::deliveries::{PATIENCE, deliver};
use crate::js_runtime::extensions::worker_ext;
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
        events::fire(tc, target, ev_obj);
    }
}

/// Dispatch what the worker of `worker_obj` posts.
pub(super) fn listen(scope: &mut v8::PinScope, worker_obj: v8::Local<v8::Object>, is_shared: bool) {
    let id = read_worker_id(scope, worker_obj, is_shared);
    let Some(mut worker) = worker_ext::messages_of(id as u32) else {
        return;
    };
    let worker_obj = v8::Global::new(scope, worker_obj);
    deliver(
        scope,
        PATIENCE,
        async move |page| {
            while let Some(message) = worker.next().await {
                page.give(message).await;
            }
        },
        move |scope, letter: worker_ext::Letter| {
            let worker_obj = v8::Local::new(scope, &worker_obj);
            // Nothing comes after `terminate()`.
            if read_worker_id(scope, worker_obj, is_shared) > 0 {
                receive(scope, worker_obj, is_shared, &letter.text);
            }
        },
    );
}

fn receive(
    scope: &mut v8::PinScope,
    worker_obj: v8::Local<v8::Object>,
    is_shared: bool,
    message: &str,
) {
    let Some(data) = deserialize_wire_json(scope, message) else {
        return;
    };
    if is_shared {
        if let Some(bridge_port) = get_private(scope, worker_obj, PRIV_SW_BRIDGE)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
            && let Some(post_fn) = get_prop(scope, bridge_port, "postMessage")
                .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
        {
            let _ = post_fn.call(scope, bridge_port.into(), &[data]);
        }
    } else if let Some(me_ctor) = WebIdlStore::get_constructor(scope, InterfaceId::MessageEvent)
        && let Some(ev_type) = v8_str(scope, "message")
    {
        let init = v8::Object::new(scope);
        if let Some(k) = v8_str(scope, "data") {
            let _ = init.set(scope, k.into(), data);
        }
        if let Some(ev) = me_ctor.new_instance(scope, &[ev_type.into(), init.into()]) {
            events::fire(scope, worker_obj, ev);
        }
    }
}
