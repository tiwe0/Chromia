use crate::css_selectors::ast::*;
use crate::css_selectors::element::Element;
use crate::css_selectors::parser::parse_selector_list;

/// Check if an element matches a selector.
///
/// Per W3C Selectors Level 4 and the DOM Standard, any selector containing a
/// pseudo-element (e.g. `::before`, `::-webkit-datetime-edit`) never matches
/// an element node and always returns `false`. Use [`matches_pseudo_selector`]
/// when resolving `window.getComputedStyle(el, pseudoElt)`.
pub fn matches_selector<E: Element>(element: &E, selector: &Selector) -> bool {
    // Components are stored right-to-left.
    // Walk forward = matching from rightmost (the subject) toward the root.
    let components = selector.components();
    match_components(element, components, 0)
}

/// Returns `true` if `selector` contains any pseudo-element simple selector
/// anywhere in its component list (subject or ancestor/sibling compounds).
pub fn selector_has_pseudo_element(selector: &Selector) -> bool {
    selector
        .components()
        .iter()
        .any(|c| matches!(c, Component::Simple(SimpleSelector::PseudoElement(_))))
}

/// Normalize a CSS `pseudoElt` string (e.g. `"::before"`, `":before"`,
/// `"::-webkit-datetime-edit"`) to its ASCII-lowercased identifier without
/// leading colons.
///
/// Double-colon `::<ident>` is accepted for any valid CSS pseudo-element
/// identifier; legacy single-colon syntax is accepted only for CSS2
/// pseudo-elements (`:before`, `:after`, `:first-line`, `:first-letter`).
/// Returns `None` for empty or syntactically invalid strings.
pub fn normalize_pseudo_element_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("::") {
        if is_valid_pseudo_ident(rest) {
            return Some(rest.to_ascii_lowercase());
        }
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix(':') {
        let lower = rest.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "before" | "after" | "first-line" | "first-letter"
        ) {
            return Some(lower);
        }
    }
    None
}

/// Check if an element's pseudo-element (e.g. `"::before"`, `":before"`,
/// `"before"`, or `"::-webkit-datetime-edit"`) matches `selector`.
///
/// Returns `true` only when the selector's subject compound contains a single
/// matching `SimpleSelector::PseudoElement`, all other simple selectors in the
/// subject compound match `element`, and all combinator-linked ancestor/sibling
/// compounds match without containing pseudo-elements.
pub fn matches_pseudo_selector<E: Element>(
    element: &E,
    selector: &Selector,
    pseudo_name: &str,
) -> bool {
    let trimmed = pseudo_name.trim();
    let target = if trimmed.starts_with(':') {
        match normalize_pseudo_element_name(trimmed) {
            Some(name) => name,
            None => return false,
        }
    } else if is_valid_pseudo_ident(trimmed) {
        trimmed.to_ascii_lowercase()
    } else {
        return false;
    };

    let components = selector.components();
    let mut i = 0;
    let mut pseudo_count = 0usize;

    while i < components.len() {
        match &components[i] {
            Component::Combinator(_) => break,
            Component::Simple(SimpleSelector::PseudoElement(pe)) => {
                pseudo_count += 1;
                if pseudo_count > 1 || !pseudo_element_matches(pe, &target) {
                    return false;
                }
                i += 1;
            }
            Component::Simple(simple) => {
                if !matches_simple(element, simple) {
                    return false;
                }
                i += 1;
            }
        }
    }

    if pseudo_count != 1 {
        return false;
    }
    if i >= components.len() {
        return true;
    }
    match_combinator(element, components, i)
}

fn is_valid_pseudo_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && s.bytes().any(|b| b.is_ascii_alphabetic())
}

fn pseudo_element_matches(pe: &PseudoElement, target_lower: &str) -> bool {
    match pe {
        PseudoElement::Before => target_lower == "before",
        PseudoElement::After => target_lower == "after",
        PseudoElement::FirstLine => target_lower == "first-line",
        PseudoElement::FirstLetter => target_lower == "first-letter",
        PseudoElement::Placeholder => target_lower == "placeholder",
        PseudoElement::Selection => target_lower == "selection",
        PseudoElement::Custom(name) => name.eq_ignore_ascii_case(target_lower),
        PseudoElement::Part(_) | PseudoElement::Slotted(_) => false,
    }
}

/// Query the first matching element (depth-first pre-order).
pub fn query_selector<E: Element>(
    root: &E,
    selector_str: &str,
) -> Result<Option<E>, crate::css_selectors::error::SelectorParseError> {
    let selectors = parse_selector_list(selector_str)?;
    let scoped = root.with_self_as_scope();
    Ok(find_first(&scoped, &selectors))
}

/// Query all matching elements (depth-first pre-order).
pub fn query_selector_all<E: Element>(
    root: &E,
    selector_str: &str,
) -> Result<Vec<E>, crate::css_selectors::error::SelectorParseError> {
    let selectors = parse_selector_list(selector_str)?;
    let scoped = root.with_self_as_scope();
    let mut results = Vec::new();
    find_all(&scoped, &selectors, &mut results);
    Ok(results)
}

fn find_first<E: Element>(root: &E, selectors: &SelectorList) -> Option<E> {
    // Check children recursively
    for child in root.child_elements() {
        if matches_any(&child, selectors) {
            return Some(child);
        }
        if let Some(found) = find_first(&child, selectors) {
            return Some(found);
        }
    }
    None
}

fn find_all<E: Element>(root: &E, selectors: &SelectorList, results: &mut Vec<E>) {
    for child in root.child_elements() {
        if matches_any(&child, selectors) {
            results.push(child.clone());
        }
        find_all(&child, selectors, results);
    }
}

/// Check if an element matches any selector in the list.
pub fn matches_any<E: Element>(element: &E, selectors: &SelectorList) -> bool {
    selectors.iter().any(|s| matches_selector(element, s))
}

/// Core matching: walk the components array (right-to-left order).
fn match_components<E: Element>(element: &E, components: &[Component], pos: usize) -> bool {
    match_components_with_anchor(element, components, pos, None)
}

/// Core right-to-left matcher with optional `:has()` relative-selector anchor
/// boundary `(rel_combinator, anchor)`.
///
/// Within each compound, cheap local simple selectors are evaluated first,
/// followed by ancestor/sibling combinators (or the `:has()` anchor boundary),
/// and only then expensive compound pseudo-classes (`:has(...)`, or
/// `:not(...)`/`:is(...)`/`:where(...)` containing combinators or `:has(...)`).
/// Because compound matching is a pure conjunction, deferring expensive
/// pseudo-classes preserves exact CSS semantics while short-circuiting whenever
/// a parent or ancestor combinator fails.
fn match_components_with_anchor<E: Element>(
    element: &E,
    components: &[Component],
    pos: usize,
    anchor_req: Option<(Combinator, &E)>,
) -> bool {
    let mut i = pos;
    let mut has_deferred = false;

    while i < components.len() {
        match &components[i] {
            Component::Combinator(_) => break,
            Component::Simple(simple) if is_deferred_simple(simple) => {
                has_deferred = true;
                i += 1;
            }
            Component::Simple(simple) => {
                if !matches_simple(element, simple) {
                    return false;
                }
                i += 1;
            }
        }
    }

    let rest_ok = if i < components.len() {
        match_combinator_with_anchor(element, components, i, anchor_req)
    } else if let Some((rel_comb, anchor)) = anchor_req {
        matches_anchor_boundary(element, rel_comb, anchor)
    } else {
        true
    };
    if !rest_ok {
        return false;
    }

    if has_deferred {
        for comp in &components[pos..i] {
            if let Component::Simple(simple) = comp
                && is_deferred_simple(simple)
                && !matches_simple(element, simple)
            {
                return false;
            }
        }
    }

    true
}

fn is_deferred_simple(simple: &SimpleSelector) -> bool {
    let SimpleSelector::PseudoClass(pc) = simple else {
        return false;
    };
    match pc {
        PseudoClass::Has(_) => true,
        PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
            list.iter().any(selector_is_expensive)
        }
        _ => false,
    }
}

fn selector_is_expensive(sel: &Selector) -> bool {
    sel.components().iter().any(|c| match c {
        Component::Combinator(_) => true,
        Component::Simple(SimpleSelector::PseudoClass(pc)) => match pc {
            PseudoClass::Has(_) => true,
            PseudoClass::Not(l) | PseudoClass::Is(l) | PseudoClass::Where(l) => {
                l.iter().any(selector_is_expensive)
            }
            _ => false,
        },
        _ => false,
    })
}

fn match_combinator<E: Element>(element: &E, components: &[Component], pos: usize) -> bool {
    match_combinator_with_anchor(element, components, pos, None)
}

fn match_combinator_with_anchor<E: Element>(
    element: &E,
    components: &[Component],
    pos: usize,
    anchor_req: Option<(Combinator, &E)>,
) -> bool {
    let combinator = match &components[pos] {
        Component::Combinator(c) => *c,
        _ => return false,
    };
    let next = pos + 1;

    // Match the rest against the appropriate relative element.
    match combinator {
        Combinator::Child => {
            if let Some(parent) = element.parent_element() {
                if let Some((Combinator::Child | Combinator::Descendant, anchor)) = anchor_req
                    && parent.same_element(anchor)
                {
                    return false;
                }
                match_components_with_anchor(&parent, components, next, anchor_req)
            } else {
                false
            }
        }
        Combinator::Descendant => {
            let mut ancestor = element.parent_element();
            while let Some(anc) = ancestor {
                if let Some((Combinator::Child | Combinator::Descendant, anchor)) = anchor_req
                    && anc.same_element(anchor)
                {
                    break;
                }
                if match_components_with_anchor(&anc, components, next, anchor_req) {
                    return true;
                }
                ancestor = anc.parent_element();
            }
            false
        }
        Combinator::NextSibling => {
            if let Some(prev) = element.prev_sibling_element() {
                if let Some((Combinator::NextSibling | Combinator::SubsequentSibling, anchor)) =
                    anchor_req
                    && prev.same_element(anchor)
                {
                    return false;
                }
                match_components_with_anchor(&prev, components, next, anchor_req)
            } else {
                false
            }
        }
        Combinator::SubsequentSibling => {
            let mut prev = element.prev_sibling_element();
            while let Some(sib) = prev {
                if let Some((Combinator::NextSibling | Combinator::SubsequentSibling, anchor)) =
                    anchor_req
                    && sib.same_element(anchor)
                {
                    break;
                }
                if match_components_with_anchor(&sib, components, next, anchor_req) {
                    return true;
                }
                prev = sib.prev_sibling_element();
            }
            false
        }
    }
}

fn matches_anchor_boundary<E: Element>(element: &E, rel_comb: Combinator, anchor: &E) -> bool {
    match rel_comb {
        Combinator::Child => element
            .parent_element()
            .is_some_and(|p| p.same_element(anchor)),
        Combinator::Descendant => {
            let mut anc = element.parent_element();
            while let Some(p) = anc {
                if p.same_element(anchor) {
                    return true;
                }
                anc = p.parent_element();
            }
            false
        }
        Combinator::NextSibling => element
            .prev_sibling_element()
            .is_some_and(|s| s.same_element(anchor)),
        Combinator::SubsequentSibling => {
            let mut sib = element.prev_sibling_element();
            while let Some(s) = sib {
                if s.same_element(anchor) {
                    return true;
                }
                sib = s.prev_sibling_element();
            }
            false
        }
    }
}

fn matches_simple<E: Element>(element: &E, simple: &SimpleSelector) -> bool {
    match simple {
        SimpleSelector::Type(name) => element.local_name().eq_ignore_ascii_case(name),
        SimpleSelector::Universal => true,
        SimpleSelector::Id(id) => element.id().is_some_and(|eid| eid == id),
        SimpleSelector::Class(class) => element.has_class(class),
        SimpleSelector::Attribute {
            name,
            operator,
            value,
            case_sensitivity,
        } => match_attribute(element, name, operator, value, case_sensitivity),
        SimpleSelector::PseudoClass(pc) => matches_pseudo_class(element, pc),
        SimpleSelector::PseudoElement(_) => {
            // Per W3C Selectors Level 4 & DOM Standard, selectors containing a
            // pseudo-element never match element nodes (`querySelectorAll`,
            // `Element.matches`, or element cascade). Pseudo-element rules are
            // matched explicitly via `matches_pseudo_selector`.
            false
        }
        SimpleSelector::Nesting => {
            // `&` in matching context: depends on outer context.
            // For standalone matching, treat as universal.
            true
        }
    }
}

fn match_attribute<E: Element>(
    element: &E,
    name: &str,
    operator: &Option<AttributeOperator>,
    value: &Option<String>,
    case_sensitivity: &CaseSensitivity,
) -> bool {
    match operator {
        None => element.has_attribute(name),
        Some(op) => {
            let attr_val = match element.attribute_value(name) {
                Some(v) => v,
                None => return false,
            };
            let expected = match value {
                Some(v) => v.as_str(),
                None => return false,
            };

            let ci = matches!(case_sensitivity, CaseSensitivity::CaseInsensitive);

            match op {
                AttributeOperator::Exact => str_eq(attr_val, expected, ci),
                AttributeOperator::Includes => attr_val
                    .split_whitespace()
                    .any(|word| str_eq(word, expected, ci)),
                AttributeOperator::DashMatch => {
                    str_eq(attr_val, expected, ci)
                        || (if ci {
                            attr_val
                                .to_ascii_lowercase()
                                .starts_with(&format!("{}-", expected.to_ascii_lowercase()))
                        } else {
                            attr_val.starts_with(&format!("{}-", expected))
                        })
                }
                AttributeOperator::Prefix => {
                    if ci {
                        attr_val
                            .to_ascii_lowercase()
                            .starts_with(&expected.to_ascii_lowercase())
                    } else {
                        attr_val.starts_with(expected)
                    }
                }
                AttributeOperator::Suffix => {
                    if ci {
                        attr_val
                            .to_ascii_lowercase()
                            .ends_with(&expected.to_ascii_lowercase())
                    } else {
                        attr_val.ends_with(expected)
                    }
                }
                AttributeOperator::Substring => {
                    if ci {
                        attr_val
                            .to_ascii_lowercase()
                            .contains(&expected.to_ascii_lowercase())
                    } else {
                        attr_val.contains(expected)
                    }
                }
            }
        }
    }
}

fn str_eq(a: &str, b: &str, case_insensitive: bool) -> bool {
    if case_insensitive {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn matches_pseudo_class<E: Element>(element: &E, pc: &PseudoClass) -> bool {
    match pc {
        PseudoClass::Hover => element.is_hover(),
        PseudoClass::Active => element.is_active(),
        PseudoClass::Focus => element.is_focus(),
        PseudoClass::FocusWithin => element.is_focus_within(),
        PseudoClass::FocusVisible => element.is_focus_visible(),
        PseudoClass::Link => element.is_link(),
        PseudoClass::Visited => element.is_visited(),
        PseudoClass::AnyLink => element.is_any_link(),
        PseudoClass::Target => element.is_target(),
        PseudoClass::Enabled => element.is_enabled(),
        PseudoClass::Disabled => element.is_disabled(),
        PseudoClass::Checked => element.is_checked(),
        PseudoClass::Default => element.is_default(),
        PseudoClass::Indeterminate => element.is_indeterminate(),
        PseudoClass::Required => element.is_required(),
        PseudoClass::Optional => element.is_optional(),
        PseudoClass::Valid => element.is_valid(),
        PseudoClass::Invalid => element.is_invalid(),
        PseudoClass::UserValid => element.is_user_valid(),
        PseudoClass::UserInvalid => element.is_user_invalid(),
        PseudoClass::InRange => element.is_in_range(),
        PseudoClass::OutOfRange => element.is_out_of_range(),
        PseudoClass::ReadWrite => element.is_read_write(),
        PseudoClass::ReadOnly => element.is_read_only(),
        PseudoClass::PlaceholderShown => element.is_placeholder_shown(),
        PseudoClass::Autofill => element.is_autofill(),
        PseudoClass::PopoverOpen => element.is_popover_open(),
        PseudoClass::Modal => element.is_modal(),
        PseudoClass::Fullscreen => element.is_fullscreen(),
        PseudoClass::Open => element.is_open(),
        PseudoClass::Defined => element.is_defined(),
        PseudoClass::PictureInPicture => element.is_picture_in_picture(),

        PseudoClass::Root => element.is_root(),
        PseudoClass::Scope => element.is_scope(),
        PseudoClass::Empty => element.is_empty(),

        PseudoClass::FirstChild => element.prev_sibling_element().is_none(),
        PseudoClass::LastChild => element.next_sibling_element().is_none(),
        PseudoClass::OnlyChild => {
            element.prev_sibling_element().is_none() && element.next_sibling_element().is_none()
        }

        PseudoClass::FirstOfType => !has_sibling_of_same_type(element, false),
        PseudoClass::LastOfType => !has_sibling_of_same_type(element, true),
        PseudoClass::OnlyOfType => {
            !has_sibling_of_same_type(element, false) && !has_sibling_of_same_type(element, true)
        }

        PseudoClass::NthChild(nth, of_sel) => {
            let index = match of_sel {
                None => element.sibling_index(),
                Some(sel_list) => nth_of_index(element, sel_list, false),
            };
            nth.matches(index)
        }
        PseudoClass::NthLastChild(nth, of_sel) => {
            let index = match of_sel {
                None => element.sibling_index_from_end(),
                Some(sel_list) => nth_of_index(element, sel_list, true),
            };
            nth.matches(index)
        }
        PseudoClass::NthOfType(nth) => nth.matches(element.sibling_type_index()),
        PseudoClass::NthLastOfType(nth) => nth.matches(element.sibling_type_index_from_end()),

        PseudoClass::Lang(langs) => {
            if let Some(el_lang) = element.lang() {
                langs.iter().any(|l| {
                    el_lang.eq_ignore_ascii_case(l)
                        || el_lang
                            .to_ascii_lowercase()
                            .starts_with(&format!("{}-", l.to_ascii_lowercase()))
                })
            } else {
                false
            }
        }

        PseudoClass::Is(list) | PseudoClass::Where(list) => matches_any(element, list),
        PseudoClass::Not(list) => !matches_any(element, list),

        PseudoClass::Has(relatives) => matches_has(element, relatives),
    }
}

fn has_sibling_of_same_type<E: Element>(element: &E, forward: bool) -> bool {
    let name = element.local_name();
    let mut sib = if forward {
        element.next_sibling_element()
    } else {
        element.prev_sibling_element()
    };
    while let Some(s) = sib {
        if s.local_name().eq_ignore_ascii_case(name) {
            return true;
        }
        sib = if forward {
            s.next_sibling_element()
        } else {
            s.prev_sibling_element()
        };
    }
    false
}

fn nth_of_index<E: Element>(element: &E, sel_list: &SelectorList, from_end: bool) -> i32 {
    let mut index = 1;
    let sib_fn = if from_end {
        Element::next_sibling_element
    } else {
        Element::prev_sibling_element
    };
    let mut sib = sib_fn(element);
    while let Some(s) = sib {
        if matches_any(&s, sel_list) {
            index += 1;
        }
        sib = sib_fn(&s);
    }
    index
}

fn matches_has<E: Element>(anchor: &E, relatives: &[RelativeSelector]) -> bool {
    relatives
        .iter()
        .any(|rel| matches_relative_selector(anchor, rel))
}

/// Evaluate a CSS Selectors Level 4 relative selector inside `:has(...)`
/// without heap-allocating intermediate child vectors.
fn matches_relative_selector<E: Element>(anchor: &E, rel: &RelativeSelector) -> bool {
    let comps = rel.selector.components();
    if comps.is_empty() {
        return false;
    }
    let mut has_vertical = false;
    let mut has_sibling = false;
    for c in comps {
        match c {
            Component::Combinator(Combinator::Child | Combinator::Descendant) => {
                has_vertical = true;
            }
            Component::Combinator(Combinator::NextSibling | Combinator::SubsequentSibling) => {
                has_sibling = true;
            }
            _ => {}
        }
    }
    let has_combinators = has_vertical || has_sibling;
    let rel_comb = rel.combinator.unwrap_or(Combinator::Descendant);

    match rel_comb {
        Combinator::Child => {
            if !has_vertical {
                let req = has_combinators.then_some((Combinator::Child, anchor));
                let mut cur = anchor.first_child_element();
                while let Some(child) = cur {
                    if match_components_with_anchor(&child, comps, 0, req) {
                        return true;
                    }
                    cur = child.next_sibling_element();
                }
                false
            } else {
                visit_descendants(anchor, |desc| {
                    match_components_with_anchor(desc, comps, 0, Some((Combinator::Child, anchor)))
                })
            }
        }
        Combinator::NextSibling => {
            if !has_combinators {
                anchor
                    .next_sibling_element()
                    .is_some_and(|sib| match_components_with_anchor(&sib, comps, 0, None))
            } else if !has_vertical {
                let mut cur = anchor.next_sibling_element();
                while let Some(sib) = cur {
                    if match_components_with_anchor(
                        &sib,
                        comps,
                        0,
                        Some((Combinator::NextSibling, anchor)),
                    ) {
                        return true;
                    }
                    cur = sib.next_sibling_element();
                }
                false
            } else if !has_sibling {
                anchor.next_sibling_element().is_some_and(|sib| {
                    visit_descendants(&sib, |desc| {
                        match_components_with_anchor(
                            desc,
                            comps,
                            0,
                            Some((Combinator::NextSibling, anchor)),
                        )
                    })
                })
            } else {
                let mut cur = anchor.next_sibling_element();
                while let Some(sib) = cur {
                    if visit_descendants(&sib, |desc| {
                        match_components_with_anchor(
                            desc,
                            comps,
                            0,
                            Some((Combinator::NextSibling, anchor)),
                        )
                    }) {
                        return true;
                    }
                    cur = sib.next_sibling_element();
                }
                false
            }
        }
        Combinator::SubsequentSibling => {
            let req = has_combinators.then_some((Combinator::SubsequentSibling, anchor));
            let mut cur = anchor.next_sibling_element();
            while let Some(sib) = cur {
                if !has_vertical {
                    if match_components_with_anchor(&sib, comps, 0, req) {
                        return true;
                    }
                } else if visit_descendants(&sib, |desc| {
                    match_components_with_anchor(
                        desc,
                        comps,
                        0,
                        Some((Combinator::SubsequentSibling, anchor)),
                    )
                }) {
                    return true;
                }
                cur = sib.next_sibling_element();
            }
            false
        }
        Combinator::Descendant => {
            let req = has_combinators.then_some((Combinator::Descendant, anchor));
            visit_descendants(anchor, |desc| {
                match_components_with_anchor(desc, comps, 0, req)
            })
        }
    }
}

/// Zero-allocation iterative pre-order traversal over all descendant elements
/// of `root`, short-circuiting as soon as `f` returns `true`.
fn visit_descendants<E: Element>(root: &E, mut f: impl FnMut(&E) -> bool) -> bool {
    let Some(mut cur) = root.first_child_element() else {
        return false;
    };
    let mut depth: usize = 1;
    loop {
        if f(&cur) {
            return true;
        }
        if let Some(child) = cur.first_child_element() {
            cur = child;
            depth += 1;
            continue;
        }
        loop {
            if let Some(next) = cur.next_sibling_element() {
                cur = next;
                break;
            }
            depth -= 1;
            if depth == 0 {
                return false;
            }
            match cur.parent_element() {
                Some(parent) => cur = parent,
                None => return false,
            }
        }
    }
}
