//! Web Worker implementation with real thread-based V8 isolates.
//!
//! Each `new Worker(url)` in JS spawns an OS thread that owns its own
//! `JsRuntime`, see `worker_thread.rs`. Messages cross the thread boundary
//! through two channels, one each way. Both sides sleep until one arrives.
//!
//! Also hosts a process-global BlobRegistry so that `URL.createObjectURL(blob)`
//! produces a blob: URL whose source text can be resolved when a worker is
//! spawned from it (a common pattern: scripts build an inline worker from a
//! blob: URL via `URL.createObjectURL`). What a page registers leaves it again
//! together with the page.

use super::worker_thread::{NewWorker, Scripts};
use crate::js_runtime::extensions::stealth_ext::StealthState;
use crate::js_runtime::state::DomState;
use deno_core::{OpState, op2};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

// ============================================================================
// BlobRegistry — backs URL.createObjectURL / .revokeObjectURL / blob: loader.
// ============================================================================

struct BlobEntry {
    data: Vec<u8>,
    content_type: String,
}

#[derive(Default)]
struct BlobRegistry {
    blobs: HashMap<String, BlobEntry>,
}

fn blob_registry() -> MutexGuard<'static, BlobRegistry> {
    static INST: OnceLock<Mutex<BlobRegistry>> = OnceLock::new();
    INST.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The `blob:` addresses that a page or worker has made and not revoked. They
/// are only valid as long as it is there, most scripts never revoke them.
#[derive(Default)]
struct OwnBlobs(HashSet<String>);

impl Drop for OwnBlobs {
    fn drop(&mut self) {
        let mut registry = blob_registry();
        for url in &self.0 {
            registry.blobs.remove(url);
        }
    }
}

/// Revoke the `blob:` addresses of a page that is over, for a runtime that goes
/// on with another one.
pub(crate) fn revoke_own_blobs(state: &mut OpState) {
    state.try_take::<OwnBlobs>();
}

/// Register a blob's bytes + MIME type under a blob: URL. Called from
/// `URL.createObjectURL`. `content_type` comes from the `Blob.type`
/// field; may be empty string for unspecified blobs.
#[op2(fast)]
pub fn op_blob_register(
    state: &mut OpState,
    #[string] url: String,
    #[buffer] data: &[u8],
    #[string] content_type: String,
) {
    // Trace blob registration so the blob-worker path
    // (URL.createObjectURL(blob) -> new Worker(blobUrl)) is observable
    // just before the spawn.
    tracing::debug!(
        url = %url,
        bytes = data.len(),
        content_type = %content_type,
        "op_blob_register"
    );
    if !state.has::<OwnBlobs>() {
        state.put(OwnBlobs::default());
    }
    state.borrow_mut::<OwnBlobs>().0.insert(url.clone());
    blob_registry().blobs.insert(
        url,
        BlobEntry {
            data: data.to_vec(),
            content_type,
        },
    );
}

/// Fetch a blob's text content (UTF-8 lossy) by blob: URL. Used by
/// worker spawning when the script is loaded from a blob: URL, and by
/// the classic-script `importScripts` path.
#[op2]
#[string]
pub fn op_blob_fetch_text(#[string] url: String) -> String {
    match blob_registry().blobs.get(&url) {
        Some(entry) => String::from_utf8_lossy(&entry.data).to_string(),
        None => String::new(),
    }
}

/// Full response shape for `fetch(blob:...)`: raw bytes + MIME. The JS
/// side constructs a synthetic `Response` from this, so the fetch
/// flow doesn't have to reach into the HTTP client for blob: URLs.
#[derive(serde::Serialize)]
pub struct JsBlobResponse {
    /// Raw bytes of the blob. Transported as a `Vec<u8>` so binary data
    /// survives round-trip (a base64 detour would be lossy for some
    /// encodings and needlessly slow for big buffers).
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub found: bool,
}

/// Look up raw bytes and MIME content-type for a registered `blob:` URL from
/// native Rust code (used by `op_blob_fetch_bytes` and `op_fetch_resource_async`).
pub fn get_blob_bytes(url: &str) -> Option<(Vec<u8>, String)> {
    blob_registry()
        .blobs
        .get(url)
        .map(|entry| (entry.data.clone(), entry.content_type.clone()))
}

/// Binary blob fetch — returns both the bytes and the `Blob.type`
/// string that was passed at registration time. Returns `found=false`
/// for unknown / revoked URLs so the JS side can synthesise a 404.
#[op2]
#[serde]
pub fn op_blob_fetch_bytes(#[string] url: String) -> JsBlobResponse {
    match get_blob_bytes(&url) {
        Some((bytes, content_type)) => JsBlobResponse {
            bytes,
            content_type,
            found: true,
        },
        None => JsBlobResponse {
            bytes: Vec::new(),
            content_type: String::new(),
            found: false,
        },
    }
}

#[op2(fast)]
pub fn op_blob_revoke(state: &mut OpState, #[string] url: String) {
    if let Some(own) = state.try_borrow_mut::<OwnBlobs>() {
        own.0.remove(&url);
    }
    blob_registry().blobs.remove(&url);
}

/// Synchronous HTTP(S) fetch for worker `importScripts(url)`. Classic
/// workers spec the call as blocking: JS stays on-thread until the
/// response arrives. Because the worker thread is already inside its
/// own tokio `block_on`, we can't reuse that runtime — spinning up a
/// fresh single-threaded runtime on a short-lived helper thread
/// avoids the nested-block_on panic.
///
/// Returns the response body as UTF-8 (lossy on invalid sequences).
/// Empty string means "not fetched" — the JS side interprets that as
/// a network error and throws.
#[op2]
#[string]
pub fn op_worker_sync_fetch(#[string] url: String) -> String {
    // Build a fresh connection pool from the page/worker fetch client so
    // blocking the calling Tokio runtime inside `rx.recv_timeout` never
    // self-deadlocks on an HTTP/2 connection driven by the blocked runtime
    // (mirroring `fetch_ext::op_net_fetch_sync`). Cookies & stealth profile
    // are still shared with the parent page.
    let client = match crate::js_runtime::extensions::fetch_ext::fetch_client() {
        Some(c) => match c.clone_with_fresh_pool() {
            Ok(fresh) => fresh,
            Err(_) => return String::new(),
        },
        None => match crate::net::HttpClient::new(&crate::stealth::chrome_160_linux()) {
            Ok(c) => c,
            Err(_) => return String::new(),
        },
    };

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let rt = match crate::event_loop::runtime_of_thread() {
            Ok(rt) => rt,
            Err(_) => {
                let _ = tx.send(String::new());
                return;
            }
        };
        let body = rt.block_on(async move {
            match client.get(&url).await {
                Ok(resp) if resp.ok() => resp.text(),
                _ => String::new(),
            }
        });
        let _ = tx.send(body);
    });

    // Block the worker thread until the helper returns. Max wait
    // 30 seconds to match the page event-loop timeout.
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .unwrap_or_default()
}

// ============================================================================
// Worker registry (parent side).
// ============================================================================

/// What the creator of a worker has of it.
struct WorkerSlot {
    /// The worker ends when this is dropped.
    to_worker: UnboundedSender<String>,
    /// `None` as soon as somebody has asked for the [`Messages`].
    from_worker: Option<UnboundedReceiver<String>>,
    scripts: Arc<Scripts>,
}

fn worker_registry() -> MutexGuard<'static, HashMap<u32, WorkerSlot>> {
    static INST: OnceLock<Mutex<HashMap<u32, WorkerSlot>>> = OnceLock::new();
    let registry = INST.get_or_init(|| Mutex::new(HashMap::new()));
    registry.lock().unwrap_or_else(PoisonError::into_inner)
}

static NEXT_WORKER_ID: AtomicU32 = AtomicU32::new(1);

// ============================================================================
// Per-thread worker "self" state — populated when a worker thread starts.
// ============================================================================

struct WorkerSelf {
    to_parent: UnboundedSender<String>,
    /// URL the worker was constructed with (`new Worker(url)`). Drives
    /// `self.location.href` in the worker realm via `op_worker_self_url`.
    /// Some workers read `self.location.origin` to verify they were
    /// loaded from an expected URL; an empty / missing `self.location`
    /// can leave a worker-dependent app stuck on a thin shell.
    url: String,
    /// The worker has called `close()`.
    is_closing: bool,
}

thread_local! {
    static WORKER_SELF: RefCell<Option<WorkerSelf>> = const { RefCell::new(None) };
}

/// End the worker of this thread after the script that runs now.
pub(crate) fn close_self() {
    WORKER_SELF.with_borrow_mut(|worker| {
        if let Some(worker) = worker {
            worker.is_closing = true;
        }
    });
}

pub(super) fn is_closing() -> bool {
    WORKER_SELF.with_borrow(|worker| worker.as_ref().is_none_or(|worker| worker.is_closing))
}

// ============================================================================
// Ops — parent side.
// ============================================================================

#[op2(fast)]
#[smi]
pub fn op_worker_spawn(
    op_state: &mut OpState,
    #[string] script: String,
    #[string] worker_name: String,
    is_module: bool,
    #[string] url: String,
    is_shared: bool,
) -> i32 {
    // 0.403: #[state] removed — borrow the three (immutable) states from OpState.
    let state = op_state.borrow::<DomState>();
    let stealth = op_state.borrow::<StealthState>();
    let owned = op_state.borrow::<WorkerOwnership>();
    // Prefer StealthState.profile (always set from BrowserRuntimeOptions) over
    // DomState.stealth_profile (historically always None in the main runtime).
    let profile = stealth
        .profile
        .clone()
        .or_else(|| state.stealth_profile.clone());
    // A Worker inherits its owner's secure-context (HTML spec). Captured here
    // (Copy bool) and moved into the worker thread so the worker realm keeps
    // crypto.subtle / crypto.randomUUID when spawned from an https/blob:https
    // page — required by SHA-256 proof-of-work workers (a common pattern in
    // challenge scripts that run in workers).
    let is_secure_context = stealth.is_secure_context;
    // Capture the page's fetch client (correct profile + shared cookie
    // jar) on the MAIN thread so the worker thread
    // can seed its own thread-local FETCH_CLIENT with it. Without this,
    // `op_worker_sync_fetch` runs on the worker thread where the
    // thread-local is None and falls back to `chrome_160_linux()` — a Linux
    // UA leak on a macOS/Windows page, and a window<->worker fetch-identity
    // mismatch — real Chrome's worker shares the document's network identity.
    let parent_fetch_client = crate::js_runtime::extensions::fetch_ext::fetch_client();
    let (to_worker, messages) = unbounded_channel();
    let (to_parent, from_worker) = unbounded_channel();
    let scripts = Arc::new(Scripts::default());
    let worker_id = NEXT_WORKER_ID.fetch_add(1, Ordering::Relaxed);
    // op_worker_spawn previously logged only on failure, so a missing
    // spawn and a silent spawn were indistinguishable when diagnosing a
    // proof-of-work worker path. Trace every spawn (module/classic,
    // secure-context, url) so the worker flow is observable under
    // RUST_LOG=js_runtime::extensions::worker_ext=debug.
    tracing::debug!(
        worker_id,
        is_module,
        is_shared,
        is_secure_context,
        url = %url,
        script_len = script.len(),
        "op_worker_spawn"
    );

    let slot = WorkerSlot {
        to_worker,
        from_worker: Some(from_worker),
        scripts: Arc::clone(&scripts),
    };
    worker_registry().insert(worker_id, slot);
    owned.0.borrow_mut().push(worker_id);

    let worker = NewWorker {
        id: worker_id,
        name: worker_name,
        script,
        is_module,
        is_shared,
        is_secure_context,
        address: url.clone(),
        profile,
        client: parent_fetch_client,
        messages,
        scripts,
    };
    // 64 MB stack: V8's default stack guard isn't large enough for some
    // scripts that recurse deeply through wrapped natives.
    // Chrome's renderer threads also run with ~16 MB stacks; we go larger
    // because our shim adds more JS frames per native call.
    let thread_result = std::thread::Builder::new()
        .name(format!("worker-{worker_id}"))
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            // Before any op of the worker runs.
            WORKER_SELF.set(Some(WorkerSelf {
                to_parent,
                url,
                is_closing: false,
            }));
            worker.run();
            // Its creator waits for a message until the last sender is gone.
            WORKER_SELF.set(None);
        });

    if let Err(e) = thread_result {
        tracing::error!(worker_id = worker_id, error = %e, "worker thread spawn failed");
        worker_registry().remove(&worker_id);
        return 0;
    }

    worker_id as i32
}

#[op2(fast)]
pub fn op_worker_post_to_worker(#[smi] worker_id: i32, #[string] data: String) {
    if let Some(slot) = worker_registry().get(&(worker_id as u32)) {
        let _ = slot.to_worker.send(data);
    }
}

#[op2(fast)]
pub fn op_worker_terminate(#[smi] worker_id: i32) {
    terminate_worker_inner(worker_id as u32);
}

/// Ends the script that the worker runs, and its thread, which releases its
/// stack and its `JsRuntime`. Does nothing for a worker that has ended already.
fn terminate_worker_inner(worker_id: u32) {
    let slot = worker_registry().remove(&worker_id);
    if let Some(WorkerSlot {
        to_worker, scripts, ..
    }) = slot
    {
        drop(to_worker);
        scripts.end();
    }
}

/// The workers that a page, a frame or another worker has started. Most scripts
/// never end them, so they end together with their creator: each takes a thread
/// and memory of its own.
#[derive(Default)]
pub struct WorkerOwnership(RefCell<Vec<u32>>);

impl Drop for WorkerOwnership {
    fn drop(&mut self) {
        for id in self.0.take() {
            terminate_worker_inner(id);
        }
    }
}

/// End the workers of a page that is over, for a runtime that goes on with
/// another one.
pub(crate) fn end_own_workers(state: &mut OpState) {
    state.put(WorkerOwnership::default());
}

/// What a worker posts. It ends when nobody is interested in that any more.
pub(crate) struct Messages {
    worker_id: u32,
    from_worker: UnboundedReceiver<String>,
}

impl Messages {
    /// `None` once the worker has ended and all of its messages have been received.
    pub(crate) async fn next(&mut self) -> Option<String> {
        self.from_worker.recv().await
    }
}

impl Drop for Messages {
    fn drop(&mut self) {
        terminate_worker_inner(self.worker_id);
    }
}

/// What the worker `worker_id` posts, for the first who asks.
pub(crate) fn messages_of(worker_id: u32) -> Option<Messages> {
    let from_worker = worker_registry().get_mut(&worker_id)?.from_worker.take()?;
    Some(Messages {
        worker_id,
        from_worker,
    })
}

// ============================================================================
// Ops — worker side (read from thread-local WORKER_SELF).
// ============================================================================

#[op2(fast)]
pub fn op_worker_self_post(#[string] data: String) {
    WORKER_SELF.with_borrow(|worker| {
        if let Some(worker) = worker {
            let _ = worker.to_parent.send(data);
        }
    });
}

/// Return the URL the current worker was constructed
/// with (`new Worker(url)`). Used by `webidl::workers::worker_scope` to install
/// `self.location` — real Chrome's `WorkerLocation` reports the
/// worker script's URL, and some workers read
/// `self.location.origin` to verify they were loaded from an expected
/// URL. Empty `self.location` bails such a worker silently.
#[op2]
#[string]
pub fn op_worker_self_url() -> String {
    WORKER_SELF.with(|w| {
        if let Some(s) = w.borrow().as_ref() {
            s.url.clone()
        } else {
            String::new()
        }
    })
}

deno_core::extension!(
    worker_extension,
    ops = [
        op_blob_register,
        op_blob_fetch_text,
        op_blob_fetch_bytes,
        op_blob_revoke,
        op_worker_sync_fetch,
        op_worker_spawn,
        op_worker_post_to_worker,
        op_worker_terminate,
        op_worker_self_post,
        op_worker_self_url,
    ],
);
