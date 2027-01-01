//! Pre-compiled, bucketed layout CSS rule index (`CompiledLayoutRuleIndex`).
//!
//! Built once per document stylesheet snapshot (cached inside `DomState`) so
//! repeated layout passes during SPA scrolling avoid:
//! - Rebuilding selector buckets across thousands of CSS rules
//! - Dumping `:where(...)` / `:is(...)` / `[attr]` / `:root` selectors into
//!   `Bucket::Universal`
//! - Re-tokenizing and re-parsing static CSS declaration strings on every element
//! - Per-element `HashMap<String, ...>` / `String` cascade allocations

#[path = "sheet_cache.rs"]
pub(crate) mod sheet_cache;

pub use sheet_cache::{SheetCacheStats, global_sheet_cache_stats};

use std::collections::HashMap;
use std::sync::Arc;

use crate::css_parser::parse_declaration_list;
use crate::css_selectors::Element;
use crate::css_selectors::ast::Selector;
use crate::css_selectors::{compute_specificity, matches_selector, selector_has_pseudo_element};
use crate::dom::Dom;
use crate::dom::element::DomElement;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::js_runtime::state::CachedRule;
use crate::layout::bloom::{
    AncestorFilterTable, AncestorKey, AncestorMask, collect_referenced_attrs,
    extract_required_ancestor_keys,
};
use crate::layout::direct_style::{
    ResolvedTaffyStyle, apply_compiled_action_direct, finalize_direct_borders,
};
use crate::layout::fast_hash::{FastMap, FastSet, split_ascii_whitespace};
use crate::layout::invalidation::{InvalidationBuilder, StyleInvalidationFlags};
use crate::layout::resolve::ResolveContext;
use crate::layout::rules::{
    CascadeRank, CompiledDeclAction, ElementLayoutStyle, LayoutProp, LayoutRule,
    apply_compiled_action, compile_declaration, format_component_values, strip_important_flag,
};
use crate::layout::selector_buckets::{
    BucketKey, BucketTarget, SubjectClassification, classify_selector,
};

#[derive(Debug, Clone)]
pub(crate) struct CompiledDecl {
    prop: LayoutProp,
    important: bool,
    action: CompiledDeclAction,
}

/// Pre-compile one layout-affecting CSS declaration for storage inside a
/// cached [`sheet_cache::ParsedStyleRule`].
pub(crate) fn compile_layout_decl(
    raw_name: &str,
    raw_val: &str,
    important: bool,
) -> Option<CompiledDecl> {
    let prop = LayoutProp::from_name(raw_name)?;
    let (clean_val, trailing_imp) = strip_important_flag(raw_val);
    let action = compile_declaration(prop, clean_val)?;
    Some(CompiledDecl {
        prop,
        important: important || trailing_imp,
        action,
    })
}

/// CSS Cascading Level 5 priority tuple for compiled layout resolution:
/// `(important, is_inline, eff_layer, CascadeRank)` where `eff_layer` enforces
/// `@layer` precedence (reversed for `!important` author declarations) before
/// specificity and source order in [`CascadeRank`].
type IndexCascadeRank = (bool, bool, u32, CascadeRank);

#[inline]
fn layout_rank(
    important: bool,
    is_inline: bool,
    layer: u32,
    spec: (u32, u32, u32),
    order: u32,
) -> IndexCascadeRank {
    let eff = match (is_inline, important) {
        (true, _) => sheet_cache::UNLAYERED_RANK,
        (false, true) => u32::MAX - layer,
        (false, false) => layer,
    };
    let base: CascadeRank = (important, is_inline, spec.0, spec.1, spec.2, order);
    (important, is_inline, eff, base)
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

enum CascadeVal<'a> {
    Borrowed(&'a CompiledDeclAction),
    Owned(CompiledDeclAction),
}

impl CascadeVal<'_> {
    fn as_action(&self) -> &CompiledDeclAction {
        match self {
            Self::Borrowed(a) => a,
            Self::Owned(a) => a,
        }
    }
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

/// Per-node borrowed inputs for [`CompiledLayoutRuleIndex::resolve_element_for_tree`].
pub(crate) struct TreeResolveInput<'a> {
    pub dom: &'a Dom,
    pub node_id: NodeId,
    pub elem: &'a ElementData,
    pub ctx: &'a ResolveContext,
    pub ancestor_mask: AncestorMask,
    pub parent_cand_range: (usize, usize),
}

/// Optional tree-walk scratch state enabling single-probe subject + ancestor
/// mask + child parent-candidate collection in one pass over `elem.attrs`.
struct TreeProbeCtx<'a> {
    parent_cand_range: (usize, usize),
    parent_cand_buf: &'a mut Vec<u32>,
    elem_mask: &'a mut AncestorMask,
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
    root_only: Vec<u32>,
    universal: Vec<u32>,
    referenced_attrs: FastSet<Box<str>>,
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

    /// Compile an index directly from cached [`sheet_cache::ActiveSheetRule`]s,
    /// reusing pre-compiled `layout_decls` without re-parsing CSS values.
    pub(crate) fn from_active_rules(rules: &[sheet_cache::ActiveSheetRule]) -> Self {
        Self::build_prepared(
            rules
                .iter()
                .filter(|r| !r.rule.layout_decls.is_empty())
                .map(|r| {
                    let decls = Arc::clone(&r.rule.layout_decls);
                    (
                        r.rule.selectors.as_slice(),
                        decls,
                        r.layer_rank,
                        r.source_order,
                    )
                }),
        )
    }

    fn build<'a>(
        rules: impl Iterator<Item = (&'a [Selector], &'a HashMap<String, String>)>,
    ) -> Self {
        let unlayered = sheet_cache::UNLAYERED_RANK;
        Self::build_prepared(rules.enumerate().filter_map(|(i, (selectors, decls))| {
            let compiled: Vec<CompiledDecl> = decls
                .iter()
                .filter_map(|(k, v)| compile_layout_decl(k, v, false))
                .collect();
            (!compiled.is_empty()).then(|| (selectors, Arc::from(compiled), unlayered, i as u32))
        }))
    }

    fn build_prepared<'a>(
        rules: impl Iterator<Item = (&'a [Selector], Arc<[CompiledDecl]>, u32, u32)>,
    ) -> Self {
        let mut index = Self::default();
        let mut staging = StagingBuckets::default();
        let mut pending_anc_keys: Vec<(u32, u8, Vec<AncestorKey>)> = Vec::new();
        let mut inv_builder = InvalidationBuilder::default();

        for (selectors, decls, layer_rank, source_order) in rules {
            for selector in selectors {
                if selector_has_pseudo_element(selector) {
                    continue;
                }
                collect_referenced_attrs(selector, &mut index.referenced_attrs);
                inv_builder.add_selector(selector);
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

        inv_builder.register_has_keys(&mut index.ancestor_filter);
        index
            .ancestor_filter
            .finalize_entries(pending_anc_keys, |entry_idx, mask| {
                index.entries[entry_idx as usize].required_ancestor_mask = mask;
            });
        index.invalidation_flags = inv_builder.finish(&mut index.ancestor_filter);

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

    #[inline]
    fn bucket_slice(&self, range: BucketRange) -> &[u32] {
        let start = range.start as usize;
        &self.bucket_entries[start..start + range.len as usize]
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

    /// Resolve winning layout declarations for `node_id` using a zero-HashMap
    /// fixed stack cascade array and pre-parsed declaration actions.
    pub fn resolve_element(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
    ) -> ElementLayoutStyle {
        self.resolve_element_with_mask(dom, node_id, elem, ctx, AncestorMask::ALL)
    }

    /// Resolve winning layout declarations for `node_id` with a precomputed
    /// exact 256-bit ancestor mask for O(1) zero-FP rejection of ancestor rules.
    pub fn resolve_element_with_mask(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
        ancestor_mask: AncestorMask,
    ) -> ElementLayoutStyle {
        let mut out = ElementLayoutStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];
        self.cascade_element(dom, node_id, elem, ancestor_mask, None, |action| {
            apply_compiled_action(action, ctx, &mut out, &mut border_visible);
        });

        // CSS Backgrounds & Borders Level 3 §3.3: initial `border-style` is
        // `none`, so computed border-width is `0px` unless a visible border
        // style is active; a visible style with no explicit width uses `3px`.
        for (visible, border) in border_visible.iter().zip(out.explicit_borders.iter_mut()) {
            match visible {
                Some(true) if border.is_none() => *border = Some(3.0),
                Some(true) => {}
                Some(false) | None => *border = Some(0.0),
            }
        }

        out
    }

    /// Resolve winning layout declarations for `node_id` directly into a
    /// stack-allocated [`ResolvedTaffyStyle`] with zero intermediate `HashMap`
    /// allocations (standalone callers without pre-collected parent candidates).
    #[cfg(test)]
    pub(crate) fn resolve_element_to_taffy(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
        ancestor_mask: AncestorMask,
    ) -> ResolvedTaffyStyle {
        let mut out = ResolvedTaffyStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];
        let mut explicit_borders: [Option<f32>; 4] = [None; 4];
        self.cascade_element(dom, node_id, elem, ancestor_mask, None, |action| {
            apply_compiled_action_direct(
                action,
                ctx,
                &mut out,
                &mut border_visible,
                &mut explicit_borders,
            );
        });
        finalize_direct_borders(&mut out, &border_visible, &explicit_borders);
        out
    }

    /// Single-probe tree-walk resolution for [`crate::layout::LayoutEngine`]:
    /// resolves `input.node_id`'s [`ResolvedTaffyStyle`] using pre-collected
    /// parent candidate entries (`input.parent_cand_range` inside
    /// `parent_cand_buf`) while simultaneously accumulating `input.elem`'s own
    /// [`AncestorMask`] contribution and appending its direct-parent child
    /// candidates to `parent_cand_buf` (even on currently-empty leaves so
    /// incremental child appends inherit exact ancestor masks and parent rules).
    pub(crate) fn resolve_element_for_tree(
        &self,
        input: TreeResolveInput<'_>,
        parent_cand_buf: &mut Vec<u32>,
    ) -> (ResolvedTaffyStyle, AncestorMask) {
        let mut out = ResolvedTaffyStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];
        let mut explicit_borders: [Option<f32>; 4] = [None; 4];
        let mut elem_mask = AncestorMask::EMPTY;
        self.cascade_element(
            input.dom,
            input.node_id,
            input.elem,
            input.ancestor_mask,
            Some(TreeProbeCtx {
                parent_cand_range: input.parent_cand_range,
                parent_cand_buf,
                elem_mask: &mut elem_mask,
            }),
            |action| {
                apply_compiled_action_direct(
                    action,
                    input.ctx,
                    &mut out,
                    &mut border_visible,
                    &mut explicit_borders,
                );
            },
        );
        finalize_direct_borders(&mut out, &border_visible, &explicit_borders);
        (out, elem_mask)
    }

    /// Shared zero-HashMap stack cascade core feeding every winning
    /// [`CompiledDeclAction`] in ascending `(rank, longhand_priority, prop)`
    /// order to `apply`.
    fn cascade_element(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ancestor_mask: AncestorMask,
        mut tree_ctx: Option<TreeProbeCtx<'_>>,
        mut apply: impl FnMut(&CompiledDeclAction),
    ) {
        let mut winning: [Option<(IndexCascadeRank, CascadeVal<'_>)>; LayoutProp::COUNT] =
            [const { None }; LayoutProp::COUNT];
        let mut style_attr: Option<&str> = None;

        if !self.entries.is_empty()
            && let Some(dom_el) = DomElement::new(dom, node_id)
        {
            let mut consider = |bucket: &[u32]| {
                for &entry_idx in bucket {
                    let entry = &self.entries[entry_idx as usize];
                    if !entry.trivial_bucket_match
                        && (!ancestor_mask.contains_all(entry.required_ancestor_mask)
                            || !matches_selector(&dom_el, &entry.selector))
                    {
                        continue;
                    }
                    for decl in entry.decls.iter() {
                        let rank = layout_rank(
                            decl.important,
                            false,
                            entry.layer_rank,
                            (entry.spec_a, entry.spec_b, entry.spec_c),
                            entry.source_order,
                        );
                        let slot = &mut winning[decl.prop as usize];
                        if slot
                            .as_ref()
                            .is_none_or(|(best_rank, _)| rank >= *best_rank)
                        {
                            *slot = Some((rank, CascadeVal::Borrowed(&decl.action)));
                        }
                    }
                }
            };

            let collect_children = tree_ctx.is_some();
            let has_id = !self.by_id.is_empty();
            let has_cls = !self.by_class.is_empty();
            let has_attr = !self.by_attr.is_empty();
            let has_attr_exact = collect_children && self.ancestor_filter.has_attr_exact();

            let mut on_slot = |slot: KeySlot, tc: &mut Option<TreeProbeCtx<'_>>| {
                if !slot.subject.is_empty() {
                    consider(self.bucket_slice(slot.subject));
                }
                if collect_children && let Some(tc) = tc.as_mut() {
                    if let Some(bit) = slot.anc_exact {
                        tc.elem_mask.set_bit(bit);
                    }
                    if let Some(bits) = slot.anc_overflow {
                        tc.elem_mask.set_overflow_bits(bits);
                    }
                    if !slot.parent.is_empty() {
                        tc.parent_cand_buf
                            .extend_from_slice(self.bucket_slice(slot.parent));
                    }
                }
            };

            for attr in &elem.attrs {
                let name = attr.name.local.as_str();
                if name.eq_ignore_ascii_case("class") {
                    if has_cls {
                        for cls in split_ascii_whitespace(&attr.value) {
                            if let Some(&slot) = self.by_class.get(cls) {
                                on_slot(slot, &mut tree_ctx);
                            }
                        }
                    }
                } else if name.eq_ignore_ascii_case("style") {
                    style_attr = Some(attr.value.as_str());
                } else if name.eq_ignore_ascii_case("id")
                    && has_id
                    && let Some(&slot) = self.by_id.get(attr.value.as_str())
                {
                    on_slot(slot, &mut tree_ctx);
                }
                if has_attr && let Some(slot) = lookup_ci_slot(&self.by_attr, name) {
                    on_slot(slot, &mut tree_ctx);
                }
                if has_attr_exact && let Some(tc) = tree_ctx.as_mut() {
                    self.ancestor_filter
                        .apply_attr_exact(name, &attr.value, tc.elem_mask);
                }
            }

            if !self.by_tag.is_empty()
                && let Some(slot) = lookup_ci_slot(&self.by_tag, elem.name.local.as_str())
            {
                on_slot(slot, &mut tree_ctx);
            }

            if let Some(tc) = tree_ctx {
                let (p_start, p_len) = tc.parent_cand_range;
                if p_len > 0 {
                    consider(&tc.parent_cand_buf[p_start..p_start + p_len]);
                }
            } else if self.has_parent_buckets
                && let Some(parent_el) = dom_el.parent_element()
                && let Some(parent_elem) = dom.get(parent_el.id).and_then(|n| n.as_element())
            {
                for attr in &parent_elem.attrs {
                    let name = attr.name.local.as_str();
                    if has_cls && name.eq_ignore_ascii_case("class") {
                        for cls in split_ascii_whitespace(&attr.value) {
                            if let Some(&slot) = self.by_class.get(cls)
                                && !slot.parent.is_empty()
                            {
                                consider(self.bucket_slice(slot.parent));
                            }
                        }
                    } else if has_id
                        && name.eq_ignore_ascii_case("id")
                        && let Some(&slot) = self.by_id.get(attr.value.as_str())
                        && !slot.parent.is_empty()
                    {
                        consider(self.bucket_slice(slot.parent));
                    }
                    if has_attr
                        && let Some(slot) = lookup_ci_slot(&self.by_attr, name)
                        && !slot.parent.is_empty()
                    {
                        consider(self.bucket_slice(slot.parent));
                    }
                }
                if !self.by_tag.is_empty()
                    && let Some(slot) =
                        lookup_ci_slot(&self.by_tag, parent_elem.name.local.as_str())
                    && !slot.parent.is_empty()
                {
                    consider(self.bucket_slice(slot.parent));
                }
            }

            if !self.root_only.is_empty()
                && dom.get(node_id).and_then(|n| n.parent).is_some_and(|p| {
                    matches!(dom.get(p).map(|n| &n.data), Some(NodeData::Document))
                })
            {
                consider(&self.root_only);
            }
            if !self.universal.is_empty() {
                consider(&self.universal);
            }
        } else {
            style_attr = elem
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("style"))
                .map(|a| a.value.as_str());
        }

        if let Some(raw_style) = style_attr {
            let (decls, _) = parse_declaration_list(raw_style);
            for (idx, decl) in decls.iter().enumerate() {
                let Some(prop) = LayoutProp::from_name(decl.name) else {
                    continue;
                };
                let raw = format_component_values(&decl.value);
                let (clean, trailing_imp) = strip_important_flag(&raw);
                let Some(action) = compile_declaration(prop, clean) else {
                    continue;
                };
                let is_important = decl.important || trailing_imp;
                let rank = layout_rank(
                    is_important,
                    true,
                    sheet_cache::UNLAYERED_RANK,
                    (0, 0, 0),
                    idx as u32,
                );
                let slot = &mut winning[prop as usize];
                if slot
                    .as_ref()
                    .is_none_or(|(best_rank, _)| rank >= *best_rank)
                {
                    *slot = Some((rank, CascadeVal::Owned(action)));
                }
            }
        }

        let mut active: [(IndexCascadeRank, u8, u8); LayoutProp::COUNT] =
            [((false, false, 0, (false, false, 0, 0, 0, 0)), 0, 0); LayoutProp::COUNT];
        let mut active_len = 0usize;
        for (idx, slot) in winning.iter().enumerate() {
            if let Some((rank, _)) = slot {
                let prop = LayoutProp::ALL[idx];
                active[active_len] = (*rank, prop.longhand_priority(), idx as u8);
                active_len += 1;
            }
        }
        active[..active_len].sort_unstable_by_key(|&(rank, prio, idx)| (rank, prio, idx));

        for &(_, _, idx) in &active[..active_len] {
            if let Some((_, val)) = &winning[idx as usize] {
                apply(val.as_action());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Selector subject bucket classification & attribute reference collection
// ---------------------------------------------------------------------------

#[inline]
fn lookup_ci_slot(map: &FastMap<Box<str>, KeySlot>, key: &str) -> Option<KeySlot> {
    if let Some(&slot) = map.get(key) {
        return Some(slot);
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(key.to_ascii_lowercase().as_str()).copied();
    }
    None
}

#[cfg(test)]
#[path = "rule_index_tests.rs"]
mod tests;
