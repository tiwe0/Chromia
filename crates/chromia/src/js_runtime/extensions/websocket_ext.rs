use crate::net::{
    BandwidthMeter, NetworkInterceptor, PolicyDecision, ResourceType, WsDirection, WsFrameInput,
    WsOpcode,
};
use base64::Engine as _;
use deno_core::{OpState, op2};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};

/// The code of a page that closes without one. It is never sent.
pub(crate) const NO_CODE: u16 = 1005;

/// How long a server may take to answer when a page closes the connection, as
/// measured in Chrome.
const CLOSE_PATIENCE: Duration = Duration::from_secs(60);

// Global WS connection store keyed by positive connection IDs so synchronous
// send/close ops and background recv/send tasks share connection handles
// without holding any lock across `.await`.
lazy_static::lazy_static! {
    static ref WS_CONNECTIONS: Arc<Mutex<WsStore>> = Arc::new(Mutex::new(WsStore::new()));
}

enum WsOutgoing {
    Text(String),
    Binary(Vec<u8>),
    Close(Option<(u16, String)>),
}

enum WsIncoming {
    Text(String),
    Binary(Vec<u8>),
    Closed {
        code: u16,
        reason: String,
        was_clean: bool,
    },
}

struct WsConnContext {
    ws_id: u64,
    url: String,
    tab_id: String,
    interceptor: Option<Arc<NetworkInterceptor>>,
    meter: Option<Arc<BandwidthMeter>>,
}

struct WsConnHandle {
    outgoing: mpsc::UnboundedSender<WsOutgoing>,
    ctx: Arc<WsConnContext>,
    /// The page has closed, and the server has to answer now.
    closing: Arc<Notify>,
}

#[derive(Clone)]
struct WsRecvSlot {
    rx: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<WsIncoming>>>,
    closed: Arc<AtomicBool>,
    close_notify: Arc<Notify>,
}

struct WsStore {
    active: HashMap<i32, WsConnHandle>,
    incoming: HashMap<i32, WsRecvSlot>,
    next_id: i32,
}

impl WsStore {
    fn new() -> Self {
        Self {
            active: HashMap::new(),
            incoming: HashMap::new(),
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> i32 {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
            if id > 0 && !self.active.contains_key(&id) && !self.incoming.contains_key(&id) {
                return id;
            }
        }
    }
}

/// WebSocket state marker inserted into `OpState` at runtime/snapshot setup.
pub struct WebSocketState;

impl Default for WebSocketState {
    fn default() -> Self {
        Self::new()
    }
}

impl WebSocketState {
    pub fn new() -> Self {
        Self
    }
}

#[derive(Serialize)]
pub struct WsConnectResult {
    pub id: i32,
    pub ok: bool,
    pub error: String,
}

#[derive(Serialize)]
pub struct WsRecvResult {
    pub closed: bool,
    pub was_clean: bool,
    pub is_binary: bool,
    pub data: String,
    pub code: u16,
    pub reason: String,
}

impl WsRecvResult {
    fn closed(code: u16, reason: String, was_clean: bool) -> Self {
        Self {
            closed: true,
            was_clean,
            is_binary: false,
            data: String::new(),
            code,
            reason,
        }
    }
}

struct WsHooks {
    tab_id: String,
    interceptor: Option<Arc<NetworkInterceptor>>,
    meter: Option<Arc<BandwidthMeter>>,
}

fn resolve_ws_hooks(state: &OpState) -> WsHooks {
    if let Some(binding) = state.try_borrow::<crate::tab_context::TabContextBinding>() {
        return WsHooks {
            tab_id: binding.tab_id.clone(),
            interceptor: Some(Arc::clone(binding.context.network_interceptor())),
            meter: Some(Arc::clone(binding.context.bandwidth_meter())),
        };
    }
    let client = crate::js_runtime::extensions::fetch_ext::fetch_client().or_else(|| {
        state
            .try_borrow::<crate::js_runtime::extensions::fetch_ext::FetchState>()
            .and_then(|fs| fs.client.clone())
    });
    match client {
        Some(c) => WsHooks {
            tab_id: String::new(),
            interceptor: c.interceptor().cloned(),
            meter: Some(Arc::clone(c.meter())),
        },
        None => WsHooks {
            tab_id: String::new(),
            interceptor: None,
            meter: None,
        },
    }
}

fn format_close_payload(code: u16, reason: &str) -> String {
    if reason.is_empty() {
        code.to_string()
    } else {
        format!("{code}:{reason}")
    }
}

fn record_frame(ctx: &WsConnContext, direction: WsDirection, opcode: WsOpcode, payload: &[u8]) {
    if let Some(ref ic) = ctx.interceptor
        && ic.has_ws_capture_interest()
    {
        ic.record_ws_frame(WsFrameInput {
            tab_id: &ctx.tab_id,
            ws_id: ctx.ws_id,
            url: &ctx.url,
            direction,
            opcode,
            payload,
        });
    }
}

fn record_tx_frame(ctx: &WsConnContext, opcode: WsOpcode, payload: &[u8]) {
    if let Some(ref m) = ctx.meter {
        m.record_tx(payload.len() as u64);
    }
    record_frame(ctx, WsDirection::Outbound, opcode, payload);
}

fn record_rx_frame(ctx: &WsConnContext, opcode: WsOpcode, payload: &[u8]) {
    if let Some(ref m) = ctx.meter {
        m.record_rx(payload.len() as u64);
    }
    record_frame(ctx, WsDirection::Inbound, opcode, payload);
}

fn remove_active_conn(id: i32) {
    let mut store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    store.active.remove(&id);
}

fn remove_incoming_slot(id: i32) {
    let mut store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
    store.incoming.remove(&id);
}

/// Connect to a WebSocket server after evaluating `NetworkPolicy` blocking.
/// Returns a positive connection ID on success.
#[op2(async(deferred), fast)]
#[serde]
pub async fn op_ws_connect(
    state: Rc<RefCell<OpState>>,
    #[string] url: String,
) -> Result<WsConnectResult, deno_error::JsErrorBox> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;

    // Extract tab_id, NetworkInterceptor, and BandwidthMeter synchronously
    // before any `.await` so the `OpState` borrow never crosses a yield point.
    let hooks = resolve_ws_hooks(&state.borrow());

    if let Some(ref ic) = hooks.interceptor
        && matches!(
            ic.decide_policy("GET", &url, ResourceType::Other),
            PolicyDecision::Block
        )
    {
        if let Some(ref m) = hooks.meter {
            m.record_blocked();
        }
        return Ok(WsConnectResult {
            id: -1,
            ok: false,
            error: "WebSocket connection blocked by network policy".to_string(),
        });
    }

    let connect_result = tokio_tungstenite::connect_async(&url).await;

    match connect_result {
        Ok((ws_stream, _response)) => {
            if let Some(ref m) = hooks.meter {
                m.record_request();
            }
            let (mut sink, mut stream) = ws_stream.split();

            let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsOutgoing>();
            let (in_tx, in_rx) = mpsc::unbounded_channel::<WsIncoming>();
            let closed_flag = Arc::new(AtomicBool::new(false));
            let close_notify = Arc::new(Notify::new());
            let closing = Arc::new(Notify::new());

            let (id, ctx) = {
                let mut store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
                let id = store.alloc_id();
                let ctx = Arc::new(WsConnContext {
                    ws_id: id as u64,
                    url,
                    tab_id: hooks.tab_id,
                    interceptor: hooks.interceptor,
                    meter: hooks.meter,
                });
                store.active.insert(
                    id,
                    WsConnHandle {
                        outgoing: out_tx,
                        ctx: Arc::clone(&ctx),
                        closing: Arc::clone(&closing),
                    },
                );
                store.incoming.insert(
                    id,
                    WsRecvSlot {
                        rx: Arc::new(tokio::sync::Mutex::new(in_rx)),
                        closed: Arc::clone(&closed_flag),
                        close_notify: Arc::clone(&close_notify),
                    },
                );
                (id, ctx)
            };

            // Outgoing frame writer task (JS -> server).
            tokio::spawn(async move {
                while let Some(msg) = out_rx.recv().await {
                    match msg {
                        WsOutgoing::Text(text) => {
                            if sink.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        WsOutgoing::Binary(bytes) => {
                            if sink.send(Message::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                        WsOutgoing::Close(why) => {
                            let frame = why.map(|(code, reason)| CloseFrame {
                                code: code.into(),
                                reason: reason.into(),
                            });
                            let _ = sink.send(Message::Close(frame)).await;
                            break;
                        }
                    }
                }
                // If the server has closed the connection, this is our answer.
                let _ = sink.close().await;
            });

            // Incoming frame reader task (server -> JS).
            tokio::spawn(async move {
                let mut sent_close = false;
                let too_late = async {
                    closing.notified().await;
                    tokio::time::sleep(CLOSE_PATIENCE).await;
                };
                tokio::pin!(too_late);
                while let Some(item) = tokio::select! {
                    item = stream.next() => item,
                    () = &mut too_late => None,
                } {
                    match item {
                        Ok(Message::Text(text)) => {
                            let text_str = text.to_string();
                            record_rx_frame(&ctx, WsOpcode::Text, text_str.as_bytes());
                            if in_tx.send(WsIncoming::Text(text_str)).is_err() {
                                break;
                            }
                        }
                        Ok(Message::Binary(bin)) => {
                            let bytes = bin.to_vec();
                            record_rx_frame(&ctx, WsOpcode::Binary, &bytes);
                            if in_tx.send(WsIncoming::Binary(bytes)).is_err() {
                                break;
                            }
                        }
                        Ok(Message::Close(cf)) => {
                            let (code, reason, payload_text) = match cf {
                                Some(frame) => {
                                    let c = u16::from(frame.code);
                                    let r = frame.reason.to_string();
                                    let p = format_close_payload(c, &r);
                                    (c, r, p)
                                }
                                None => (NO_CODE, String::new(), String::new()),
                            };
                            record_frame(
                                &ctx,
                                WsDirection::Inbound,
                                WsOpcode::Close,
                                payload_text.as_bytes(),
                            );
                            remove_active_conn(id);
                            let _ = in_tx.send(WsIncoming::Closed {
                                code,
                                reason,
                                was_clean: true,
                            });
                            sent_close = true;
                            break;
                        }
                        Ok(_) => {}
                        Err(_) => break,
                    }
                }
                remove_active_conn(id);
                if !sent_close {
                    let _ = in_tx.send(WsIncoming::Closed {
                        code: 1006,
                        reason: String::new(),
                        was_clean: false,
                    });
                }
                closed_flag.store(true, Ordering::Release);
                close_notify.notify_waiters();
            });

            Ok(WsConnectResult {
                id,
                ok: true,
                error: String::new(),
            })
        }
        Err(e) => Ok(WsConnectResult {
            id: -1,
            ok: false,
            error: e.to_string(),
        }),
    }
}

/// Send a text or binary (base64-encoded) frame on a WebSocket connection.
#[op2(fast)]
pub fn op_ws_send(#[smi] id: i32, #[string] data: &str, is_binary: bool) {
    let target = {
        let store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        store
            .active
            .get(&id)
            .map(|h| (h.outgoing.clone(), Arc::clone(&h.ctx)))
    };
    let Some((sender, ctx)) = target else {
        return;
    };
    if sender.is_closed() {
        return;
    }

    if is_binary {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()) else {
            return;
        };
        record_tx_frame(&ctx, WsOpcode::Binary, &bytes);
        let _ = sender.send(WsOutgoing::Binary(bytes));
    } else {
        record_tx_frame(&ctx, WsOpcode::Text, data.as_bytes());
        let _ = sender.send(WsOutgoing::Text(data.to_string()));
    }
}

/// Receive the next frame (or close event) from a WebSocket connection.
#[op2(async(lazy), fast)]
#[serde]
pub async fn op_ws_recv(#[smi] id: i32) -> Result<WsRecvResult, deno_error::JsErrorBox> {
    let slot = {
        let store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        store.incoming.get(&id).cloned()
    };
    let Some(slot) = slot else {
        return Ok(WsRecvResult::closed(1000, String::new(), true));
    };

    let mut rx = slot.rx.lock().await;
    let notified = slot.close_notify.notified();
    tokio::pin!(notified);
    notified.as_mut().enable();

    let incoming = if let Ok(msg) = rx.try_recv() {
        Some(msg)
    } else if slot.closed.load(Ordering::Acquire) {
        None
    } else {
        tokio::select! {
            biased;
            msg = rx.recv() => msg,
            _ = notified => rx.try_recv().ok(),
        }
    };

    match incoming {
        Some(WsIncoming::Text(text)) => Ok(WsRecvResult {
            closed: false,
            was_clean: false,
            is_binary: false,
            data: text,
            code: 0,
            reason: String::new(),
        }),
        Some(WsIncoming::Binary(bytes)) => Ok(WsRecvResult {
            closed: false,
            was_clean: false,
            is_binary: true,
            data: base64::engine::general_purpose::STANDARD.encode(&bytes),
            code: 0,
            reason: String::new(),
        }),
        Some(WsIncoming::Closed {
            code,
            reason,
            was_clean,
        }) => {
            remove_incoming_slot(id);
            Ok(WsRecvResult::closed(code, reason, was_clean))
        }
        None => {
            remove_incoming_slot(id);
            Ok(WsRecvResult::closed(1000, String::new(), true))
        }
    }
}

/// Close a connection with a code and a reason of RFC 6455, or with
/// [`NO_CODE`]. If the page still `listens`, `op_ws_recv` goes on until the
/// server has answered, because that answer is what the page gets to hear.
#[op2(fast)]
pub fn op_ws_close(#[smi] id: i32, #[smi] code: u16, #[string] reason: &str, listens: bool) {
    let (active, recv) = {
        let mut store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        let recv = if listens {
            None
        } else {
            store.incoming.remove(&id)
        };
        (store.active.remove(&id), recv)
    };
    if let Some(slot) = recv {
        slot.closed.store(true, Ordering::Release);
        slot.close_notify.notify_waiters();
    }
    if let Some(handle) = active {
        let why = (code != NO_CODE).then(|| (code, reason.to_string()));
        let payload = why
            .as_ref()
            .map(|(code, reason)| format_close_payload(*code, reason))
            .unwrap_or_default();
        record_frame(
            &handle.ctx,
            WsDirection::Outbound,
            WsOpcode::Close,
            payload.as_bytes(),
        );
        let _ = handle.outgoing.send(WsOutgoing::Close(why));
        handle.closing.notify_one();
    }
}

deno_core::extension!(
    websocket_extension,
    ops = [op_ws_connect, op_ws_send, op_ws_recv, op_ws_close],
);
