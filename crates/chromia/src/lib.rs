//! Top-level headless browser API.
//!
//! Provides `Page` — parse HTML, execute JavaScript, extract content.

// --- merged engine modules ---
pub mod canvas;
pub mod cdp;
pub mod css_cascade;
pub mod css_parser;
pub mod css_selectors;
pub mod css_values;
pub mod dom;
pub mod event_loop;
pub mod host;
pub mod html_parser;
pub mod js_runtime;
pub mod layout;
pub mod net;
pub(crate) mod perf_profile;
pub(crate) mod perf_profile_cpu;
pub mod profile_store;
pub mod protocol;
pub mod stealth;
pub mod tab_context;
pub(crate) mod view;
pub mod workers;

pub mod challenge;
pub mod classify;
pub mod csp_collector;
mod dom_text;
pub mod iframe;
mod page;
mod page_build_helpers;
#[cfg(feature = "debug")]
pub mod page_diagnostics;
pub mod page_eval;
pub mod page_extract;
pub mod page_files;
mod page_follow;
pub mod page_frames;
mod page_frames_actions;
mod page_frames_advanced;
mod page_frames_eval;
mod page_frames_locator;
mod page_frames_tree;
pub mod page_interact;
pub mod page_interact_advanced;
pub mod page_locator;
mod page_look;
mod page_persistence;
mod page_restore;
pub mod page_spa;
mod page_verdict;
mod page_wait;
pub mod parallel;
pub mod pool;
mod script_runner;
pub mod stylesheet_collector;
mod v8_deadline;

pub use challenge::{ChallengeKind, ChallengeSolver, SolveOutcome};
pub use classify::{EngineClass, engine_classify};
pub use net::{
    ApiHeaderMode, ApiRequestError, ApiRequestOptions, ApiResponse, BandwidthMeter,
    BandwidthSnapshot, CaptureError, CaptureQuery, CaptureRule, CapturedDownload, CapturedExchange,
    CapturedWsFrame, CompiledPolicy, CompiledUrlPattern, DEFAULT_API_REQUEST_TIMEOUT_MS,
    DEFAULT_CAPTURE_MAX_BODY_BYTES, DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES,
    DEFAULT_WAIT_FOR_DOWNLOAD_TIMEOUT_MS, DEFAULT_WAIT_FOR_RESPONSE_TIMEOUT_MS,
    DEFAULT_WAIT_FOR_WS_FRAME_TIMEOUT_MS, DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES, DownloadInput,
    DownloadInterceptor, DownloadQuery, ExchangeInput, HARD_MAX_CAPTURE_BODY_BYTES,
    HARD_MAX_WS_CAPTURE_PAYLOAD_BYTES, MAX_API_REDIRECTS, MAX_API_REQUEST_BODY_BYTES,
    MAX_API_REQUEST_TIMEOUT_MS, MAX_API_RESPONSE_BODY_BYTES, MAX_CAPTURE_ENTRIES,
    MAX_CAPTURE_RULES, MAX_CAPTURE_TOTAL_BYTES, MAX_DOWNLOAD_FILE_BYTES, MAX_DOWNLOAD_TOTAL_BYTES,
    MAX_DOWNLOADS, MAX_MOCK_BODY_BYTES, MAX_MOCK_RULES, MAX_POLICY_PATTERNS,
    MAX_SUBRESOURCE_CACHE_ENTRIES, MAX_SUBRESOURCE_CACHE_ENTRY_BYTES, MAX_URL_PATTERN_LEN,
    MAX_WAIT_FOR_DOWNLOAD_TIMEOUT_MS, MAX_WAIT_FOR_RESPONSE_TIMEOUT_MS,
    MAX_WAIT_FOR_WS_FRAME_TIMEOUT_MS, MAX_WS_CAPTURE_ENTRIES, MAX_WS_CAPTURE_RULES,
    MAX_WS_CAPTURE_TOTAL_BYTES, MockPayload, MockResponseRule, NetworkInterceptor, NetworkPolicy,
    NetworkRulesConfig, PolicyDecision, PolicyError, ResourceType, SubresourceCache,
    SubresourceCacheStats, UrlPattern, WaitForDownloadOptions, WaitForResponseOptions,
    WaitForWsFrameOptions, WsCaptureQuery, WsCaptureRule, WsDirection, WsDirectionFilter,
    WsFrameInput, WsOpcode, infer_resource_type, is_download_response,
    parse_content_disposition_filename, resolve_suggested_filename, sanitize_download_filename,
};
pub use page::{ChallengeVerdict, Page};
#[cfg(feature = "debug")]
pub use page_diagnostics::{
    ConsoleLogEntry, DiagnosticsSnapshot, DomStats, FetchLogEntry, LayoutBoxEntry,
    ViewportDiagnostics,
};
pub use page_eval::{DEFAULT_EVAL_TIMEOUT, is_eval_timeout_error};
pub use page_extract::{
    ExtractError, ExtractField, ExtractFieldKind, ExtractResult, ExtractSpec, MAX_EXTRACT_DEPTH,
    MAX_EXTRACT_FIELDS, MAX_EXTRACT_ITEMS,
};
pub use page_files::{
    DecodedInputFile, InputFilePayload, MAX_UPLOAD_FILE_BYTES, MAX_UPLOAD_FILES,
    MAX_UPLOAD_TOTAL_BYTES, SetInputFilesOptions, SetInputFilesResult, infer_mime_from_filename,
    sanitize_upload_filename,
};
pub use page_frames::{FrameError, FrameInfo, FrameRect, FrameTarget};
pub use page_interact::{
    ClickOptions, ClickResult, DEFAULT_WAIT_FOR_TIMEOUT_MS, HoverOptions, HoverResult,
    InteractError, KeyModifier, MAX_INTERACT_TIMEOUT_MS, MAX_PRESS_REPEAT, MAX_TYPE_TEXT_LEN,
    MouseButton, PressOptions, PressResult, ScrollOptions, ScrollResult, SelectOptionOptions,
    SelectOptionResult, TypeOptions, TypeResult, WaitForOptions, WaitForResult,
};
pub use page_locator::{
    BoundingBox, ElementHandle, ElementInfo, LocatorClickOptions, LocatorError,
    LocatorHoverOptions, LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorStep,
    LocatorTypeOptions, LocatorWaitOptions, LocatorWaitState, MAX_LOCATOR_STEPS,
    ScrollIntoViewResult,
};
pub use page_spa::SpaWaitOptions;
pub use parallel::{NavigateResult, ParallelPager};
pub use pool::PagePool;
pub use profile_store::{
    FsProfileStore, PersistedCookie, PersistedState, ProfileBundle, ProfileConfig,
    ProfileStorageBackend, ProfileStoreError,
};
pub use tab_context::{
    CrossTabEvent, DEFAULT_MAX_TABS, NavigateTabOutcome, SharedBrowserContext, TabContextBinding,
    TabHostCallbacks, TabId, TabInbox, WindowOpenRequest,
};
