//! Per-tab pure-POD inbox, cross-tab event types, and host callback trait
//! for multi-tab [`super::SharedBrowserContext`].
//!
//! Safety & concurrency invariants:
//! - Zero V8 handles anywhere in this module (`Send + Sync`, zero GC cycles).
//! - Lock-free `AtomicBool` fast path for `has_pending()` and `is_closed()`.
//! - Bounded `VecDeque` inbox (`MAX_TAB_INBOX_EVENTS`) prevents unbounded memory
//!   growth if a background tab is never pumped.
//! - `TabHostCallbacks` MUST NEVER block the calling V8 thread.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use tokio::sync::Notify;

use crate::profile_store::origin_key;

/// Stable unique identifier for a tab within a [`super::SharedBrowserContext`]
/// (e.g. `"tab-1"`, `"tab-2"`, or caller-chosen `[A-Za-z0-9_-]{1,64}`).
pub type TabId = String;

/// Default maximum number of concurrent open tabs per BrowserContext (DoS guard).
pub const DEFAULT_MAX_TABS: usize = 32;

/// Hard upper ceiling for configurable `max_tabs` per BrowserContext.
pub const MAX_TABS_CEILING: usize = 64;

/// Hard cap on queued cross-tab events per tab inbox.
pub const MAX_TAB_INBOX_EVENTS: usize = 1024;

/// Hard cap on a single cross-tab serialized payload (16 MiB).
pub const MAX_CROSS_TAB_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Normalize a document URL to its origin string (`"scheme://host[:port]"`),
/// falling back to `"null"` for opaque origins (`about:blank`, `data:`, etc.).
pub fn normalize_origin(url: &str) -> String {
    origin_key(url).unwrap_or_else(|| "null".to_string())
}

/// Pure-POD cross-tab event delivered through a tab's [`TabInbox`].
#[derive(Debug, Clone)]
pub enum CrossTabEvent {
    /// WHATWG HTML §11.2.3: fired on every OTHER same-origin tab when
    /// `localStorage` mutates.
    Storage {
        origin: String,
        url: String,
        key: Option<String>,
        old_value: Option<String>,
        new_value: Option<String>,
    },
    /// WHATWG HTML §9.6: fired on every OTHER same-origin tab with an open
    /// `BroadcastChannel(channel_name)`.
    BroadcastMessage {
        origin: String,
        channel_name: String,
        /// Lossless V8 `ValueSerializer` bytes from `clone_encoding::serialize_to_bytes`.
        payload: Vec<u8>,
    },
    /// WHATWG HTML §7.2: `windowProxy.postMessage(msg, targetOrigin)` delivered
    /// to the target tab.
    WindowMessage {
        source_tab_id: TabId,
        source_origin: String,
        /// `"*"`, `"/"`, or an exact origin string (`"https://example.com"`).
        target_origin: String,
        /// Lossless V8 `ValueSerializer` bytes from `clone_encoding::serialize_to_bytes`.
        payload: Vec<u8>,
    },
    /// Lifecycle hint emitted when a related tab closes.
    TabClosed { tab_id: TabId },
}

/// Request emitted by JS `window.open(url, target, features)` for the host
/// coordinator (`InstanceManager`) to spawn or navigate a real background tab.
#[derive(Debug, Clone)]
pub struct WindowOpenRequest {
    pub opener_tab_id: TabId,
    pub opener_origin: String,
    pub target_tab_id: TabId,
    pub url: String,
    pub target_name: String,
    pub noopener: bool,
    pub noreferrer: bool,
    /// `true` when `target_tab_id` reused an already-open named tab rather than
    /// pre-allocating a brand-new tab.
    pub reused_existing: bool,
}

/// Non-blocking host hook invoked when JS triggers multi-tab lifecycle actions
/// (`window.open()`, `window.close()`, `popup.close()`, `popup.focus()`).
///
/// Implementations MUST NOT block the calling V8 thread (no synchronous waits
/// on network I/O or other V8 isolates).
pub trait TabHostCallbacks: Send + Sync + std::fmt::Debug {
    /// Request the host to spawn or navigate `req.target_tab_id` (whose
    /// [`TabInbox`] is already pre-registered in [`super::SharedBrowserContext`]).
    fn on_window_open(&self, req: WindowOpenRequest);
    /// Request the host to close `tab_id`.
    fn on_tab_close(&self, tab_id: &str);
    /// Request the host to focus / activate `tab_id`.
    fn on_tab_focus(&self, tab_id: &str);
}

#[derive(Debug, Clone)]
struct TabMeta {
    url: String,
    origin: String,
    name: String,
    opener_tab_id: Option<TabId>,
}

/// Per-tab cross-tab delivery inbox and lock-free lifecycle state.
pub struct TabInbox {
    tab_id: TabId,
    meta: RwLock<TabMeta>,
    queue: Mutex<VecDeque<CrossTabEvent>>,
    has_pending: AtomicBool,
    closed: AtomicBool,
    notify: Arc<Notify>,
}

impl std::fmt::Debug for TabInbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TabInbox")
            .field("tab_id", &self.tab_id)
            .field("closed", &self.is_closed())
            .field("has_pending", &self.has_pending())
            .finish()
    }
}

impl TabInbox {
    pub(crate) fn new(
        tab_id: TabId,
        opener_tab_id: Option<TabId>,
        url: &str,
        name: &str,
    ) -> Arc<Self> {
        let origin = normalize_origin(url);
        Arc::new(Self {
            tab_id,
            meta: RwLock::new(TabMeta {
                url: url.to_string(),
                origin,
                name: name.to_string(),
                opener_tab_id,
            }),
            queue: Mutex::new(VecDeque::new()),
            has_pending: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            notify: Arc::new(Notify::new()),
        })
    }

    /// Return this inbox's stable [`TabId`].
    pub fn tab_id(&self) -> &str {
        &self.tab_id
    }

    /// Lock-free check indicating whether at least one queued [`CrossTabEvent`]
    /// awaits delivery into this tab's V8 isolate.
    #[inline]
    pub fn has_pending(&self) -> bool {
        self.has_pending.load(Ordering::Acquire)
    }

    /// Lock-free check indicating whether this tab has been closed.
    #[inline]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Mark this tab closed, returning `true` iff this call performed the
    /// open → closed transition.
    pub fn mark_closed(&self) -> bool {
        let was_closed = self.closed.swap(true, Ordering::AcqRel);
        if !was_closed {
            self.notify.notify_waiters();
        }
        !was_closed
    }

    /// Return this tab's current document URL.
    pub fn url(&self) -> String {
        self.meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .url
            .clone()
    }

    /// Return this tab's current normalized origin (`"scheme://host[:port]"` or `"null"`).
    pub fn origin(&self) -> String {
        self.meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .origin
            .clone()
    }

    /// Return this tab's window target name (`window.name`).
    pub fn name(&self) -> String {
        self.meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .name
            .clone()
    }

    /// Return this tab's opener [`TabId`], if opened via `window.open()` without `noopener`.
    pub fn opener_tab_id(&self) -> Option<TabId> {
        self.meta
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .opener_tab_id
            .clone()
    }

    /// Update this tab's current URL and derived origin (e.g. after navigation).
    pub fn update_location(&self, url: &str) {
        let origin = normalize_origin(url);
        let mut meta = self.meta.write().unwrap_or_else(|e| e.into_inner());
        meta.url = url.to_string();
        meta.origin = origin;
    }

    /// Update this tab's target name (`window.name`).
    pub fn set_name(&self, name: &str) {
        let mut meta = self.meta.write().unwrap_or_else(|e| e.into_inner());
        meta.name = name.to_string();
    }

    /// Enqueue a [`CrossTabEvent`] and wake any waiting tab event loop.
    ///
    /// Returns `false` if this tab is already closed. If the bounded queue is
    /// full (`MAX_TAB_INBOX_EVENTS`), the oldest queued event is evicted so
    /// memory remains strictly bounded.
    pub fn push(&self, event: CrossTabEvent) -> bool {
        if self.is_closed() {
            return false;
        }
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if self.is_closed() {
                return false;
            }
            if q.len() >= MAX_TAB_INBOX_EVENTS {
                q.pop_front();
            }
            q.push_back(event);
            self.has_pending.store(true, Ordering::Release);
        }
        self.notify.notify_one();
        true
    }

    /// Drain all currently queued events into a caller-owned `Vec`.
    ///
    /// Fast path performs a single `AtomicBool` load when empty. Always drops
    /// the queue mutex before returning so callers never hold locks across V8.
    pub fn drain(&self) -> Vec<CrossTabEvent> {
        if !self.has_pending.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let drained: Vec<CrossTabEvent> = q.drain(..).collect();
        self.has_pending.store(false, Ordering::Release);
        drained
    }

    /// Race-free async wait until at least one [`CrossTabEvent`] is queued
    /// (or the tab is marked closed).
    ///
    /// Suitable for an idle tab worker's `tokio::select!` branch: consumes
    /// zero CPU while idle and wakes immediately when another tab posts an
    /// event.
    pub async fn wait_for_event(&self) {
        loop {
            let notified = self.notify.notified();
            // Register waiter BEFORE checking atomics so a concurrent `push()`
            // or `mark_closed()` can never be missed.
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.has_pending() || self.is_closed() {
                return;
            }
            notified.await;
        }
    }
}
