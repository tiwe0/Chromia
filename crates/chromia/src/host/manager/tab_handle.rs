//! `Send + Sync` command handle (`TabHandle`) for one tab running on its
//! dedicated 64 MiB V8 OS thread inside a shared multi-tab browser instance.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::Duration;

use tokio::sync::{Notify, mpsc, oneshot};

use crate::host::manager::tab_handle_cdp::TabCdpCmd;
use crate::host::manager::tab_worker_locator::TabLocatorCmd;
use crate::host::manager::types::TabInfo;
use crate::host::{HostError, PageSnapshot};
#[cfg(feature = "debug")]
use crate::page_diagnostics::DiagnosticsSnapshot;
use crate::page_extract::{ExtractResult, ExtractSpec};
use crate::page_files::{SetInputFilesOptions, SetInputFilesResult};
use crate::page_frames::{FrameInfo, FrameTarget};
use crate::page_interact::{
    ClickOptions, ClickResult, HoverOptions, HoverResult, PressOptions, PressResult, ScrollOptions,
    ScrollResult, SelectOptionOptions, SelectOptionResult, TypeOptions, TypeResult, WaitForOptions,
    WaitForResult,
};
use crate::page_spa::SpaWaitOptions;
use crate::tab_context::TabInbox;

/// Shared shutdown & cancellation coordination state between a [`TabHandle`]
/// and its dedicated V8 worker thread.
pub(super) struct ShutdownChannel {
    flag: AtomicBool,
    notify: Notify,
}

impl ShutdownChannel {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            flag: AtomicBool::new(false),
            notify: Notify::new(),
        })
    }

    /// Signal the tab's V8 thread to abort any in-flight navigation and exit.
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

/// Live metadata snapshot updated by [`super::tab_worker`] as this tab loads.
#[derive(Debug, Clone, Default)]
pub(super) struct TabMetaSnapshot {
    pub(super) url: Option<String>,
    pub(super) title: Option<String>,
    pub(super) verdict: Option<String>,
    pub(super) name: Option<String>,
}

pub(super) enum TabCmd {
    Navigate {
        url: String,
        max_iter: u8,
        timeout: Option<Duration>,
        wait: Option<SpaWaitOptions>,
        reply: Option<oneshot::Sender<Result<PageSnapshot, HostError>>>,
    },
    LoadBlank {
        url: String,
        reply: Option<oneshot::Sender<Result<PageSnapshot, HostError>>>,
    },
    Evaluate {
        js: String,
        await_promise: bool,
        timeout: Option<Duration>,
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    EvaluateJson {
        frame: Option<FrameTarget>,
        js: String,
        await_promise: bool,
        timeout: Option<Duration>,
        reply: oneshot::Sender<Result<serde_json::Value, HostError>>,
    },
    Extract {
        spec: ExtractSpec,
        reply: oneshot::Sender<Result<ExtractResult, HostError>>,
    },
    Locator(TabLocatorCmd),
    Cdp(TabCdpCmd),
    Click {
        opts: ClickOptions,
        reply: oneshot::Sender<Result<ClickResult, HostError>>,
    },
    TypeText {
        opts: TypeOptions,
        reply: oneshot::Sender<Result<TypeResult, HostError>>,
    },
    Scroll {
        opts: ScrollOptions,
        reply: oneshot::Sender<Result<ScrollResult, HostError>>,
    },
    WaitFor {
        opts: WaitForOptions,
        reply: oneshot::Sender<Result<WaitForResult, HostError>>,
    },
    Hover {
        opts: HoverOptions,
        reply: oneshot::Sender<Result<HoverResult, HostError>>,
    },
    Press {
        opts: PressOptions,
        reply: oneshot::Sender<Result<PressResult, HostError>>,
    },
    SelectOption {
        opts: SelectOptionOptions,
        reply: oneshot::Sender<Result<SelectOptionResult, HostError>>,
    },
    SetInputFiles {
        opts: SetInputFilesOptions,
        reply: oneshot::Sender<Result<SetInputFilesResult, HostError>>,
    },
    ListFrames {
        reply: oneshot::Sender<Result<Vec<FrameInfo>, HostError>>,
    },
    FrameEvaluate {
        target: FrameTarget,
        js: String,
        await_promise: bool,
        timeout: Option<Duration>,
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    FrameQueryText {
        target: FrameTarget,
        selector: String,
        reply: oneshot::Sender<Result<Option<String>, HostError>>,
    },
    FrameClick {
        target: FrameTarget,
        opts: ClickOptions,
        reply: oneshot::Sender<Result<ClickResult, HostError>>,
    },
    FrameTypeText {
        target: FrameTarget,
        opts: TypeOptions,
        reply: oneshot::Sender<Result<TypeResult, HostError>>,
    },
    FrameScroll {
        target: FrameTarget,
        opts: ScrollOptions,
        reply: oneshot::Sender<Result<ScrollResult, HostError>>,
    },
    FrameWaitFor {
        target: FrameTarget,
        opts: WaitForOptions,
        reply: oneshot::Sender<Result<WaitForResult, HostError>>,
    },
    FrameHover {
        target: FrameTarget,
        opts: HoverOptions,
        reply: oneshot::Sender<Result<HoverResult, HostError>>,
    },
    FramePress {
        target: FrameTarget,
        opts: PressOptions,
        reply: oneshot::Sender<Result<PressResult, HostError>>,
    },
    FrameSelectOption {
        target: FrameTarget,
        opts: SelectOptionOptions,
        reply: oneshot::Sender<Result<SelectOptionResult, HostError>>,
    },
    FrameSetInputFiles {
        target: FrameTarget,
        opts: SetInputFilesOptions,
        reply: oneshot::Sender<Result<SetInputFilesResult, HostError>>,
    },
    Content {
        reply: oneshot::Sender<Result<String, HostError>>,
    },
    QueryText {
        selector: String,
        reply: oneshot::Sender<Result<Option<String>, HostError>>,
    },
    Snapshot {
        reply: oneshot::Sender<Result<PageSnapshot, HostError>>,
    },
    SyncJsCookies {
        reply: oneshot::Sender<()>,
    },
    #[cfg(feature = "debug")]
    Diagnostics {
        max_layout_boxes: usize,
        reply: oneshot::Sender<Result<DiagnosticsSnapshot, HostError>>,
    },
    Shutdown,
}

/// `Send + Sync` handle to a single tab backed by its own dedicated V8 OS thread
/// sharing the parent instance's [`crate::net::HttpClient`] and
/// [`crate::tab_context::SharedBrowserContext`].
pub struct TabHandle {
    pub(super) tab_id: String,
    pub(super) opener_tab_id: Option<String>,
    pub(super) created_at: String,
    pub(super) meta: Arc<RwLock<TabMetaSnapshot>>,
    pub(super) inbox: Arc<TabInbox>,
    pub(super) tx: mpsc::UnboundedSender<TabCmd>,
    pub(super) shutdown: Arc<ShutdownChannel>,
    pub(super) thread: Mutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for TabHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TabHandle")
            .field("tab_id", &self.tab_id)
            .field("opener_tab_id", &self.opener_tab_id)
            .field("closed", &self.inbox.is_closed())
            .finish()
    }
}

impl TabHandle {
    /// Return this tab's stable identifier within its parent instance.
    pub fn id(&self) -> &str {
        &self.tab_id
    }

    /// Return the opener tab ID if opened via `window.open()` without `noopener`.
    pub fn opener_tab_id(&self) -> Option<&str> {
        self.opener_tab_id.as_deref()
    }

    /// Return the RFC 3339 UTC timestamp when this tab was opened.
    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    /// Return a current [`TabInfo`] snapshot for this tab.
    pub fn info(&self, active: bool) -> TabInfo {
        let meta = self.meta.read().unwrap_or_else(|e| e.into_inner()).clone();
        let inbox_name = self.inbox.name();
        let name = if !inbox_name.is_empty() {
            Some(inbox_name)
        } else {
            meta.name
        };
        let url = meta.url.or_else(|| {
            let u = self.inbox.url();
            if u.is_empty() { None } else { Some(u) }
        });
        TabInfo {
            tab_id: self.tab_id.clone(),
            url,
            title: meta.title,
            verdict: meta.verdict,
            name,
            opener_tab_id: self.opener_tab_id.clone(),
            active,
            closed: self.inbox.is_closed() || self.shutdown.is_signaled(),
            created_at: self.created_at.clone(),
        }
    }

    /// Navigate this tab to `url` with optional wall-clock `timeout` and
    /// optional post-navigation [`SpaWaitOptions`].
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
            .send(TabCmd::Navigate {
                url: url.to_string(),
                max_iter,
                timeout,
                wait,
                reply: Some(reply),
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Load a live blank document (`about:blank`) inside this tab so JS
    /// evaluation and buffered `postMessage`s can run immediately.
    pub async fn load_blank(&self, url: &str) -> Result<PageSnapshot, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::LoadBlank {
                url: url.to_string(),
                reply: Some(reply),
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Fire-and-forget navigation enqueue used by non-blocking `window.open()`.
    pub(super) fn enqueue_background_navigate(&self, url: String, max_iter: u8) {
        let _ = self.tx.send(TabCmd::Navigate {
            url,
            max_iter,
            timeout: Some(Duration::from_secs(30)),
            wait: None,
            reply: None,
        });
    }

    /// Fire-and-forget blank-document load used by non-blocking `window.open("")`.
    pub(super) fn enqueue_background_blank(&self, url: String) {
        let _ = self.tx.send(TabCmd::LoadBlank { url, reply: None });
    }

    /// Evaluate JavaScript against this tab's live page.
    pub async fn evaluate(&self, js: &str) -> Result<String, HostError> {
        self.evaluate_with_options(js, false, None).await
    }

    /// Evaluate JavaScript against this tab's live page with optional Promise
    /// awaiting and optional wall-clock `timeout`.
    ///
    /// When `await_promise` is `true` and `timeout` is `None`, defaults to
    /// [`crate::DEFAULT_EVAL_TIMEOUT`] (30 s). Rejects `Some(Duration::ZERO)`
    /// with [`HostError::InvalidConfig`].
    pub async fn evaluate_with_options(
        &self,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than zero".into(),
            ));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Evaluate {
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Click an element matching `opts.selector` on this tab's live page.
    pub async fn click(&self, opts: ClickOptions) -> Result<ClickResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Click { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Type text into an element matching `opts.selector` on this tab's live page.
    pub async fn type_text(&self, opts: TypeOptions) -> Result<TypeResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::TypeText { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Scroll the window or a target element on this tab's live page.
    pub async fn scroll(&self, opts: ScrollOptions) -> Result<ScrollResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Scroll { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Wait for a selector, JS predicate, and/or network idle window on this
    /// tab's live page without destroying the page on timeout.
    pub async fn wait_for(&self, opts: WaitForOptions) -> Result<WaitForResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::WaitFor { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Move the pointer onto an element matching `opts.selector` on this tab's
    /// live page, firing trusted pointer/mouse transitions and updating `:hover`.
    pub async fn hover(&self, opts: HoverOptions) -> Result<HoverResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Hover { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Dispatch a trusted keyboard key or modifier shortcut chord on this tab's
    /// live page (targeting `opts.selector` or `document.activeElement`).
    pub async fn press(&self, opts: PressOptions) -> Result<PressResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Press { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Select one or more enabled `<option>` elements inside a `<select>`
    /// matching `opts.selector` on this tab's live page.
    pub async fn select_option(
        &self,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::SelectOption { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `opts.selector` on this tab's live page.
    pub async fn set_input_files(
        &self,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::SetInputFiles { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Enumerate all active iframes (same-origin & cross-origin) on this tab's live page.
    pub async fn list_frames(&self) -> Result<Vec<FrameInfo>, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::ListFrames { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JavaScript inside a targeted iframe on this tab's live page.
    pub async fn frame_evaluate(&self, target: FrameTarget, js: &str) -> Result<String, HostError> {
        self.frame_evaluate_with_options(target, js, false, None)
            .await
    }

    /// Evaluate JavaScript inside a targeted iframe with optional Promise
    /// awaiting and optional wall-clock `timeout`.
    pub async fn frame_evaluate_with_options(
        &self,
        target: FrameTarget,
        js: &str,
        await_promise: bool,
        timeout: Option<Duration>,
    ) -> Result<String, HostError> {
        if timeout == Some(Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than zero".into(),
            ));
        }
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameEvaluate {
                target,
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Query `document.querySelector(selector)?.textContent` inside a targeted iframe.
    pub async fn frame_query_text(
        &self,
        target: FrameTarget,
        selector: &str,
    ) -> Result<Option<String>, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameQueryText {
                target,
                selector: selector.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Click an element inside a targeted iframe on this tab's live page.
    pub async fn frame_click(
        &self,
        target: FrameTarget,
        opts: ClickOptions,
    ) -> Result<ClickResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameClick {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Type text into an element inside a targeted iframe on this tab's live page.
    pub async fn frame_type_text(
        &self,
        target: FrameTarget,
        opts: TypeOptions,
    ) -> Result<TypeResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameTypeText {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Scroll a targeted iframe's window or container element on this tab's live page.
    pub async fn frame_scroll(
        &self,
        target: FrameTarget,
        opts: ScrollOptions,
    ) -> Result<ScrollResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameScroll {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Wait for a selector, JS predicate, and/or network idle inside a targeted iframe.
    pub async fn frame_wait_for(
        &self,
        target: FrameTarget,
        opts: WaitForOptions,
    ) -> Result<WaitForResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameWaitFor {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Hover an element inside a targeted iframe on this tab's live page.
    pub async fn frame_hover(
        &self,
        target: FrameTarget,
        opts: HoverOptions,
    ) -> Result<HoverResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameHover {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Press a key or shortcut chord inside a targeted iframe on this tab's live page.
    pub async fn frame_press(
        &self,
        target: FrameTarget,
        opts: PressOptions,
    ) -> Result<PressResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FramePress {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Select `<option>`(s) inside a `<select>` in a targeted iframe on this tab's live page.
    pub async fn frame_select_option(
        &self,
        target: FrameTarget,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameSelectOption {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` inside a targeted iframe on this tab's live page.
    pub async fn frame_set_input_files(
        &self,
        target: FrameTarget,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::FrameSetInputFiles {
                target,
                opts,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Return the serialized HTML content of this tab's live page.
    pub async fn content(&self) -> Result<String, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Content { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Query `document.querySelector(selector)?.textContent` on this tab's live page.
    pub async fn query_text(&self, selector: &str) -> Result<Option<String>, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::QueryText {
                selector: selector.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Capture a [`PageSnapshot`] of this tab's currently loaded page without
    /// re-navigating.
    pub async fn snapshot(&self) -> Result<PageSnapshot, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Snapshot { reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Synchronize JS-visible (`!http_only`) cookies from the shared HTTP
    /// client into this tab's live `document.cookie` mirror (no-op if no page
    /// is loaded yet).
    pub(super) async fn sync_js_cookies(&self) {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(TabCmd::SyncJsCookies { reply }).is_ok() {
            let _ = rx.await;
        }
    }

    /// Capture a live debug [`DiagnosticsSnapshot`] from this tab's active page.
    #[cfg(feature = "debug")]
    pub async fn diagnostics(
        &self,
        max_layout_boxes: usize,
    ) -> Result<DiagnosticsSnapshot, HostError> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(TabCmd::Diagnostics {
                max_layout_boxes,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.await.map_err(|_| HostError::Disconnected)?
    }

    /// Non-blocking shutdown signal (used during parallel multi-tab teardown
    /// and JS-triggered `window.close()`).
    pub(super) fn signal_shutdown(&self) {
        self.shutdown.signal();
        let _ = self.inbox.mark_closed();
        let _ = self.tx.send(TabCmd::Shutdown);
    }

    /// Signal this tab's V8 thread to abort any in-flight work and join its OS
    /// thread asynchronously without blocking a Tokio worker thread.
    pub(super) async fn shutdown_and_join(&self) {
        self.signal_shutdown();
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = handle.join();
            })
            .await;
        }
    }
}

impl Drop for TabHandle {
    fn drop(&mut self) {
        self.signal_shutdown();
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(handle) = handle
            && handle.thread().id() != std::thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

pub(super) fn validate_spa_wait_options(opts: &SpaWaitOptions) -> Result<(), HostError> {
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
