use crate::net::{
    BandwidthMeter, NetworkInterceptor, PolicyDecision, ResourceType, WsDirection, WsFrameInput,
    WsOpcode,
};
use base64::Engine as _;
use deno_core::{OpState, op2};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc};
use tokio::task::JoinSet;

/// The code of a page that closes without one. It is never sent.
pub(crate) const NO_CODE: u16 = 1005;

/// The code for a server whose page is gone.
pub(crate) const GOING_AWAY: u16 = 1001;

/// How long a server may take to answer when a page closes the connection, as
/// measured in Chrome.
const CLOSE_PATIENCE: Duration = Duration::from_secs(60);

/// How many bytes of messages may wait for a page, which stands still between the
/// commands of its host. Then the server has to wait.
const MAX_WAITING: usize = 16 << 20;

/// How long a thread that ends may take to tell its servers.
const GOODBYE: Duration = Duration::from_millis(100);

thread_local! {
    /// The tasks that send what the pages and workers of this thread say.
    static WRITERS: RefCell<JoinSet<()>> = RefCell::default();
}

/// To be called before the Tokio runtime of a thread ends and after its pages
/// and workers, whose servers hear now that they are gone.
pub(crate) async fn say_goodbye() {
    let mut writers = WRITERS.take();
    let all = async { while writers.join_next().await.is_some() {} };
    let _ = tokio::time::timeout(GOODBYE, all).await;
}

// Global WS connection store keyed by positive connection IDs so synchronous
// send/close ops and the tasks of a connection share its handle without holding
// any lock across `.await`.
lazy_static::lazy_static! {
    static ref WS_CONNECTIONS: Arc<Mutex<WsStore>> = Arc::new(Mutex::new(WsStore::new()));
}

enum WsOutgoing {
    Text(String),
    Binary(Vec<u8>),
    Close(Option<(u16, String)>),
}

/// What a server says.
pub(crate) enum WsIncoming {
    Text(String),
    Binary(Vec<u8>),
    /// The last thing of each connection.
    Closed {
        code: u16,
        reason: String,
        was_clean: bool,
    },
}

impl WsIncoming {
    /// About how many bytes it takes while it waits.
    fn size(&self) -> usize {
        let content = match self {
            Self::Text(text) => text.len(),
            Self::Binary(bytes) => bytes.len(),
            Self::Closed { reason, .. } => reason.len(),
        };
        size_of::<Placed>() + content
    }
}

/// A message with its share of [`MAX_WAITING`], which is free again when this is
/// dropped.
pub(crate) type Placed = (WsIncoming, OwnedSemaphorePermit);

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

struct WsStore {
    active: HashMap<i32, WsConnHandle>,
    next_id: i32,
}

impl WsStore {
    fn new() -> Self {
        Self {
            active: HashMap::new(),
            next_id: 1,
        }
    }

    fn alloc_id(&mut self) -> i32 {
        loop {
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1).unwrap_or(1);
            if id > 0 && !self.active.contains_key(&id) {
                return id;
            }
        }
    }
}

/// A connection as its page sees it. It is closed when nobody listens any more.
pub(crate) struct Connection {
    /// For [`op_ws_send`] and [`op_ws_close`].
    pub(crate) id: i32,
    incoming: mpsc::UnboundedReceiver<Placed>,
}

impl Connection {
    /// `None` after [`WsIncoming::Closed`].
    pub(crate) async fn next(&mut self) -> Option<Placed> {
        self.incoming.recv().await
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        close(self.id, GOING_AWAY, "");
    }
}

/// Who blocks, counts and records what a connection carries.
pub(crate) struct WsHooks {
    tab_id: String,
    interceptor: Option<Arc<NetworkInterceptor>>,
    meter: Option<Arc<BandwidthMeter>>,
}

pub(crate) fn resolve_ws_hooks(state: &OpState) -> WsHooks {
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

/// Connect to a WebSocket server after evaluating `NetworkPolicy` blocking.
/// `None` if that is blocked or fails: a page never hears why.
pub(crate) async fn connect(hooks: WsHooks, url: String) -> Option<Connection> {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::protocol::CloseFrame;

    if let Some(ref ic) = hooks.interceptor
        && matches!(
            ic.decide_policy("GET", &url, ResourceType::Other),
            PolicyDecision::Block
        )
    {
        if let Some(ref m) = hooks.meter {
            m.record_blocked();
        }
        return None;
    }

    let (ws_stream, _response) = tokio_tungstenite::connect_async(&url).await.ok()?;
    if let Some(ref m) = hooks.meter {
        m.record_request();
    }
    let (mut sink, mut stream) = ws_stream.split();

    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<WsOutgoing>();
    let (in_tx, incoming) = mpsc::unbounded_channel::<Placed>();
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
        (id, ctx)
    };

    // Outgoing frame writer task (JS -> server).
    let write = async move {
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
    };
    WRITERS.with_borrow_mut(|writers| {
        while writers.try_join_next().is_some() {}
        writers.spawn(write);
    });

    // Incoming frame reader task (server -> JS).
    tokio::spawn(async move {
        let room = Arc::new(Semaphore::new(MAX_WAITING));
        let hand_over = async |message: WsIncoming| {
            let size = message.size().min(MAX_WAITING) as u32;
            let place = Arc::clone(&room).acquire_many_owned(size).await;
            place.is_ok_and(|place| in_tx.send((message, place)).is_ok())
        };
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
                    if !hand_over(WsIncoming::Text(text_str)).await {
                        break;
                    }
                }
                Ok(Message::Binary(bin)) => {
                    let bytes = bin.to_vec();
                    record_rx_frame(&ctx, WsOpcode::Binary, &bytes);
                    if !hand_over(WsIncoming::Binary(bytes)).await {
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
                    let last = WsIncoming::Closed {
                        code,
                        reason,
                        was_clean: true,
                    };
                    hand_over(last).await;
                    sent_close = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        remove_active_conn(id);
        if !sent_close {
            let last = WsIncoming::Closed {
                code: 1006,
                reason: String::new(),
                was_clean: false,
            };
            hand_over(last).await;
        }
    });

    Some(Connection { id, incoming })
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

/// Close a connection with a code and a reason of RFC 6455, or with
/// [`NO_CODE`]. The page goes on listening until the server has answered,
/// because that answer is what it gets to hear.
#[op2(fast)]
pub fn op_ws_close(#[smi] id: i32, #[smi] code: u16, #[string] reason: &str) {
    close(id, code, reason);
}

fn close(id: i32, code: u16, reason: &str) {
    let handle = {
        let mut store = WS_CONNECTIONS.lock().unwrap_or_else(|e| e.into_inner());
        store.active.remove(&id)
    };
    let Some(handle) = handle else {
        return;
    };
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

deno_core::extension!(websocket_extension, ops = [op_ws_send, op_ws_close]);
