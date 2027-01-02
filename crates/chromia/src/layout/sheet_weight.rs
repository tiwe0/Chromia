//! How much memory a parsed style sheet takes. Pages choose what lies in the
//! cache of sheets, so its limit must not rest on a guess from the length of the
//! text: a selector takes up to 90 times as much.

use super::{ParsedDecl, ParsedSheetItem, ParsedStyleRule};
use crate::css_selectors::ast::{
    AttributeSelector, Component, PseudoClass, PseudoElement, Selector, SimpleSelector,
};
use crate::css_values::property::{CssValue, PropertyId};
use crate::layout::rule_index::CompiledDecl;
use crate::layout::rules::CompiledDeclAction;

/// What an `Arc` counts its owners with.
const COUNTERS: usize = 2 * size_of::<usize>();

/// What an allocation of `bytes` takes.
fn allocated(bytes: usize) -> usize {
    bytes.next_multiple_of(16)
}

pub(super) fn of_text(text: &str) -> usize {
    allocated(text.len())
}

/// What lies behind `values`, and behind each of them as `of_one` tells.
fn of_all<T>(values: &[T], of_one: impl Fn(&T) -> usize) -> usize {
    allocated(size_of_val(values)) + values.iter().map(of_one).sum::<usize>()
}

pub(super) fn of_items(items: &[ParsedSheetItem]) -> usize {
    of_all(items, |item| match item {
        ParsedSheetItem::Style(rule) => of_rule(rule),
        ParsedSheetItem::Media { prelude, items }
        | ParsedSheetItem::Supports { prelude, items } => of_text(prelude) + of_items(items),
        ParsedSheetItem::LayerStatement { names } => of_all(names, |name| of_text(name)),
        ParsedSheetItem::LayerBlock { name, items } => {
            name.as_deref().map_or(0, of_text) + of_items(items)
        }
        ParsedSheetItem::Property(property) => {
            let initial = property.initial_value.as_deref();
            of_text(&property.name) + of_text(&property.syntax) + initial.map_or(0, of_text)
        }
    })
}

fn of_rule(rule: &ParsedStyleRule) -> usize {
    allocated(COUNTERS + size_of::<ParsedStyleRule>())
        + of_text(&rule.selector_str)
        + of_all(&rule.selectors, of_selector)
        + allocated(size_of_val(&*rule.decls))
        + allocated(COUNTERS + size_of_val(&*rule.layout_decls))
}

/// What the rules with this declaration share.
pub(super) fn of_decl(decl: &ParsedDecl) -> usize {
    allocated(COUNTERS + size_of::<ParsedDecl>()) + of_text(&decl.name) + of_text(&decl.value)
}

/// What they share of it if it matters for the layout.
pub(super) fn of_layout_decl(decl: &CompiledDecl) -> usize {
    let values = match &*decl.action {
        // The few values that hold text or a list are short.
        CompiledDeclAction::Standard { props, .. } => {
            allocated(size_of_val::<[(PropertyId, CssValue)]>(props))
        }
        _ => 0,
    };
    allocated(COUNTERS + size_of::<CompiledDeclAction>()) + values
}

fn of_selector(selector: &Selector) -> usize {
    let components = of_all(selector.components(), |component| match component {
        Component::Combinator(_) => 0,
        Component::Simple(simple) => of_simple(simple),
    });
    COUNTERS + components
}

fn of_simple(simple: &SimpleSelector) -> usize {
    match simple {
        SimpleSelector::Type(name) | SimpleSelector::Id(name) | SimpleSelector::Class(name) => {
            of_text(name)
        }
        SimpleSelector::Attribute(attribute) => {
            let value = attribute.value.as_ref();
            allocated(size_of::<AttributeSelector>())
                + of_text(&attribute.name)
                + value.map_or(0, |value| of_text(&value.text))
        }
        SimpleSelector::PseudoClass(class) => match class {
            PseudoClass::Is(list) | PseudoClass::Not(list) | PseudoClass::Where(list) => {
                of_all(list, of_selector)
            }
            PseudoClass::NthChild(_, Some(list)) | PseudoClass::NthLastChild(_, Some(list)) => {
                of_all(list, of_selector)
            }
            PseudoClass::Has(list) => of_all(list, |relative| of_selector(&relative.selector)),
            PseudoClass::Lang(name) => of_text(name),
            _ => 0,
        },
        SimpleSelector::PseudoElement(element) => match element {
            PseudoElement::Part(names) => of_all(names, |name| of_text(name)),
            PseudoElement::Slotted(inner) => allocated(size_of::<Selector>()) + of_selector(inner),
            PseudoElement::Custom(name) | PseudoElement::Function(name) => of_text(name),
            _ => 0,
        },
        SimpleSelector::Universal | SimpleSelector::NoNamespace | SimpleSelector::Nesting => 0,
    }
}
