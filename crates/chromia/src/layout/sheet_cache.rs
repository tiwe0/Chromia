//! Per-stylesheet content-hash bounded LRU cache (`Arc<ParsedStylesheet>`) and
//! document-order `@media` / `@supports` / `@layer` / `@property` evaluator.
//!
//! Eliminates repeated full-document CSS re-parsing when a single dynamic
//! `<style>` element mutates, on `init_update_cached_rules` -> `ensure_doc_rules`
//! transitions, across warm page reuse, and across tabs sharing common CDN
//! stylesheets.
//!
//! Invariants:
//! - Strictly bounded LRU by both entry count and estimated byte footprint
//!   (zero unbounded memory growth, zero external crates, zero `unsafe`).
//! - Exact source-string equality check on hash lookup (zero collision risk).
//! - `@media` predicates are NOT baked into cached entries; they are re-evaluated
//!   cheaply against the active [`MediaEnv`] on document assembly.
//! - Identical `<style>` blocks appearing multiple times or reordered in the DOM
//!   share one `Arc<ParsedStylesheet>` while receiving distinct exact document
//!   `source_order` and CSS Cascading Level 5 `@layer` ranks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::css_parser::ast::{Block, Rule};
use crate::css_selectors::SelectorList;
use crate::js_runtime::state::CachedRule;
use crate::js_runtime::webidl::cssom::at_rules::{
    AtPropertyDef, component_values_to_css, parse_at_property_def,
};
use crate::js_runtime::webidl::cssom::css_supports::eval_css_supports_condition;
use crate::js_runtime::webidl::cssom::media_query::{MediaEnv, eval_media_query_with_env};
use crate::layout::fast_hash::FastMap;
pub(crate) use crate::layout::selector_buckets::{
    BucketKey, BucketTarget, SubjectClassification, classify_selector,
};

use super::{CompiledDecl, compile_layout_decl};

const MAX_CSS_RULE_DEPTH: usize = 16;

/// Default maximum cached stylesheets in the process-wide LRU cache.
pub(crate) const DEFAULT_MAX_CACHED_SHEETS: usize = 256;
/// Default total estimated byte cap for the process-wide stylesheet LRU cache.
pub(crate) const DEFAULT_MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;
/// Single stylesheets larger than this cap are parsed directly without
/// evicting existing LRU entries.
pub(crate) const DEFAULT_MAX_SINGLE_SHEET_BYTES: usize = 4 * 1024 * 1024;

/// Sentinel `layer_rank` for unlayered author rules.
///
/// For normal author declarations, `layer_rank` orders ascending so unlayered
/// (`u32::MAX`) beats all layered rules (`0, 1, ...`). For `!important` author
/// declarations, CSS Cascading Level 5 reverses layer priority via
/// `u32::MAX - layer_rank`, so earliest layers beat later layers and unlayered.
pub(crate) const UNLAYERED_RANK: u32 = u32::MAX;

/// A single parsed CSS declaration preserving `!important` and custom-property
/// case sensitivity.
#[derive(Debug, Clone)]
pub(crate) struct ParsedDecl {
    pub(crate) name: Box<str>,
    pub(crate) value: Box<str>,
    pub(crate) important: bool,
}

/// One parsed CSS style rule shared immutably across documents and mutations.
#[derive(Debug, Clone)]
pub(crate) struct ParsedStyleRule {
    pub(crate) selector_str: Box<str>,
    pub(crate) selectors: SelectorList,
    pub(crate) decls: Box<[ParsedDecl]>,
    /// Pre-compiled layout declaration actions so rebuilding
    /// `CompiledLayoutRuleIndex` avoids re-parsing CSS values for unchanged
    /// stylesheets.
    pub(crate) layout_decls: Arc<[CompiledDecl]>,
    /// True iff at least one declaration in this rule is a `--*` custom property.
    pub(crate) has_custom_props: bool,
}

/// Parsed CSS `@property` descriptor cached per stylesheet.
pub(crate) type ParsedAtProperty = AtPropertyDef;

/// Flattened, media-independent AST node inside a [`ParsedStylesheet`].
#[derive(Debug, Clone)]
pub(crate) enum ParsedSheetItem {
    Style(Arc<ParsedStyleRule>),
    Media {
        prelude: Box<str>,
        items: Box<[ParsedSheetItem]>,
    },
    Supports {
        prelude: Box<str>,
        items: Box<[ParsedSheetItem]>,
    },
    LayerStatement {
        names: Box<[Box<str>]>,
    },
    LayerBlock {
        /// Explicit layer name (possibly dotted), or `None` for anonymous `@layer`.
        name: Option<Box<str>>,
        items: Box<[ParsedSheetItem]>,
    },
    Property(ParsedAtProperty),
}

/// Immutable, content-addressed parsed stylesheet shared via [`Arc`].
#[derive(Debug, Clone)]
pub(crate) struct ParsedStylesheet {
    pub(crate) source_hash: u64,
    pub(crate) source_len: usize,
    pub(crate) approx_bytes: usize,
    pub(crate) items: Box<[ParsedSheetItem]>,
    pub(crate) has_property_rules: bool,
    /// Pre-flattened rule slice when no `@media`, `@supports`, or `@layer` is present.
    pub(crate) flat_unconditional: Option<Arc<[Arc<ParsedStyleRule>]>>,
}

/// Active rule entry assembled in exact document order with resolved CSS
/// Cascade Level 5 layer precedence and document-wide source order.
#[derive(Debug, Clone)]
pub(crate) struct ActiveSheetRule {
    pub(crate) rule: Arc<ParsedStyleRule>,
    pub(crate) layer_rank: u32,
    pub(crate) source_order: u32,
}

/// Result of evaluating an ordered slice of document stylesheets against a
/// [`MediaEnv`].
#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentSheetEvaluation {
    pub(crate) rules: Vec<ActiveSheetRule>,
    pub(crate) at_properties: Arc<[ParsedAtProperty]>,
}

/// Diagnostic counters exposed for unit and performance regression tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SheetCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
    pub bytes: usize,
}

struct LruSlot {
    prev: Option<usize>,
    next: Option<usize>,
    hash: u64,
    source: Box<str>,
    sheet: Arc<ParsedStylesheet>,
    approx_bytes: usize,
    occupied: bool,
}

/// Bounded O(1) safe doubly-linked LRU cache keyed by `(fnv1a_64, exact source)`.
pub(crate) struct SheetCache {
    max_entries: usize,
    max_bytes: usize,
    max_single_bytes: usize,
    slots: Vec<LruSlot>,
    free_slots: Vec<usize>,
    buckets: FastMap<u64, Vec<usize>>,
    head: Option<usize>,
    tail: Option<usize>,
    entries: usize,
    total_bytes: usize,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl SheetCache {
    pub(crate) fn with_limits(
        max_entries: usize,
        max_bytes: usize,
        max_single_bytes: usize,
    ) -> Self {
        Self {
            max_entries,
            max_bytes,
            max_single_bytes: max_single_bytes.min(max_bytes),
            slots: Vec::new(),
            free_slots: Vec::new(),
            buckets: FastMap::default(),
            head: None,
            tail: None,
            entries: 0,
            total_bytes: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        }
    }

    pub(crate) fn stats(&self) -> SheetCacheStats {
        SheetCacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            entries: self.entries,
            bytes: self.total_bytes,
        }
    }

    fn find_slot(&self, hash: u64, css_text: &str) -> Option<usize> {
        self.buckets.get(&hash)?.iter().copied().find(|&idx| {
            let s = &self.slots[idx];
            s.occupied && s.source.len() == css_text.len() && s.source.as_ref() == css_text
        })
    }

    /// Look up `css_text` in the LRU cache without parsing. Promotes hits to MRU.
    fn lookup_existing(&mut self, hash: u64, css_text: &str) -> Option<Arc<ParsedStylesheet>> {
        let found = self.find_slot(hash, css_text)?;
        self.move_to_front(found);
        self.hits += 1;
        Some(Arc::clone(&self.slots[found].sheet))
    }

    /// Insert a newly parsed stylesheet, evicting LRU tail entries until within
    /// `max_entries` and `max_bytes`.
    fn insert_parsed(&mut self, hash: u64, css_text: &str, sheet: Arc<ParsedStylesheet>) {
        if let Some(existing) = self.find_slot(hash, css_text) {
            self.move_to_front(existing);
            return;
        }
        let entry_bytes = sheet.approx_bytes;
        if self.max_entries == 0 || entry_bytes > self.max_single_bytes {
            return;
        }
        while self.entries >= self.max_entries
            || (self.entries > 0 && self.total_bytes.saturating_add(entry_bytes) > self.max_bytes)
        {
            if !self.evict_tail() {
                break;
            }
        }
        if self.total_bytes.saturating_add(entry_bytes) > self.max_bytes {
            return;
        }

        let slot = LruSlot {
            prev: None,
            next: self.head,
            hash,
            source: css_text.into(),
            sheet,
            approx_bytes: entry_bytes,
            occupied: true,
        };
        let idx = if let Some(free_idx) = self.free_slots.pop() {
            self.slots[free_idx] = slot;
            free_idx
        } else {
            let idx = self.slots.len();
            self.slots.push(slot);
            idx
        };

        if let Some(old_head) = self.head {
            self.slots[old_head].prev = Some(idx);
        } else {
            self.tail = Some(idx);
        }
        self.head = Some(idx);
        self.buckets.entry(hash).or_default().push(idx);
        self.entries += 1;
        self.total_bytes = self.total_bytes.saturating_add(entry_bytes);
    }

    #[cfg(test)]
    pub(crate) fn get_or_parse(&mut self, css_text: &str) -> Arc<ParsedStylesheet> {
        if css_text.trim().is_empty() {
            return empty_parsed_stylesheet();
        }
        let hash = fnv1a_64(css_text.as_bytes());
        if let Some(hit) = self.lookup_existing(hash, css_text) {
            return hit;
        }
        self.misses += 1;
        let parsed = parse_stylesheet_uncached(css_text, hash);
        self.insert_parsed(hash, css_text, Arc::clone(&parsed));
        parsed
    }

    fn move_to_front(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        let (prev, next) = (self.slots[idx].prev, self.slots[idx].next);
        if let Some(p) = prev {
            self.slots[p].next = next;
        }
        if let Some(n) = next {
            self.slots[n].prev = prev;
        } else {
            self.tail = prev;
        }
        let old_head = self.head;
        self.slots[idx].prev = None;
        self.slots[idx].next = old_head;
        if let Some(h) = old_head {
            self.slots[h].prev = Some(idx);
        }
        self.head = Some(idx);
        self.tail.get_or_insert(idx);
    }

    fn evict_tail(&mut self) -> bool {
        let Some(idx) = self.tail else {
            return false;
        };
        let prev = self.slots[idx].prev;
        self.tail = prev;
        if let Some(p) = prev {
            self.slots[p].next = None;
        } else {
            self.head = None;
        }
        let (hash, bytes) = (self.slots[idx].hash, self.slots[idx].approx_bytes);
        self.slots[idx].occupied = false;
        self.slots[idx].prev = None;
        self.slots[idx].next = None;
        self.slots[idx].source = Box::from("");
        self.slots[idx].sheet = empty_parsed_stylesheet();
        if let Some(bucket) = self.buckets.get_mut(&hash) {
            bucket.retain(|&i| i != idx);
            if bucket.is_empty() {
                self.buckets.remove(&hash);
            }
        }
        self.free_slots.push(idx);
        self.entries = self.entries.saturating_sub(1);
        self.total_bytes = self.total_bytes.saturating_sub(bytes);
        self.evictions += 1;
        true
    }
}

fn global_cache() -> &'static Mutex<SheetCache> {
    static CACHE: OnceLock<Mutex<SheetCache>> = OnceLock::new();
    CACHE.get_or_init(|| {
        Mutex::new(SheetCache::with_limits(
            DEFAULT_MAX_CACHED_SHEETS,
            DEFAULT_MAX_CACHED_BYTES,
            DEFAULT_MAX_SINGLE_SHEET_BYTES,
        ))
    })
}

fn empty_parsed_stylesheet() -> Arc<ParsedStylesheet> {
    static EMPTY: OnceLock<Arc<ParsedStylesheet>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| {
        Arc::new(ParsedStylesheet {
            source_hash: fnv1a_64(b""),
            source_len: 0,
            approx_bytes: 0,
            items: Box::new([]),
            has_property_rules: false,
            flat_unconditional: Some(Arc::from([])),
        })
    }))
}

/// Look up or parse `css_text` in the process-wide bounded LRU cache.
///
/// Parses strictly **outside** the cache mutex so concurrent tabs never block
/// each other during CSS tokenization/parsing.
pub(crate) fn get_or_parse_stylesheet(css_text: &str) -> Arc<ParsedStylesheet> {
    if css_text.trim().is_empty() {
        return empty_parsed_stylesheet();
    }
    let hash = fnv1a_64(css_text.as_bytes());
    if let Ok(mut guard) = global_cache().lock() {
        if let Some(hit) = guard.lookup_existing(hash, css_text) {
            return hit;
        }
        guard.misses += 1;
    }
    let parsed = parse_stylesheet_uncached(css_text, hash);
    if let Ok(mut guard) = global_cache().lock() {
        guard.insert_parsed(hash, css_text, Arc::clone(&parsed));
    }
    parsed
}

/// Snapshot process-wide stylesheet cache statistics (for diagnostics & tests).
pub fn global_sheet_cache_stats() -> SheetCacheStats {
    global_cache().lock().map(|g| g.stats()).unwrap_or_default()
}

/// 64-bit FNV-1a hash used for content-addressed stylesheet cache buckets.
#[inline]
pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

struct ParseAcc {
    has_conditional_or_layer: bool,
    has_property_rules: bool,
    approx_bytes: usize,
}

fn parse_rule_slice(
    rules: &[Rule<'_>],
    depth: usize,
    acc: &mut ParseAcc,
) -> Box<[ParsedSheetItem]> {
    if depth > MAX_CSS_RULE_DEPTH {
        return Box::new([]);
    }
    let mut items = Vec::with_capacity(rules.len());
    for rule in rules {
        match rule {
            Rule::Qualified(qr) => {
                let selector_str = component_values_to_css(&qr.prelude).trim().to_string();
                if selector_str.is_empty() {
                    continue;
                }
                let selectors =
                    crate::css_selectors::parse_selector_list(&selector_str).unwrap_or_default();
                let mut decls = Vec::with_capacity(qr.declarations.len());
                let mut layout_decls = Vec::new();
                let mut has_custom = false;
                for d in &qr.declarations {
                    let name = if d.name.starts_with("--") {
                        has_custom = true;
                        d.name.to_string()
                    } else {
                        d.name.to_ascii_lowercase()
                    };
                    let val = component_values_to_css(&d.value).trim().to_string();
                    if let Some(compiled) = compile_layout_decl(&name, &val, d.important) {
                        layout_decls.push(compiled);
                    }
                    acc.approx_bytes += name.len() + val.len() + 32;
                    decls.push(ParsedDecl {
                        name: name.into_boxed_str(),
                        value: val.into_boxed_str(),
                        important: d.important,
                    });
                }
                acc.approx_bytes += selector_str.len() + selectors.len() * 64 + 96;
                items.push(ParsedSheetItem::Style(Arc::new(ParsedStyleRule {
                    selector_str: selector_str.into_boxed_str(),
                    selectors,
                    decls: decls.into_boxed_slice(),
                    layout_decls: Arc::from(layout_decls),
                    has_custom_props: has_custom,
                })));
            }
            Rule::At(at) => {
                if at.name.eq_ignore_ascii_case("media") {
                    if let Some(Block::RuleList(inner)) = &at.block {
                        acc.has_conditional_or_layer = true;
                        let prelude = component_values_to_css(&at.prelude).trim().to_string();
                        acc.approx_bytes += prelude.len() + 32;
                        let nested = parse_rule_slice(inner, depth + 1, acc);
                        items.push(ParsedSheetItem::Media {
                            prelude: prelude.into_boxed_str(),
                            items: nested,
                        });
                    }
                } else if at.name.eq_ignore_ascii_case("supports") {
                    if let Some(Block::RuleList(inner)) = &at.block {
                        acc.has_conditional_or_layer = true;
                        let prelude = component_values_to_css(&at.prelude).trim().to_string();
                        acc.approx_bytes += prelude.len() + 32;
                        let nested = parse_rule_slice(inner, depth + 1, acc);
                        items.push(ParsedSheetItem::Supports {
                            prelude: prelude.into_boxed_str(),
                            items: nested,
                        });
                    }
                } else if at.name.eq_ignore_ascii_case("layer") {
                    let prelude = component_values_to_css(&at.prelude).trim().to_string();
                    match &at.block {
                        Some(Block::RuleList(inner)) if !prelude.contains(',') => {
                            acc.has_conditional_or_layer = true;
                            let name = (!prelude.is_empty()).then(|| prelude.into_boxed_str());
                            let nested = parse_rule_slice(inner, depth + 1, acc);
                            items.push(ParsedSheetItem::LayerBlock {
                                name,
                                items: nested,
                            });
                        }
                        None => {
                            let names: Vec<Box<str>> = prelude
                                .split(',')
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(Box::from)
                                .collect();
                            if !names.is_empty() {
                                acc.has_conditional_or_layer = true;
                                items.push(ParsedSheetItem::LayerStatement {
                                    names: names.into_boxed_slice(),
                                });
                            }
                        }
                        _ => {}
                    }
                } else if at.name.eq_ignore_ascii_case("property")
                    && let Some(def) = parse_at_property_def(at)
                {
                    acc.has_property_rules = true;
                    acc.approx_bytes += def.name.len() + def.syntax.len() + 48;
                    items.push(ParsedSheetItem::Property(def));
                }
            }
        }
    }
    items.into_boxed_slice()
}

pub(crate) fn parse_stylesheet_uncached(css_text: &str, hash: u64) -> Arc<ParsedStylesheet> {
    let (stylesheet, _errors) = crate::css_parser::parse_stylesheet(css_text);
    let mut acc = ParseAcc {
        has_conditional_or_layer: false,
        has_property_rules: false,
        approx_bytes: css_text.len().saturating_mul(2) + 128,
    };
    let items = parse_rule_slice(&stylesheet.rules, 0, &mut acc);
    let flat_unconditional = (!acc.has_conditional_or_layer).then(|| {
        let flat: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                ParsedSheetItem::Style(r) => Some(Arc::clone(r)),
                _ => None,
            })
            .collect();
        Arc::from(flat)
    });
    Arc::new(ParsedStylesheet {
        source_hash: hash,
        source_len: css_text.len(),
        approx_bytes: acc.approx_bytes,
        items,
        has_property_rules: acc.has_property_rules,
        flat_unconditional,
    })
}

// ---------------------------------------------------------------------------
// Document-wide CSS Cascading Level 5 `@layer` tree + `@media` evaluator
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LayerNode {
    children: Vec<(Option<Box<str>>, usize)>,
}

/// Tree of cascade layers established in first-encounter document order.
///
/// Post-order DFS numbering produces exact CSS Cascading Level 5 §6.4.2 layer
/// precedence: sub-layers sort before unlayered rules in their parent layer
/// (`a.b < a`), and sibling layers sort in first-encounter order (`a < c`).
struct LayerTree {
    nodes: Vec<LayerNode>,
}

impl LayerTree {
    fn new() -> Self {
        Self {
            nodes: vec![LayerNode::default()],
        }
    }

    fn ensure_named_path(&mut self, parent: usize, dotted: &str) -> usize {
        let mut cur = parent;
        for seg in dotted.split('.').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(&(_, child_idx)) = self.nodes[cur]
                .children
                .iter()
                .find(|(name, _)| name.as_deref() == Some(seg))
            {
                cur = child_idx;
            } else {
                let child_idx = self.nodes.len();
                self.nodes.push(LayerNode::default());
                self.nodes[cur]
                    .children
                    .push((Some(Box::from(seg)), child_idx));
                cur = child_idx;
            }
        }
        cur
    }

    fn push_anonymous(&mut self, parent: usize) -> usize {
        let child_idx = self.nodes.len();
        self.nodes.push(LayerNode::default());
        self.nodes[parent].children.push((None, child_idx));
        child_idx
    }

    fn compute_ranks(&self) -> Vec<u32> {
        let mut ranks = vec![UNLAYERED_RANK; self.nodes.len()];
        let mut next_rank = 0u32;
        fn dfs(tree: &LayerTree, idx: usize, ranks: &mut [u32], next_rank: &mut u32) {
            for &(_, child) in &tree.nodes[idx].children {
                dfs(tree, child, ranks, next_rank);
            }
            if idx != 0 {
                ranks[idx] = *next_rank;
                *next_rank = next_rank.saturating_add(1);
            }
        }
        dfs(self, 0, &mut ranks, &mut next_rank);
        ranks
    }
}

struct SheetEvalCtx<'a> {
    media_env: &'a MediaEnv,
    layer_tree: LayerTree,
    raw_rules: Vec<(usize, Arc<ParsedStyleRule>)>,
    at_properties: Vec<ParsedAtProperty>,
}

impl SheetEvalCtx<'_> {
    fn eval_items(&mut self, items: &[ParsedSheetItem], cur_layer: usize) {
        for item in items {
            match item {
                ParsedSheetItem::Style(rule) => {
                    self.raw_rules.push((cur_layer, Arc::clone(rule)));
                }
                ParsedSheetItem::Media { prelude, items } => {
                    if eval_media_query_with_env(self.media_env, prelude) {
                        self.eval_items(items, cur_layer);
                    }
                }
                ParsedSheetItem::Supports { prelude, items } => {
                    if eval_css_supports_condition(prelude) {
                        self.eval_items(items, cur_layer);
                    }
                }
                ParsedSheetItem::LayerStatement { names } => {
                    for name in names.iter() {
                        let _ = self.layer_tree.ensure_named_path(cur_layer, name);
                    }
                }
                ParsedSheetItem::LayerBlock { name, items } => {
                    let child = match name.as_deref() {
                        Some(n) => self.layer_tree.ensure_named_path(cur_layer, n),
                        None => self.layer_tree.push_anonymous(cur_layer),
                    };
                    self.eval_items(items, child);
                }
                ParsedSheetItem::Property(def) => self.at_properties.push(def.clone()),
            }
        }
    }
}

/// Evaluate an ordered slice of document [`ParsedStylesheet`]s against
/// `media_env` in exact DOM order, sharing `Arc<ParsedStyleRule>` entries with
/// zero CSS re-parsing.
pub(crate) fn evaluate_document_sheets(
    sheets: &[Arc<ParsedStylesheet>],
    media_env: &MediaEnv,
) -> DocumentSheetEvaluation {
    let mut ctx = SheetEvalCtx {
        media_env,
        layer_tree: LayerTree::new(),
        raw_rules: Vec::new(),
        at_properties: Vec::new(),
    };
    for sheet in sheets {
        if let Some(flat) = &sheet.flat_unconditional
            && !sheet.has_property_rules
        {
            ctx.raw_rules.reserve(flat.len());
            for r in flat.iter() {
                ctx.raw_rules.push((0, Arc::clone(r)));
            }
            continue;
        }
        ctx.eval_items(&sheet.items, 0);
    }

    let has_layers = ctx.layer_tree.nodes.len() > 1;
    let ranks = if has_layers {
        ctx.layer_tree.compute_ranks()
    } else {
        Vec::new()
    };
    let rules = ctx
        .raw_rules
        .into_iter()
        .enumerate()
        .map(|(idx, (layer_node, rule))| ActiveSheetRule {
            rule,
            layer_rank: if has_layers {
                ranks[layer_node]
            } else {
                UNLAYERED_RANK
            },
            source_order: idx as u32,
        })
        .collect();
    DocumentSheetEvaluation {
        rules,
        at_properties: Arc::from(ctx.at_properties),
    }
}

/// Materialize legacy [`CachedRule`]s from cached [`ParsedStylesheet`]s for
/// `DomState::cached_rules` compatibility (`innerText` / `offsetParent`).
pub(crate) fn flatten_cached_rules_from_sheets(
    sheets: &[Arc<ParsedStylesheet>],
    media_env: &MediaEnv,
) -> Vec<CachedRule> {
    evaluate_document_sheets(sheets, media_env)
        .rules
        .into_iter()
        .map(|active| {
            let mut declarations = HashMap::with_capacity(active.rule.decls.len());
            for d in active.rule.decls.iter() {
                declarations.insert(d.name.to_string(), d.value.to_string());
            }
            CachedRule {
                selector_str: active.rule.selector_str.to_string(),
                selectors: active.rule.selectors.clone(),
                declarations,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_by_entry_count_and_promotes_hits() {
        let mut cache = SheetCache::with_limits(2, 1024 * 1024, 1024 * 1024);
        let a1 = cache.get_or_parse(".a { color: red; }");
        let _b1 = cache.get_or_parse(".b { color: blue; }");
        assert_eq!(cache.stats().entries, 2);
        assert_eq!(cache.stats().misses, 2);

        let a2 = cache.get_or_parse(".a { color: red; }");
        assert!(Arc::ptr_eq(&a1, &a2));
        assert_eq!(cache.stats().hits, 1);

        let _c1 = cache.get_or_parse(".c { color: green; }");
        assert_eq!(cache.stats().entries, 2);
        assert_eq!(cache.stats().evictions, 1);

        let a3 = cache.get_or_parse(".a { color: red; }");
        assert!(Arc::ptr_eq(&a1, &a3));
        assert_eq!(cache.stats().hits, 2);

        let misses_before = cache.stats().misses;
        let _b2 = cache.get_or_parse(".b { color: blue; }");
        assert_eq!(cache.stats().misses, misses_before + 1);
    }

    #[test]
    fn lru_enforces_byte_budget_and_skips_oversized_single_sheet() {
        let mut cache = SheetCache::with_limits(64, 1500, 1000);
        for i in 0..8 {
            let css = format!(".s{i} {{ color: red; width: {}px; }}", i * 10);
            let _ = cache.get_or_parse(&css);
        }
        assert!(cache.stats().bytes <= 1500);
        assert!(cache.stats().entries < 8);
        assert!(cache.stats().evictions >= 1);

        let before = cache.stats();
        let huge = format!(".big {{ content: \"{}\"; }}", "x".repeat(2000));
        let parsed = cache.get_or_parse(&huge);
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(cache.stats().entries, before.entries);
        assert_eq!(cache.stats().evictions, before.evictions);
    }

    #[test]
    fn layer_tree_post_order_matches_css_cascade_level_5() {
        let mut tree = LayerTree::new();
        let a = tree.ensure_named_path(0, "a");
        let ab = tree.ensure_named_path(0, "a.b");
        let ac = tree.ensure_named_path(0, "a.c");
        let c = tree.ensure_named_path(0, "c");
        let ranks = tree.compute_ranks();
        assert!(ranks[ab] < ranks[ac]);
        assert!(ranks[ac] < ranks[a]);
        assert!(ranks[a] < ranks[c]);
        assert!(ranks[c] < UNLAYERED_RANK);
    }
}
