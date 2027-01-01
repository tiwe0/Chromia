use crate::css_parser::ast::{Block, ComponentValue, Rule};
use crate::css_parser::token::TokenKind;
use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::js_runtime::webidl::cssom::media_query::{MediaEnv, eval_media_query_with_env};
use crate::layout::{CompiledLayoutRuleIndex, LayoutEngine, Viewport};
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
    /// Where the first document comes from. Its `location` starts with it.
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
    /// Parsed and simplified CSS rules for fast lookup, once something has
    /// called `ensure_cached_rules`
    pub cached_rules: Vec<CachedRule>,
    /// Whether `cached_rules` are those of `stylesheets`.
    has_cached_rules: bool,
    /// Per-document cached CSS rules keyed by root `NodeData::Document` raw id:
    /// `root_doc_id -> (style_epoch, media_env_key, rules)`.
    /// Keeps main-document and iframe-document stylesheets strictly isolated.
    pub doc_rules_cache: HashMap<u32, (u64, u64, Vec<CachedRule>)>,
    /// Raw CSS input snapshot `(media_env_key, active_css_texts)` corresponding
    /// to `doc_rules_cache`, allowing `ensure_doc_rules` to skip re-parsing
    /// unchanged stylesheets when a `<style>` mutation leaves effective CSS
    /// unchanged.
    doc_rules_sources: HashMap<u32, (u64, Vec<String>)>,
    /// Pre-compiled layout selector/declaration index per root document
    /// `(rules_version, Arc<CompiledLayoutRuleIndex>)`, rebuilt only when
    /// `doc_rules_sources` changes.
    doc_layout_index: HashMap<u32, (u64, Arc<CompiledLayoutRuleIndex>)>,
    /// Monotonic version counter bumped whenever `doc_layout_index` is rebuilt.
    rules_version_seq: u64,
    /// Event-driven stylesheet epoch (starts at `1`), incremented ONLY when
    /// a `<style>` node, `<style>` attribute (`media`/`disabled`/`type`),
    /// `CSSStyleSheet`, or `adoptedStyleSheets` entry mutates. Allows
    /// `ensure_doc_rules` to return in O(1) with zero DOM walk on non-style
    /// DOM mutations.
    style_epoch: u64,
    /// Initial `<style>` element texts present in `NodeId::DOCUMENT` that are
    /// already represented in `self.stylesheets` (`node_id -> initial text`) so
    /// dynamically inserted/edited `<style>` elements layer cleanly on top
    /// without duplicating `self.stylesheets` — while callers that construct
    /// `BrowserJsRuntime::new(dom)` without pre-populating `self.stylesheets`
    /// still see all initial `<style>` elements.
    pub initial_style_nodes: HashMap<u32, String>,
    /// Tracks whether `initial_style_nodes` has been reconciled once against
    /// the initial `self.stylesheets` vector (so later `insertRule()` mutations
    /// on `self.stylesheets[i]` never misclassify an initial `<style>` node as
    /// a duplicate dynamic sheet).
    initial_styles_reconciled: bool,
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
    /// What was seen at the document when it had this version.
    pub(crate) last_look: Option<(u64, crate::page_look::Look)>,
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
            has_cached_rules: false,
            doc_rules_cache: HashMap::new(),
            doc_rules_sources: HashMap::new(),
            doc_layout_index: HashMap::new(),
            rules_version_seq: 0,
            style_epoch: 1,
            initial_style_nodes: HashMap::new(),
            initial_styles_reconciled: false,
            stealth_profile: None,
            csp_policy: None,
            csp_origin: None,
            resource_timings: Vec::new(),
            last_look: None,
        }
    }

    /// Reconcile initial `<style>` elements in `NodeId::DOCUMENT` against the
    /// initial `self.stylesheets` vector exactly once so only `<style>` nodes
    /// actually backed by `self.stylesheets` are deduplicated.
    fn reconcile_initial_style_nodes(&mut self) {
        if self.initial_styles_reconciled {
            return;
        }
        self.initial_styles_reconciled = true;
        if self.stylesheets.is_empty() {
            return;
        }
        let mut used = vec![false; self.stylesheets.len()];
        for (nid, _, css) in collect_doc_style_elements(&self.dom, NodeId::DOCUMENT) {
            if let Some(pos) = self
                .stylesheets
                .iter()
                .enumerate()
                .position(|(i, s)| !used[i] && s == &css)
            {
                used[pos] = true;
                self.initial_style_nodes.insert(nid.to_raw(), css);
            }
        }
    }

    /// Increment the event-driven stylesheet epoch so the next
    /// [`Self::ensure_doc_rules`] re-checks document `<style>` elements and
    /// `self.stylesheets`.
    pub(crate) fn bump_style_epoch(&mut self) {
        self.style_epoch = self.style_epoch.wrapping_add(1).max(1);
    }

    /// Return the current monotonic stylesheet epoch (starts at `1`).
    pub fn style_epoch(&self) -> u64 {
        self.style_epoch
    }

    /// Forget everything that was read from the style sheets. Nothing is parsed
    /// before something asks for it, as many pages are only read.
    pub fn stylesheets_changed(&mut self) {
        self.reconcile_initial_style_nodes();
        self.forget_cached_rules();
        self.bump_style_epoch();
        self.doc_rules_cache.clear();
        self.doc_rules_sources.clear();
        self.doc_layout_index.clear();
    }

    pub(crate) fn forget_cached_rules(&mut self) {
        self.cached_rules.clear();
        self.has_cached_rules = false;
    }

    /// Parse the style sheets into `cached_rules`, if that was not done yet.
    pub(crate) fn ensure_cached_rules(&mut self) {
        if self.has_cached_rules {
            return;
        }
        let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::InitUpdateCachedRules);
        self.has_cached_rules = true;
        self.cached_rules.clear();
        let media_env = MediaEnv::from_profile(self.stealth_profile.as_ref());
        for css_text in &self.stylesheets {
            parse_css_rules_into(css_text, &media_env, &mut self.cached_rules);
        }
    }

    /// Append a dynamically loaded stylesheet (e.g. `<link rel="stylesheet">`)
    /// to the main document, invalidating cached CSS rules and layout.
    pub(crate) fn add_stylesheet(&mut self, css: String) {
        let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DynStylesheetAdd);
        crate::perf_profile::record_op_bytes(
            crate::perf_profile::OpKind::DynStylesheetAdd,
            css.len() as u64,
        );
        self.stylesheets.push(css);
        self.stylesheets_changed();
        self.layout_engine.mark_dirty();
    }

    /// Collect dynamically inserted or JS-mutated `<style>` elements under
    /// `root_doc` (excluding unchanged initial `NodeId::DOCUMENT` `<style>`
    /// elements already present in `self.stylesheets`).
    pub(crate) fn dynamic_doc_style_elements(
        &self,
        root_doc: NodeId,
    ) -> Vec<(NodeId, Option<String>, String)> {
        let all = collect_doc_style_elements(&self.dom, root_doc);
        if root_doc != NodeId::DOCUMENT {
            return all;
        }
        all.into_iter()
            .filter(|(nid, _, css)| {
                self.initial_style_nodes
                    .get(&nid.to_raw())
                    .is_none_or(|orig| orig != css)
            })
            .collect()
    }

    /// Ensure `self.doc_rules_cache` holds up-to-date flattened CSS rules
    /// (including matching `@media` blocks and live `<style>` elements) scoped
    /// strictly to `root_doc`.
    pub(crate) fn ensure_doc_rules(&mut self, root_doc: NodeId, media_env: &MediaEnv) {
        let epoch = self.style_epoch;
        let media_sig = media_env.cache_key();
        let key = root_doc.to_raw();
        if let Some((cached_epoch, cached_sig, _)) = self.doc_rules_cache.get(&key)
            && *cached_epoch == epoch
            && *cached_sig == media_sig
        {
            crate::perf_profile::record_op_hit(crate::perf_profile::OpKind::EnsureDocRulesHit);
            return;
        }
        let dyn_styles = self.dynamic_doc_style_elements(root_doc);
        let mut active_sources: Vec<&str> = Vec::new();
        if root_doc == NodeId::DOCUMENT {
            for css_text in &self.stylesheets {
                active_sources.push(css_text.as_str());
            }
        }
        for (_, media_attr, css_text) in &dyn_styles {
            if let Some(m) = media_attr.as_deref()
                && !m.trim().is_empty()
                && !eval_media_query_with_env(media_env, m)
            {
                continue;
            }
            active_sources.push(css_text.as_str());
        }
        let sources_unchanged = self
            .doc_rules_sources
            .get(&key)
            .is_some_and(|(src_sig, prev)| {
                *src_sig == media_sig
                    && prev.len() == active_sources.len()
                    && prev
                        .iter()
                        .zip(active_sources.iter())
                        .all(|(a, b)| a.as_str() == *b)
            });
        if sources_unchanged && let Some(entry) = self.doc_rules_cache.get_mut(&key) {
            entry.0 = epoch;
            entry.1 = media_sig;
            return;
        }
        let mut rules = Vec::new();
        {
            let _hp =
                crate::perf_profile::scope(crate::perf_profile::OpKind::EnsureDocRulesParseCss);
            let mut css_bytes = 0u64;
            for css_text in &active_sources {
                css_bytes += css_text.len() as u64;
                parse_css_rules_into(css_text, media_env, &mut rules);
            }
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::EnsureDocRulesParseCss,
                css_bytes,
            );
        }
        let compiled_index = {
            let _hp =
                crate::perf_profile::scope(crate::perf_profile::OpKind::EnsureDocRulesCompileIdx);
            Arc::new(CompiledLayoutRuleIndex::from_cached_rules(&rules))
        };
        self.rules_version_seq = self.rules_version_seq.wrapping_add(1).max(1);
        let ver = self.rules_version_seq;
        let owned_sources: Vec<String> = active_sources.into_iter().map(str::to_string).collect();
        self.doc_rules_sources
            .insert(key, (media_sig, owned_sources));
        self.doc_layout_index.insert(key, (ver, compiled_index));
        self.doc_rules_cache.insert(key, (epoch, media_sig, rules));
    }

    /// Return the cached `(rules_version, Arc<CompiledLayoutRuleIndex>)` for
    /// `root_doc` (call after [`Self::ensure_doc_rules`]).
    pub(crate) fn layout_index_for(
        &self,
        root_doc: NodeId,
    ) -> Option<(u64, Arc<CompiledLayoutRuleIndex>)> {
        self.doc_layout_index
            .get(&root_doc.to_raw())
            .map(|(v, idx)| (*v, Arc::clone(idx)))
    }

    /// Return `true` if mutating attribute `attr_lower` (already ASCII-lowercased)
    /// could match any layout-affecting CSS selector in `root_doc`.
    ///
    /// Conservatively returns `true` when `root_doc`'s compiled index has not
    /// yet been built so early DOM mutations never miss layout invalidation.
    pub(crate) fn attr_affects_layout(&self, root_doc: NodeId, attr_lower: &str) -> bool {
        match self.doc_layout_index.get(&root_doc.to_raw()) {
            Some((_, idx)) => idx.references_attr(attr_lower),
            None => true,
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

const MAX_STYLE_WALK: usize = 200_000;
const MAX_CSS_RULE_DEPTH: usize = 16;

/// Walk up ancestors (crossing shadow boundaries via `ShadowRoot.host`) to
/// locate the owning `NodeData::Document` for `node_id`, if connected.
pub(crate) fn root_document_id(dom: &Dom, node_id: NodeId) -> Option<NodeId> {
    let mut cur = Some(node_id);
    let mut steps = 0usize;
    while let Some(nid) = cur {
        let node = dom.get(nid)?;
        if matches!(node.data, NodeData::Document) {
            return Some(nid);
        }
        cur = match &node.data {
            NodeData::ShadowRoot { host, .. } => Some(*host),
            _ => node.parent,
        };
        steps += 1;
        if steps > 10_000 {
            break;
        }
    }
    None
}

/// Collect all `<style>` elements under `root_doc` in tree order (skipping
/// inert `<template>` subtrees) as `(style_node_id, optional_media_attr, css_text)`.
pub(crate) fn collect_doc_style_elements(
    dom: &Dom,
    root_doc: NodeId,
) -> Vec<(NodeId, Option<String>, String)> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    if let Some(root) = dom.get(root_doc) {
        let mut child = root.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > MAX_STYLE_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element() {
            if el.name.local.eq_ignore_ascii_case("template") {
                continue;
            }
            if el.name.local.eq_ignore_ascii_case("style") {
                let media = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("media"))
                    .map(|a| a.value.clone());
                out.push((nid, media, dom.text_content(nid)));
                continue;
            }
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|c| c.prev_sibling);
        }
    }
    out
}

/// Serialize CSS `ComponentValue` slices while preserving `SimpleBlock`
/// delimiters (`(...)`, `[...]`, `{...}`) required by `@media` preludes and
/// attribute selectors.
fn component_values_to_css(values: &[ComponentValue<'_>]) -> String {
    let mut s = String::new();
    for v in values {
        match v {
            ComponentValue::Token(t) => match &t.kind {
                TokenKind::Ident(name) => s.push_str(name),
                TokenKind::String(val) => {
                    s.push('"');
                    s.push_str(val);
                    s.push('"');
                }
                TokenKind::Hash { value, .. } => {
                    s.push('#');
                    s.push_str(value);
                }
                TokenKind::Number { value, .. } => s.push_str(&value.to_string()),
                TokenKind::Percentage { value, .. } => {
                    s.push_str(&value.to_string());
                    s.push('%');
                }
                TokenKind::Dimension { value, unit, .. } => {
                    s.push_str(&value.to_string());
                    s.push_str(unit);
                }
                TokenKind::Whitespace => s.push(' '),
                TokenKind::Delim(c) => s.push(*c),
                TokenKind::Colon => s.push(':'),
                TokenKind::Semicolon => s.push(';'),
                TokenKind::Comma => s.push(','),
                TokenKind::OpenParen => s.push('('),
                TokenKind::CloseParen => s.push(')'),
                TokenKind::OpenSquare => s.push('['),
                TokenKind::CloseSquare => s.push(']'),
                TokenKind::Function(name) => {
                    s.push_str(name);
                    s.push('(');
                }
                _ => {}
            },
            ComponentValue::Function(f) => {
                s.push_str(f.name);
                s.push('(');
                s.push_str(&component_values_to_css(&f.arguments));
                s.push(')');
            }
            ComponentValue::SimpleBlock(b) => {
                s.push(b.token);
                s.push_str(&component_values_to_css(&b.value));
                let close = match b.token {
                    '(' => ')',
                    '[' => ']',
                    '{' => '}',
                    other => other,
                };
                s.push(close);
            }
        }
    }
    s
}

fn collect_rules_recursive(
    rules: &[Rule<'_>],
    media_env: &MediaEnv,
    out: &mut Vec<CachedRule>,
    depth: usize,
) {
    if depth > MAX_CSS_RULE_DEPTH {
        return;
    }
    for rule in rules {
        match rule {
            Rule::Qualified(qr) => {
                let selector_str = component_values_to_css(&qr.prelude).trim().to_string();
                if selector_str.is_empty() {
                    continue;
                }
                let mut declarations = HashMap::new();
                for d in &qr.declarations {
                    let name = if d.name.starts_with("--") {
                        d.name.to_string()
                    } else {
                        d.name.to_ascii_lowercase()
                    };
                    declarations.insert(name, component_values_to_css(&d.value).trim().to_string());
                }
                let selectors =
                    crate::css_selectors::parse_selector_list(&selector_str).unwrap_or_default();
                out.push(CachedRule {
                    selector_str,
                    selectors,
                    declarations,
                });
            }
            Rule::At(at) => {
                if at.name.eq_ignore_ascii_case("media") {
                    let prelude = component_values_to_css(&at.prelude);
                    if eval_media_query_with_env(media_env, &prelude)
                        && let Some(Block::RuleList(inner)) = &at.block
                    {
                        collect_rules_recursive(inner, media_env, out, depth + 1);
                    }
                } else if at.name.eq_ignore_ascii_case("layer")
                    && let Some(Block::RuleList(inner)) = &at.block
                {
                    collect_rules_recursive(inner, media_env, out, depth + 1);
                }
            }
        }
    }
}

fn parse_css_rules_into(css_text: &str, media_env: &MediaEnv, out: &mut Vec<CachedRule>) {
    if css_text.trim().is_empty() {
        return;
    }
    let (stylesheet, _errors) = crate::css_parser::parse_stylesheet(css_text);
    collect_rules_recursive(&stylesheet.rules, media_env, out, 0);
}

#[cfg(test)]
mod style_epoch_tests {
    use super::*;
    use crate::dom::node::QualName;
    use crate::html_parser::parse_html;

    #[test]
    fn ensure_doc_rules_skips_dom_walk_when_style_epoch_unchanged() {
        let dom = parse_html(
            "<!doctype html><html><head><style>#b { width: 100px; }</style></head><body><div id='b'></div></body></html>",
        );
        let mut ds = DomState::new(dom);
        let env = MediaEnv::from_profile(None);
        assert_eq!(ds.style_epoch(), 1);

        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        let (ver_1, _) = ds
            .layout_index_for(NodeId::DOCUMENT)
            .expect("initial compiled index");
        assert_eq!(ds.doc_rules_cache[&NodeId::DOCUMENT.to_raw()].0, 1);

        // Non-style DOM mutation + layout dirtying bumps layout generation, NOT style_epoch.
        let body = ds
            .dom
            .get_elements_by_tag_name(NodeId::DOCUMENT, "body")
            .into_iter()
            .next()
            .expect("body");
        let extra = ds.dom.create_element(QualName::new("div"), Vec::new());
        ds.dom.append_child(body, extra);
        let gen_before = ds.layout_engine.generation();
        ds.layout_engine.mark_dirty();
        assert_ne!(ds.layout_engine.generation(), gen_before);
        assert_eq!(ds.style_epoch(), 1);

        // Mutate a <style> node directly in the arena WITHOUT bumping style_epoch:
        // O(1) cache hit must NOT walk the DOM until style_epoch advances.
        let style_id = ds
            .dom
            .get_elements_by_tag_name(NodeId::DOCUMENT, "style")
            .into_iter()
            .next()
            .expect("style");
        ds.dom.set_text_content(style_id, "#b { width: 250px; }");
        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        assert_eq!(
            ds.doc_rules_cache[&NodeId::DOCUMENT.to_raw()].2[0]
                .declarations
                .get("width")
                .map(String::as_str),
            Some("100px"),
            "ensure_doc_rules must return in O(1) without walking DOM while style_epoch is unchanged"
        );
        assert_eq!(ds.layout_index_for(NodeId::DOCUMENT).unwrap().0, ver_1);

        // Once style_epoch bumps, ensure_doc_rules refreshes immediately.
        ds.bump_style_epoch();
        assert_eq!(ds.style_epoch(), 2);
        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        let (ver_2, _) = ds.layout_index_for(NodeId::DOCUMENT).unwrap();
        assert!(ver_2 > ver_1);
        assert_eq!(
            ds.doc_rules_cache[&NodeId::DOCUMENT.to_raw()].2[0]
                .declarations
                .get("width")
                .map(String::as_str),
            Some("250px")
        );
    }

    #[test]
    fn noop_style_epoch_bump_preserves_rules_version_via_source_guard() {
        let dom = parse_html(
            "<!doctype html><html><head><style>#b { width: 120px; }</style></head><body><div id='b'></div></body></html>",
        );
        let mut ds = DomState::new(dom);
        let env = MediaEnv::from_profile(None);
        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        let (ver_1, _) = ds.layout_index_for(NodeId::DOCUMENT).unwrap();

        // Bump style_epoch without changing effective CSS text: second-level
        // byte-equality guard must avoid CSS re-parse and keep rules_version.
        ds.bump_style_epoch();
        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        let (ver_2, _) = ds.layout_index_for(NodeId::DOCUMENT).unwrap();
        assert_eq!(ver_2, ver_1);
        assert_eq!(
            ds.doc_rules_cache[&NodeId::DOCUMENT.to_raw()].0,
            ds.style_epoch()
        );

        // add_stylesheet & stylesheets_changed must both advance style_epoch.
        let before_add = ds.style_epoch();
        ds.add_stylesheet("#b { height: 40px; }".to_string());
        assert!(ds.style_epoch() > before_add);
        let before_update = ds.style_epoch();
        ds.stylesheets_changed();
        assert!(ds.style_epoch() > before_update);
    }
}
