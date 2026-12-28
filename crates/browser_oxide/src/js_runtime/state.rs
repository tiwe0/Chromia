use crate::dom::Dom;
use crate::layout::{LayoutEngine, Viewport};
use std::collections::HashMap;
#[cfg(feature = "debug")]
use std::collections::VecDeque;
use std::sync::Arc;

/// Maximum number of retained console messages per page when the `debug`
/// feature is enabled (FIFO eviction keeps memory strictly bounded).
#[cfg(feature = "debug")]
pub const MAX_CONSOLE_HISTORY: usize = 500;

/// Maximum number of retained Rust-captured script errors per page when the
/// `debug` feature is enabled.
#[cfg(feature = "debug")]
pub const MAX_SCRIPT_ERROR_HISTORY: usize = 200;

/// Shared state stored in deno_core's OpState, accessible by all ops.
pub struct DomState {
    pub dom: Dom,
    pub layout_engine: LayoutEngine,
    pub base_url: Option<url::Url>,
    /// Console output capture
    pub console_output: Vec<ConsoleMessage>,
    /// Bounded retained console log ring buffer across page load and
    /// `evaluate()` calls (enabled only with `--features debug`).
    #[cfg(feature = "debug")]
    pub console_history: VecDeque<ConsoleMessage>,
    /// Bounded retained top-level script execution errors captured by Rust
    /// (enabled only with `--features debug`).
    #[cfg(feature = "debug")]
    pub script_error_history: VecDeque<String>,
    /// localStorage / sessionStorage (in-memory)
    pub storage: HashMap<String, HashMap<String, String>>,
    /// CSS from `<style>` blocks, used by getComputedStyle
    pub stylesheets: Vec<String>,
    /// Parsed and simplified CSS rules for fast lookup
    pub cached_rules: Vec<CachedRule>,
    pub stealth_profile: Option<crate::stealth::StealthProfile>,
    /// Active Content Security Policy. Built from the response
    /// `Content-Security-Policy` header(s) plus any
    /// `<meta http-equiv="Content-Security-Policy">` tags found in the
    /// parsed HTML. None means no policy applies (e.g. about:blank,
    /// from_html with no header). The policy applies to ALL fetches —
    /// `<script src>`, `op_fetch`, `op_net_fetch_sync`, iframes — until
    /// the next top-level navigation.
    pub csp_policy: Option<Arc<crate::net::csp::PolicySet>>,
    /// Origin used to resolve `'self'` in CSP source matching. Equals
    /// the document's origin (scheme + host + port of the navigated
    /// URL). None for opaque/about:blank documents — those bypass CSP.
    pub csp_origin: Option<url::Url>,
    /// Resource timings for performance.getEntriesByType('resource')
    pub resource_timings: Vec<crate::net::TimingStats>,
}

#[derive(Debug, Clone)]
pub struct CachedRule {
    pub selector_str: String,
    pub selectors: crate::css_selectors::SelectorList,
    pub declarations: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ConsoleMessage {
    pub level: ConsoleLevel,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleLevel {
    Log,
    Warn,
    Error,
    Info,
    Debug,
}

impl DomState {
    pub fn new(dom: Dom) -> Self {
        let mut storage = HashMap::new();
        storage.insert("local".to_string(), HashMap::new());
        storage.insert("session".to_string(), HashMap::new());
        Self {
            dom,
            layout_engine: LayoutEngine::new(Viewport::new(1920.0, 1080.0)),
            base_url: None,
            console_output: Vec::new(),
            #[cfg(feature = "debug")]
            console_history: VecDeque::new(),
            #[cfg(feature = "debug")]
            script_error_history: VecDeque::new(),
            storage,
            stylesheets: Vec::new(),
            cached_rules: Vec::new(),
            stealth_profile: None,
            csp_policy: None,
            csp_origin: None,
            resource_timings: Vec::new(),
        }
    }

    pub fn update_cached_rules(&mut self) {
        use crate::js_runtime::utils::tokens_to_string;
        self.cached_rules.clear();
        for css_text in &self.stylesheets {
            let (stylesheet, _errors) = crate::css_parser::parse_stylesheet(css_text);
            for rule in &stylesheet.rules {
                if let crate::css_parser::ast::Rule::Qualified(qr) = rule {
                    let selector_str = tokens_to_string(&qr.prelude);
                    if selector_str.is_empty() {
                        continue;
                    }
                    let mut declarations = HashMap::new();
                    for d in &qr.declarations {
                        declarations.insert(
                            d.name.to_string(),
                            tokens_to_string(&d.value).trim().to_string(),
                        );
                    }
                    let selectors = crate::css_selectors::parse_selector_list(&selector_str)
                        .unwrap_or_default();
                    self.cached_rules.push(CachedRule {
                        selector_str,
                        selectors,
                        declarations,
                    });
                }
            }
        }
    }

    pub fn with_base_url(mut self, url: url::Url) -> Self {
        self.base_url = Some(url);
        self
    }

    /// Return a clone of the `localStorage` entries currently held in this DOM state.
    pub fn local_storage(&self) -> HashMap<String, String> {
        self.storage.get("local").cloned().unwrap_or_default()
    }

    /// Replace the `localStorage` entries in this DOM state.
    pub fn set_local_storage(&mut self, entries: HashMap<String, String>) {
        self.storage.insert("local".to_string(), entries);
    }

    /// Replace the entire storage map while guaranteeing both `"local"` and
    /// `"session"` buckets exist.
    pub fn set_storage(&mut self, mut storage: HashMap<String, HashMap<String, String>>) {
        storage.entry("local".to_string()).or_default();
        storage.entry("session".to_string()).or_default();
        self.storage = storage;
    }

    /// Drain pending `console_output` messages. When the `debug` feature is
    /// enabled, drained entries are also appended to the bounded
    /// `console_history` ring buffer (`MAX_CONSOLE_HISTORY`) so
    /// diagnostics retain logs emitted during page load and `evaluate()`.
    pub fn take_console_output(&mut self) -> Vec<ConsoleMessage> {
        let drained = std::mem::take(&mut self.console_output);
        #[cfg(feature = "debug")]
        self.append_console_history(&drained);
        drained
    }

    /// Append a slice of console messages into the bounded debug history,
    /// evicting oldest entries once [`MAX_CONSOLE_HISTORY`] is reached.
    #[cfg(feature = "debug")]
    fn append_console_history(&mut self, messages: &[ConsoleMessage]) {
        let skip = messages.len().saturating_sub(MAX_CONSOLE_HISTORY);
        for msg in &messages[skip..] {
            if self.console_history.len() >= MAX_CONSOLE_HISTORY {
                self.console_history.pop_front();
            }
            self.console_history.push_back(msg.clone());
        }
    }

    /// Flush any pending `console_output` into [`Self::console_history`] and
    /// return a non-destructive clone of all retained console messages.
    #[cfg(feature = "debug")]
    pub fn snapshot_console_history(&mut self) -> Vec<ConsoleMessage> {
        let _ = self.take_console_output();
        self.console_history.iter().cloned().collect()
    }

    /// Record a top-level script execution error in the bounded debug error
    /// history (`MAX_SCRIPT_ERROR_HISTORY`).
    #[cfg(feature = "debug")]
    pub fn push_script_error(&mut self, error: String) {
        if self.script_error_history.len() >= MAX_SCRIPT_ERROR_HISTORY {
            self.script_error_history.pop_front();
        }
        self.script_error_history.push_back(error);
    }

    /// Return a non-destructive clone of retained Rust-captured script errors.
    #[cfg(feature = "debug")]
    pub fn snapshot_script_errors(&self) -> Vec<String> {
        self.script_error_history.iter().cloned().collect()
    }

    /// Clear retained debug console and script-error buffers (called during
    /// warm-reuse page resets so prior page telemetry never leaks).
    #[cfg(feature = "debug")]
    pub fn clear_debug_history(&mut self) {
        self.console_output.clear();
        self.console_history.clear();
        self.script_error_history.clear();
    }
}
