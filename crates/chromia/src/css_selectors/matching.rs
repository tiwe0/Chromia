//! Whether an element is one that a selector describes.

use crate::css_selectors::ast::*;
use crate::css_selectors::effort::Effort;
use crate::css_selectors::element::Element;
use crate::css_selectors::parser::parse_selector_list;
use crate::css_selectors::relative::matches_has;

/// Check if an element matches a selector.
///
/// Per W3C Selectors Level 4 and the DOM Standard, any selector containing a
/// pseudo-element (e.g. `::before`, `::-webkit-datetime-edit`) never matches
/// an element node and always returns `false`. Use [`matches_pseudo_selector`]
/// when resolving `window.getComputedStyle(el, pseudoElt)`.
///
/// Nothing matches any more once the script that asks has to end.
pub fn matches_selector<E: Element>(element: &E, selector: &Selector) -> bool {
    let effort = Effort::default();
    matches_components(element, selector.components(), None, &effort) && effort.is_done()
}

/// Check if an element matches any selector in the list.
pub fn matches_any<E: Element>(element: &E, selectors: &SelectorList) -> bool {
    selectors.iter().any(|s| matches_selector(element, s))
}

/// The same as [`matches_any`], for a list within another selector.
fn matches_one<E: Element>(element: &E, selectors: &SelectorList, effort: &Effort) -> bool {
    selectors
        .iter()
        .any(|s| matches_components(element, s.components(), None, effort))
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
    let lower = trimmed.strip_prefix(':')?.to_ascii_lowercase();
    super::pseudo::needs_one_colon(&lower).then_some(lower)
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

    let effort = &Effort::default();
    let components = selector.components();
    let subject = compound_at(components, 0);
    let mut pseudo_count = 0usize;
    for simple in subject {
        let fits = match simple {
            Component::Simple(SimpleSelector::PseudoElement(pe)) => {
                pseudo_count += 1;
                pseudo_element_matches(pe, &target)
            }
            _ => matches_simple(element, simple, effort),
        };
        if !fits {
            return false;
        }
    }
    pseudo_count == 1
        && matches_rest(element, components, subject.len(), None, effort)
        && effort.is_done()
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
        PseudoElement::Part(_) | PseudoElement::Slotted(_) | PseudoElement::Function(_) => false,
    }
}

/// Query the first matching element (depth-first pre-order).
pub fn query_selector<E: Element>(
    root: &E,
    selector_str: &str,
) -> Result<Option<E>, crate::css_selectors::error::SelectorParseError> {
    let selectors = parse_selector_list(selector_str)?;
    Ok(matching_below(root, &selectors).next())
}

/// Query all matching elements (depth-first pre-order).
pub fn query_selector_all<E: Element>(
    root: &E,
    selector_str: &str,
) -> Result<Vec<E>, crate::css_selectors::error::SelectorParseError> {
    let selectors = parse_selector_list(selector_str)?;
    Ok(matching_below(root, &selectors).collect())
}

/// The elements below `root` that one of `selectors` describes, in tree order.
fn matching_below<E: Element>(root: &E, selectors: &SelectorList) -> impl Iterator<Item = E> {
    let children = |parent: &E| parent.child_elements().into_iter().rev();
    let mut left: Vec<E> = children(&root.with_self_as_scope()).collect();
    let in_tree_order = std::iter::from_fn(move || {
        let next = left.pop()?;
        left.extend(children(&next));
        Some(next)
    });
    in_tree_order.filter(|element| matches_any(element, selectors))
}

/// The element whose `:has()` holds a selector, and how that refers to it.
pub(super) type Anchor<'e, E> = (Combinator, &'e E);

/// The compound selector that begins at `place`.
fn compound_at(components: &[Component], place: usize) -> &[Component] {
    let rest = &components[place..];
    let is_combinator = |component: &Component| matches!(component, Component::Combinator(_));
    let end = rest.iter().position(is_combinator);
    &rest[..end.unwrap_or(rest.len())]
}

/// Whether a selector with these `components`, which go from right to left,
/// describes `element`. With an `anchor`, it must be to the left of all.
pub(super) fn matches_components<E: Element>(
    element: &E,
    components: &[Component],
    anchor: Option<Anchor<'_, E>>,
    effort: &Effort,
) -> bool {
    if effort.is_over() {
        return false;
    }
    let subject = compound_at(components, 0);
    matches_itself(element, subject, effort)
        && matches_rest(element, components, subject.len(), anchor, effort)
        && matches_others(element, subject, effort)
}

/// Whether `element` is as `compound` says, without what that says about other
/// elements, such as `:has()`. To look for those takes longer, and mostly it is
/// known before that the element is another one.
fn matches_itself<E: Element>(element: &E, compound: &[Component], effort: &Effort) -> bool {
    let of_itself = |simple: &&Component| !is_costly_simple(simple);
    let mut simple = compound.iter().filter(of_itself);
    simple.all(|simple| matches_simple(element, simple, effort))
}

/// Whether the other elements are as `compound` says.
fn matches_others<E: Element>(element: &E, compound: &[Component], effort: &Effort) -> bool {
    let mut costly = compound.iter().filter(|simple| is_costly_simple(simple));
    costly.all(|simple| matches_simple(element, simple, effort))
}

/// Whether `simple` looks at other elements than one.
fn is_costly_simple(simple: &Component) -> bool {
    let Component::Simple(SimpleSelector::PseudoClass(class)) = simple else {
        return false;
    };
    match class {
        PseudoClass::Has(_) => true,
        PseudoClass::Not(list) | PseudoClass::Is(list) | PseudoClass::Where(list) => {
            let mut components = list.iter().flat_map(Selector::components);
            components.any(|c| matches!(c, Component::Combinator(_)) || is_costly_simple(c))
        }
        _ => false,
    }
}

/// An element that was tried for the compound selector at `place`, which
/// another one may fit instead.
struct Tried<E> {
    element: E,
    place: usize,
}

/// Whether what stands to the left of a compound selector fits too. `place` is
/// where it ends, and `element` what it describes.
///
/// Goes from element to element without ever looking back, as an element that
/// is further away has no ancestors and no siblings before it that a closer one
/// does not have. So only the last ancestor and the last sibling that were
/// tried count: if `b` in `a b c` fits and no `a` is above it, then no other `b`
/// helps. Without this, a few words more in a selector could keep a page busy
/// for ever.
fn matches_rest<E: Element>(
    element: &E,
    components: &[Component],
    place: usize,
    anchor: Option<Anchor<'_, E>>,
    effort: &Effort,
) -> bool {
    // Nothing that is above the anchor and its siblings can count.
    let top = anchor.and_then(|(combinator, anchor)| match combinator {
        Combinator::Child | Combinator::Descendant => Some(anchor.clone()),
        Combinator::NextSibling | Combinator::SubsequentSibling => anchor.parent_element(),
    });
    let parent_of = |element: &E| match &top {
        Some(top) if top.same_element(element) => None,
        _ => element.parent_element(),
    };
    // The anchor stands behind all others, with its own combinator.
    let combinator_at = |place: usize| match components.get(place) {
        Some(Component::Combinator(combinator)) => Some(*combinator),
        _ if place == components.len() => anchor.map(|(combinator, _)| combinator),
        _ => None,
    };

    let mut element = element.clone();
    let mut place = place;
    let mut ancestor: Option<Tried<E>> = None;
    let mut sibling: Option<Tried<E>> = None;
    while let Some(combinator) = combinator_at(place) {
        place += 1;
        let mut next = match combinator {
            Combinator::Child | Combinator::Descendant => {
                // All siblings have the same ancestors.
                sibling = None;
                parent_of(&element)
            }
            Combinator::NextSibling | Combinator::SubsequentSibling => {
                element.prev_sibling_element()
            }
        };
        loop {
            if effort.is_over() {
                return false;
            }
            if let Some(found) = next {
                let tried = || Tried {
                    element: found.clone(),
                    place,
                };
                match combinator_at(place - 1) {
                    Some(Combinator::Descendant) => ancestor = Some(tried()),
                    Some(Combinator::SubsequentSibling) => sibling = Some(tried()),
                    _ => {}
                }
                let end = match (components.get(place..), anchor) {
                    (Some(_), _) => {
                        let compound = compound_at(components, place);
                        let fits = matches_itself(&found, compound, effort)
                            && matches_others(&found, compound, effort);
                        fits.then_some(place + compound.len())
                    }
                    (None, Some((_, anchor))) => anchor.same_element(&found).then_some(place),
                    (None, None) => None,
                };
                if let Some(end) = end {
                    element = found;
                    place = end;
                    break;
                }
            }
            next = if let Some(last) = sibling.take() {
                place = last.place;
                last.element.prev_sibling_element()
            } else if let Some(last) = ancestor.take() {
                place = last.place;
                parent_of(&last.element)
            } else {
                return false;
            };
        }
    }
    true
}

fn matches_simple<E: Element>(element: &E, simple: &Component, effort: &Effort) -> bool {
    let Component::Simple(simple) = simple else {
        return false;
    };
    match simple {
        SimpleSelector::Type(name) => element.is_named(name),
        SimpleSelector::Universal => true,
        SimpleSelector::NoNamespace => element.namespace() == Some(""),
        SimpleSelector::Id(id) => element.id().is_some_and(|eid| eid == id),
        SimpleSelector::Class(class) => element.has_class(class),
        SimpleSelector::Attribute(attribute) => matches_attribute(element, attribute),
        SimpleSelector::PseudoClass(pc) => matches_pseudo_class(element, pc, effort),
        SimpleSelector::PseudoElement(_) => {
            // Per W3C Selectors Level 4 & DOM Standard, selectors containing a
            // pseudo-element never match element nodes (`querySelectorAll`,
            // `Element.matches`, or element cascade). Pseudo-element rules are
            // matched explicitly via `matches_pseudo_selector`.
            false
        }
        // Outside of other rules, `&` is the same as `:scope`.
        SimpleSelector::Nesting => element.is_scope(),
    }
}

fn matches_attribute<E: Element>(element: &E, selector: &AttributeSelector) -> bool {
    let fits = |own: &str| match &selector.value {
        Some(value) => value.fits(own, element.is_in_html()),
        None => true,
    };
    if selector.any_namespace {
        element.has_attribute_with(&selector.name, fits)
    } else {
        element.attribute_value(&selector.name).is_some_and(fits)
    }
}

fn matches_pseudo_class<E: Element>(element: &E, pc: &PseudoClass, effort: &Effort) -> bool {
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

        PseudoClass::NthChild(nth, None) => nth.matches(element.sibling_index()),
        PseudoClass::NthLastChild(nth, None) => nth.matches(element.sibling_index_from_end()),
        PseudoClass::NthChild(nth, Some(of)) => effort.once(element, pc, || {
            matches_one(element, of, effort) && nth.matches(index_among(element, of, false, effort))
        }),
        PseudoClass::NthLastChild(nth, Some(of)) => effort.once(element, pc, || {
            matches_one(element, of, effort) && nth.matches(index_among(element, of, true, effort))
        }),
        PseudoClass::NthOfType(nth) => nth.matches(element.sibling_type_index()),
        PseudoClass::NthLastOfType(nth) => nth.matches(element.sibling_type_index_from_end()),

        PseudoClass::Lang(wanted) => element.lang().is_some_and(|lang| {
            lang.get(..wanted.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(wanted))
                && matches!(lang.as_bytes().get(wanted.len()), None | Some(b'-'))
        }),
        PseudoClass::Dir(direction) => element.is_rtl() == (*direction == Direction::Rtl),

        PseudoClass::Is(list) | PseudoClass::Where(list) => {
            effort.once(element, pc, || matches_one(element, list, effort))
        }
        PseudoClass::Not(list) => !effort.once(element, pc, || matches_one(element, list, effort)),

        PseudoClass::Has(relatives) => {
            effort.once(element, pc, || matches_has(element, relatives, effort))
        }
        PseudoClass::Never => false,
    }
}

fn has_sibling_of_same_type<E: Element>(element: &E, forward: bool) -> bool {
    let step = if forward {
        E::next_sibling_element
    } else {
        E::prev_sibling_element
    };
    std::iter::successors(step(element), step).any(|sibling| element.is_same_type(&sibling))
}

/// The place of `element`, counted from 1, among those of its siblings that
/// `selectors` describe.
fn index_among<E: Element>(
    element: &E,
    selectors: &SelectorList,
    from_end: bool,
    effort: &Effort,
) -> i32 {
    let step = if from_end {
        E::next_sibling_element
    } else {
        E::prev_sibling_element
    };
    let others = std::iter::successors(step(element), step);
    1 + others
        .filter(|sibling| matches_one(sibling, selectors, effort))
        .count() as i32
}
