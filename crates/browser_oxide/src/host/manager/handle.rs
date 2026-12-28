//! `Send + Sync` command handle (`InstanceHandle`) for a single isolated browser
//! instance running on its dedicated V8 OS thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, Notify};

use crate::host::manager::types::InstanceInfo;
use crate::host::{HostError, PageSnapshot};
#[cfg(feature = "debug")]
use crate::page_diagnostics::DiagnosticsSnapshot;
use crate::page_spa::SpaWaitOptions;
use crate::profile_store::PersistedState;

/// Shared shutdown & cancellation coordination state between an
/// [`InstanceHandle`] and its dedicated V8 worker thread.
pub(super) struct ShutdownChannel {
    pub(super) flag: AtomicBool,
    pub(super) notify: Notify,
    /// Optional one-shot channel installed by [`InstanceHandle::shutdown_and_join`]
    /// when `export_state == true` so the worker thread can ship its final
    /// `PersistedState` on exit even after aborting an in-flight navigation.
    pub(super) final_state_tx: Mutex<Option<oneshot::Sender<PersistedState>>>,
}

impl ShutdownChannel {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: AtomicBool::new(false),
            notify: Notify::new(),
            final_state_tx: Mutex::new(None),
        })
    }

    /// Signal the worker thread to abort any in-flight navigation and exit.
    pub(super) fn signal(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub(super) fn is_signaled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Race-free async wait until [`Self::signal`] has been called.
    pub(super) async fn wait(&self) {
        loop {
            let notified = self.notify.notified();
            // Register waiter BEFORE checking the atomic flag so a concurrent
            // `signal()` can never be missed.
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_signaled() {
                return;
            }
            notified.await;
        }
    }
}

pub(super) enum InstanceCmd {
    Navigate {
        url: String,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
        reply: oneshot::Sender<Result<PageSnapshot, HostError>>,
    },
    Evaluate {
        js: String,
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    Content {
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    QueryText {
        selector: String,
        reply: oneshot::Sender<Result<Option<String>, HostError>>,
    },
    ExportState {
        reply: oneshot::Sender<Result<PersistedState, HostError>>,
    },
    ImportState {
        state: PersistedState,
        reply: oneshot::Sender<Result<(), HostError>>,
    },
    #[cfg(feature = "debug")]
    Diagnostics {
        max_layout_boxes: usize,
        reply: oneshot::Sender<Result<DiagnosticsSnapshot, HostError>>,
    },
    Shutdown,
}

/// `Send + Sync` handle to a single isolated browser instance backed by a
/// dedicated V8 OS thread.
pub struct InstanceHandle {
    pub(super) instance_id: String,
    pub(super) profile_id: Option<String>,
    pub(super) info: Arc<RwLock<InstanceInfo>>,
    pub(super) tx: mpsc::UnboundedSender<InstanceCmd>,
    pub(super) shutdown: Arc<ShutdownChannel>,
    pub(super) thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for InstanceHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InstanceHandle")
            .field("instance_id", &self.instance_id)
            .field("profile_id", &self.profile_id)
            .finish()
    }
}

impl InstanceHandle {
    /// Return this instance's unique identifier.
    pub fn id(&self) -> &str {
        &self.instance_id
    }

    /// Return the bound profile ID, if any.
    pub fn profile_id(&self) -> Option<&str> {
        self.profile_id.as_deref()
    }

    /// Return a current snapshot of this instance's metadata and last navigation.
    pub fn info(&self) -> InstanceInfo {
        self.info.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Navigate this instance's isolated browser to `url` with no explicit
    /// outer timeout.
    pub async fn navigate(&self, url: &str, max_iter: u8) -> Result<PageSnapshot, HostError> {
        self.navigate_with_timeout(url, max_iter, None).await
    }

    /// Navigate this instance's isolated browser to `url` with an optional
    /// wall-clock `timeout`.
    ///
    /// Equivalent to [`Self::navigate_with_options`] with `wait = None`.
    pub async fn navigate_with_timeout(
        &self,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
    ) -> Result<PageSnapshot, HostError> {
        self.navigate_with_options(url, max_iter, timeout, None)
            .await
    }

    /// Navigate this instance's isolated browser to `url` with an optional
    /// wall-clock `timeout` and optional post-navigation [`SpaWaitOptions`].
    ///
    /// - When `timeout` is `Some(Duration::ZERO)`, returns
    ///   [`HostError::InvalidConfig`] immediately.
    /// - When `wait` contains an empty/whitespace-only `wait_for_selector` or
    ///   `wait_for_function`, or `wait_for_network_idle_ms == Some(0)`, returns
    ///   [`HostError::InvalidConfig`] immediately.
    /// - When `timeout` elapses (or an explicit SPA wait predicate expires
    ///   without matching), the worker thread cancels the in-flight navigation
    ///   future (closing stalled sockets, aborting any SPA wait polling, and
    ///   unwinding V8 via the navigation budget) and returns
    ///   [`HostError::Timeout`], leaving the instance ready for the next
    ///   command with zero head-of-line blocking.
    /// - Dropping the returned future before completion also cancels the
    ///   in-flight navigation and SPA wait on the worker thread.
    pub async fn navigate_with_options(
        &self,
        url: &str,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
    ) -> Result<PageSnapshot, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "navigation timeout must be greater than zero".into(),
            ));
        }
        if let Some(ref opts) = wait {
            validate_spa_wait_options(opts)?;
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Navigate {
                url: url.to_string(),
                max_iter,
                timeout,
                wait,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JavaScript against the instance's active page.
    pub async fn evaluate(&self, js: &str) -> Result<String, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Evaluate {
                js: js.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Return the serialized HTML content of the instance's active page.
    pub async fn content(&self) -> Result<String, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Content { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Query `document.querySelector(selector)?.textContent` on the active page.
    pub async fn query_text(&self, selector: &str) -> Result<Option<String>, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::QueryText {
                selector: selector.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Export the instance's live cookies, `localStorage`, and `IndexedDB`.
    pub async fn export_state(&self) -> Result<PersistedState, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::ExportState { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Import cookies, `localStorage`, and `IndexedDB` into this instance.
    pub async fn import_state(&self, state: PersistedState) -> Result<(), HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::ImportState { state, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] (console logs, JS errors,
    /// fetch/XHR log, cookie writes, DOM stats, viewport metrics, and bounded
    /// layout boxes) from the instance's active page.
    #[cfg(feature = "debug")]
    pub async fn diagnostics(
        &self,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Diagnostics {
                max_layout_boxes,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Signal the instance's V8 thread to abort any in-flight navigation,
    /// optionally capture its final [`PersistedState`] on exit, and join the
    /// OS thread asynchronously without blocking a Tokio worker thread.
    pub(super) async fn shutdown_and_join(
        &self,
        export_state: bool,
    ) -> Result<Option<PersistedState>, HostError> {
        let state_rx = if export_state {
            let (tx, rx) = oneshot::channel();
            *self
                .shutdown
                .final_state_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = Some(tx);
            Some(rx)
        } else {
            None
        };

        // Trigger the shutdown signal BEFORE sending Shutdown so any stalled
        // in-flight Navigate aborts immediately without waiting in the queue.
        self.shutdown.signal();
        let _ = self.tx.send(InstanceCmd::Shutdown);

        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }

        // Drop any unclaimed sender if the worker exited prematurely before
        // draining `final_state_tx`, then read the buffered state without
        // blocking.
        let _ = self
            .shutdown
            .final_state_tx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();

        match state_rx {
            Some(mut rx) => match rx.try_recv() {
                Ok(state) => Ok(Some(state)),
                Err(_) => Err(HostError::Disconnected),
            },
            None => Ok(None),
        }
    }
}

impl Drop for InstanceHandle {
    fn drop(&mut self) {
        self.shutdown.signal();
        let _ = self.tx.send(InstanceCmd::Shutdown);
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}

fn validate_spa_wait_options(opts: &SpaWaitOptions) -> Result<(), HostError> {
    if opts
        .wait_for_selector
        .as_deref()
        .is_some_and(|s| s.trim().is_empty())
    {
        return Err(HostError::InvalidConfig(
            "wait_for_selector must not be empty".into(),
        ));
    }
    if opts
        .wait_for_function
        .as_deref()
        .is_some_and(|s| s.trim().is_empty())
    {
        return Err(HostError::InvalidConfig(
            "wait_for_function must not be empty".into(),
        ));
    }
    if opts.wait_for_network_idle_ms == Some(0) {
        return Err(HostError::InvalidConfig(
            "wait_for_network_idle_ms must be greater than zero".into(),
        ));
    }
    Ok(())
}
