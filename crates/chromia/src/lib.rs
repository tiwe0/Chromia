//! Top-level headless browser API.
//!
//! Provides `Page` — parse HTML, execute JavaScript, extract content.

// --- merged engine modules ---
pub mod canvas;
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
pub mod profile_store;
pub mod protocol;
pub mod stealth;
pub mod tab_context;
pub mod workers;

pub mod challenge;
pub mod classify;
pub mod csp_collector;
mod dom_text;
pub mod iframe;
mod page;
#[cfg(feature = "debug")]
pub mod page_diagnostics;
pub mod page_eval;
pub mod page_interact;
mod page_persistence;
pub mod page_spa;
mod page_verdict;
pub mod parallel;
pub mod pool;
mod script_runner;
pub mod stylesheet_collector;

pub use challenge::{ChallengeKind, ChallengeSolver, SolveOutcome};
pub use classify::{EngineClass, engine_classify};
pub use page::{ChallengeVerdict, Page};
#[cfg(feature = "debug")]
pub use page_diagnostics::{
    ConsoleLogEntry, DiagnosticsSnapshot, DomStats, FetchLogEntry, LayoutBoxEntry,
    ViewportDiagnostics,
};
pub use page_eval::{DEFAULT_EVAL_TIMEOUT, is_eval_timeout_error};
pub use page_interact::{
    ClickOptions, ClickResult, DEFAULT_WAIT_FOR_TIMEOUT_MS, InteractError, MAX_INTERACT_TIMEOUT_MS,
    MAX_TYPE_TEXT_LEN, MouseButton, ScrollOptions, ScrollResult, TypeOptions, TypeResult,
    WaitForOptions, WaitForResult,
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
