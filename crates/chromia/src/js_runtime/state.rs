use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::js_runtime::webidl::cssom::compiled_index::{
    CompiledCssomIndex, ComputedStyleCache, DocCssomCache,
};
use crate::js_runtime::webidl::cssom::doc_sources::{
    DocSourceInputs, collect_active_sources, reconcile_initial_owners,
};
use crate::js_runtime::webidl::cssom::media_query::MediaEnv;
use crate::layout::rule_index::DocumentRules;
use crate::layout::rule_index::sheet_cache::{
    ParsedAtProperty, ParsedStylesheet, evaluate_document_sheets, flatten_cached_rules_from_sheets,
    get_or_parse_stylesheet,
};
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
    /// Evaluated active rules (shared via `Arc<ParsedStyleRule>`) per root
    /// document in exact DOM order, with the indexes compiled from them.
    /// Replaced only when the text of a sheet or `media_env_key` changes.
    doc_rules: HashMap<u32, DocumentRules>,
    /// Lazy per-document full-property CSSOM selector index cache (both
    /// document-only and unified document + `adoptedStyleSheets`).
    doc_cssom_cache: DocCssomCache,
    /// Ordered cached `Arc<ParsedStylesheet>`s per root document, to parse only
    /// the sheets that change, and for unified document + `adoptedStyleSheets`
    /// `@layer` evaluation.
    doc_parsed_sheets: HashMap<u32, Arc<[Arc<ParsedStylesheet>]>>,
    /// Cached `@property` descriptors extracted from active document sheets.
    doc_at_properties: HashMap<u32, Arc<[ParsedAtProperty]>>,
    /// Monotonic version counter bumped whenever `doc_rules` get new entries.
    rules_version_seq: u64,
    /// Event-driven stylesheet epoch (starts at `1`), incremented ONLY when
    /// a `<style>` node, `<style>` attribute (`media`/`disabled`/`type`),
    /// `CSSStyleSheet`, or `adoptedStyleSheets` entry mutates. Allows
    /// `ensure_doc_rules` to return in O(1) with zero DOM walk on non-style
    /// DOM mutations.
    style_epoch: u64,
    /// Event-driven computed-style epoch (starts at `1`), incremented on any
    /// stylesheet, inline `style`, attribute, or `CSS.registerProperty`
    /// mutation so per-node cached computed styles never go stale even on
    /// paint-only edits that skip Taffy layout invalidation.
    computed_style_epoch: u64,
    /// Bounded per-node computed-style cascade cache shared by `getComputedStyle`.
    pub(crate) computed_style_cache: ComputedStyleCache,
    /// Initial `<style>` element texts present in `NodeId::DOCUMENT` that are
    /// already represented in `self.stylesheets` (`node_id -> initial text`) so
    /// dynamically inserted/edited `<style>` elements layer cleanly on top
    /// without duplicating `self.stylesheets` — while callers that construct
    /// `BrowserJsRuntime::new(dom)` without pre-populating `self.stylesheets`
    /// still see all initial `<style>` elements.
    pub initial_style_nodes: HashMap<u32, String>,
    /// Parallel to `self.stylesheets`: `Some(node_id)` when `stylesheets[idx]`
    /// was populated from an initial `<style>` DOM element, `None` for external
    /// `<link rel="stylesheet">` / `add_stylesheet` entries.
    initial_sheet_owners: Vec<Option<u32>>,
    /// Reverse lookup `initial <style> node_id -> index in self.stylesheets`
    /// so moved/removed/mutated initial `<style>` elements honor live DOM order.
    initial_node_to_sheet_idx: HashMap<u32, usize>,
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
            doc_rules: HashMap::new(),
            doc_cssom_cache: DocCssomCache::default(),
            doc_parsed_sheets: HashMap::new(),
            doc_at_properties: HashMap::new(),
            rules_version_seq: 0,
            style_epoch: 1,
            computed_style_epoch: 1,
            computed_style_cache: ComputedStyleCache::default(),
            initial_style_nodes: HashMap::new(),
            initial_sheet_owners: Vec::new(),
            initial_node_to_sheet_idx: HashMap::new(),
            initial_styles_reconciled: false,
            stealth_profile: None,
            csp_policy: None,
            csp_origin: None,
            resource_timings: Vec::new(),
            last_look: None,
        }
    }

    /// Reconcile initial `<style>` and `<link rel="stylesheet">` elements in
    /// `NodeId::DOCUMENT` against `self.stylesheets` once after page load.
    fn reconcile_initial_style_nodes(&mut self) {
        if self.initial_styles_reconciled {
            return;
        }
        self.initial_styles_reconciled = true;
        reconcile_initial_owners(
            &self.dom,
            &self.stylesheets,
            &mut self.initial_sheet_owners,
            &mut self.initial_node_to_sheet_idx,
            &mut self.initial_style_nodes,
        );
    }

    /// Increment the event-driven stylesheet epoch so the next
    /// [`Self::ensure_doc_rules`] re-checks document `<style>` elements and
    /// `self.stylesheets`. Also invalidates cached computed styles.
    pub(crate) fn bump_style_epoch(&mut self) {
        self.style_epoch = self.style_epoch.wrapping_add(1).max(1);
        self.bump_computed_style_epoch();
    }

    /// Return the current monotonic stylesheet epoch (starts at `1`).
    pub fn style_epoch(&self) -> u64 {
        self.style_epoch
    }

    /// Increment the computed-style invalidation epoch (called on
    /// `CSS.registerProperty` and stylesheet changes; changes of the document
    /// show in `Dom::version`).
    pub(crate) fn bump_computed_style_epoch(&mut self) {
        self.computed_style_epoch = self.computed_style_epoch.wrapping_add(1).max(1);
    }

    /// Return the current monotonic computed-style epoch (starts at `1`).
    pub(crate) fn computed_style_epoch(&self) -> u64 {
        self.computed_style_epoch
    }

    /// The page shows another document now: forget the style sheets that came
    /// with the first one.
    pub(crate) fn forget_first_sheets(&mut self) {
        self.stylesheets.clear();
        self.initial_style_nodes.clear();
        self.initial_sheet_owners.clear();
        self.initial_node_to_sheet_idx.clear();
        self.initial_styles_reconciled = true;
        self.doc_parsed_sheets.clear();
        self.stylesheets_changed();
    }

    /// Forget what the style sheets lead to, but not the sheets that were parsed:
    /// most of them are still there. Nothing is parsed before something asks for
    /// it, as many pages are only read.
    pub fn stylesheets_changed(&mut self) {
        self.reconcile_initial_style_nodes();
        self.forget_cached_rules();
        self.bump_style_epoch();
        self.doc_rules_cache.clear();
        self.doc_rules.clear();
        self.doc_cssom_cache.clear();
        self.doc_at_properties.clear();
        self.computed_style_cache.clear();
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
        let media_env = MediaEnv::from_profile(self.stealth_profile.as_ref());
        let parsed_sheets: Vec<_> = self
            .stylesheets
            .iter()
            .map(|css_text| get_or_parse_stylesheet(css_text))
            .collect();
        self.cached_rules = flatten_cached_rules_from_sheets(&parsed_sheets, &media_env);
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

    /// Collect active CSS sources for `root_doc` in exact live DOM tree order.
    fn collect_active_sources_for_doc(
        &self,
        root_doc: NodeId,
        media_env: &MediaEnv,
    ) -> Vec<String> {
        let inp = DocSourceInputs {
            dom: &self.dom,
            stylesheets: &self.stylesheets,
            initial_style_nodes: &self.initial_style_nodes,
            initial_sheet_owners: &self.initial_sheet_owners,
            initial_node_to_sheet_idx: &self.initial_node_to_sheet_idx,
        };
        collect_active_sources(&inp, root_doc, media_env)
    }

    /// Ensure per-document parsed stylesheets and [`CompiledLayoutRuleIndex`]
    /// are up to date for `(root_doc, media_env)`.
    ///
    /// - O(1) zero-DOM-walk hit when `style_epoch` and `media_env` are unchanged.
    /// - Reuses content-addressed `Arc<ParsedStylesheet>` entries from the
    ///   process-wide bounded LRU cache so unchanged sheets are NEVER re-parsed
    ///   when one `<style>` block changes or across tabs/navigations.
    /// - [`CompiledCssomIndex`] is compiled lazily on demand by
    ///   [`Self::ensure_cssom_index`] so layout-only pages pay zero CSSOM index
    ///   overhead.
    pub(crate) fn ensure_doc_rules(&mut self, root_doc: NodeId, media_env: &MediaEnv) {
        let epoch = self.style_epoch;
        let media_sig = media_env.cache_key();
        let key = root_doc.to_raw();
        if let Some((cached_epoch, cached_sig, _)) = self.doc_rules_cache.get(&key)
            && *cached_epoch == epoch
            && *cached_sig == media_sig
            && self.doc_rules.contains_key(&key)
        {
            crate::perf_profile::record_op_hit(crate::perf_profile::OpKind::EnsureDocRulesHit);
            return;
        }
        let mut sources = self.collect_active_sources_for_doc(root_doc, media_env);
        sources.retain(|css_text| !css_text.trim().is_empty());
        let earlier = self.doc_parsed_sheets.get(&key).map_or(&[][..], |s| &s[..]);
        let is_unchanged =
            (sources.iter().map(String::as_str)).eq(earlier.iter().map(|sheet| &*sheet.source));
        if is_unchanged
            && self.doc_rules.contains_key(&key)
            && let Some(entry) = self.doc_rules_cache.get_mut(&key)
            && entry.1 == media_sig
        {
            entry.0 = epoch;
            return;
        }

        let (parsed_sheets, eval) = {
            let _hp =
                crate::perf_profile::scope(crate::perf_profile::OpKind::EnsureDocRulesParseCss);
            // Most changes add a sheet or edit one. The others are at hand.
            let parsed_sheets: Vec<_> = (sources.iter())
                .map(|css_text| {
                    let own = earlier.iter().find(|sheet| *sheet.source == **css_text);
                    own.map_or_else(|| get_or_parse_stylesheet(css_text), Arc::clone)
                })
                .collect();
            crate::perf_profile::record_op_bytes(
                crate::perf_profile::OpKind::EnsureDocRulesParseCss,
                sources.iter().map(|css_text| css_text.len() as u64).sum(),
            );
            let eval = evaluate_document_sheets(&parsed_sheets, media_env);
            (parsed_sheets, eval)
        };

        self.rules_version_seq = self.rules_version_seq.wrapping_add(1).max(1);
        let ver = self.rules_version_seq;
        self.doc_parsed_sheets.insert(key, Arc::from(parsed_sheets));
        self.doc_at_properties.insert(key, eval.at_properties);
        self.doc_rules
            .insert(key, DocumentRules::new(ver, Arc::from(eval.rules)));
        self.doc_cssom_cache.remove(key);
        self.doc_rules_cache
            .insert(key, (epoch, media_sig, Vec::new()));
        self.computed_style_cache.clear();
    }

    /// Return the cached `(rules_version, Arc<CompiledLayoutRuleIndex>)` for
    /// `root_doc` (call after [`Self::ensure_doc_rules`]).
    pub(crate) fn layout_index_for(
        &self,
        root_doc: NodeId,
    ) -> Option<(u64, Arc<CompiledLayoutRuleIndex>)> {
        let rules = self.doc_rules.get(&root_doc.to_raw())?;
        Some((rules.version, Arc::clone(rules.layout())))
    }

    /// The same for somebody who reads the text of `root_doc`.
    pub(crate) fn readers_index_for(
        &self,
        root_doc: NodeId,
    ) -> Option<Arc<CompiledLayoutRuleIndex>> {
        let rules = self.doc_rules.get(&root_doc.to_raw())?;
        Some(Arc::clone(rules.readers()))
    }

    /// Ensure document rules and lazily build/return the full-property
    /// `(Arc<CompiledCssomIndex>, Arc<[ParsedAtProperty]>)` for
    /// `(root_doc, media_env)`, evaluating document sheets and
    /// `adopted_sheets` together in a single unified `@layer` tree when
    /// `adopted_sheets` is non-empty.
    pub(crate) fn ensure_cssom_index_with_adopted(
        &mut self,
        root_doc: NodeId,
        media_env: &MediaEnv,
        adopted_sheets: &[Arc<ParsedStylesheet>],
        adopted_sig: u64,
    ) -> Option<(Arc<CompiledCssomIndex>, Arc<[ParsedAtProperty]>)> {
        self.ensure_doc_rules(root_doc, media_env);
        let key = root_doc.to_raw();
        let doc_rules = self.doc_rules.get(&key)?;
        let ver = doc_rules.version;
        if adopted_sheets.is_empty() {
            let rules = &doc_rules.active;
            let idx = self.doc_cssom_cache.get_or_build_doc_only(key, ver, rules);
            let at_props = self
                .doc_at_properties
                .get(&key)
                .map(Arc::clone)
                .unwrap_or_else(|| Arc::from([]));
            return Some((idx, at_props));
        }
        let doc_sheets = self.doc_parsed_sheets.get(&key)?;
        Some(self.doc_cssom_cache.get_or_build_with_adopted(
            key,
            ver,
            doc_sheets,
            adopted_sheets,
            adopted_sig,
            media_env,
        ))
    }

    /// Return active evaluated rules for `root_doc` (diagnostics/tests).
    #[cfg(test)]
    pub(crate) fn doc_active_rules_for(
        &self,
        root_doc: NodeId,
    ) -> &[crate::layout::rule_index::sheet_cache::ActiveSheetRule] {
        self.doc_rules
            .get(&root_doc.to_raw())
            .map(|r| r.active.as_ref())
            .unwrap_or(&[])
    }

    /// Return `true` if mutating attribute `attr_lower` (already ASCII-lowercased)
    /// could match any layout-affecting CSS selector in `root_doc`.
    ///
    /// Conservatively returns `true` when `root_doc`'s compiled index has not
    /// yet been built so early DOM mutations never miss layout invalidation.
    pub(crate) fn attr_affects_layout(&self, root_doc: NodeId, attr_lower: &str) -> bool {
        let rules = self.doc_rules.get(&root_doc.to_raw());
        rules.is_none_or(|rules| rules.can_move_boxes(attr_lower))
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

#[cfg(test)]
mod style_epoch_tests {
    use super::*;
    use crate::dom::node::QualName;
    use crate::html_parser::parse_html;
    use crate::layout::rule_index::global_sheet_cache_stats;

    fn first_rule_decl(ds: &DomState, prop: &str) -> Option<String> {
        ds.doc_active_rules_for(NodeId::DOCUMENT)
            .first()
            .and_then(|r| r.rule.decls.iter().find(|d| d.name.as_ref() == prop))
            .map(|d| d.value.to_string())
    }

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
            first_rule_decl(&ds, "width").as_deref(),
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
        assert_eq!(first_rule_decl(&ds, "width").as_deref(), Some("250px"));
    }

    /// The cache of the process may have no room for all sheets of a page.
    #[test]
    fn another_sheet_does_not_cost_those_that_are_there() {
        let mut ds = DomState::new(parse_html("<style>#a { width: 1px }</style>"));
        let env = MediaEnv::from_profile(None);
        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        let before = global_sheet_cache_stats();
        ds.add_stylesheet("#a { height: 1px }".to_string());
        ds.ensure_doc_rules(NodeId::DOCUMENT, &env);
        let after = global_sheet_cache_stats();
        assert_eq!(after.hits, before.hits);
        assert_eq!(after.misses, before.misses + 1);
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
