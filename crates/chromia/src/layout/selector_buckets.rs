//! Selector subject and direct-parent bucket classification for
//! [`crate::layout::rule_index::CompiledLayoutRuleIndex`].

use crate::css_selectors::ast::{Combinator, Component, PseudoClass, Selector, SimpleSelector};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BucketKey {
    Id(String),
    Class(String),
    Tag(String),
    Attr(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BucketTarget {
    Subject(BucketKey),
    Parent(BucketKey),
}

pub(crate) enum SubjectClassification {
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

pub(crate) fn classify_selector(selector: &Selector) -> SubjectClassification {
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
            SimpleSelector::Attribute(attribute)
                if attribute.value.is_none() && !attribute.any_namespace =>
            {
                let name = attribute.name.to_ascii_lowercase();
                return SubjectClassification::Trivial(BucketKey::Attr(name));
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
            Component::Simple(SimpleSelector::Attribute(attribute)) if attr_key.is_none() => {
                attr_key = Some(attribute.name.to_ascii_lowercase());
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
