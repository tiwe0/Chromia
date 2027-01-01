//! Async I/O pump (`op_ws_connect`, `op_ws_recv`, `op_ws_close`) and warm-reuse
//! teardown for native `WebSocket`.

use base64::Engine as _;
use deno_core::v8;

use super::shared::{
    IDLE_UNREF_GRACE_MS, MAX_FRAME_BYTES, NetApisRegistry, PRIV_OP_WS_CLOSE, PRIV_OP_WS_CONNECT,
    PRIV_OP_WS_RECV, current_generation, done_waiting, fire_close_event, fire_message_event,
    fire_simple_event, get_net_op, wait_at_most,
};
use super::websocket::{WS_CLOSED, WS_CLOSING, WS_OPEN, WebSocketState};
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{get_prop, v8_str};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

/// Forget a connection that the page does not listen to any more.
pub(super) fn close_ws_id(scope: &mut v8::PinScope, ws_id: i32) {
    if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
        reg_rc.borrow_mut().active_ws_ids.remove(&ws_id);
    }
    send_close(scope, ws_id, 1000, "", false);
}

/// Tell the server that the page closes the connection. If the page still
/// `listens`, the answer of the server reaches it like a message.
pub(super) fn send_close(
    scope: &mut v8::PinScope,
    ws_id: i32,
    code: u16,
    reason: &str,
    listens: bool,
) {
    if ws_id < 0 {
        return;
    }
    if let Some(close_fn) = get_net_op(scope, PRIV_OP_WS_CLOSE)
        && let Some(reason_v) = v8_str(scope, reason)
    {
        let global = scope.get_current_context().global(scope);
        let id_v = v8::Integer::new(scope, ws_id);
        let code_v = v8::Integer::new_from_unsigned(scope, u32::from(code));
        let listens_v = v8::Boolean::new(scope, listens);
        v8::tc_scope!(let tc, scope);
        let _ = close_fn.call(
            tc,
            global.into(),
            &[
                id_v.into(),
                code_v.into(),
                reason_v.into(),
                listens_v.into(),
            ],
        );
    }
}

pub(super) fn start_ws_connect(
    scope: &mut v8::PinScope,
    ws_obj: v8::Local<v8::Object>,
    ws_url: &str,
) {
    let Some(conn_fn) = get_net_op(scope, PRIV_OP_WS_CONNECT) else {
        return;
    };
    let Some(url_v) = v8_str(scope, ws_url) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    v8::tc_scope!(let tc, scope);
    if let Some(raw_p) = conn_fn.call(tc, global.into(), &[url_v.into()])
        && let Ok(promise) = v8::Local::<v8::Promise>::try_from(raw_p)
    {
        let grace_state = wait_at_most(tc, raw_p, IDLE_UNREF_GRACE_MS);
        let cb_data = v8::Array::new_with_elements(tc, &[ws_obj.into(), grace_state.into()]);
        if let (Some(on_ok), Some(on_err)) = (
            v8::Function::builder(ws_connect_ok_cb)
                .length(1)
                .data(cb_data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(tc),
            v8::Function::builder(ws_connect_err_cb)
                .length(1)
                .data(cb_data.into())
                .constructor_behavior(v8::ConstructorBehavior::Throw)
                .build(tc),
        ) {
            let _ = promise.then2(tc, on_ok, on_err);
        }
    }
}

fn schedule_ws_recv(scope: &mut v8::PinScope, ws_obj: v8::Local<v8::Object>, ws_id: i32) {
    let Some(recv_fn) = get_net_op(scope, PRIV_OP_WS_RECV) else {
        return;
    };
    let global = scope.get_current_context().global(scope);
    let id_v = v8::Integer::new(scope, ws_id);
    let Some(raw_p) = recv_fn.call(scope, global.into(), &[id_v.into()]) else {
        return;
    };
    let Ok(promise) = v8::Local::<v8::Promise>::try_from(raw_p) else {
        return;
    };
    let grace_state = wait_at_most(scope, raw_p, IDLE_UNREF_GRACE_MS);
    let cb_data = v8::Array::new_with_elements(scope, &[ws_obj.into(), grace_state.into()]);
    let Some(on_ok) = v8::Function::builder(ws_recv_ok_cb)
        .length(1)
        .data(cb_data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let Some(on_err) = v8::Function::builder(ws_recv_err_cb)
        .length(1)
        .data(cb_data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    let _ = promise.then2(scope, on_ok, on_err);
}

fn ws_connect_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        done_waiting(scope, gs);
    }
    let Some(ws_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, ws_obj.into(), InterfaceId::WebSocket)
    else {
        return;
    };

    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let ok = get_prop(scope, res_obj, "ok").is_some_and(|v| v.boolean_value(scope));
    let id = get_prop(scope, res_obj, "id")
        .and_then(|v| v.int32_value(scope))
        .unwrap_or(-1);
    let err_msg = get_prop(scope, res_obj, "error")
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    let (stale, already_closing) = {
        let st = rc.borrow();
        (
            st.generation != current_generation(scope),
            st.ready_state >= WS_CLOSING,
        )
    };
    if stale || already_closing {
        if ok && id >= 0 {
            close_ws_id(scope, id);
        }
        return;
    }

    if ok && id >= 0 {
        {
            let mut st = rc.borrow_mut();
            st.ws_id = id;
            st.ready_state = WS_OPEN;
        }
        if let Some(reg_rc) = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope) {
            reg_rc.borrow_mut().active_ws_ids.insert(id);
        }
        fire_simple_event(scope, ws_obj, "open");
        schedule_ws_recv(scope, ws_obj, id);
    } else {
        rc.borrow_mut().ready_state = WS_CLOSED;
        fire_simple_event(scope, ws_obj, "error");
        fire_close_event(scope, ws_obj, false, 1006, &err_msg);
    }
}

fn ws_connect_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        done_waiting(scope, gs);
    }
    let Some(ws_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, ws_obj.into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let should_fire = {
        let mut st = rc.borrow_mut();
        if st.generation != current_generation(scope) || st.ready_state >= WS_CLOSING {
            false
        } else {
            st.ready_state = WS_CLOSED;
            true
        }
    };
    if should_fire {
        fire_simple_event(scope, ws_obj, "error");
        fire_close_event(scope, ws_obj, false, 1006, "");
    }
}

fn ws_recv_ok_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        done_waiting(scope, gs);
    }
    let Some(ws_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, ws_obj.into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let (ws_id, origin, binary_type, ready_state) = {
        let st = rc.borrow();
        if st.generation != current_generation(scope) || st.ready_state == WS_CLOSED {
            return;
        }
        (
            st.ws_id,
            st.origin.clone(),
            st.binary_type.clone(),
            st.ready_state,
        )
    };

    let Ok(res_obj) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        return;
    };
    let closed = get_prop(scope, res_obj, "closed").is_some_and(|v| v.boolean_value(scope));
    if closed {
        let was_clean =
            get_prop(scope, res_obj, "was_clean").is_some_and(|v| v.boolean_value(scope));
        let code = get_prop(scope, res_obj, "code")
            .and_then(|v| v.uint32_value(scope))
            .unwrap_or(1000) as u16;
        let reason = get_prop(scope, res_obj, "reason")
            .and_then(|v| v.to_string(scope))
            .map(|s| s.to_rust_string_lossy(scope))
            .unwrap_or_default();
        {
            let mut st = rc.borrow_mut();
            st.ready_state = WS_CLOSED;
            st.ws_id = -1;
        }
        close_ws_id(scope, ws_id);
        fire_close_event(scope, ws_obj, was_clean, code, &reason);
        return;
    }
    if ready_state == WS_CLOSING {
        // Messages that come after `close()` are not for the page.
        schedule_ws_recv(scope, ws_obj, ws_id);
        return;
    }

    let is_binary = get_prop(scope, res_obj, "is_binary").is_some_and(|v| v.boolean_value(scope));
    let data = get_prop(scope, res_obj, "data")
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();

    if is_binary {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes())
            && bytes.len() <= MAX_FRAME_BYTES
        {
            let payload_val: Option<v8::Local<v8::Value>> = if binary_type == "arraybuffer" {
                let ab = if bytes.is_empty() {
                    v8::ArrayBuffer::new(scope, 0)
                } else {
                    let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
                    v8::ArrayBuffer::with_backing_store(scope, &backing)
                };
                Some(ab.into())
            } else {
                blob::new_blob(scope, bytes, String::new()).map(Into::into)
            };
            if let Some(dv) = payload_val {
                fire_message_event(scope, ws_obj, "message", dv, &origin, "");
            }
        }
    } else if data.len() <= MAX_FRAME_BYTES
        && let Some(dv) = v8_str(scope, &data)
    {
        fire_message_event(scope, ws_obj, "message", dv.into(), &origin, "");
    }

    let goes_on = {
        let st = rc.borrow();
        st.generation == current_generation(scope) && st.ready_state != WS_CLOSED
    };
    if goes_on {
        schedule_ws_recv(scope, ws_obj, ws_id);
    }
}

fn ws_recv_err_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(cb_data) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    if let Some(gs) = cb_data
        .get_index(scope, 1)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    {
        done_waiting(scope, gs);
    }
    let Some(ws_obj) = cb_data
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, ws_obj.into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let ws_id = {
        let mut st = rc.borrow_mut();
        if st.generation != current_generation(scope) || st.ready_state == WS_CLOSED {
            return;
        }
        st.ready_state = WS_CLOSED;
        let id = st.ws_id;
        st.ws_id = -1;
        id
    };
    close_ws_id(scope, ws_id);
    fire_simple_event(scope, ws_obj, "error");
    fire_close_event(scope, ws_obj, false, 1006, "");
}

pub(super) fn reset_for_reuse(scope: &mut v8::PinScope) {
    let ids: Vec<i32> = WebIdlStore::try_clone_module_rc::<NetApisRegistry>(scope)
        .map(|rc| rc.borrow_mut().active_ws_ids.drain().collect())
        .unwrap_or_default();
    for id in ids {
        close_ws_id(scope, id);
    }
}
