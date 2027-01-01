//! Native V8 implementation of WHATWG WebSockets §9.3 `WebSocket`
//! (`[Exposed=(Window,Worker)]`, inherits `EventTarget`).
//!
//! Async connect/recv/close I/O lives in `websocket_io.rs`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use base64::Engine as _;
use deno_core::v8;

use super::shared::{
    MAX_FRAME_BYTES, PRIV_OP_WS_SEND, copy_buffer_source_bytes, current_generation,
    fire_close_event, get_event_handler, get_net_op, schedule_macrotask, set_event_handler,
    url_origin_string,
};
use super::websocket_io::{close_ws_id_with_reason, start_ws_connect};
use crate::js_runtime::webidl::blob;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_prop, require_construct_call, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::navigation::resolve_url;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) const WS_CONNECTING: u16 = 0;
pub(super) const WS_OPEN: u16 = 1;
pub(super) const WS_CLOSING: u16 = 2;
pub(super) const WS_CLOSED: u16 = 3;

const PRIV_WS_ONOPEN: &str = "__bo_ws_onopen__";
const PRIV_WS_ONERROR: &str = "__bo_ws_onerror__";
const PRIV_WS_ONCLOSE: &str = "__bo_ws_onclose__";
const PRIV_WS_ONMESSAGE: &str = "__bo_ws_onmessage__";

pub(super) struct WebSocketState {
    pub url: String,
    pub origin: String,
    pub ready_state: u16,
    pub buffered_amount: u64,
    pub extensions: String,
    pub protocol: String,
    pub binary_type: String,
    pub ws_id: i32,
    pub generation: u64,
}

fn is_valid_subprotocol_token(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    s.bytes().all(|b| {
        b > 0x20
            && b < 0x7f
            && !matches!(
                b,
                b'(' | b')'
                    | b'<'
                    | b'>'
                    | b'@'
                    | b','
                    | b';'
                    | b':'
                    | b'\\'
                    | b'"'
                    | b'/'
                    | b'['
                    | b']'
                    | b'?'
                    | b'='
                    | b'{'
                    | b'}'
            )
    })
}

/// Normalize & validate `WebSocket(url)` per WHATWG WebSockets §9.3:
/// resolves relative URLs against the base URL, upgrades `http:`->`ws:` and
/// `https:`->`wss:`, rejects fragments `#` and non-ws/wss schemes with
/// `SyntaxError`.
fn parse_websocket_url(scope: &mut v8::PinScope, raw: &str) -> Result<String, String> {
    let mut parsed =
        resolve_url(scope, raw).ok_or_else(|| format!("The URL '{raw}' is invalid."))?;
    if let Some(fragment) = parsed.fragment() {
        return Err(format!(
            "The URL contains a fragment identifier ('{fragment}'). Fragment identifiers are not allowed in WebSocket URLs."
        ));
    }
    match parsed.scheme() {
        "ws" | "wss" => {}
        "http" => {
            let _ = parsed.set_scheme("ws");
        }
        "https" => {
            let _ = parsed.set_scheme("wss");
        }
        other => {
            return Err(format!(
                "The URL's scheme must be either 'ws' or 'wss'. '{other}' is not allowed."
            ));
        }
    }
    Ok(parsed.to_string())
}

fn parse_protocols(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Result<Vec<String>, ()> {
    if val.is_undefined() {
        return Ok(Vec::new());
    }
    let mut protos = Vec::new();
    if val.is_string() {
        let Some(s) = to_rust_string(scope, val) else {
            return Err(());
        };
        protos.push(s);
    } else if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        let len = arr.length().min(256);
        for i in 0..len {
            let Some(item) = arr.get_index(scope, i) else {
                return Err(());
            };
            let Some(s) = to_rust_string(scope, item) else {
                return Err(());
            };
            protos.push(s);
        }
    } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
        let sym_iter = v8::Symbol::get_iterator(scope);
        let Some(iter_fn_val) = obj.get(scope, sym_iter.into()) else {
            return Err(());
        };
        if let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_fn_val) {
            let Some(iter_val) = iter_fn.call(scope, obj.into(), &[]) else {
                return Err(());
            };
            let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'WebSocket': invalid protocols iterator.",
                );
                return Err(());
            };
            let Some(next_val) = get_prop(scope, iter_obj, "next") else {
                return Err(());
            };
            let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
                throw_type_error(
                    scope,
                    "Failed to construct 'WebSocket': iterator next is not callable.",
                );
                return Err(());
            };
            for _ in 0..256 {
                let Some(step_val) = next_fn.call(scope, iter_obj.into(), &[]) else {
                    return Err(());
                };
                let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
                    throw_type_error(
                        scope,
                        "Failed to construct 'WebSocket': Iterator result is not an object.",
                    );
                    return Err(());
                };
                let Some(done_val) = get_prop(scope, step_obj, "done") else {
                    return Err(());
                };
                if done_val.boolean_value(scope) {
                    break;
                }
                let Some(item) = get_prop(scope, step_obj, "value") else {
                    return Err(());
                };
                let Some(s) = to_rust_string(scope, item) else {
                    return Err(());
                };
                protos.push(s);
            }
        } else {
            let Some(s) = to_rust_string(scope, val) else {
                return Err(());
            };
            protos.push(s);
        }
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return Err(());
        };
        protos.push(s);
    }

    let mut seen = HashSet::new();
    for p in &protos {
        if !is_valid_subprotocol_token(p) {
            throw_dom_exception(
                scope,
                &format!("Failed to construct 'WebSocket': The subprotocol '{p}' is invalid."),
                "SyntaxError",
            );
            return Err(());
        }
        if !seen.insert(p.clone()) {
            throw_dom_exception(
                scope,
                &format!("Failed to construct 'WebSocket': The subprotocol '{p}' is duplicated."),
                "SyntaxError",
            );
            return Err(());
        }
    }
    Ok(protos)
}

fn ws_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "WebSocket") {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to construct 'WebSocket': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(raw_url) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let ws_url = match parse_websocket_url(scope, &raw_url) {
        Ok(u) => u,
        Err(msg) => {
            throw_dom_exception(
                scope,
                &format!("Failed to construct 'WebSocket': {msg}"),
                "SyntaxError",
            );
            return;
        }
    };
    let Ok(_protos) = parse_protocols(scope, args.get(1)) else {
        return;
    };

    let origin = url_origin_string(&ws_url);
    let generation = current_generation(scope);
    let this = args.this();
    let state = Rc::new(RefCell::new(WebSocketState {
        url: ws_url.clone(),
        origin,
        ready_state: WS_CONNECTING,
        buffered_amount: 0,
        extensions: String::new(),
        protocol: String::new(),
        binary_type: "blob".to_string(),
        ws_id: -1,
        generation,
    }));
    WebIdlStore::wrap(scope, this, InterfaceId::WebSocket, state);
    start_ws_connect(scope, this, &ws_url);
}

fn ws_send<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'send' on 'WebSocket': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let (ready_state, ws_id) = {
        let st = rc.borrow();
        (st.ready_state, st.ws_id)
    };
    if ready_state == WS_CONNECTING {
        throw_dom_exception(
            scope,
            "Failed to execute 'send' on 'WebSocket': Still in CONNECTING state.",
            "InvalidStateError",
        );
        return;
    }
    if ready_state != WS_OPEN || ws_id < 0 {
        return;
    }

    let data_val = args.get(0);
    let (payload_str, is_binary) = match copy_buffer_source_bytes(scope, data_val, MAX_FRAME_BYTES)
    {
        Ok(Some(bytes)) => (
            base64::engine::general_purpose::STANDARD.encode(&bytes),
            true,
        ),
        Err(()) => return,
        Ok(None) => {
            if let Some((bytes, _)) = blob::blob_bytes_and_type(scope, data_val) {
                if bytes.len() > MAX_FRAME_BYTES {
                    throw_dom_exception(
                        scope,
                        "WebSocket payload exceeds maximum frame size.",
                        "QuotaExceededError",
                    );
                    return;
                }
                (
                    base64::engine::general_purpose::STANDARD.encode(&bytes),
                    true,
                )
            } else {
                let Some(s) = to_rust_string(scope, data_val) else {
                    return;
                };
                if s.len() > MAX_FRAME_BYTES {
                    throw_dom_exception(
                        scope,
                        "WebSocket payload exceeds maximum frame size.",
                        "QuotaExceededError",
                    );
                    return;
                }
                (s, false)
            }
        }
    };

    if let Some(send_fn) = get_net_op(scope, PRIV_OP_WS_SEND)
        && let Some(sv) = v8_str(scope, &payload_str)
    {
        let global = scope.get_current_context().global(scope);
        let id_v = v8::Integer::new(scope, ws_id);
        let bin_v = v8::Boolean::new(scope, is_binary);
        v8::tc_scope!(let tc, scope);
        let _ = send_fn.call(tc, global.into(), &[id_v.into(), sv.into(), bin_v.into()]);
    }
}

fn ws_finish_close_cb<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Ok(arr) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let Some(ws_obj) = arr
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let code = arr
        .get_index(scope, 1)
        .and_then(|v| v.uint32_value(scope))
        .unwrap_or(1000) as u16;
    let reason = arr
        .get_index(scope, 2)
        .and_then(|v| v.to_string(scope))
        .map(|s| s.to_rust_string_lossy(scope))
        .unwrap_or_default();
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, ws_obj.into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let should_fire = {
        let mut st = rc.borrow_mut();
        if st.generation != current_generation(scope) || st.ready_state == WS_CLOSED {
            false
        } else {
            st.ready_state = WS_CLOSED;
            true
        }
    };
    if should_fire {
        fire_close_event(scope, ws_obj, true, code, &reason);
    }
}

fn ws_close<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let mut code = 1000u16;
    if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(raw) = args.get(0).uint32_value(scope) else {
            return;
        };
        let c = raw as u16;
        if c != 1000 && !(3000..=4999).contains(&c) {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute 'close' on 'WebSocket': The close code must be either 1000, or between 3000 and 4999. {c} is neither."
                ),
                "InvalidAccessError",
            );
            return;
        }
        code = c;
    }
    let mut reason = String::new();
    if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(r) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        if r.len() > 123 {
            throw_dom_exception(
                scope,
                "Failed to execute 'close' on 'WebSocket': The close reason must not be greater than 123 UTF-8 bytes.",
                "SyntaxError",
            );
            return;
        }
        reason = r;
    }

    let this = args.this();
    let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, this.into(), InterfaceId::WebSocket)
    else {
        return;
    };
    let ws_id = {
        let mut st = rc.borrow_mut();
        if st.ready_state >= WS_CLOSING {
            return;
        }
        st.ready_state = WS_CLOSING;
        let id = st.ws_id;
        st.ws_id = -1;
        id
    };
    close_ws_id_with_reason(scope, ws_id, code, &reason);

    let code_v = v8::Integer::new_from_unsigned(scope, u32::from(code));
    let reason_v: v8::Local<v8::Value> = v8_str(scope, &reason)
        .map(Into::into)
        .unwrap_or_else(|| v8::undefined(scope).into());
    let data = v8::Array::new_with_elements(scope, &[this.into(), code_v.into(), reason_v]);
    if let Some(cb) = v8::Function::builder(ws_finish_close_cb)
        .length(0)
        .data(data.into())
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    {
        schedule_macrotask(scope, cb, 0);
    }
}

fn ws_get_url<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        let u = rc.borrow().url.clone();
        if let Some(s) = v8_str(scope, &u) {
            rv.set(s.into());
        }
    }
}

fn ws_get_ready_state<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        rv.set_uint32(u32::from(rc.borrow().ready_state));
    }
}

fn ws_get_buffered_amount<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        rv.set_double(rc.borrow().buffered_amount as f64);
    }
}

fn ws_get_extensions<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        let e = rc.borrow().extensions.clone();
        if let Some(s) = v8_str(scope, &e) {
            rv.set(s.into());
        }
    }
}

fn ws_get_protocol<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        let p = rc.borrow().protocol.clone();
        if let Some(s) = v8_str(scope, &p) {
            rv.set(s.into());
        }
    }
}

fn ws_get_binary_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        let bt = rc.borrow().binary_type.clone();
        if let Some(s) = v8_str(scope, &bt) {
            rv.set(s.into());
        }
    }
}

fn ws_set_binary_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(s) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if s != "blob" && s != "arraybuffer" {
        return;
    }
    if let Some(rc) =
        WebIdlStore::clone_rc::<WebSocketState>(scope, args.this().into(), InterfaceId::WebSocket)
    {
        rc.borrow_mut().binary_type = s;
    }
}

fn ws_get_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_WS_ONOPEN, rv);
}

fn ws_set_onopen<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_WS_ONOPEN, args.get(0));
}

fn ws_get_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_WS_ONERROR, rv);
}

fn ws_set_onerror<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_WS_ONERROR, args.get(0));
}

fn ws_get_onclose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_WS_ONCLOSE, rv);
}

fn ws_set_onclose<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_WS_ONCLOSE, args.get(0));
}

fn ws_get_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_event_handler(scope, args.this(), PRIV_WS_ONMESSAGE, rv);
}

fn ws_set_onmessage<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_event_handler(scope, args.this(), PRIV_WS_ONMESSAGE, args.get(0));
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::WebSocket, ws_ctor, 1)
        .inherit(InterfaceId::EventTarget)
        .getter("url", ws_get_url)
        .getter("readyState", ws_get_ready_state)
        .getter("bufferedAmount", ws_get_buffered_amount)
        .getter_setter("onopen", ws_get_onopen, ws_set_onopen)
        .getter_setter("onerror", ws_get_onerror, ws_set_onerror)
        .getter_setter("onclose", ws_get_onclose, ws_set_onclose)
        .getter("extensions", ws_get_extensions)
        .getter("protocol", ws_get_protocol)
        .getter_setter("onmessage", ws_get_onmessage, ws_set_onmessage)
        .getter_setter("binaryType", ws_get_binary_type, ws_set_binary_type)
        .constant_u32("CONNECTING", u32::from(WS_CONNECTING))
        .constant_u32("OPEN", u32::from(WS_OPEN))
        .constant_u32("CLOSING", u32::from(WS_CLOSING))
        .constant_u32("CLOSED", u32::from(WS_CLOSED))
        .method("close", ws_close, 0)
        .method("send", ws_send, 1)
        .finish();
}
