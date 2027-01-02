//! Pre-compiled, bucketed layout CSS rule index (`CompiledLayoutRuleIndex`).
//!
//! Built once per document stylesheet snapshot (cached inside `DomState`) so
//! repeated layout passes during SPA scrolling avoid:
//! - Rebuilding selector buckets across thousands of CSS rules
//! - Dumping `:where(...)` / `:is(...)` / `[attr]` / `:root` selectors into
//!   `Bucket::Universal`
//! - Re-tokenizing and re-parsing static CSS declaration strings on every element
//! - Per-element `HashMap<String, ...>` / `String` cascade allocations

#[path = "rule_cascade.rs"]
mod cascade;
#[path = "sheet_cache.rs"]
pub(crate) mod sheet_cache;

pub(crate) use cascade::TreeResolveInput;
pub use sheet_cache::{SheetCacheStats, global_sheet_cache_stats};

use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

use crate::css_parser::{Declaration, parse_declaration_list};
use crate::css_selectors::ast::Selector;
use crate::css_selectors::{compute_specificity, selector_has_pseudo_element};
use crate::dom::node::ElementData;
use crate::js_runtime::state::CachedRule;
use crate::layout::bloom::{
    AncestorFilterTable, AncestorKey, AncestorMask, collect_referenced_attrs,
    extract_required_ancestor_keys,
};
use crate::layout::dependencies::Dependencies;
use crate::layout::fast_hash::{FastMap, FastSet};
use crate::layout::invalidation::{InvalidationBuilder, StyleInvalidationFlags};
use crate::layout::rules::{CompiledDeclAction, LayoutProp, LayoutRule, compile_declaration};
use crate::layout::selector_buckets::{
    BucketKey, BucketTarget, SubjectClassification, classify_selector,
};

/// A declaration that matters for the layout or for the text of a page. Rules
/// with the same declaration share what it does.
#[derive(Debug, Clone)]
pub(crate) struct CompiledDecl {
    prop: LayoutProp,
    important: bool,
    action: Arc<CompiledDeclAction>,
}

impl CompiledDecl {
    /// `None` if the declaration does not matter or is not valid.
    pub(crate) fn of(declaration: &Declaration<'_>) -> Option<Self> {
        let prop = LayoutProp::from_name(declaration.name)?;
        let action = compile_declaration(prop, &declaration.value)?;
        Some(Self {
            prop,
            important: declaration.important,
            action: Arc::new(action),
        })
    }

    fn of_text(name: &str, value: &str) -> Option<Self> {
        let text = format!("{name}:{value}");
        let (declarations, _) = parse_declaration_list(&text);
        Self::of(declarations.first()?)
    }
}

#[derive(Debug, Clone)]
struct CompiledSelectorEntry {
    selector: Selector,
    layer_rank: u32,
    spec_a: u32,
    spec_b: u32,
    spec_c: u32,
    source_order: u32,
    decls: Arc<[CompiledDecl]>,
    /// True iff `selector` consists of a single simple selector matching its
    /// exact index bucket (`#id`, `.cls`, `tag`, or bare `[attr]`), allowing
    /// O(1) bucket match without re-running `matches_selector`.
    trivial_bucket_match: bool,
    /// Exact 256-bit ancestor mask of keys unconditionally required by
    /// `selector` (empty when no ancestor constraint is indexed).
    required_ancestor_mask: AncestorMask,
}

/// Contiguous slice range inside [`CompiledLayoutRuleIndex::bucket_entries`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct BucketRange {
    start: u32,
    len: u32,
}

impl BucketRange {
    #[inline]
    fn is_empty(self) -> bool {
        self.len == 0
    }
}

/// Unified single-probe metadata per `#id` / `.class` / `tag` / `[attr]` key:
/// subject rules, direct-parent child rules, and ancestor filter bit slot(s).
#[derive(Debug, Clone, Copy, Default)]
struct KeySlot {
    subject: BucketRange,
    parent: BucketRange,
    anc_exact: Option<u8>,
    anc_overflow: Option<(u8, u8)>,
}

/// Pre-compiled, owned layout rule index cached across layout passes.
#[derive(Debug, Default)]
pub struct CompiledLayoutRuleIndex {
    entries: Vec<CompiledSelectorEntry>,
    /// Single flat contiguous arena holding all subject & parent bucket entries.
    bucket_entries: Vec<u32>,
    by_id: FastMap<Box<str>, KeySlot>,
    by_class: FastMap<Box<str>, KeySlot>,
    by_tag: FastMap<Box<str>, KeySlot>,
    by_attr: FastMap<Box<str>, KeySlot>,
    has_parent_buckets: bool,
    ancestor_filter: AncestorFilterTable,
    invalidation_flags: StyleInvalidationFlags,
    dependencies: Arc<Dependencies>,
    root_only: Vec<u32>,
    universal: Vec<u32>,
    referenced_attrs: FastSet<Box<str>>,
}

/// The rules of one document, compiled for the layout and for the readers of
/// its text when the first of them comes.
#[derive(Debug)]
pub(crate) struct DocumentRules {
    /// Another one after each change of the rules.
    pub(crate) version: u64,
    pub(crate) active: Arc<[sheet_cache::ActiveSheetRule]>,
    layout: OnceCell<Arc<CompiledLayoutRuleIndex>>,
    readers: OnceCell<Arc<CompiledLayoutRuleIndex>>,
}

impl DocumentRules {
    pub(crate) fn new(version: u64, active: Arc<[sheet_cache::ActiveSheetRule]>) -> Self {
        Self {
            version,
            active,
            layout: OnceCell::new(),
            readers: OnceCell::new(),
        }
    }

    /// The rules that can move or resize a box.
    pub(crate) fn layout(&self) -> &Arc<CompiledLayoutRuleIndex> {
        self.layout
            .get_or_init(|| self.compile(LayoutProp::moves_boxes))
    }

    /// The rules that decide which text shows up, and on which line: few of
    /// them in most style sheets. See [`crate::view`].
    pub(crate) fn readers(&self) -> &Arc<CompiledLayoutRuleIndex> {
        self.readers
            .get_or_init(|| self.compile(LayoutProp::is_read))
    }

    fn compile(&self, matters: fn(LayoutProp) -> bool) -> Arc<CompiledLayoutRuleIndex> {
        let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::EnsureDocRulesCompileIdx);
        let compiled = self.active.iter().map(|r| {
            let decls = Arc::clone(&r.rule.layout_decls);
            let selectors = r.rule.selectors.as_slice();
            (selectors, decls, r.layer_rank, r.source_order)
        });
        Arc::new(CompiledLayoutRuleIndex::build_prepared(compiled, matters))
    }

    /// Whether the attribute `name` can matter for the layout. True before
    /// the first layout, so that no change is missed.
    pub(crate) fn can_move_boxes(&self, name: &str) -> bool {
        let layout = self.layout.get();
        layout.is_none_or(|index| index.references_attr(name))
    }
}

#[derive(Default)]
struct StagingBuckets {
    by_id: FastMap<String, (Vec<u32>, Vec<u32>)>,
    by_class: FastMap<String, (Vec<u32>, Vec<u32>)>,
    by_tag: FastMap<String, (Vec<u32>, Vec<u32>)>,
    by_attr: FastMap<String, (Vec<u32>, Vec<u32>)>,
    has_parent_buckets: bool,
}

impl StagingBuckets {
    fn insert(&mut self, target: BucketTarget, entry_idx: u32) {
        let (is_parent, key) = match target {
            BucketTarget::Subject(k) => (false, k),
            BucketTarget::Parent(k) => {
                self.has_parent_buckets = true;
                (true, k)
            }
        };
        let pair = match key {
            BucketKey::Id(id) => self.by_id.entry(id).or_default(),
            BucketKey::Class(cls) => self.by_class.entry(cls).or_default(),
            BucketKey::Tag(tag) => self.by_tag.entry(tag).or_default(),
            BucketKey::Attr(attr) => self.by_attr.entry(attr).or_default(),
        };
        let vec = if is_parent { &mut pair.1 } else { &mut pair.0 };
        if vec.last().copied() != Some(entry_idx) {
            vec.push(entry_idx);
        }
    }
}

fn flatten_bucket_map(
    staging: FastMap<String, (Vec<u32>, Vec<u32>)>,
    arena: &mut Vec<u32>,
) -> FastMap<Box<str>, KeySlot> {
    let mut out = FastMap::with_capacity_and_hasher(staging.len(), Default::default());
    for (key, (subj, par)) in staging {
        let subject = push_range(arena, &subj);
        let parent = push_range(arena, &par);
        out.insert(
            key.into_boxed_str(),
            KeySlot {
                subject,
                parent,
                anc_exact: None,
                anc_overflow: None,
            },
        );
    }
    out
}

#[inline]
fn push_range(arena: &mut Vec<u32>, items: &[u32]) -> BucketRange {
    if items.is_empty() {
        return BucketRange::default();
    }
    let start = arena.len() as u32;
    arena.extend_from_slice(items);
    BucketRange {
        start,
        len: items.len() as u32,
    }
}

#[inline]
fn merge_anc_slot(
    map: &mut FastMap<Box<str>, KeySlot>,
    key: &str,
    exact: Option<u8>,
    overflow: Option<(u8, u8)>,
) {
    if let Some(slot) = map.get_mut(key) {
        if exact.is_some() {
            slot.anc_exact = exact;
        }
        if overflow.is_some() {
            slot.anc_overflow = overflow;
        }
    } else {
        map.insert(
            key.into(),
            KeySlot {
                subject: BucketRange::default(),
                parent: BucketRange::default(),
                anc_exact: exact,
                anc_overflow: overflow,
            },
        );
    }
}

impl CompiledLayoutRuleIndex {
    /// Compile an index from borrowed [`LayoutRule`]s.
    pub fn from_layout_rules(rules: &[LayoutRule<'_>]) -> Self {
        Self::build(rules.iter().map(|r| (r.selectors, r.declarations)))
    }

    /// Compile an index from owned [`CachedRule`]s stored on `DomState`.
    pub fn from_cached_rules(rules: &[CachedRule]) -> Self {
        Self::build(
            rules
                .iter()
                .map(|r| (r.selectors.as_slice(), &r.declarations)),
        )
    }

    fn build<'a>(
        rules: impl Iterator<Item = (&'a [Selector], &'a HashMap<String, String>)>,
    ) -> Self {
        let unlayered = sheet_cache::UNLAYERED_RANK;
        let compiled = rules.enumerate().map(|(i, (selectors, decls))| {
            let compiled: Arc<[CompiledDecl]> = decls
                .iter()
                .filter_map(|(name, value)| CompiledDecl::of_text(name, value))
                .collect();
            (selectors, compiled, unlayered, i as u32)
        });
        Self::build_prepared(compiled, LayoutProp::moves_boxes)
    }

    /// Compile the rules that have a declaration which `matters`, from
    /// pre-compiled declarations.
    fn build_prepared<'a>(
        rules: impl Iterator<Item = (&'a [Selector], Arc<[CompiledDecl]>, u32, u32)>,
        matters: fn(LayoutProp) -> bool,
    ) -> Self {
        let mut index = Self::default();
        let mut staging = StagingBuckets::default();
        let mut pending_anc_keys: Vec<(u32, u8, Vec<AncestorKey>)> = Vec::new();
        let mut inv_builder = InvalidationBuilder::default();
        let mut dependencies = Dependencies::default();

        for (selectors, decls, layer_rank, source_order) in rules {
            if !decls.iter().any(|decl| matters(decl.prop)) {
                continue;
            }
            for selector in selectors {
                if selector_has_pseudo_element(selector) {
                    continue;
                }
                collect_referenced_attrs(selector, &mut index.referenced_attrs);
                inv_builder.add_selector(selector);
                dependencies.add(selector);
                let s = compute_specificity(selector);
                let classification = classify_selector(selector);
                let trivial_bucket_match =
                    matches!(classification, SubjectClassification::Trivial(_));
                let entry_idx = index.entries.len() as u32;
                index.entries.push(CompiledSelectorEntry {
                    selector: selector.clone(),
                    layer_rank,
                    spec_a: s.a,
                    spec_b: s.b,
                    spec_c: s.c,
                    source_order,
                    decls: Arc::clone(&decls),
                    trivial_bucket_match,
                    required_ancestor_mask: AncestorMask::EMPTY,
                });

                let tier = match &classification {
                    SubjectClassification::Universal => 0,
                    SubjectClassification::Targets(ts)
                        if ts.iter().any(|t| {
                            matches!(
                                t,
                                BucketTarget::Subject(BucketKey::Tag(_) | BucketKey::Attr(_))
                                    | BucketTarget::Parent(_)
                            )
                        }) =>
                    {
                        1
                    }
                    _ => 2,
                };
                if !trivial_bucket_match {
                    let keys = extract_required_ancestor_keys(selector);
                    if !keys.is_empty() {
                        pending_anc_keys.push((entry_idx, tier, keys));
                    }
                }

                match classification {
                    SubjectClassification::Trivial(key) => {
                        staging.insert(BucketTarget::Subject(key), entry_idx);
                    }
                    SubjectClassification::Targets(targets) => {
                        for target in targets {
                            staging.insert(target, entry_idx);
                        }
                    }
                    SubjectClassification::RootOnly => index.root_only.push(entry_idx),
                    SubjectClassification::Universal => index.universal.push(entry_idx),
                }
            }
        }

        index
            .ancestor_filter
            .finalize_entries(pending_anc_keys, |entry_idx, mask| {
                index.entries[entry_idx as usize].required_ancestor_mask = mask;
            });
        index.invalidation_flags = inv_builder.finish(&mut index.ancestor_filter);
        index.dependencies = Arc::new(dependencies);

        index.has_parent_buckets = staging.has_parent_buckets;
        index.by_id = flatten_bucket_map(staging.by_id, &mut index.bucket_entries);
        index.by_class = flatten_bucket_map(staging.by_class, &mut index.bucket_entries);
        index.by_tag = flatten_bucket_map(staging.by_tag, &mut index.bucket_entries);
        index.by_attr = flatten_bucket_map(staging.by_attr, &mut index.bucket_entries);

        index.ancestor_filter.visit_slot_keys(
            |k, e, o| merge_anc_slot(&mut index.by_id, k, e, o),
            |k, e, o| merge_anc_slot(&mut index.by_class, k, e, o),
            |k, e, o| merge_anc_slot(&mut index.by_tag, k, e, o),
            |k, e, o| merge_anc_slot(&mut index.by_attr, k, e, o),
        );

        index
    }

    /// Return `true` if no layout-affecting selectors were indexed.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Return `true` if `attr_lower` (already ASCII-lowercased) appears in any
    /// attribute selector or attribute-backed pseudo-class of any layout rule.
    pub fn references_attr(&self, attr_lower: &str) -> bool {
        self.referenced_attrs.contains(attr_lower)
    }

    /// Number of selectors that fell back to `Bucket::Universal` (diagnostics/tests).
    #[cfg(test)]
    pub(crate) fn universal_len(&self) -> usize {
        self.universal.len()
    }

    pub(crate) fn dependencies(&self) -> &Arc<Dependencies> {
        &self.dependencies
    }

    /// Precomputed Blink-style stylesheet invalidation flags for incremental layout.
    #[inline]
    pub(crate) fn invalidation_flags(&self) -> &StyleInvalidationFlags {
        &self.invalidation_flags
    }

    /// Compute the exact ancestor mask contribution of `elem` against the
    /// stylesheet's indexed ancestor keys (only keys referenced by rules).
    #[inline]
    pub fn element_ancestor_mask(&self, elem: &ElementData) -> AncestorMask {
        self.ancestor_filter.element_mask(elem)
    }
}

#[cfg(test)]
#[path = "rule_index_tests.rs"]
mod tests;
