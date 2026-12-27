//! `Send + Sync` command handle (`InstanceHandle`) for a single isolated browser
//! instance running on its dedicated V8 OS thread.

use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

use tokio::sync::{mpsc, oneshot};

use crate::host::manager::types::InstanceInfo;
use crate::host::{HostError, PageSnapshot};
use crate::profile_store::PersistedState;

pub(super) enum InstanceCmd {
    Navigate {
        url: String,
        max_iter: u8,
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
    Shutdown,
}

/// `Send + Sync` handle to a single isolated browser instance backed by a
/// dedicated V8 OS thread.
pub struct InstanceHandle {
    pub(super) instance_id: String,
    pub(super) profile_id: Option<String>,
    pub(super) info: Arc<RwLock<InstanceInfo>>,
    pub(super) tx: mpsc::UnboundedSender<InstanceCmd>,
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

    /// Navigate this instance's isolated browser to `url`.
    pub async fn navigate(&self, url: &str, max_iter: u8) -> Result<PageSnapshot, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(InstanceCmd::Navigate {
                url: url.to_string(),
                max_iter,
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

    /// Signal the instance's V8 thread to shut down and join it asynchronously
    /// without blocking a Tokio worker thread.
    pub(super) async fn shutdown_and_join(&self) {
        let _ = self.tx.send(InstanceCmd::Shutdown);
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
    }
}

impl Drop for InstanceHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(InstanceCmd::Shutdown);
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle {
            if handle.thread().id() != std::thread::current().id() {
                let _ = handle.join();
            }
        }
    }
}
