//! Compiled, bucketed CSSOM selector index (`CompiledCssomIndex`), shorthand
//! expansion, CSS Cascading Level 5 priority resolution (`!important` +
//! `@layer` + specificity + source order + inline), and bounded per-node
//! computed-style cache (`ComputedStyleCache`).
//!
//! Replaces O(rules × ancestors) linear stylesheet scans in `getComputedStyle`
//! / `getPropertyValue` with O(matching buckets) indexed lookup + per-node
//! own-declaration caching invalidated on any stylesheet, DOM, attribute,
//! inline-style, `CSS.registerProperty`, `adoptedStyleSheets`, or `MediaEnv`
//! mutation.

use std::sync::Arc;

use crate::css_selectors::Element;
use crate::css_selectors::ast::{Component, PseudoElement, Selector, SimpleSelector};
use crate::css_selectors::{
    compute_specificity, matches_pseudo_selector, matches_selector, selector_has_pseudo_element,
};
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::dom::{Dom, DomElement};
use crate::js_runtime::webidl::cssom::media_query::MediaEnv;
use crate::layout::bloom::{
    AncestorFilterTable, AncestorKey, AncestorMask, extract_required_ancestor_keys,
};
use crate::layout::fast_hash::{FastMap, split_ascii_whitespace};
use crate::layout::rule_index::sheet_cache::{
    ActiveSheetRule, BucketKey, BucketTarget, ParsedAtProperty, ParsedStyleRule, ParsedStylesheet,
    SubjectClassification, UNLAYERED_RANK, classify_selector, evaluate_document_sheets,
};

use super::shorthand::{CssomRank, apply_decl_with_shorthands, make_rank};
use super::style_engine::DeclList;

/// Hard cap on per-document cached node cascade maps to keep memory strictly
/// bounded even when scripts probe tens of thousands of nodes.
const MAX_COMPUTED_STYLE_CACHE_ENTRIES: usize = 1024;

#[derive(Debug, Clone, Copy, Default)]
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

#[derive(Debug, Clone, Copy, Default)]
struct KeySlot {
    subject: BucketRange,
    parent: BucketRange,
}

#[derive(Debug, Clone)]
struct CssomEntry {
    selector: Selector,
    rule: Arc<ParsedStyleRule>,
    spec_a: u32,
    spec_b: u32,
    spec_c: u32,
    layer_rank: u32,
    source_order: u32,
    trivial_bucket_match: bool,
    required_ancestor_mask: AncestorMask,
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

fn flatten_buckets(
    staging: FastMap<String, (Vec<u32>, Vec<u32>)>,
    arena: &mut Vec<u32>,
) -> FastMap<Box<str>, KeySlot> {
    let mut out = FastMap::with_capacity_and_hasher(staging.len(), Default::default());
    for (k, (subj, par)) in staging {
        let subject = push_range(arena, &subj);
        let parent = push_range(arena, &par);
        out.insert(k.into_boxed_str(), KeySlot { subject, parent });
    }
    out
}

/// Extract the single normalized subject pseudo-element name from `selector`,
/// matching `css_selectors::matches_pseudo_selector` semantics.
fn extract_subject_pseudo_name(selector: &Selector) -> Option<Box<str>> {
    let mut found: Option<Box<str>> = None;
    for comp in selector.components() {
        match comp {
            Component::Combinator(_) => break,
            Component::Simple(SimpleSelector::PseudoElement(pe)) => {
                if found.is_some() {
                    return None;
                }
                let name: Box<str> = match pe {
                    PseudoElement::Before => Box::from("before"),
                    PseudoElement::After => Box::from("after"),
                    PseudoElement::FirstLine => Box::from("first-line"),
                    PseudoElement::FirstLetter => Box::from("first-letter"),
                    PseudoElement::Placeholder => Box::from("placeholder"),
                    PseudoElement::Selection => Box::from("selection"),
                    PseudoElement::Custom(s) => s.to_ascii_lowercase().into_boxed_str(),
                    PseudoElement::Part(_)
                    | PseudoElement::Slotted(_)
                    | PseudoElement::Function(_) => return None,
                };
                found = Some(name);
            }
            Component::Simple(_) => {}
        }
    }
    found
}

/// Pre-compiled bucketed CSSOM index covering ALL CSS properties, `--*` custom
/// properties, and pseudo-element rules (`::before`, `::after`, etc.).
#[derive(Debug, Default)]
pub(crate) struct CompiledCssomIndex {
    entries: Vec<CssomEntry>,
    bucket_entries: Vec<u32>,
    by_id: FastMap<Box<str>, KeySlot>,
    by_class: FastMap<Box<str>, KeySlot>,
    by_tag: FastMap<Box<str>, KeySlot>,
    by_attr: FastMap<Box<str>, KeySlot>,
    has_parent_buckets: bool,
    ancestor_filter: AncestorFilterTable,
    root_only: Vec<u32>,
    universal: Vec<u32>,
    pseudo_entries: Vec<CssomEntry>,
    by_pseudo: FastMap<Box<str>, Vec<u32>>,
    custom_prop_entries: Vec<u32>,
    custom_prop_pseudo_entries: FastMap<Box<str>, Vec<u32>>,
}

impl CompiledCssomIndex {
    /// Compile a full-property CSSOM bucket index from active document rules.
    pub(crate) fn from_active_rules(rules: &[ActiveSheetRule]) -> Self {
        let mut index = Self::default();
        let mut staging = StagingBuckets::default();
        let mut pending_anc_keys: Vec<(u32, u8, Vec<AncestorKey>)> = Vec::new();

        for active in rules {
            if active.rule.decls.is_empty() {
                continue;
            }
            for selector in &active.rule.selectors {
                let s = compute_specificity(selector);
                if selector_has_pseudo_element(selector) {
                    let Some(pseudo_name) = extract_subject_pseudo_name(selector) else {
                        continue;
                    };
                    let p_idx = index.pseudo_entries.len() as u32;
                    index.pseudo_entries.push(CssomEntry {
                        selector: selector.clone(),
                        rule: Arc::clone(&active.rule),
                        spec_a: s.a,
                        spec_b: s.b,
                        spec_c: s.c,
                        layer_rank: active.layer_rank,
                        source_order: active.source_order,
                        trivial_bucket_match: false,
                        required_ancestor_mask: AncestorMask::EMPTY,
                    });
                    index
                        .by_pseudo
                        .entry(pseudo_name.clone())
                        .or_default()
                        .push(p_idx);
                    if active.rule.has_custom_props {
                        index
                            .custom_prop_pseudo_entries
                            .entry(pseudo_name)
                            .or_default()
                            .push(p_idx);
                    }
                    continue;
                }

                let classification = classify_selector(selector);
                let trivial_bucket_match =
                    matches!(classification, SubjectClassification::Trivial(_));
                let entry_idx = index.entries.len() as u32;
                index.entries.push(CssomEntry {
                    selector: selector.clone(),
                    rule: Arc::clone(&active.rule),
                    spec_a: s.a,
                    spec_b: s.b,
                    spec_c: s.c,
                    layer_rank: active.layer_rank,
                    source_order: active.source_order,
                    trivial_bucket_match,
                    required_ancestor_mask: AncestorMask::EMPTY,
                });
                if active.rule.has_custom_props {
                    index.custom_prop_entries.push(entry_idx);
                }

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
                    SubjectClassification::Trivial(k) => {
                        staging.insert(BucketTarget::Subject(k), entry_idx);
                    }
                    SubjectClassification::Targets(targets) => {
                        for t in targets {
                            staging.insert(t, entry_idx);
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
        index.has_parent_buckets = staging.has_parent_buckets;
        index.by_id = flatten_buckets(staging.by_id, &mut index.bucket_entries);
        index.by_class = flatten_buckets(staging.by_class, &mut index.bucket_entries);
        index.by_tag = flatten_buckets(staging.by_tag, &mut index.bucket_entries);
        index.by_attr = flatten_buckets(staging.by_attr, &mut index.bucket_entries);
        index
    }

    #[inline]
    fn bucket_slice(&self, range: BucketRange) -> &[u32] {
        let start = range.start as usize;
        &self.bucket_entries[start..start + range.len as usize]
    }

    #[inline]
    pub(crate) fn has_ancestor_filter(&self) -> bool {
        !self.ancestor_filter.is_empty()
    }

    #[inline]
    pub(crate) fn element_ancestor_mask(&self, elem: &ElementData) -> AncestorMask {
        self.ancestor_filter.element_mask(elem)
    }

    /// Resolve all own cascaded CSS declarations for `(node_id, pseudo)`
    /// combining indexed stylesheet rules (including any unified adopted
    /// sheets) and inline `style=""` with CSS Cascading Level 5 priorities and
    /// shorthand expansion.
    pub(crate) fn resolve_node_own_decls(
        &self,
        dom: &Dom,
        node_id: NodeId,
        pseudo: Option<&str>,
        ancestor_mask: AncestorMask,
    ) -> FastMap<Box<str>, Box<str>> {
        let mut winning: FastMap<Box<str>, (CssomRank, Box<str>)> = FastMap::default();
        let Some(dom_el) = DomElement::new(dom, node_id) else {
            return FastMap::default();
        };
        let Some(elem) = dom.get(node_id).and_then(|n| n.as_element()) else {
            return FastMap::default();
        };

        if let Some(pseudo_name) = pseudo {
            if let Some(indices) = self.by_pseudo.get(pseudo_name) {
                for &idx in indices {
                    let entry = &self.pseudo_entries[idx as usize];
                    if matches_pseudo_selector(&dom_el, &entry.selector, pseudo_name) {
                        apply_entry_decls(entry, &mut winning);
                    }
                }
            }
        } else {
            let mut style_attr: Option<&str> = None;
            if !self.entries.is_empty() {
                let mut consider = |bucket: &[u32]| {
                    for &entry_idx in bucket {
                        let entry = &self.entries[entry_idx as usize];
                        if !entry.trivial_bucket_match
                            && (!ancestor_mask.contains_all(entry.required_ancestor_mask)
                                || !matches_selector(&dom_el, &entry.selector))
                        {
                            continue;
                        }
                        apply_entry_decls(entry, &mut winning);
                    }
                };

                let has_id = !self.by_id.is_empty();
                let has_cls = !self.by_class.is_empty();
                let has_attr = !self.by_attr.is_empty();
                for attr in &elem.attrs {
                    let name = attr.name.local.as_str();
                    if name.eq_ignore_ascii_case("class") {
                        if has_cls {
                            for cls in split_ascii_whitespace(&attr.value) {
                                if let Some(&slot) = self.by_class.get(cls)
                                    && !slot.subject.is_empty()
                                {
                                    consider(self.bucket_slice(slot.subject));
                                }
                            }
                        }
                    } else if name.eq_ignore_ascii_case("style") {
                        style_attr = Some(attr.value.as_str());
                    } else if name.eq_ignore_ascii_case("id")
                        && has_id
                        && let Some(&slot) = self.by_id.get(attr.value.as_str())
                        && !slot.subject.is_empty()
                    {
                        consider(self.bucket_slice(slot.subject));
                    }
                    if has_attr
                        && let Some(slot) = lookup_ci(&self.by_attr, name)
                        && !slot.subject.is_empty()
                    {
                        consider(self.bucket_slice(slot.subject));
                    }
                }
                if !self.by_tag.is_empty()
                    && let Some(slot) = lookup_ci(&self.by_tag, elem.name.local.as_str())
                    && !slot.subject.is_empty()
                {
                    consider(self.bucket_slice(slot.subject));
                }
                if self.has_parent_buckets
                    && let Some(parent_el) = dom_el.parent_element()
                    && let Some(pe) = dom.get(parent_el.id).and_then(|n| n.as_element())
                {
                    for attr in &pe.attrs {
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
                            && let Some(slot) = lookup_ci(&self.by_attr, name)
                            && !slot.parent.is_empty()
                        {
                            consider(self.bucket_slice(slot.parent));
                        }
                    }
                    if !self.by_tag.is_empty()
                        && let Some(slot) = lookup_ci(&self.by_tag, pe.name.local.as_str())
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
                let inline = DeclList::parse(raw_style);
                for (decl_idx, d) in inline.decls.iter().enumerate() {
                    let rank = make_rank(
                        d.important,
                        true,
                        UNLAYERED_RANK,
                        (0, 0, 0),
                        0,
                        decl_idx as u32,
                    );
                    apply_decl_with_shorthands(&d.name, &d.value, rank, &mut winning);
                }
            }
        }

        let mut out = FastMap::with_capacity_and_hasher(winning.len(), Default::default());
        for (k, (_, v)) in winning {
            out.insert(k, v);
        }
        out
    }

    /// Compute the ancestor bloom mask of `node_id` without consulting or
    /// populating [`ComputedStyleCache`] (used for detached subtrees whose
    /// `DOMTokenList` mutations bypass document layout invalidation).
    pub(crate) fn compute_ancestor_mask_uncached(
        &self,
        dom: &Dom,
        node_id: NodeId,
    ) -> AncestorMask {
        if !self.has_ancestor_filter() {
            return AncestorMask::EMPTY;
        }
        let mut acc = AncestorMask::EMPTY;
        let mut cur = dom.get(node_id).and_then(|n| n.parent);
        for _ in 0..10_000 {
            let Some(anc) = cur else {
                break;
            };
            if let Some(el) = dom.get(anc).and_then(|n| n.as_element()) {
                acc = acc.union(self.element_ancestor_mask(el));
            }
            cur = dom.get(anc).and_then(|n| n.parent);
        }
        acc
    }

    /// Collect all `--*` custom property names declared by rules matching
    /// `(node_id, pseudo)` without scanning rules that contain no `--*` decls.
    pub(crate) fn collect_matching_custom_props(
        &self,
        dom: &Dom,
        node_id: NodeId,
        pseudo: Option<&str>,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        let Some(dom_el) = DomElement::new(dom, node_id) else {
            return;
        };
        if let Some(pseudo_name) = pseudo {
            if let Some(indices) = self.custom_prop_pseudo_entries.get(pseudo_name) {
                for &idx in indices {
                    let entry = &self.pseudo_entries[idx as usize];
                    if matches_pseudo_selector(&dom_el, &entry.selector, pseudo_name) {
                        for d in entry.rule.decls.iter() {
                            if d.name.starts_with("--") {
                                out.insert(d.name.to_string());
                            }
                        }
                    }
                }
            }
            return;
        }
        for &idx in &self.custom_prop_entries {
            let entry = &self.entries[idx as usize];
            if matches_selector(&dom_el, &entry.selector) {
                for d in entry.rule.decls.iter() {
                    if d.name.starts_with("--") {
                        out.insert(d.name.to_string());
                    }
                }
            }
        }
    }
}

#[inline]
fn lookup_ci(map: &FastMap<Box<str>, KeySlot>, key: &str) -> Option<KeySlot> {
    if let Some(&slot) = map.get(key) {
        return Some(slot);
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        return map.get(key.to_ascii_lowercase().as_str()).copied();
    }
    None
}

fn apply_entry_decls(entry: &CssomEntry, winning: &mut FastMap<Box<str>, (CssomRank, Box<str>)>) {
    apply_rule_decls(
        &entry.rule,
        entry.layer_rank,
        (entry.spec_a, entry.spec_b, entry.spec_c),
        entry.source_order,
        winning,
    );
}

fn apply_rule_decls(
    rule: &ParsedStyleRule,
    layer_rank: u32,
    spec: (u32, u32, u32),
    source_order: u32,
    winning: &mut FastMap<Box<str>, (CssomRank, Box<str>)>,
) {
    for (decl_idx, d) in rule.decls.iter().enumerate() {
        let rank = make_rank(
            d.important,
            false,
            layer_rank,
            spec,
            source_order,
            decl_idx as u32,
        );
        apply_decl_with_shorthands(&d.name, &d.value, rank, winning);
    }
}

/// Composite epoch validating [`ComputedStyleCache`] entries across stylesheet,
/// DOM, media environment, and adopted-sheet mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ComputedCacheEpoch {
    pub(crate) style_epoch: u64,
    pub(crate) computed_style_epoch: u64,
    /// Everything in the document: nodes, attributes, states such as `:hover`.
    pub(crate) dom_version: u64,
    pub(crate) media_sig: u64,
    pub(crate) adopted_sig: u64,
}

/// Cache key `(root_doc_raw, node_id_raw, optional_pseudo_name)`.
type ComputedNodeKey = (u32, u32, Option<Box<str>>);
/// Shared resolved own-declaration map for a single DOM node / pseudo-element.
pub(crate) type CachedNodeDecls = Arc<FastMap<Box<str>, Box<str>>>;

/// Bounded per-document cache of resolved per-node own cascaded declarations
/// and ancestor bloom masks.
#[derive(Debug, Default)]
pub(crate) struct ComputedStyleCache {
    epoch: ComputedCacheEpoch,
    entries: FastMap<ComputedNodeKey, CachedNodeDecls>,
    ancestor_masks: FastMap<(u32, u32), AncestorMask>,
}

impl ComputedStyleCache {
    /// Ensure cache validity for `epoch`, clearing all entries in O(1) on any
    /// epoch mismatch.
    #[inline]
    pub(crate) fn ensure_epoch(&mut self, epoch: ComputedCacheEpoch) {
        if self.epoch != epoch {
            self.entries.clear();
            self.ancestor_masks.clear();
            self.epoch = epoch;
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.ancestor_masks.clear();
        self.epoch = ComputedCacheEpoch::default();
    }

    pub(crate) fn get_node_decls(
        &self,
        root_doc: u32,
        node_id: u32,
        pseudo: Option<&str>,
    ) -> Option<Arc<FastMap<Box<str>, Box<str>>>> {
        let key = (root_doc, node_id, pseudo.map(Box::from));
        self.entries.get(&key).map(Arc::clone)
    }

    pub(crate) fn insert_node_decls(
        &mut self,
        root_doc: u32,
        node_id: u32,
        pseudo: Option<&str>,
        decls: Arc<FastMap<Box<str>, Box<str>>>,
    ) {
        if self.entries.len() >= MAX_COMPUTED_STYLE_CACHE_ENTRIES {
            self.entries.clear();
        }
        self.entries
            .insert((root_doc, node_id, pseudo.map(Box::from)), decls);
    }

    /// Compute and cache the ancestor bloom mask of `node_id` for `cssom_index`,
    /// reusing cached parent masks in O(1) when walking down/up trees.
    pub(crate) fn ancestor_mask_for(
        &mut self,
        dom: &Dom,
        root_doc: u32,
        node_id: NodeId,
        cssom_index: &CompiledCssomIndex,
    ) -> AncestorMask {
        if !cssom_index.has_ancestor_filter() {
            return AncestorMask::EMPTY;
        }
        let raw = node_id.to_raw();
        if let Some(&mask) = self.ancestor_masks.get(&(root_doc, raw)) {
            return mask;
        }
        // Collect uncached ancestor chain up to first cached ancestor or root.
        let mut chain: Vec<NodeId> = Vec::new();
        let mut cur = dom.get(node_id).and_then(|n| n.parent);
        let mut acc = AncestorMask::EMPTY;
        for _ in 0..10_000 {
            let Some(anc) = cur else {
                break;
            };
            if let Some(&cached) = self.ancestor_masks.get(&(root_doc, anc.to_raw())) {
                acc = cached;
                if let Some(el) = dom.get(anc).and_then(|n| n.as_element()) {
                    acc = acc.union(cssom_index.element_ancestor_mask(el));
                }
                break;
            }
            chain.push(anc);
            cur = dom.get(anc).and_then(|n| n.parent);
        }
        if self.ancestor_masks.len() >= MAX_COMPUTED_STYLE_CACHE_ENTRIES {
            self.ancestor_masks.clear();
        }
        for &anc in chain.iter().rev() {
            self.ancestor_masks.insert((root_doc, anc.to_raw()), acc);
            if let Some(el) = dom.get(anc).and_then(|n| n.as_element()) {
                acc = acc.union(cssom_index.element_ancestor_mask(el));
            }
        }
        self.ancestor_masks.insert((root_doc, raw), acc);
        acc
    }
}

struct AdoptedCssomEntry {
    doc_ver: u64,
    adopted_sig: u64,
    index: Arc<CompiledCssomIndex>,
    at_properties: Arc<[ParsedAtProperty]>,
}

/// Lazy per-document cache of [`CompiledCssomIndex`] for document-only and
/// unified document + `adoptedStyleSheets` `@layer` evaluations.
#[derive(Default)]
pub(crate) struct DocCssomCache {
    doc_only: FastMap<u32, (u64, Arc<CompiledCssomIndex>)>,
    with_adopted: FastMap<u32, AdoptedCssomEntry>,
}

impl DocCssomCache {
    pub(crate) fn clear(&mut self) {
        self.doc_only.clear();
        self.with_adopted.clear();
    }

    pub(crate) fn remove(&mut self, key: u32) {
        self.doc_only.remove(&key);
        self.with_adopted.remove(&key);
    }

    pub(crate) fn get_or_build_doc_only(
        &mut self,
        key: u32,
        doc_ver: u64,
        rules: &[ActiveSheetRule],
    ) -> Arc<CompiledCssomIndex> {
        if let Some((cached_ver, idx)) = self.doc_only.get(&key)
            && *cached_ver == doc_ver
        {
            return Arc::clone(idx);
        }
        let compiled = {
            let _hp =
                crate::perf_profile::scope(crate::perf_profile::OpKind::EnsureDocRulesCompileIdx);
            Arc::new(CompiledCssomIndex::from_active_rules(rules))
        };
        self.doc_only.insert(key, (doc_ver, Arc::clone(&compiled)));
        compiled
    }

    pub(crate) fn get_or_build_with_adopted(
        &mut self,
        key: u32,
        doc_ver: u64,
        doc_sheets: &[Arc<ParsedStylesheet>],
        adopted_sheets: &[Arc<ParsedStylesheet>],
        adopted_sig: u64,
        media_env: &MediaEnv,
    ) -> (Arc<CompiledCssomIndex>, Arc<[ParsedAtProperty]>) {
        if let Some(cached) = self.with_adopted.get(&key)
            && cached.doc_ver == doc_ver
            && cached.adopted_sig == adopted_sig
        {
            return (Arc::clone(&cached.index), Arc::clone(&cached.at_properties));
        }
        let mut combined = Vec::with_capacity(doc_sheets.len() + adopted_sheets.len());
        combined.extend(doc_sheets.iter().cloned());
        combined.extend(adopted_sheets.iter().cloned());
        let eval = evaluate_document_sheets(&combined, media_env);
        let index = Arc::new(CompiledCssomIndex::from_active_rules(&eval.rules));
        let at_properties = eval.at_properties;
        self.with_adopted.insert(
            key,
            AdoptedCssomEntry {
                doc_ver,
                adopted_sig,
                index: Arc::clone(&index),
                at_properties: Arc::clone(&at_properties),
            },
        );
        (index, at_properties)
    }
}
