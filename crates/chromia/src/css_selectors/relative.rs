//! `:has()`, whose selectors are relative to the element it stands at.

use super::ast::{Combinator, Component, RelativeSelector};
use super::effort::Effort;
use super::element::Element;
use super::matching::matches_components;
use std::iter::successors;

/// Whether one of `relatives` describes an element in its relation to `anchor`.
pub(super) fn matches_has<E: Element>(
    anchor: &E,
    relatives: &[RelativeSelector],
    effort: &Effort,
) -> bool {
    relatives
        .iter()
        .any(|relative| has(anchor, relative, effort))
}

fn has<E: Element>(anchor: &E, relative: &RelativeSelector, effort: &Effort) -> bool {
    use Combinator::*;

    let components = relative.selector.components();
    let goes = |ways: [Combinator; 2]| {
        let goes = |c: &Component| matches!(c, Component::Combinator(c) if ways.contains(c));
        components.iter().any(goes)
    };
    let goes_down = goes([Child, Descendant]);
    let goes_aside = goes([NextSibling, SubsequentSibling]);

    // Only elements that can be meant are looked at. If the selector has no
    // combinators, they all stand to the anchor as they should.
    let combinator = relative.combinator.unwrap_or(Descendant);
    let relation = (goes_down || goes_aside).then_some((combinator, anchor));
    let fits = |element: &E| matches_components(element, components, relation, effort);
    match combinator {
        Descendant => visit_descendants(anchor, fits),
        Child if goes_down => visit_descendants(anchor, fits),
        Child => successors(anchor.first_child_element(), E::next_sibling_element)
            .any(|child| fits(&child)),
        NextSibling | SubsequentSibling => {
            let is_first_enough = combinator == NextSibling && !goes_aside;
            successors(anchor.next_sibling_element(), E::next_sibling_element)
                .take(if is_first_enough { 1 } else { usize::MAX })
                .any(|sibling| match goes_down {
                    true => visit_descendants(&sibling, fits),
                    false => fits(&sibling),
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
