//! Blink-style precomputed stylesheet invalidation flags for sound incremental
//! restyle and dirty-subtree layout (`LayoutEngine`).
//!
//! Computed once per stylesheet compilation in `CompiledLayoutRuleIndex::build`
//! so every localized DOM mutation can determine in O(1) whether it may affect
//! `:has(...)` anchors, sibling combinators (`+`/`~`), structural child pseudos
//! (`:first-child`, `:last-child`, `:nth-child`, etc.), or `:empty`.

use crate::css_selectors::ast::{Combinator, Component, PseudoClass, Selector, SimpleSelector};
use crate::layout::bloom::{AncestorKey, AncestorMask, collect_simple_required_keys};

/// Precomputed stylesheet-wide invalidation metadata derived from all compiled
/// layout-affecting selectors.
#[derive(Debug, Default, Clone)]
pub(crate) struct StyleInvalidationFlags {
    /// True iff at least one `:has(...)` layout rule has no required ancestor or
    /// anchor key (so any DOM mutation anywhere in the document may affect it).
    pub(crate) has_unscoped_has_rule: bool,
    /// Non-empty required masks for scoped `:has(...)` layout rules.
    pub(crate) has_rule_masks: Vec<AncestorMask>,
    /// True iff any layout rule contains `+` (`NextSibling`) or `~` (`SubsequentSibling`).
    pub(crate) has_sibling_rules: bool,
    /// True iff any layout rule contains a structural child pseudo-class
    /// (`:first-child`, `:last-child`, `:only-child`, `:nth-child`,
    /// `:nth-last-child`, `:first-of-type`, `:last-of-type`, `:only-of-type`,
    /// `:nth-of-type`, `:nth-last-of-type`).
    pub(crate) has_structural_child_pseudos: bool,
    /// True iff any layout rule contains `:nth-child(... of ...)` or
    /// `:nth-last-child(... of ...)`, where toggling a class/attr on one sibling
    /// can affect preceding or following siblings' match indices.
    pub(crate) has_nth_of_selector: bool,
    /// True iff any layout rule contains `:empty`.
    pub(crate) has_empty_pseudo: bool,
    /// True iff any layout rule uses a structural child pseudo-class, `:empty`,
    /// or sibling combinator inside an **ancestor** compound (e.g.
    /// `.group:last-child .child` or `div + section span`), where mutating a
    /// sibling or parent's child list can restyle descendants of untouched siblings.
    pub(crate) has_ancestor_structural_or_sibling_pseudos: bool,
}

impl StyleInvalidationFlags {
    /// Return `true` iff a mutation at a node whose inclusive ancestor mask
    /// (`ancestor_mask.union(self_mask)`) is `inclusive_mask` could affect any
    /// `:has(...)` layout rule in the stylesheet.
    #[inline]
    pub(crate) fn may_affect_has_rule(&self, inclusive_mask: AncestorMask) -> bool {
        if self.has_unscoped_has_rule {
            return true;
        }
        self.has_rule_masks
            .iter()
            .any(|&req| inclusive_mask.contains_all(req))
    }

    /// Return `true` iff the stylesheet contains any `:has(...)` layout rules.
    #[inline]
    pub(crate) fn has_any_has_rules(&self) -> bool {
        self.has_unscoped_has_rule || !self.has_rule_masks.is_empty()
    }
}

/// Summary extracted from a single compiled selector during index build.
pub(crate) struct SelectorInvalidationSummary {
    /// True iff any `:has(...)` occurrence in `selector` cannot be scoped to a
    /// non-empty anchor/ancestor key set (or recursion hit the depth guard).
    pub(crate) has_unscoped_has: bool,
    /// Per-`:has(...)` occurrence required anchor/ancestor key sets, each
    /// anchored strictly at that `:has(...)` compound's own position (never
    /// borrowing keys from compounds to its right).
    pub(crate) has_key_sets: Vec<Vec<AncestorKey>>,
    pub(crate) has_sibling_comb: bool,
    pub(crate) has_structural_child: bool,
    pub(crate) has_nth_of: bool,
    pub(crate) has_empty: bool,
    pub(crate) has_ancestor_structural_or_sibling: bool,
}

/// Analyze `selector` recursively (including inside `:is`, `:where`, `:not`,
/// `:has`, and `:nth-child(... of ...)`) to collect all invalidation flags and
/// per-occurrence `:has(...)` anchor key sets.
pub(crate) fn analyze_selector_invalidation(selector: &Selector) -> SelectorInvalidationSummary {
    let mut summary = SelectorInvalidationSummary {
        has_unscoped_has: false,
        has_key_sets: Vec::new(),
        has_sibling_comb: false,
        has_structural_child: false,
        has_nth_of: false,
        has_empty: false,
        has_ancestor_structural_or_sibling: false,
    };
    scan_selector(
        selector,
        ScanScope {
            subject_in_ancestor: false,
            outer_anc: &[],
            outer_self: &[],
            allow_inner_own: true,
            in_not: false,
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
    allow_inner_own: bool,
    in_not: bool,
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

fn scan_selector(selector: &Selector, scope: ScanScope<'_>, out: &mut SelectorInvalidationSummary) {
    if scope.depth > 6 {
        out.has_unscoped_has = true;
        out.has_sibling_comb = true;
        out.has_structural_child = true;
        out.has_nth_of = true;
        out.has_empty = true;
        out.has_ancestor_structural_or_sibling = true;
        return;
    }

    let compounds = split_compounds(selector);
    let mut in_ancestor = scope.subject_in_ancestor;

    for (idx, compound) in compounds.iter().enumerate() {
        for &simple in &compound.simples {
            let SimpleSelector::PseudoClass(pc) = simple else {
                continue;
            };
            match pc {
                PseudoClass::FirstChild
                | PseudoClass::LastChild
                | PseudoClass::OnlyChild
                | PseudoClass::FirstOfType
                | PseudoClass::LastOfType
                | PseudoClass::OnlyOfType
                | PseudoClass::NthOfType(_)
                | PseudoClass::NthLastOfType(_) => {
                    out.has_structural_child = true;
                    if in_ancestor {
                        out.has_ancestor_structural_or_sibling = true;
                    }
                }
                PseudoClass::NthChild(_, of_list) | PseudoClass::NthLastChild(_, of_list) => {
                    out.has_structural_child = true;
                    if in_ancestor {
                        out.has_ancestor_structural_or_sibling = true;
                    }
                    if let Some(list) = of_list {
                        out.has_nth_of = true;
                        let child_anc = combined_anc(&compounds, idx, &scope);
                        for s in list {
                            scan_selector(
                                s,
                                ScanScope {
                                    subject_in_ancestor: in_ancestor,
                                    outer_anc: &child_anc,
                                    outer_self: &[],
                                    allow_inner_own: false,
                                    in_not: scope.in_not,
                                    depth: scope.depth + 1,
                                },
                                out,
                            );
                        }
                    }
                }
                PseudoClass::Empty => {
                    out.has_empty = true;
                    if in_ancestor {
                        out.has_ancestor_structural_or_sibling = true;
                    }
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
                        if scope.allow_inner_own && !scope.in_not {
                            let own = compound_own_keys(compound, scope.depth);
                            push_unique_keys(&mut req_keys, &own);
                        }
                    }
                    if req_keys.is_empty() {
                        out.has_unscoped_has = true;
                    } else {
                        out.has_key_sets.push(req_keys.clone());
                    }
                    for rel in relatives {
                        scan_selector(
                            &rel.selector,
                            ScanScope {
                                subject_in_ancestor: true,
                                outer_anc: &req_keys,
                                outer_self: &[],
                                allow_inner_own: false,
                                in_not: scope.in_not,
                                depth: scope.depth + 1,
                            },
                            out,
                        );
                    }
                }
                PseudoClass::Is(list) | PseudoClass::Where(list) => {
                    let child_anc = combined_anc(&compounds, idx, &scope);
                    let child_self = combined_self(compound, idx, &scope);
                    for s in list {
                        scan_selector(
                            s,
                            ScanScope {
                                subject_in_ancestor: in_ancestor,
                                outer_anc: &child_anc,
                                outer_self: &child_self,
                                allow_inner_own: false,
                                in_not: scope.in_not,
                                depth: scope.depth + 1,
                            },
                            out,
                        );
                    }
                }
                PseudoClass::Not(list) => {
                    let child_anc = combined_anc(&compounds, idx, &scope);
                    let child_self = combined_self(compound, idx, &scope);
                    for s in list {
                        scan_selector(
                            s,
                            ScanScope {
                                subject_in_ancestor: in_ancestor,
                                outer_anc: &child_anc,
                                outer_self: &child_self,
                                allow_inner_own: false,
                                in_not: true,
                                depth: scope.depth + 1,
                            },
                            out,
                        );
                    }
                }
                _ => {}
            }
        }

        match compound.left_comb {
            Some(Combinator::Child | Combinator::Descendant) => {
                in_ancestor = true;
            }
            Some(Combinator::NextSibling | Combinator::SubsequentSibling) => {
                out.has_sibling_comb = true;
                if in_ancestor {
                    out.has_ancestor_structural_or_sibling = true;
                }
            }
            None => {}
        }
    }
}

fn combined_anc(
    compounds: &[CompoundSlice<'_>],
    idx: usize,
    scope: &ScanScope<'_>,
) -> Vec<AncestorKey> {
    let mut anc = scope.outer_anc.to_vec();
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
    if scope.allow_inner_own && !scope.in_not {
        let own = compound_own_keys(compound, scope.depth);
        push_unique_keys(&mut self_keys, &own);
    }
    self_keys
}
