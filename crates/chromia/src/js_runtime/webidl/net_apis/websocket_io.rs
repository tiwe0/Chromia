//! The connection of a `WebSocket`, and the events that come of it.

use std::cell::RefCell;

use deno_core::{JsRuntime, v8};

use super::shared::{
    MAX_FRAME_BYTES, PRIV_OP_WS_CLOSE, fire_close_event, fire_message_event, fire_simple_event,
    get_net_op,
};
use super::websocket::{WS_CLOSED, WS_CONNECTING, WS_OPEN, WebSocketState};
use crate::js_runtime::deliveries::{PATIENCE, deliver};
use crate::js_runtime::extensions::websocket_ext::{self, GOING_AWAY, Placed, WsIncoming};
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::v8_str;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

enum News {
    /// There is a connection with this number.
    Opened(i32),
    /// There will never be one.
    Failed,
    Incoming(Placed),
}

/// Tell the server that the page closes the connection.
pub(super) fn send_close(scope: &mut v8::PinScope, ws_id: i32, code: u16, reason: &str) {
    if let Some(close_fn) = get_net_op(scope, PRIV_OP_WS_CLOSE)
        && let Some(reason_v) = v8_str(scope, reason)
    {
        let global = scope.get_current_context().global(scope);
        let id_v = v8::Integer::new(scope, ws_id);
        let code_v = v8::Integer::new_from_unsigned(scope, u32::from(code));
        v8::tc_scope!(let tc, scope);
        let _ = close_fn.call(
            tc,
            global.into(),
            &[id_v.into(), code_v.into(), reason_v.into()],
        );
    }
}

/// Connect `ws_obj` to its server. The connection ends with the page.
pub(super) fn connect(scope: &mut v8::PinScope, ws_obj: v8::Local<v8::Object>, ws_url: &str) {
    let hooks = {
        let state = JsRuntime::op_state_from(scope);
        let state = state.borrow();
        websocket_ext::resolve_ws_hooks(&state)
    };
    let url = ws_url.to_string();
    let ws_obj = v8::Global::new(scope, ws_obj);
    deliver(
        scope,
        PATIENCE,
        async move |page| {
            let Some(mut connection) = websocket_ext::connect(hooks, url).await else {
                page.give(News::Failed).await;
                return;
            };
            page.give(News::Opened(connection.id)).await;
            while let Some(message) = connection.next().await {
                page.give(News::Incoming(message)).await;
            }
        },
        move |scope, news| {
            let ws_obj = v8::Local::new(scope, &ws_obj);
            hear(scope, ws_obj, news);
        },
    );
}

fn hear(scope: &mut v8::PinScope, ws_obj: v8::Local<v8::Object>, news: News) {
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, ws_obj.into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let ready_state = rc.borrow().ready_state;
    match news {
        News::Opened(ws_id) if ready_state == WS_CONNECTING => {
            {
                let mut st = rc.borrow_mut();
                st.ws_id = ws_id;
                st.ready_state = WS_OPEN;
            }
            fire_simple_event(scope, ws_obj, "open");
        }
        // The page has closed it in the meantime.
        News::Opened(ws_id) => send_close(scope, ws_id, GOING_AWAY, ""),
        News::Failed if ready_state == WS_CONNECTING => {
            rc.borrow_mut().ready_state = WS_CLOSED;
            fire_simple_event(scope, ws_obj, "error");
            fire_close_event(scope, ws_obj, false, 1006, "");
        }
        News::Failed => {}
        News::Incoming((message, _place)) => {
            hear_message(scope, ws_obj, &rc, message);
        }
    }
}

fn hear_message(
    scope: &mut v8::PinScope,
    ws_obj: v8::Local<v8::Object>,
    rc: &RefCell<WebSocketState>,
    message: WsIncoming,
) {
    let ready_state = rc.borrow().ready_state;
    match message {
        WsIncoming::Closed {
            code,
            reason,
            was_clean,
        } => {
            if ready_state != WS_CLOSED {
                {
                    let mut st = rc.borrow_mut();
                    st.ready_state = WS_CLOSED;
                    st.ws_id = -1;
                }
                fire_close_event(scope, ws_obj, was_clean, code, &reason);
            }
        }
        // What comes after `close()` is not for the page.
        _ if ready_state != WS_OPEN => {}
        WsIncoming::Text(text) => {
            if text.len() <= MAX_FRAME_BYTES
                && let Some(data) = v8_str(scope, &text)
            {
                let origin = rc.borrow().origin.clone();
                fire_message_event(scope, ws_obj, "message", data.into(), &origin, "");
            }
        }
        WsIncoming::Binary(bytes) => {
            if bytes.len() > MAX_FRAME_BYTES {
                return;
            }
            let (origin, binary_type) = {
                let st = rc.borrow();
                (st.origin.clone(), st.binary_type.clone())
            };
            let data: Option<v8::Local<v8::Value>> = if binary_type == "arraybuffer" {
                Some(array_buffer(scope, bytes).into())
            } else {
                blob::new_blob(scope, bytes, String::new()).map(Into::into)
            };
            if let Some(data) = data {
                fire_message_event(scope, ws_obj, "message", data, &origin, "");
            }
        }
    }
}

fn array_buffer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    bytes: Vec<u8>,
) -> v8::Local<'s, v8::ArrayBuffer> {
    if bytes.is_empty() {
        return v8::ArrayBuffer::new(scope, 0);
    }
    let backing = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
    v8::ArrayBuffer::with_backing_store(scope, &backing)
}
