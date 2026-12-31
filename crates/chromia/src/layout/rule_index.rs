//! Pre-compiled, bucketed layout CSS rule index (`CompiledLayoutRuleIndex`).
//!
//! Built once per document stylesheet snapshot (cached inside `DomState`) so
//! repeated layout passes during SPA scrolling avoid:
//! - Rebuilding selector buckets across thousands of CSS rules
//! - Dumping `:where(...)` / `:is(...)` / `[attr]` / `:root` selectors into
//!   `Bucket::Universal`
//! - Re-tokenizing and re-parsing static CSS declaration strings on every element
//! - Per-element `HashMap<String, ...>` / `String` cascade allocations

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::css_parser::parse_declaration_list;
use crate::css_selectors::Element;
use crate::css_selectors::ast::{Combinator, Component, PseudoClass, Selector, SimpleSelector};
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
use crate::layout::resolve::ResolveContext;
use crate::layout::rules::{
    CascadeRank, CompiledDeclAction, ElementLayoutStyle, LayoutProp, LayoutRule,
    apply_compiled_action, compile_declaration, format_component_values, strip_important_flag,
};

#[derive(Debug, Clone)]
struct CompiledDecl {
    prop: LayoutProp,
    important: bool,
    action: CompiledDeclAction,
}

#[derive(Debug, Clone)]
struct CompiledSelectorEntry {
    selector: Selector,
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

/// Pre-compiled, owned layout rule index cached across layout passes.
#[derive(Debug, Default)]
pub struct CompiledLayoutRuleIndex {
    entries: Vec<CompiledSelectorEntry>,
    by_id: HashMap<String, Vec<u32>>,
    by_class: HashMap<String, Vec<u32>>,
    by_tag: HashMap<String, Vec<u32>>,
    by_attr: HashMap<String, Vec<u32>>,
    by_parent_id: HashMap<String, Vec<u32>>,
    by_parent_class: HashMap<String, Vec<u32>>,
    by_parent_tag: HashMap<String, Vec<u32>>,
    by_parent_attr: HashMap<String, Vec<u32>>,
    has_parent_buckets: bool,
    ancestor_filter: AncestorFilterTable,
    root_only: Vec<u32>,
    universal: Vec<u32>,
    referenced_attrs: HashSet<String>,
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
        let mut index = Self::default();

        let mut pending_anc_keys: Vec<(u32, u8, Vec<AncestorKey>)> = Vec::new();

        for (i, (selectors, declarations)) in rules.enumerate() {
            let mut compiled_decls: Vec<CompiledDecl> = Vec::new();
            for (raw_name, raw_val) in declarations {
                let Some(prop) = LayoutProp::from_name(raw_name) else {
                    continue;
                };
                let (clean_val, important) = strip_important_flag(raw_val.as_str());
                if let Some(action) = compile_declaration(prop, clean_val) {
                    compiled_decls.push(CompiledDecl {
                        prop,
                        important,
                        action,
                    });
                }
            }
            if compiled_decls.is_empty() {
                continue;
            }
            let decls: Arc<[CompiledDecl]> = compiled_decls.into();
            let source_order = i as u32;

            for selector in selectors {
                if selector_has_pseudo_element(selector) {
                    continue;
                }
                collect_referenced_attrs(selector, &mut index.referenced_attrs);
                let s = compute_specificity(selector);
                let classification = classify_selector(selector);
                let trivial_bucket_match =
                    matches!(classification, SubjectClassification::Trivial(_));
                let entry_idx = index.entries.len() as u32;
                index.entries.push(CompiledSelectorEntry {
                    selector: selector.clone(),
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
                        index.insert_target(BucketTarget::Subject(key), entry_idx);
                    }
                    SubjectClassification::Targets(targets) => {
                        for target in targets {
                            index.insert_target(target, entry_idx);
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

        index
    }

    fn insert_target(&mut self, target: BucketTarget, entry_idx: u32) {
        let bucket = match target {
            BucketTarget::Subject(BucketKey::Id(id)) => self.by_id.entry(id).or_default(),
            BucketTarget::Subject(BucketKey::Class(cls)) => self.by_class.entry(cls).or_default(),
            BucketTarget::Subject(BucketKey::Tag(tag)) => self.by_tag.entry(tag).or_default(),
            BucketTarget::Subject(BucketKey::Attr(attr)) => self.by_attr.entry(attr).or_default(),
            BucketTarget::Parent(key) => {
                self.has_parent_buckets = true;
                match key {
                    BucketKey::Id(id) => self.by_parent_id.entry(id).or_default(),
                    BucketKey::Class(cls) => self.by_parent_class.entry(cls).or_default(),
                    BucketKey::Tag(tag) => self.by_parent_tag.entry(tag).or_default(),
                    BucketKey::Attr(attr) => self.by_parent_attr.entry(attr).or_default(),
                }
            }
        };
        if bucket.last().copied() != Some(entry_idx) {
            bucket.push(entry_idx);
        }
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
        self.cascade_element(dom, node_id, elem, ancestor_mask, |action| {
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
    /// allocations (used on the [`crate::layout::LayoutEngine`] hot path).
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
        self.cascade_element(dom, node_id, elem, ancestor_mask, |action| {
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

    /// Shared zero-HashMap stack cascade core feeding every winning
    /// [`CompiledDeclAction`] in ascending `(rank, longhand_priority, prop)`
    /// order to `apply`.
    fn cascade_element(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ancestor_mask: AncestorMask,
        mut apply: impl FnMut(&CompiledDeclAction),
    ) {
        let mut winning: [Option<(CascadeRank, CascadeVal<'_>)>; LayoutProp::COUNT] =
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
                        let rank: CascadeRank = (
                            decl.important,
                            false,
                            entry.spec_a,
                            entry.spec_b,
                            entry.spec_c,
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

            let has_attr_buckets = !self.by_attr.is_empty();
            for attr in &elem.attrs {
                let name = attr.name.local.as_str();
                if name.eq_ignore_ascii_case("id") {
                    if let Some(bucket) = self.by_id.get(attr.value.as_str()) {
                        consider(bucket);
                    }
                } else if name.eq_ignore_ascii_case("class") {
                    for cls in attr.value.split_whitespace() {
                        if let Some(bucket) = self.by_class.get(cls) {
                            consider(bucket);
                        }
                    }
                } else if name.eq_ignore_ascii_case("style") {
                    style_attr = Some(attr.value.as_str());
                }
                if has_attr_buckets && let Some(bucket) = lookup_ci(&self.by_attr, name) {
                    consider(bucket);
                }
            }

            let tag = elem.name.local.as_str();
            if let Some(bucket) = lookup_ci(&self.by_tag, tag) {
                consider(bucket);
            }

            if self.has_parent_buckets
                && let Some(parent_el) = dom_el.parent_element()
                && let Some(parent_elem) = dom.get(parent_el.id).and_then(|n| n.as_element())
            {
                let has_p_id = !self.by_parent_id.is_empty();
                let has_p_cls = !self.by_parent_class.is_empty();
                let has_p_attr = !self.by_parent_attr.is_empty();
                if has_p_id || has_p_cls || has_p_attr {
                    for attr in &parent_elem.attrs {
                        let name = attr.name.local.as_str();
                        if has_p_id && name.eq_ignore_ascii_case("id") {
                            if let Some(bucket) = self.by_parent_id.get(attr.value.as_str()) {
                                consider(bucket);
                            }
                        } else if has_p_cls && name.eq_ignore_ascii_case("class") {
                            for cls in attr.value.split_whitespace() {
                                if let Some(bucket) = self.by_parent_class.get(cls) {
                                    consider(bucket);
                                }
                            }
                        }
                        if has_p_attr && let Some(bucket) = lookup_ci(&self.by_parent_attr, name) {
                            consider(bucket);
                        }
                    }
                }
                if !self.by_parent_tag.is_empty() {
                    let ptag = parent_elem.name.local.as_str();
                    if let Some(bucket) = lookup_ci(&self.by_parent_tag, ptag) {
                        consider(bucket);
                    }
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
                let rank: CascadeRank = (is_important, true, 0, 0, 0, idx as u32);
                let slot = &mut winning[prop as usize];
                if slot
                    .as_ref()
                    .is_none_or(|(best_rank, _)| rank >= *best_rank)
                {
                    *slot = Some((rank, CascadeVal::Owned(action)));
                }
            }
        }

        let mut active: [(CascadeRank, u8, u8); LayoutProp::COUNT] =
            [((false, false, 0, 0, 0, 0), 0, 0); LayoutProp::COUNT];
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
fn lookup_ci<'a>(map: &'a HashMap<String, Vec<u32>>, key: &str) -> Option<&'a [u32]> {
    if let Some(bucket) = map.get(key) {
        return Some(bucket.as_slice());
    }
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        let lower = key.to_ascii_lowercase();
        return map.get(&lower).map(Vec::as_slice);
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BucketKey {
    Id(String),
    Class(String),
    Tag(String),
    Attr(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum BucketTarget {
    Subject(BucketKey),
    Parent(BucketKey),
}

enum SubjectClassification {
    /// Single-component selector whose match is fully implied by its bucket key.
    Trivial(BucketKey),
    /// One or more concrete subject or direct-parent bucket targets.
    Targets(Vec<BucketTarget>),
    /// `:root`-anchored subject selector (checked only on Document children).
    RootOnly,
    /// Unconstrained universal selector (`*`, `[dir=rtl] *`, etc.).
    Universal,
}

const MAX_EXPANDED_BUCKETS: usize = 64;

fn classify_selector(selector: &Selector) -> SubjectClassification {
    // Fast-path trivial single-component selectors (e.g. `.r-1oszu61`, `#app`,
    // `div`, `[hidden]`) — >85% of Tailwind / React Native Web utility rules.
    if let [Component::Simple(single)] = selector.components() {
        match single {
            SimpleSelector::Id(id) => {
                return SubjectClassification::Trivial(BucketKey::Id(id.clone()));
            }
            SimpleSelector::Class(cls) => {
                return SubjectClassification::Trivial(BucketKey::Class(cls.clone()));
            }
            SimpleSelector::Type(tag) => {
                return SubjectClassification::Trivial(BucketKey::Tag(tag.to_ascii_lowercase()));
            }
            SimpleSelector::Attribute {
                name,
                operator: None,
                ..
            } => {
                return SubjectClassification::Trivial(BucketKey::Attr(name.to_ascii_lowercase()));
            }
            SimpleSelector::PseudoClass(PseudoClass::Root) => {
                return SubjectClassification::RootOnly;
            }
            _ => {}
        }
    }

    classify_selector_targets(selector.components(), 0)
}

fn classify_selector_targets(components: &[Component], depth: usize) -> SubjectClassification {
    if depth > 4 {
        return SubjectClassification::Universal;
    }

    // 1. Prefer concrete subject-compound buckets (including `:is`/`:where`
    //    whose branches all carry concrete subject keys).
    match extract_compound_keys(components, depth) {
        CompoundKeys::RootOnly => return SubjectClassification::RootOnly,
        CompoundKeys::Keys(keys) if !keys.is_empty() => {
            return SubjectClassification::Targets(
                keys.into_iter().map(BucketTarget::Subject).collect(),
            );
        }
        _ => {}
    }

    // 2. If the subject compound is universal/pseudo (e.g. `*`, `:not(...)`,
    //    `:has(...)`) and immediately preceded by a direct-child `>` combinator,
    //    index by the parent compound's concrete keys.
    let mut subject_branch_lists: Vec<&[Selector]> = Vec::new();
    for (idx, comp) in components.iter().enumerate() {
        match comp {
            Component::Combinator(Combinator::Child) => {
                if let CompoundKeys::Keys(pkeys) =
                    extract_compound_keys(&components[idx + 1..], depth + 1)
                    && !pkeys.is_empty()
                {
                    return SubjectClassification::Targets(
                        pkeys.into_iter().map(BucketTarget::Parent).collect(),
                    );
                }
                break;
            }
            Component::Combinator(_) => break,
            Component::Simple(SimpleSelector::PseudoClass(
                PseudoClass::Where(list) | PseudoClass::Is(list),
            )) => {
                subject_branch_lists.push(list.as_slice());
            }
            Component::Simple(_) => {}
        }
    }

    // 3. Unwrap `:is(...)` / `:where(...)` wrapping child-variant rules such as
    //    Tailwind v4 `:is(.*:flex-1 > *)` or `:where(.space-y-2 > :not(:last-child))`.
    for list in subject_branch_lists {
        if list.is_empty() {
            continue;
        }
        let mut expanded: Vec<BucketTarget> = Vec::new();
        let mut all_concrete = true;
        for branch in list {
            match classify_selector_targets(branch.components(), depth + 1) {
                SubjectClassification::Trivial(k) => {
                    let t = BucketTarget::Subject(k);
                    if !expanded.contains(&t) {
                        expanded.push(t);
                    }
                }
                SubjectClassification::Targets(ts) if !ts.is_empty() => {
                    for t in ts {
                        if !expanded.contains(&t) {
                            expanded.push(t);
                        }
                    }
                }
                _ => {
                    all_concrete = false;
                    break;
                }
            }
            if expanded.len() > MAX_EXPANDED_BUCKETS {
                all_concrete = false;
                break;
            }
        }
        if all_concrete && !expanded.is_empty() {
            return SubjectClassification::Targets(expanded);
        }
    }

    SubjectClassification::Universal
}

enum CompoundKeys {
    Keys(Vec<BucketKey>),
    RootOnly,
    Universal,
}

fn extract_compound_keys(components: &[Component], depth: usize) -> CompoundKeys {
    if depth > 4 {
        return CompoundKeys::Universal;
    }
    let mut class_key: Option<String> = None;
    let mut attr_key: Option<String> = None;
    let mut tag_key: Option<String> = None;
    let mut is_root = false;
    let mut branch_lists: Vec<&[Selector]> = Vec::new();

    for comp in components {
        match comp {
            Component::Combinator(_) => break,
            Component::Simple(SimpleSelector::Id(id)) => {
                return CompoundKeys::Keys(vec![BucketKey::Id(id.clone())]);
            }
            Component::Simple(SimpleSelector::Class(cls)) if class_key.is_none() => {
                class_key = Some(cls.clone());
            }
            Component::Simple(SimpleSelector::Attribute { name, .. }) if attr_key.is_none() => {
                attr_key = Some(name.to_ascii_lowercase());
            }
            Component::Simple(SimpleSelector::Type(tag)) if tag_key.is_none() => {
                tag_key = Some(tag.to_ascii_lowercase());
            }
            Component::Simple(SimpleSelector::PseudoClass(PseudoClass::Root)) => {
                is_root = true;
            }
            Component::Simple(SimpleSelector::PseudoClass(
                PseudoClass::Where(list) | PseudoClass::Is(list),
            )) => {
                branch_lists.push(list.as_slice());
            }
            Component::Simple(_) => {}
        }
    }

    if let Some(cls) = class_key {
        return CompoundKeys::Keys(vec![BucketKey::Class(cls)]);
    }
    if let Some(attr) = attr_key {
        return CompoundKeys::Keys(vec![BucketKey::Attr(attr)]);
    }
    if let Some(tag) = tag_key {
        return CompoundKeys::Keys(vec![BucketKey::Tag(tag)]);
    }
    if is_root {
        return CompoundKeys::RootOnly;
    }

    // Unwrap `:where(...)` / `:is(...)` when EVERY branch yields concrete keys.
    for list in branch_lists {
        if list.is_empty() {
            continue;
        }
        let mut expanded = Vec::new();
        let mut all_concrete = true;
        for branch in list {
            match extract_compound_keys(branch.components(), depth + 1) {
                CompoundKeys::Keys(ks) if !ks.is_empty() => {
                    for k in ks {
                        if !expanded.contains(&k) {
                            expanded.push(k);
                        }
                    }
                    if expanded.len() > MAX_EXPANDED_BUCKETS {
                        all_concrete = false;
                        break;
                    }
                }
                _ => {
                    all_concrete = false;
                    break;
                }
            }
        }
        if all_concrete && !expanded.is_empty() {
            return CompoundKeys::Keys(expanded);
        }
    }

    CompoundKeys::Universal
}

#[cfg(test)]
#[path = "rule_index_tests.rs"]
mod tests;
