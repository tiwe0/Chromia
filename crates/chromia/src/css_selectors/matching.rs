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
    // Collect the compound selector at current position
    let mut i = pos;

    // Match all simple selectors in the current compound
    while i < components.len() {
        match &components[i] {
            Component::Combinator(_) => break,
            Component::Simple(simple) => {
                if !matches_simple(element, simple) {
                    return false;
                }
                i += 1;
            }
        }
    }

    // If we consumed all components, it's a match
    if i >= components.len() {
        return true;
    }

    match_combinator(element, components, i)
}

fn match_combinator<E: Element>(element: &E, components: &[Component], pos: usize) -> bool {
    let combinator = match &components[pos] {
        Component::Combinator(c) => *c,
        _ => return false,
    };
    let next = pos + 1;

    // Match the rest against the appropriate relative element
    match combinator {
        Combinator::Child => {
            if let Some(parent) = element.parent_element() {
                match_components(&parent, components, next)
            } else {
                false
            }
        }
        Combinator::Descendant => {
            let mut ancestor = element.parent_element();
            while let Some(anc) = ancestor {
                if match_components(&anc, components, next) {
                    return true;
                }
                ancestor = anc.parent_element();
            }
            false
        }
        Combinator::NextSibling => {
            if let Some(prev) = element.prev_sibling_element() {
                match_components(&prev, components, next)
            } else {
                false
            }
        }
        Combinator::SubsequentSibling => {
            let mut prev = element.prev_sibling_element();
            while let Some(sib) = prev {
                if match_components(&sib, components, next) {
                    return true;
                }
                prev = sib.prev_sibling_element();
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

        PseudoClass::FirstChild => element.sibling_index() == 1,
        PseudoClass::LastChild => element.sibling_index_from_end() == 1,
        PseudoClass::OnlyChild => {
            element.sibling_index() == 1 && element.sibling_index_from_end() == 1
        }

        PseudoClass::FirstOfType => element.sibling_type_index() == 1,
        PseudoClass::LastOfType => element.sibling_type_index_from_end() == 1,
        PseudoClass::OnlyOfType => element.sibling_type_count() == 1,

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

        PseudoClass::Has(relatives) => {
            for rel in relatives {
                // Check descendants
                if has_matching_descendant(element, &rel.selector) {
                    return true;
                }
            }
            false
        }
    }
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

fn has_matching_descendant<E: Element>(element: &E, selector: &Selector) -> bool {
    for child in element.child_elements() {
        if matches_selector(&child, selector) {
            return true;
        }
        if has_matching_descendant(&child, selector) {
            return true;
        }
    }
    false
}
