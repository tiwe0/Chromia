//! Per-stylesheet content-hash bounded LRU cache (`Arc<ParsedStylesheet>`) and
//! document-order `@media` / `@supports` / `@layer` / `@property` evaluator.
//!
//! Eliminates repeated full-document CSS re-parsing when a single dynamic
//! `<style>` element mutates, on `init_update_cached_rules` -> `ensure_doc_rules`
//! transitions, across warm page reuse, and across tabs sharing common CDN
//! stylesheets.
//!
//! Invariants:
//! - Strictly bounded LRU by both entry count and byte footprint
//!   (zero unbounded memory growth, zero external crates, zero `unsafe`).
//! - Exact source-string equality check on hash lookup (zero collision risk).
//! - A page cannot tell from the time a sheet takes that another session has
//!   loaded it: a session parses each sheet itself until several have brought it.
//! - `@media` predicates are NOT baked into cached entries; they are re-evaluated
//!   cheaply against the active [`MediaEnv`] on document assembly.
//! - Identical `<style>` blocks appearing multiple times or reordered in the DOM
//!   share one `Arc<ParsedStylesheet>` while receiving distinct exact document
//!   `source_order` and CSS Cascading Level 5 `@layer` ranks.

use std::collections::HashMap;
use std::hash::BuildHasher;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::css_selectors::SelectorList;
use crate::js_runtime::extensions::fetch_ext::with_fetch_client;
use crate::js_runtime::state::CachedRule;
use crate::js_runtime::webidl::cssom::at_rules::AtPropertyDef;
use crate::js_runtime::webidl::cssom::css_supports::eval_css_supports_condition;
use crate::js_runtime::webidl::cssom::media_query::{MediaEnv, eval_media_query_with_env};
use crate::layout::fast_hash::{FastMap, FxBuildHasher};
pub(crate) use crate::layout::selector_buckets::{
    BucketKey, BucketTarget, SubjectClassification, classify_selector,
};

use crate::net::{ENOUGH_SESSIONS, HttpClient, Session};

use super::CompiledDecl;
use layer_tree::LayerTree;
use parse::parse_stylesheet;

#[path = "layer_tree.rs"]
mod layer_tree;
#[path = "sheet_parse.rs"]
mod parse;
#[path = "sheet_weight.rs"]
mod sheet_weight;

/// Default maximum cached stylesheets in the process-wide LRU cache.
pub(crate) const DEFAULT_MAX_CACHED_SHEETS: usize = 256;
/// Default total byte cap for the process-wide stylesheet LRU cache.
pub(crate) const DEFAULT_MAX_CACHED_BYTES: usize = 16 * 1024 * 1024;
/// Single stylesheets larger than this cap are parsed directly without
/// evicting existing LRU entries.
pub(crate) const DEFAULT_MAX_SINGLE_SHEET_BYTES: usize = 8 * 1024 * 1024;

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
    pub(crate) decls: Box<[Arc<ParsedDecl>]>,
    /// Those of them that matter for the layout or for the text of a page.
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
    /// The text that was parsed.
    pub(crate) source: Box<str>,
    pub(crate) source_hash: u64,
    /// How much memory all of it takes.
    pub(crate) bytes: usize,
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
    sheet: Arc<ParsedStylesheet>,
    /// Who has parsed the sheet, until [`ENOUGH_SESSIONS`] have.
    sessions: Vec<Session>,
    occupied: bool,
}

impl LruSlot {
    /// Whether the pages of `session` may find the sheet here. They can measure
    /// whether it had to be parsed, and must not learn from that what another
    /// session has loaded.
    fn is_open_to(&self, session: &Session) -> bool {
        self.sessions.len() >= ENOUGH_SESSIONS
            || self.sessions.iter().any(|known| known.ptr_eq(session))
    }
}

/// A sheet that a page parses at this moment. Others of its session that need it
/// wait for the result.
struct Work {
    hash: u64,
    session: Session,
    result: Arc<OnceLock<Arc<ParsedStylesheet>>>,
}

/// What the cache has for a page that needs a sheet.
enum Found {
    Sheet(Arc<ParsedStylesheet>),
    /// The page parses the sheet, unless another one does so already.
    Work(Arc<OnceLock<Arc<ParsedStylesheet>>>),
}

/// Bounded O(1) safe doubly-linked LRU cache keyed by `(hash, exact source)`.
pub(crate) struct SheetCache {
    max_entries: usize,
    max_bytes: usize,
    max_single_bytes: usize,
    slots: Vec<LruSlot>,
    free_slots: Vec<usize>,
    buckets: FastMap<u64, Vec<usize>>,
    works: Vec<Work>,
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
            works: Vec::new(),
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
            s.occupied && s.sheet.source.as_ref() == css_text
        })
    }

    /// Look up `css_text` in the LRU cache without parsing. Promotes hits to MRU.
    fn lookup_existing(
        &mut self,
        hash: u64,
        css_text: &str,
        session: &Session,
    ) -> Option<Arc<ParsedStylesheet>> {
        let found = self.find_slot(hash, css_text);
        let Some(found) = found.filter(|&idx| self.slots[idx].is_open_to(session)) else {
            self.misses += 1;
            return None;
        };
        self.move_to_front(found);
        self.hits += 1;
        Some(Arc::clone(&self.slots[found].sheet))
    }

    /// Look up `css_text`, or join those who parse it for `session`.
    fn find(&mut self, hash: u64, css_text: &str, session: &Session) -> Found {
        if let Some(sheet) = self.lookup_existing(hash, css_text, session) {
            return Found::Sheet(sheet);
        }
        let mut works = self.works.iter();
        let same = works.find(|work| work.hash == hash && work.session.ptr_eq(session));
        let result = same.map(|work| Arc::clone(&work.result));
        Found::Work(result.unwrap_or_else(|| {
            let result = Arc::new(OnceLock::new());
            self.works.push(Work {
                hash,
                session: session.clone(),
                result: Arc::clone(&result),
            });
            result
        }))
    }

    /// `sheet` is there. Nobody needs to wait for it any more.
    fn finish(&mut self, sheet: Arc<ParsedStylesheet>, session: &Session) -> Arc<ParsedStylesheet> {
        let hash = sheet.source_hash;
        self.works
            .retain(|work| work.hash != hash || !work.session.ptr_eq(session));
        self.insert_parsed(sheet, session)
    }

    /// Keep a sheet that `session` has parsed, evicting LRU tail entries until
    /// within `max_entries` and `max_bytes`. Returns the one that others have,
    /// if there is one, so that it is in memory only once.
    fn insert_parsed(
        &mut self,
        sheet: Arc<ParsedStylesheet>,
        session: &Session,
    ) -> Arc<ParsedStylesheet> {
        let hash = sheet.source_hash;
        if let Some(existing) = self.find_slot(hash, &sheet.source) {
            self.move_to_front(existing);
            let slot = &mut self.slots[existing];
            if !slot.is_open_to(session) {
                slot.sessions.push(session.clone());
            }
            return Arc::clone(&slot.sheet);
        }
        let entry_bytes = sheet.bytes;
        if self.max_entries == 0 || entry_bytes > self.max_single_bytes {
            return sheet;
        }
        while self.entries >= self.max_entries
            || (self.entries > 0 && self.total_bytes.saturating_add(entry_bytes) > self.max_bytes)
        {
            if !self.evict_tail() {
                break;
            }
        }
        if self.total_bytes.saturating_add(entry_bytes) > self.max_bytes {
            return sheet;
        }

        let slot = LruSlot {
            prev: None,
            next: self.head,
            sheet: Arc::clone(&sheet),
            sessions: vec![session.clone()],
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
        sheet
    }

    #[cfg(test)]
    fn get_or_parse(&mut self, css_text: &str, session: &Session) -> Arc<ParsedStylesheet> {
        let hash = hash_of(css_text);
        self.lookup_existing(hash, css_text, session)
            .unwrap_or_else(|| self.insert_parsed(parse_stylesheet(css_text, hash), session))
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
        let sheet = &self.slots[idx].sheet;
        let (hash, bytes) = (sheet.source_hash, sheet.bytes);
        self.slots[idx].occupied = false;
        self.slots[idx].prev = None;
        self.slots[idx].next = None;
        self.slots[idx].sessions = Vec::new();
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
            source: Box::from(""),
            source_hash: hash_of(""),
            bytes: 0,
            items: Box::new([]),
            has_property_rules: false,
            flat_unconditional: Some(Arc::from([])),
        })
    }))
}

/// Look up or parse `css_text` in the process-wide bounded LRU cache.
///
/// The cache is not locked while a page parses, so others can use it. If several
/// tabs of a session need the same sheet at the same time, one of them parses it
/// and the rest wait for that.
pub(crate) fn get_or_parse_stylesheet(css_text: &str) -> Arc<ParsedStylesheet> {
    if css_text.trim().is_empty() {
        return empty_parsed_stylesheet();
    }
    let hash = hash_of(css_text);
    let session = with_fetch_client(HttpClient::session).unwrap_or_default();
    let cache = || {
        global_cache()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    };
    let found = cache().find(hash, css_text, &session);
    let work = match found {
        Found::Sheet(sheet) => return sheet,
        Found::Work(work) => work,
    };
    let sheet = work.get_or_init(|| {
        let sheet = parse_stylesheet(css_text, hash);
        cache().finish(sheet, &session)
    });
    if *sheet.source == *css_text {
        return Arc::clone(sheet);
    }
    // Another text with the same hash.
    parse_stylesheet(css_text, hash)
}

/// Snapshot process-wide stylesheet cache statistics (for diagnostics & tests).
pub fn global_sheet_cache_stats() -> SheetCacheStats {
    global_cache().lock().map(|g| g.stats()).unwrap_or_default()
}

/// The hash that the cache finds a sheet by. It need not be a strong one, as the
/// texts are compared too.
fn hash_of(css_text: &str) -> u64 {
    FxBuildHasher.hash_one(css_text)
}

// ---------------------------------------------------------------------------
// Document-wide CSS Cascading Level 5 `@layer` tree + `@media` evaluator
// ---------------------------------------------------------------------------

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
                        let _ = self.layer_tree.named(cur_layer, name);
                    }
                }
                ParsedSheetItem::LayerBlock { name, items } => {
                    let child = match name.as_deref() {
                        Some(n) => self.layer_tree.named(cur_layer, n),
                        None => self.layer_tree.anonymous(cur_layer),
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
                ctx.raw_rules.push((LayerTree::ROOT, Arc::clone(r)));
            }
            continue;
        }
        ctx.eval_items(&sheet.items, LayerTree::ROOT);
    }

    let has_layers = !ctx.layer_tree.is_empty();
    let ranks = if has_layers {
        ctx.layer_tree.ranks()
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
/// `DomState::cached_rules` compatibility.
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
#[path = "sheet_cache_tests.rs"]
mod tests;
