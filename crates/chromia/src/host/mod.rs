//! `chromia_host` — a `Send + Sync` handle over the `!Send` engine.
//!
//! `crate::Page` and the V8 isolate it owns are per-thread (`!Send`), so they
//! can never cross a thread boundary. Language bindings (Python, MCP, any FFI)
//! still need a *movable, shareable* handle they can call from an arbitrary
//! caller thread. This crate is that bridge: it owns one dedicated OS thread
//! running a current-thread tokio runtime + `LocalSet`, keeps the live `Page`
//! there, and marshals requests/results across channels. The `Page` never
//! moves; only `Send` snapshots cross back.
//!
//! ```no_run
//! let engine = chromia::host::EngineHandle::spawn();
//! let snap = engine.navigate("https://example.com",
//!                            chromia::stealth::presets::chrome_160_macos(), 5).unwrap();
//! println!("{} ({} bytes, {})", snap.title, snap.html.len(), snap.verdict);
//! let ua = engine.evaluate("navigator.userAgent").unwrap();
//! ```

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use serde::{Deserialize, Serialize};

use crate::net::proxy::redact_raw_proxy_url;
use crate::page_persistence::BeforeCommitHook;

mod frames;
mod locator;
pub mod manager;

pub use crate::net::{
    ApiHeaderMode, ApiRequestError, ApiRequestOptions, ApiResponse, BandwidthMeter,
    BandwidthSnapshot, CaptureError, CaptureQuery, CaptureRule, CapturedDownload, CapturedExchange,
    CapturedWsFrame, DEFAULT_API_REQUEST_TIMEOUT_MS, DEFAULT_CAPTURE_MAX_BODY_BYTES,
    DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES, DEFAULT_WAIT_FOR_DOWNLOAD_TIMEOUT_MS,
    DEFAULT_WAIT_FOR_RESPONSE_TIMEOUT_MS, DEFAULT_WAIT_FOR_WS_FRAME_TIMEOUT_MS,
    DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES, DownloadInput, DownloadInterceptor, DownloadQuery,
    HARD_MAX_CAPTURE_BODY_BYTES, HARD_MAX_WS_CAPTURE_PAYLOAD_BYTES, MAX_API_REDIRECTS,
    MAX_API_REQUEST_BODY_BYTES, MAX_API_REQUEST_TIMEOUT_MS, MAX_API_RESPONSE_BODY_BYTES,
    MAX_CAPTURE_ENTRIES, MAX_CAPTURE_RULES, MAX_CAPTURE_TOTAL_BYTES, MAX_DOWNLOAD_FILE_BYTES,
    MAX_DOWNLOAD_TOTAL_BYTES, MAX_DOWNLOADS, MAX_MOCK_BODY_BYTES, MAX_MOCK_RULES,
    MAX_POLICY_PATTERNS, MAX_SUBRESOURCE_CACHE_ENTRIES, MAX_SUBRESOURCE_CACHE_ENTRY_BYTES,
    MAX_URL_PATTERN_LEN, MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS, MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS,
    MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS, MAX_WS_CAPTURE_ENTRIES, MAX_WS_CAPTURE_RULES,
    MAX_WS_CAPTURE_TOTAL_BYTES, MockPayload, MockResponseRule, NetworkInterceptor, NetworkPolicy,
    NetworkRulesConfig, PolicyDecision, PolicyError, ResourceType, SubresourceCache,
    SubresourceCacheStats, UrlPattern, WaitForDownloadOptions, WaitForResponseOptions,
    WaitForWsFrameOptions, WsCaptureQuery, WsCaptureRule, WsDirection, WsDirectionFilter, WsOpcode,
    infer_resource_type, is_download_response, parse_content_disposition_filename,
    resolve_suggested_filename, sanitize_download_filename,
};
#[cfg(feature = "debug")]
pub use crate::page_diagnostics::DiagnosticsSnapshot;
pub use crate::page_extract::{
    ExtractError, ExtractField, ExtractFieldKind, ExtractResult, ExtractSpec, MAX_EXTRACT_DEPTH,
    MAX_EXTRACT_FIELDS, MAX_EXTRACT_ITEMS,
};
pub use crate::page_files::{
    DecodedInputFile, InputFilePayload, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_FILES,
    MAX_UPLOAD_TOTAL_BYTES, SetInputFilesOptions, SetInputFilesResult, infer_mime_from_filename,
    sanitize_upload_filename,
};
pub use crate::page_frames::{FrameError, FrameInfo, FrameRect, FrameTarget};
pub use crate::page_interact::{
    ClickOptions, ClickResult, DEFAULT_WAIT_FOR_TIMEOUT_MS, HoverOptions, HoverResult,
    InteractError, KeyModifier, MAX_INTERACT_TIMEOUT_MS, MAX_PRESS_REPEAT, MAX_TYPE_TEXT_LEN,
    MouseButton, PressOptions, PressResult, ScrollOptions, ScrollResult, SelectOptionOptions,
    SelectOptionResult, TypeOptions, TypeResult, WaitForOptions, WaitForResult,
};
pub use crate::page_locator::{
    BoundingBox, ElementHandle, ElementInfo, LocatorClickOptions, LocatorError,
    LocatorHoverOptions, LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorStep,
    LocatorTypeOptions, LocatorWaitOptions, LocatorWaitState, MAX_LOCATOR_STEPS,
    ScrollIntoViewResult,
};
pub use crate::page_spa::SpaWaitOptions;
pub use crate::stealth::{self, StealthProfile};
pub use manager::{
    CreateInstanceRequest, CreateTabRequest, InstanceHandle, InstanceInfo, InstanceManager,
    TabHandle, TabInfo, V8_THREAD_STACK_SIZE,
};

/// A `Send` snapshot of a rendered page (the `Page` itself stays on the engine
/// thread).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageSnapshot {
    pub url: String,
    pub title: String,
    pub html: String,
    pub text: String,
    /// Honest outcome tag: `pass`, `thin-shell`, `render-incomplete`,
    /// `edge-block`, `sensor-fail`, `challenge-incomplete`.
    pub verdict: String,
    /// Whether `verdict` is one of the challenge classes.
    pub is_challenge: bool,
}

/// Errors surfaced across the channel boundary (all `Send`).
#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("engine thread is no longer running")]
    Disconnected,
    #[error("no current page — call navigate() first")]
    NoPage,
    #[error("engine error: {0}")]
    Engine(String),
    #[error("instance not found: {0}")]
    InstanceNotFound(String),
    #[error("instance already exists: {0}")]
    InstanceAlreadyExists(String),
    #[error("max concurrent instances reached ({0})")]
    MaxInstancesReached(usize),
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("proxy error: {0}")]
    Proxy(String),
    #[error("geo probe error: {0}")]
    GeoProbe(String),
    #[error("profile not found: {0}")]
    ProfileNotFound(String),
    #[error("profile is already in use by an active or launching instance: {0}")]
    ProfileInUse(String),
    #[error("profile store error: {0}")]
    ProfileStore(String),
    #[error("instance is not bound to a persisted profile")]
    NoProfileBound,
    #[error("{0}")]
    Timeout(String),
    #[error("{0}")]
    EvaluateTimeout(String),
    #[error("{0}")]
    ElementNotFound(String),
    #[error("{0}")]
    FrameNotFound(String),
    #[error("{0}")]
    WaitTimeout(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("tab not found: {0}")]
    TabNotFound(String),
    #[error("max concurrent tabs reached ({0})")]
    TooManyTabs(usize),
    #[error("{0}")]
    Locator(#[from] LocatorError),
    #[error("{0}")]
    Extract(#[from] ExtractError),
}

impl From<InteractError> for HostError {
    fn from(err: InteractError) -> Self {
        match err {
            InteractError::InvalidOptions(msg) => Self::InvalidConfig(msg),
            InteractError::ElementNotFound(msg) => Self::ElementNotFound(msg),
            InteractError::WaitTimeout(msg) => Self::WaitTimeout(msg),
            InteractError::Engine(msg) => Self::Engine(msg),
        }
    }
}

impl From<FrameError> for HostError {
    fn from(err: FrameError) -> Self {
        match err {
            FrameError::InvalidTarget(msg) | FrameError::InvalidOptions(msg) => {
                Self::InvalidConfig(msg)
            }
            FrameError::FrameNotFound(msg) => Self::FrameNotFound(msg),
            FrameError::ElementNotFound(msg) => Self::ElementNotFound(msg),
            FrameError::WaitTimeout(msg) => Self::WaitTimeout(msg),
            FrameError::EvaluateTimeout(msg) => Self::EvaluateTimeout(msg),
            FrameError::Engine(msg) => Self::Engine(msg),
        }
    }
}

impl From<PolicyError> for HostError {
    fn from(err: PolicyError) -> Self {
        Self::InvalidConfig(err.to_string())
    }
}

impl From<CaptureError> for HostError {
    fn from(err: CaptureError) -> Self {
        match err {
            CaptureError::InvalidConfig(msg) => Self::InvalidConfig(msg),
            CaptureError::WaitTimeout(msg) => Self::WaitTimeout(msg),
        }
    }
}

impl From<ApiRequestError> for HostError {
    fn from(err: ApiRequestError) -> Self {
        match err {
            ApiRequestError::InvalidRequest(msg) => Self::InvalidConfig(msg),
            ApiRequestError::Blocked(msg) | ApiRequestError::Network(msg) => Self::Engine(msg),
            ApiRequestError::Timeout(msg) => Self::Timeout(msg),
        }
    }
}

enum Cmd {
    Navigate {
        url: String,
        profile: Box<StealthProfile>,
        max_iter: u8,
        reply: Sender<Result<PageSnapshot, HostError>>,
    },
    Evaluate {
        js: String,
        await_promise: bool,
        timeout: Option<std::time::Duration>,
        reply: Sender<Result<String, HostError>>,
    },
    EvaluateJson {
        js: String,
        await_promise: bool,
        timeout: Option<std::time::Duration>,
        reply: Sender<Result<serde_json::Value, HostError>>,
    },
    QueryText {
        selector: String,
        reply: Sender<Result<Option<String>, HostError>>,
    },
    Click {
        opts: ClickOptions,
        reply: Sender<Result<ClickResult, HostError>>,
    },
    TypeText {
        opts: TypeOptions,
        reply: Sender<Result<TypeResult, HostError>>,
    },
    Scroll {
        opts: ScrollOptions,
        reply: Sender<Result<ScrollResult, HostError>>,
    },
    WaitFor {
        opts: WaitForOptions,
        reply: Sender<Result<WaitForResult, HostError>>,
    },
    Hover {
        opts: HoverOptions,
        reply: Sender<Result<HoverResult, HostError>>,
    },
    Press {
        opts: PressOptions,
        reply: Sender<Result<PressResult, HostError>>,
    },
    SelectOption {
        opts: SelectOptionOptions,
        reply: Sender<Result<SelectOptionResult, HostError>>,
    },
    SetInputFiles {
        opts: SetInputFilesOptions,
        reply: Sender<Result<SetInputFilesResult, HostError>>,
    },
    ListFrames {
        reply: Sender<Result<Vec<FrameInfo>, HostError>>,
    },
    FrameEvaluate {
        target: FrameTarget,
        js: String,
        await_promise: bool,
        timeout: Option<std::time::Duration>,
        reply: Sender<Result<String, HostError>>,
    },
    FrameQueryText {
        target: FrameTarget,
        selector: String,
        reply: Sender<Result<Option<String>, HostError>>,
    },
    FrameClick {
        target: FrameTarget,
        opts: ClickOptions,
        reply: Sender<Result<ClickResult, HostError>>,
    },
    FrameTypeText {
        target: FrameTarget,
        opts: TypeOptions,
        reply: Sender<Result<TypeResult, HostError>>,
    },
    FrameScroll {
        target: FrameTarget,
        opts: ScrollOptions,
        reply: Sender<Result<ScrollResult, HostError>>,
    },
    FrameWaitFor {
        target: FrameTarget,
        opts: WaitForOptions,
        reply: Sender<Result<WaitForResult, HostError>>,
    },
    FrameHover {
        target: FrameTarget,
        opts: HoverOptions,
        reply: Sender<Result<HoverResult, HostError>>,
    },
    FramePress {
        target: FrameTarget,
        opts: PressOptions,
        reply: Sender<Result<PressResult, HostError>>,
    },
    FrameSelectOption {
        target: FrameTarget,
        opts: SelectOptionOptions,
        reply: Sender<Result<SelectOptionResult, HostError>>,
    },
    FrameSetInputFiles {
        target: FrameTarget,
        opts: SetInputFilesOptions,
        reply: Sender<Result<SetInputFilesResult, HostError>>,
    },
    Locator(locator::EngineLocatorCmd),
    Extract {
        spec: ExtractSpec,
        reply: Sender<Result<ExtractResult, HostError>>,
    },
    Shutdown,
}

/// A movable, cloneable* handle to the engine thread.
///
/// \*Clone the inner `Sender` if you need multiple producers; the bundled
/// thread join lives on the original handle and runs on `Drop`.
pub struct EngineHandle {
    // `Mutex` makes the handle `Sync` (a bare `mpsc::Sender` is `!Sync`), so it
    // can sit behind an `Arc` shared by the Python `Browser`/`Page` objects and
    // be borrowed across `Python::allow_threads`.
    tx: Mutex<Sender<Cmd>>,
    thread: Option<JoinHandle<()>>,
}

impl EngineHandle {
    /// Spawn the dedicated engine thread and return a handle to it.
    pub fn spawn() -> Self {
        let (tx, rx) = channel::<Cmd>();
        let thread = std::thread::Builder::new()
            .name("chromia-engine".into())
            .stack_size(V8_THREAD_STACK_SIZE)
            .spawn(move || engine_loop(rx))
            .expect("failed to spawn chromia engine thread");
        EngineHandle {
            tx: Mutex::new(tx),
            thread: Some(thread),
        }
    }

    /// Navigate (cold path, humanized) and return a snapshot. Blocks the caller
    /// until the engine thread finishes the navigation.
    pub fn navigate(
        &self,
        url: &str,
        profile: StealthProfile,
        max_iter: u8,
    ) -> Result<PageSnapshot, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Navigate {
                url: url.to_string(),
                profile: Box::new(profile),
                max_iter,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JS against the page from the most recent `navigate`.
    pub fn evaluate(&self, js: &str) -> Result<String, HostError> {
        self.evaluate_with_options(js, false, None)
    }

    /// Evaluate JS with optional Promise awaiting and timeout against the
    /// current page.
    pub fn evaluate_with_options(
        &self,
        js: &str,
        await_promise: bool,
        timeout: Option<std::time::Duration>,
    ) -> Result<String, HostError> {
        if timeout == Some(std::time::Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than 0".to_string(),
            ));
        }
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Evaluate {
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Evaluate JS against the current page and serialize the result natively
    /// in V8 C++ (`v8::json::stringify`) into [`serde_json::Value`].
    pub fn evaluate_json(&self, js: &str) -> Result<serde_json::Value, HostError> {
        self.evaluate_json_with_options(js, false, None)
    }

    /// Evaluate JS with optional Promise awaiting and timeout against the
    /// current page, serializing the completion value natively in V8 C++
    /// (`v8::json::stringify`).
    pub fn evaluate_json_with_options(
        &self,
        js: &str,
        await_promise: bool,
        timeout: Option<std::time::Duration>,
    ) -> Result<serde_json::Value, HostError> {
        if timeout == Some(std::time::Duration::ZERO) {
            return Err(HostError::InvalidConfig(
                "evaluate timeout must be greater than 0".to_string(),
            ));
        }
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::EvaluateJson {
                js: js.to_string(),
                await_promise,
                timeout,
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// `querySelector(selector)?.textContent` against the current page.
    pub fn query_text(&self, selector: &str) -> Result<Option<String>, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::QueryText {
                selector: selector.to_string(),
                reply,
            })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Click an element on the current page via the native Rust Σ-Λ driver.
    pub fn click(&self, opts: ClickOptions) -> Result<ClickResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Click { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Type text into an element on the current page via the native Rust Σ-Λ driver.
    pub fn type_text(&self, opts: TypeOptions) -> Result<TypeResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::TypeText { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Scroll the window or a container element on the current page.
    pub fn scroll(&self, opts: ScrollOptions) -> Result<ScrollResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Scroll { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Wait for a CSS selector, JS predicate, or network idle on the current page.
    pub fn wait_for(&self, opts: WaitForOptions) -> Result<WaitForResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::WaitFor { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Hover over an element on the current page via the native Rust Σ-Λ driver.
    pub fn hover(&self, opts: HoverOptions) -> Result<HoverResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Hover { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Press a key or shortcut chord on the current page.
    pub fn press(&self, opts: PressOptions) -> Result<PressResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::Press { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Select one or more `<option>` elements inside a `<select>` on the current page.
    pub fn select_option(
        &self,
        opts: SelectOptionOptions,
    ) -> Result<SelectOptionResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::SelectOption { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }

    /// Inject native WebIDL `File` / `FileList` objects into an
    /// `<input type="file">` matching `opts.selector` on the current page.
    pub fn set_input_files(
        &self,
        opts: SetInputFilesOptions,
    ) -> Result<SetInputFilesResult, HostError> {
        let (reply, rx) = channel();
        self.tx
            .lock()
            .map_err(|_| HostError::Disconnected)?
            .send(Cmd::SetInputFiles { opts, reply })
            .map_err(|_| HostError::Disconnected)?;
        rx.recv().map_err(|_| HostError::Disconnected)?
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.send(Cmd::Shutdown);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Close a page whose scripts were stopped as they used up their memory: it is
/// of no use, and the memory is missing elsewhere.
fn close_without_memory(current: &mut Option<crate::Page>) -> bool {
    let Some(page) = current.as_mut() else {
        return false;
    };
    let Some(reason) = page.memory_error() else {
        return false;
    };
    tracing::warn!(url = %redact_raw_proxy_url(page.url()), %reason, "page closed");
    *current = None;
    true
}

/// The engine thread's main loop. Owns the live `Page` and a current-thread
/// runtime + `LocalSet` (required because the engine spawns `!Send` tasks).
fn engine_loop(rx: Receiver<Cmd>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to build engine runtime");
    let local = tokio::task::LocalSet::new();

    local.block_on(
        &rt,
        Box::pin(async move {
            let mut current: Option<crate::Page> = None;

            // Blocking recv() between commands is fine: this thread does nothing
            // else, and during a navigate `.await` the LocalSet drives the engine's
            // own tasks. Commands are processed strictly one at a time.
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    Cmd::Shutdown => {
                        drop(current.take());
                        break;
                    }
                    Cmd::Navigate {
                        url,
                        profile,
                        max_iter,
                        reply,
                    } => {
                        // Move any previously loaded `Page` into a pre-commit
                        // holder instead of overwriting `current` after the new
                        // `Page` is constructed: V8 requires `OwnedIsolate`s on
                        // the same OS thread to drop in strict LIFO order.
                        // `before_commit` drops `prev` strictly right before V8
                        // creates the new isolate, while pre-commit failures
                        // leave `prev` intact so it can be restored into
                        // `current`.
                        let pending_prev: Rc<RefCell<Option<crate::Page>>> =
                            Rc::new(RefCell::new(current.take()));
                        let prev_for_commit = Rc::clone(&pending_prev);
                        let before_commit: BeforeCommitHook =
                            Rc::new(RefCell::new(Some(Box::new(move || {
                                if let Some(prev) = prev_for_commit.borrow_mut().take() {
                                    drop(prev);
                                }
                            }))));

                        let res = match Box::pin(crate::Page::navigate_with_before_commit(
                            &url,
                            *profile,
                            max_iter,
                            before_commit,
                        ))
                        .await
                        {
                            Ok(mut page) => {
                                debug_assert!(
                                    pending_prev.borrow().is_none(),
                                    "before_commit must drop prior Page before creating a new V8 isolate"
                                );
                                let verdict = page.challenge_verdict();
                                let snap = PageSnapshot {
                                    url: page.url().to_string(),
                                    title: page.title(),
                                    html: page.content(),
                                    text: page.text_content(),
                                    verdict: verdict.as_str().to_string(),
                                    is_challenge: verdict.is_challenge(),
                                };
                                current = Some(page);
                                Ok(snap)
                            }
                            Err(e) => {
                                // Pre-commit failure: restore the prior Page intact.
                                // Post-commit failure: `before_commit` already dropped it.
                                current = pending_prev.borrow_mut().take();
                                Err(HostError::Engine(e.to_string()))
                            }
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::Evaluate {
                        js,
                        await_promise,
                        timeout,
                        reply,
                    } => {
                        let res = match current.as_mut() {
                            Some(p) if !await_promise && timeout.is_none() => p
                                .evaluate(&js)
                                .map_err(|e| HostError::Engine(e.to_string())),
                            Some(p) => {
                                let eval_timeout = timeout.unwrap_or(crate::DEFAULT_EVAL_TIMEOUT);
                                p.evaluate_with_options(&js, await_promise, eval_timeout)
                                    .await
                                    .map_err(|e| {
                                        let msg = e.to_string();
                                        if crate::is_eval_timeout_error(&msg) {
                                            HostError::EvaluateTimeout(msg)
                                        } else {
                                            HostError::Engine(msg)
                                        }
                                    })
                            }
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::EvaluateJson {
                        js,
                        await_promise,
                        timeout,
                        reply,
                    } => {
                        let res = match current.as_mut() {
                            Some(p) if !await_promise && timeout.is_none() => {
                                p.evaluate_json(&js).map_err(HostError::Engine)
                            }
                            Some(p) => p
                                .evaluate_json_with_options(&js, await_promise, timeout)
                                .await
                                .map_err(|msg| {
                                    if crate::is_eval_timeout_error(&msg) {
                                        HostError::EvaluateTimeout(msg)
                                    } else {
                                        HostError::Engine(msg)
                                    }
                                }),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::QueryText { selector, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => Ok(p.text_of(&selector)),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::Click { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.click(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::TypeText { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.type_text(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::Scroll { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.scroll(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::WaitFor { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.wait_for(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::Hover { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.hover(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::Press { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.press(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::SelectOption { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.select_option(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    Cmd::SetInputFiles { opts, reply } => {
                        let res = match current.as_mut() {
                            Some(p) => p.set_input_files(&opts).await.map_err(HostError::from),
                            None => Err(HostError::NoPage),
                        };
                        let _ = reply.send(res);
                    }
                    cmd @ (Cmd::ListFrames { .. }
                    | Cmd::FrameEvaluate { .. }
                    | Cmd::FrameQueryText { .. }
                    | Cmd::FrameClick { .. }
                    | Cmd::FrameTypeText { .. }
                    | Cmd::FrameScroll { .. }
                    | Cmd::FrameWaitFor { .. }
                    | Cmd::FrameHover { .. }
                    | Cmd::FramePress { .. }
                    | Cmd::FrameSelectOption { .. }
                    | Cmd::FrameSetInputFiles { .. }) => {
                        frames::handle_engine_frame_cmd(&mut current, cmd).await;
                    }
                    Cmd::Locator(lcmd) => {
                        locator::handle_engine_locator_cmd(&mut current, lcmd).await;
                    }
                    Cmd::Extract { spec, reply } => {
                        locator::handle_engine_extract_cmd(&mut current, spec, reply).await;
                    }
                }
                close_without_memory(&mut current);
            }
            drop(current.take());
        }),
    );
}
