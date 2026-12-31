//! Blink-style precomputed stylesheet invalidation flags for sound incremental
//! restyle and dirty-subtree layout (`LayoutEngine`).
//!
//! Computed once per stylesheet compilation in `CompiledLayoutRuleIndex::build`
//! so every localized DOM mutation can determine in O(1) whether it may affect
//! `:has(...)` anchors, sibling combinators (`+`/`~`), structural child pseudos
//! (`:first-child`, `:last-child`, `:nth-child`, etc.), `:empty`, or scoped
//! ancestor structural/sibling compounds.

use crate::css_selectors::ast::{Combinator, Component, PseudoClass, Selector, SimpleSelector};
use crate::layout::bloom::{
    AncestorFilterTable, AncestorKey, AncestorMask, collect_simple_required_keys,
};

/// Scoped invalidation predicate: either unscoped (matches every node) or
/// gated on a deduplicated list of non-empty required [`AncestorMask`]s.
#[derive(Debug, Default, Clone)]
pub(crate) struct ScopedMaskSet {
    pub(crate) unscoped: bool,
    pub(crate) masks: Vec<AncestorMask>,
}

impl ScopedMaskSet {
    /// Return `true` iff no rules populate this invalidation bucket.
    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        !self.unscoped && self.masks.is_empty()
    }

    /// Return `true` iff an element with inclusive ancestor mask
    /// (`ancestor_mask.union(self_mask)`) could match any rule in this set.
    #[inline]
    pub(crate) fn matches(&self, inclusive_mask: AncestorMask) -> bool {
        if self.unscoped {
            return true;
        }
        self.masks
            .iter()
            .any(|&req| inclusive_mask.contains_all(req))
    }

    /// Record a compiled required mask; an empty mask upgrades to unscoped.
    pub(crate) fn push_mask(&mut self, mask: AncestorMask) {
        if self.unscoped {
            return;
        }
        if mask.is_empty() {
            self.unscoped = true;
            self.masks.clear();
        } else if !self.masks.contains(&mask) {
            self.masks.push(mask);
        }
    }
}

/// Pre-finalization accumulator of required key sets for one [`ScopedMaskSet`].
#[derive(Debug, Default)]
pub(crate) struct ScopedKeyAcc {
    pub(crate) unscoped: bool,
    pub(crate) key_sets: Vec<Vec<AncestorKey>>,
}

impl ScopedKeyAcc {
    pub(crate) fn record(&mut self, keys: Vec<AncestorKey>) {
        if self.unscoped {
            return;
        }
        if keys.is_empty() {
            self.unscoped = true;
            self.key_sets.clear();
        } else if !self.key_sets.contains(&keys) {
            self.key_sets.push(keys);
        }
    }

    pub(crate) fn mark_unscoped(&mut self) {
        self.unscoped = true;
        self.key_sets.clear();
    }

    pub(crate) fn merge(&mut self, other: Self) {
        if other.unscoped {
            self.mark_unscoped();
        } else if !self.unscoped {
            for keys in other.key_sets {
                self.record(keys);
            }
        }
    }

    pub(crate) fn finalize_into(
        self,
        filter: &mut AncestorFilterTable,
        dst: &mut ScopedMaskSet,
        register_missing: bool,
    ) {
        if self.unscoped {
            dst.unscoped = true;
            dst.masks.clear();
            return;
        }
        for keys in self.key_sets {
            if register_missing {
                for k in &keys {
                    filter.register_key(k);
                }
            }
            dst.push_mask(filter.mask_for_keys(&keys));
        }
    }
}

/// Accumulates all per-selector invalidation findings across a stylesheet
/// before compiling them into [`StyleInvalidationFlags`].
#[derive(Default)]
pub(crate) struct InvalidationBuilder {
    flags: StyleInvalidationFlags,
    has_rules: ScopedKeyAcc,
    anc_forward: ScopedKeyAcc,
    anc_sibling: ScopedKeyAcc,
    anc_tail_last: ScopedKeyAcc,
    anc_tail_general: ScopedKeyAcc,
}

impl InvalidationBuilder {
    pub(crate) fn add_selector(&mut self, selector: &Selector) {
        let inv = analyze_selector_invalidation(selector);
        self.flags.has_sibling_rules |= inv.has_sibling_comb;
        self.flags.has_forward_structural_pseudos |= inv.has_forward_structural;
        self.flags.has_tail_last_pseudos |= inv.has_tail_last;
        self.flags.has_tail_general_pseudos |= inv.has_tail_general;
        self.flags.has_nth_of_selector |= inv.has_nth_of;
        self.flags.has_empty_pseudo |= inv.has_empty;
        self.has_rules.merge(inv.has_rules);
        self.anc_forward.merge(inv.anc_forward);
        self.anc_sibling.merge(inv.anc_sibling);
        self.anc_tail_last.merge(inv.anc_tail_last);
        self.anc_tail_general.merge(inv.anc_tail_general);
    }

    pub(crate) fn register_has_keys(&self, filter: &mut AncestorFilterTable) {
        for keys in &self.has_rules.key_sets {
            for k in keys {
                filter.register_key(k);
            }
        }
    }

    pub(crate) fn finish(mut self, filter: &mut AncestorFilterTable) -> StyleInvalidationFlags {
        self.has_rules
            .finalize_into(filter, &mut self.flags.has_rules, false);
        self.anc_forward
            .finalize_into(filter, &mut self.flags.ancestor_forward, true);
        self.anc_sibling
            .finalize_into(filter, &mut self.flags.ancestor_sibling, true);
        self.anc_tail_last
            .finalize_into(filter, &mut self.flags.ancestor_tail_last, true);
        self.anc_tail_general
            .finalize_into(filter, &mut self.flags.ancestor_tail_general, true);
        self.flags
    }
}

/// Precomputed stylesheet-wide invalidation metadata derived from all compiled
/// layout-affecting selectors.
#[derive(Debug, Default, Clone)]
pub(crate) struct StyleInvalidationFlags {
    /// Scoped `:has(...)` layout rule invalidation masks.
    pub(crate) has_rules: ScopedMaskSet,
    /// True iff any layout rule contains `+` (`NextSibling`) or `~` (`SubsequentSibling`).
    pub(crate) has_sibling_rules: bool,
    /// True iff any layout rule contains a forward-positional structural pseudo
    /// (`:first-child`, `:nth-child`, `:first-of-type`, `:nth-of-type`,
    /// `:only-of-type`).
    pub(crate) has_forward_structural_pseudos: bool,
    /// True iff any layout rule contains `:last-child` or `:only-child`.
    pub(crate) has_tail_last_pseudos: bool,
    /// True iff any layout rule contains a general tail-positional structural
    /// pseudo (`:nth-last-child`, `:last-of-type`, `:only-of-type`,
    /// `:nth-last-of-type`).
    pub(crate) has_tail_general_pseudos: bool,
    /// True iff any layout rule contains `:nth-child(... of ...)` or
    /// `:nth-last-child(... of ...)`, where toggling a class/attr on one sibling
    /// can affect preceding or following siblings' match indices.
    pub(crate) has_nth_of_selector: bool,
    /// True iff any layout rule contains `:empty`.
    pub(crate) has_empty_pseudo: bool,
    /// Scoped masks for ancestor compounds carrying forward-positional
    /// structural pseudos (`:first-child`, `:nth-child`, `:first-of-type`,
    /// `:nth-of-type`, `:only-of-type`) to the left of `Child`/`Descendant`.
    pub(crate) ancestor_forward: ScopedMaskSet,
    /// Scoped masks for ancestor compounds carrying sibling combinators
    /// (`+`/`~`) to the left of `Child`/`Descendant`.
    pub(crate) ancestor_sibling: ScopedMaskSet,
    /// Scoped masks for ancestor compounds carrying `:last-child`/`:only-child`
    /// to the left of `Child`/`Descendant`.
    pub(crate) ancestor_tail_last: ScopedMaskSet,
    /// Scoped masks for ancestor compounds carrying `:nth-last-child` /
    /// `:last-of-type` / `:only-of-type` / `:nth-last-of-type` to the left of
    /// `Child`/`Descendant`.
    pub(crate) ancestor_tail_general: ScopedMaskSet,
}

impl StyleInvalidationFlags {
    /// Return `true` iff at least one `:has(...)` layout rule is unscoped.
    #[inline]
    pub(crate) fn has_unscoped_has_rule(&self) -> bool {
        self.has_rules.unscoped
    }

    /// Return `true` iff a mutation at a node whose inclusive ancestor mask
    /// (`ancestor_mask.union(self_mask)`) is `inclusive_mask` could affect any
    /// `:has(...)` layout rule in the stylesheet.
    #[inline]
    pub(crate) fn may_affect_has_rule(&self, inclusive_mask: AncestorMask) -> bool {
        self.has_rules.matches(inclusive_mask)
    }

    /// Return `true` iff the stylesheet contains any `:has(...)` layout rules.
    #[inline]
    pub(crate) fn has_any_has_rules(&self) -> bool {
        !self.has_rules.is_empty()
    }

    /// Return `true` iff any ancestor structural or sibling rule exists.
    #[inline]
    pub(crate) fn has_any_ancestor_structural_or_sibling(&self) -> bool {
        !self.ancestor_forward.is_empty()
            || !self.ancestor_sibling.is_empty()
            || !self.ancestor_tail_last.is_empty()
            || !self.ancestor_tail_general.is_empty()
    }
}

/// Summary extracted from a single compiled selector during index build.
#[derive(Default)]
pub(crate) struct SelectorInvalidationSummary {
    /// Per-`:has(...)` occurrence required anchor/ancestor key sets, each
    /// anchored strictly at that `:has(...)` compound's own position (never
    /// borrowing keys from compounds to its right).
    pub(crate) has_rules: ScopedKeyAcc,
    pub(crate) has_sibling_comb: bool,
    pub(crate) has_forward_structural: bool,
    pub(crate) has_tail_last: bool,
    pub(crate) has_tail_general: bool,
    pub(crate) has_nth_of: bool,
    pub(crate) has_empty: bool,
    pub(crate) anc_forward: ScopedKeyAcc,
    pub(crate) anc_sibling: ScopedKeyAcc,
    pub(crate) anc_tail_last: ScopedKeyAcc,
    pub(crate) anc_tail_general: ScopedKeyAcc,
}

/// Analyze `selector` recursively (including inside `:is`, `:where`, `:not`,
/// `:has`, and `:nth-child(... of ...)`) to collect all invalidation flags and
/// per-occurrence scoped `:has(...)` / ancestor structural-sibling key sets.
pub(crate) fn analyze_selector_invalidation(selector: &Selector) -> SelectorInvalidationSummary {
    let mut summary = SelectorInvalidationSummary::default();
    scan_selector(
        selector,
        ScanScope {
            subject_in_ancestor: false,
            outer_anc: &[],
            outer_self: &[],
            allow_has_own: true,
            allow_anc_own: true,
            in_not: false,
            nested_in_functional: false,
            depth: 0,
        },
        &mut summary,
    );
    summary
}

struct ScanScope<'a> {
    subject_in_ancestor: bool,
    outer_anc: &'a [AncestorKey],
    outer_self: &'a [AncestorKey],
    allow_has_own: bool,
    allow_anc_own: bool,
    in_not: bool,
    nested_in_functional: bool,
    depth: usize,
}

struct CompoundSlice<'a> {
    simples: Vec<&'a SimpleSelector>,
    /// Combinator to the left of this compound (connecting to `compounds[idx + 1]`).
    left_comb: Option<Combinator>,
}

fn split_compounds(selector: &Selector) -> Vec<CompoundSlice<'_>> {
    let mut compounds: Vec<CompoundSlice<'_>> = Vec::new();
    let mut cur: Vec<&SimpleSelector> = Vec::new();
    for comp in selector.components() {
        match comp {
            Component::Simple(s) => cur.push(s),
            Component::Combinator(c) => {
                compounds.push(CompoundSlice {
                    simples: std::mem::take(&mut cur),
                    left_comb: Some(*c),
                });
            }
        }
    }
    compounds.push(CompoundSlice {
        simples: cur,
        left_comb: None,
    });
    compounds
}

fn push_unique_keys(dst: &mut Vec<AncestorKey>, src: &[AncestorKey]) {
    for k in src {
        if !dst.contains(k) {
            dst.push(k.clone());
        }
    }
}

/// Collect strict ancestor keys to the left of `compounds[idx]` (never from
/// compounds to its right / smaller indices, and never from sibling compounds).
fn strict_ancestors_left_of(
    compounds: &[CompoundSlice<'_>],
    idx: usize,
    depth: usize,
) -> Vec<AncestorKey> {
    let mut keys = Vec::new();
    for j in idx..compounds.len().saturating_sub(1) {
        let in_strict_anc = match compounds[j].left_comb {
            Some(Combinator::Child | Combinator::Descendant) => true,
            Some(Combinator::NextSibling | Combinator::SubsequentSibling) => false,
            None => break,
        };
        if in_strict_anc {
            for simple in &compounds[j + 1].simples {
                collect_simple_required_keys(simple, depth + 1, &mut keys);
            }
        }
    }
    keys
}

/// Collect non-negated simple keys on `compounds[idx]` itself.
fn compound_own_keys(compound: &CompoundSlice<'_>, depth: usize) -> Vec<AncestorKey> {
    let mut keys = Vec::new();
    for simple in &compound.simples {
        collect_simple_required_keys(simple, depth + 1, &mut keys);
    }
    keys
}

/// Compute the unconditionally-required inclusive keys on the actual ancestor
/// element `compounds[a_idx]` (never borrowing keys from sibling compounds to
/// its left, nor from descendant compounds to its right, nor outer ancestors
/// across a functional pseudo-class boundary when `a_idx > 0`).
fn anchor_ancestor_keys(
    compounds: &[CompoundSlice<'_>],
    a_idx: usize,
    scope: &ScanScope<'_>,
) -> Vec<AncestorKey> {
    let mut keys = Vec::new();
    if a_idx == 0 {
        push_unique_keys(&mut keys, scope.outer_anc);
        push_unique_keys(&mut keys, scope.outer_self);
        let left = strict_ancestors_left_of(compounds, 0, scope.depth);
        push_unique_keys(&mut keys, &left);
        if scope.allow_anc_own {
            let own = compound_own_keys(&compounds[0], scope.depth);
            push_unique_keys(&mut keys, &own);
        }
    } else {
        if !scope.nested_in_functional {
            push_unique_keys(&mut keys, scope.outer_anc);
        }
        let left = strict_ancestors_left_of(compounds, a_idx, scope.depth);
        push_unique_keys(&mut keys, &left);
        let own = compound_own_keys(&compounds[a_idx], scope.depth);
        push_unique_keys(&mut keys, &own);
    }
    keys
}

fn scan_selector(selector: &Selector, scope: ScanScope<'_>, out: &mut SelectorInvalidationSummary) {
    if scope.depth > 6 {
        out.has_rules.mark_unscoped();
        out.has_sibling_comb = true;
        out.has_forward_structural = true;
        out.has_tail_last = true;
        out.has_tail_general = true;
        out.has_nth_of = true;
        out.has_empty = true;
        out.anc_forward.mark_unscoped();
        out.anc_sibling.mark_unscoped();
        out.anc_tail_last.mark_unscoped();
        out.anc_tail_general.mark_unscoped();
        return;
    }

    let compounds = split_compounds(selector);
    let mut anchor_anc_idx: Option<usize> = if scope.subject_in_ancestor {
        Some(0)
    } else {
        None
    };

    for (idx, compound) in compounds.iter().enumerate() {
        for &simple in &compound.simples {
            let SimpleSelector::PseudoClass(pc) = simple else {
                continue;
            };
            match pc {
                PseudoClass::FirstChild | PseudoClass::FirstOfType | PseudoClass::NthOfType(_) => {
                    out.has_forward_structural = true;
                    if let Some(a_idx) = anchor_anc_idx {
                        out.anc_forward
                            .record(anchor_ancestor_keys(&compounds, a_idx, &scope));
                    }
                }
                PseudoClass::LastChild | PseudoClass::OnlyChild => {
                    out.has_tail_last = true;
                    if let Some(a_idx) = anchor_anc_idx {
                        out.anc_tail_last
                            .record(anchor_ancestor_keys(&compounds, a_idx, &scope));
                    }
                }
                PseudoClass::LastOfType | PseudoClass::NthLastOfType(_) => {
                    out.has_tail_general = true;
                    if let Some(a_idx) = anchor_anc_idx {
                        out.anc_tail_general
                            .record(anchor_ancestor_keys(&compounds, a_idx, &scope));
                    }
                }
                PseudoClass::OnlyOfType => {
                    out.has_forward_structural = true;
                    out.has_tail_general = true;
                    if let Some(a_idx) = anchor_anc_idx {
                        let keys = anchor_ancestor_keys(&compounds, a_idx, &scope);
                        out.anc_forward.record(keys.clone());
                        out.anc_tail_general.record(keys);
                    }
                }
                PseudoClass::NthChild(_, of_list) => {
                    out.has_forward_structural = true;
                    if let Some(a_idx) = anchor_anc_idx {
                        out.anc_forward
                            .record(anchor_ancestor_keys(&compounds, a_idx, &scope));
                    }
                    if let Some(list) = of_list {
                        out.has_nth_of = true;
                        scan_nested_list(
                            list,
                            &compounds,
                            idx,
                            anchor_anc_idx,
                            &scope,
                            NestedMode::NthOf,
                            out,
                        );
                    }
                }
                PseudoClass::NthLastChild(_, of_list) => {
                    out.has_tail_general = true;
                    if let Some(a_idx) = anchor_anc_idx {
                        out.anc_tail_general
                            .record(anchor_ancestor_keys(&compounds, a_idx, &scope));
                    }
                    if let Some(list) = of_list {
                        out.has_nth_of = true;
                        scan_nested_list(
                            list,
                            &compounds,
                            idx,
                            anchor_anc_idx,
                            &scope,
                            NestedMode::NthOf,
                            out,
                        );
                    }
                }
                PseudoClass::Empty => {
                    out.has_empty = true;
                }
                PseudoClass::Has(relatives) => {
                    let rel_has_sibling = relatives.iter().any(|rel| {
                        matches!(
                            rel.combinator,
                            Some(Combinator::NextSibling | Combinator::SubsequentSibling)
                        )
                    });
                    let mut req_keys = combined_anc(&compounds, idx, &scope);
                    if !rel_has_sibling {
                        if idx == 0 {
                            push_unique_keys(&mut req_keys, scope.outer_self);
                        }
                        if scope.allow_has_own && !scope.in_not {
                            let own = compound_own_keys(compound, scope.depth);
                            push_unique_keys(&mut req_keys, &own);
                        }
                    }
                    out.has_rules.record(req_keys.clone());
                    for rel in relatives {
                        scan_selector(
                            &rel.selector,
                            ScanScope {
                                subject_in_ancestor: true,
                                outer_anc: &req_keys,
                                outer_self: &[],
                                allow_has_own: false,
                                allow_anc_own: false,
                                in_not: scope.in_not,
                                nested_in_functional: true,
                                depth: scope.depth + 1,
                            },
                            out,
                        );
                    }
                }
                PseudoClass::Is(list) | PseudoClass::Where(list) => {
                    scan_nested_list(
                        list,
                        &compounds,
                        idx,
                        anchor_anc_idx,
                        &scope,
                        NestedMode::IsOrWhere,
                        out,
                    );
                }
                PseudoClass::Not(list) => {
                    scan_nested_list(
                        list,
                        &compounds,
                        idx,
                        anchor_anc_idx,
                        &scope,
                        NestedMode::Not,
                        out,
                    );
                }
                _ => {}
            }
        }

        match compound.left_comb {
            Some(Combinator::Child | Combinator::Descendant) => {
                anchor_anc_idx = Some(idx + 1);
            }
            Some(Combinator::NextSibling | Combinator::SubsequentSibling) => {
                out.has_sibling_comb = true;
                if let Some(a_idx) = anchor_anc_idx {
                    out.anc_sibling
                        .record(anchor_ancestor_keys(&compounds, a_idx, &scope));
                }
            }
            None => {}
        }
    }
}

#[derive(Clone, Copy)]
enum NestedMode {
    IsOrWhere,
    Not,
    NthOf,
}

fn scan_nested_list(
    list: &[Selector],
    compounds: &[CompoundSlice<'_>],
    idx: usize,
    anchor_anc_idx: Option<usize>,
    scope: &ScanScope<'_>,
    mode: NestedMode,
    out: &mut SelectorInvalidationSummary,
) {
    let in_sibling_of_anc = anchor_anc_idx.is_some_and(|a_idx| a_idx != idx);
    let (child_anc, child_self, allow_anc_own) = if let Some(a_idx) = anchor_anc_idx
        && in_sibling_of_anc
    {
        // Inside a previous-sibling compound of an ancestor (e.g.
        // `.a:is(:last-of-type) + .b .desc`): anchor keys belong to `.b`,
        // never `.a`.
        (
            anchor_ancestor_keys(compounds, a_idx, scope),
            Vec::new(),
            false,
        )
    } else if matches!(mode, NestedMode::NthOf) {
        let anc = anchor_anc_idx
            .map(|a_idx| anchor_ancestor_keys(compounds, a_idx, scope))
            .unwrap_or_else(|| combined_anc(compounds, idx, scope));
        (anc, Vec::new(), false)
    } else {
        (
            combined_anc(compounds, idx, scope),
            combined_self(&compounds[idx], idx, scope),
            true,
        )
    };
    let child_in_not = scope.in_not || matches!(mode, NestedMode::Not);
    for s in list {
        scan_selector(
            s,
            ScanScope {
                subject_in_ancestor: anchor_anc_idx.is_some(),
                outer_anc: &child_anc,
                outer_self: &child_self,
                allow_has_own: false,
                allow_anc_own,
                in_not: child_in_not,
                nested_in_functional: true,
                depth: scope.depth + 1,
            },
            out,
        );
    }
}

fn combined_anc(
    compounds: &[CompoundSlice<'_>],
    idx: usize,
    scope: &ScanScope<'_>,
) -> Vec<AncestorKey> {
    let mut anc = if idx == 0 || !scope.nested_in_functional {
        scope.outer_anc.to_vec()
    } else {
        Vec::new()
    };
    if !scope.in_not {
        let left = strict_ancestors_left_of(compounds, idx, scope.depth);
        push_unique_keys(&mut anc, &left);
    }
    anc
}

fn combined_self(
    compound: &CompoundSlice<'_>,
    idx: usize,
    scope: &ScanScope<'_>,
) -> Vec<AncestorKey> {
    let mut self_keys = Vec::new();
    if idx == 0 {
        push_unique_keys(&mut self_keys, scope.outer_self);
    }
    if scope.allow_anc_own && !scope.in_not {
        let own = compound_own_keys(compound, scope.depth);
        push_unique_keys(&mut self_keys, &own);
    }
    self_keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css_selectors::parse_selector_list;

    fn analyze_one(sel: &str) -> SelectorInvalidationSummary {
        let list = parse_selector_list(sel).expect("valid selector");
        analyze_selector_invalidation(&list[0])
    }

    #[test]
    fn scoped_ancestor_structural_and_sibling_keys_are_anchored_precisely() {
        // Forward ancestor pseudo scoped strictly to `li`, not unscoped.
        let s1 = analyze_one("li:first-child a");
        assert!(s1.has_forward_structural);
        assert!(!s1.anc_forward.unscoped);
        assert_eq!(
            s1.anc_forward.key_sets,
            vec![vec![AncestorKey::Tag("li".into())]]
        );
        assert!(s1.anc_tail_last.key_sets.is_empty());

        // Tail-last ancestor pseudo scoped to `.card`.
        let s2 = analyze_one(".card:last-child .badge");
        assert!(s2.has_tail_last);
        assert!(!s2.anc_tail_last.unscoped);
        assert_eq!(
            s2.anc_tail_last.key_sets,
            vec![vec![AncestorKey::Class("card".into())]]
        );

        // Sibling combinator inside ancestor compound scoped to `.b` (NOT `.a`).
        let s3 = analyze_one(".a:last-of-type + .b .desc");
        assert!(s3.has_sibling_comb && s3.has_tail_general);
        assert_eq!(
            s3.anc_sibling.key_sets,
            vec![vec![AncestorKey::Class("b".into())]]
        );
        assert_eq!(
            s3.anc_tail_general.key_sets,
            vec![vec![AncestorKey::Class("b".into())]]
        );

        // Nested functional pseudo inside sibling of ancestor stays anchored on `.b`.
        let s4 = analyze_one(".a:is(:last-of-type) + .b .desc");
        assert_eq!(
            s4.anc_tail_general.key_sets,
            vec![vec![AncestorKey::Class("b".into())]]
        );

        // Ancestor inside `:is(...)` does not falsely require outer ancestor `.outer`.
        let s5 = analyze_one(".outer :is(.bar:first-child .inner) a");
        assert_eq!(
            s5.anc_forward.key_sets,
            vec![vec![AncestorKey::Class("bar".into())]]
        );

        // `:only-of-type` populates both forward and tail-general ancestor sets.
        let s6 = analyze_one("div:only-of-type .inner");
        assert!(s6.has_forward_structural && s6.has_tail_general);
        assert_eq!(
            s6.anc_forward.key_sets,
            vec![vec![AncestorKey::Tag("div".into())]]
        );
        assert_eq!(
            s6.anc_tail_general.key_sets,
            vec![vec![AncestorKey::Tag("div".into())]]
        );

        // Subject-only structural/sibling rules emit zero ancestor invalidation keys.
        let s7 = analyze_one(".space-y-2 > :not(:last-child)");
        assert!(s7.has_tail_last);
        assert!(s7.anc_tail_last.key_sets.is_empty() && !s7.anc_tail_last.unscoped);
    }
}
