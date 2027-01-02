//! What the declarations of borders mean for boxes.
//!
//! What a function such as `var()` gives depends on the element and is not known
//! here. A width that one gives counts as [`UNKNOWN_WIDTH`], and a style that one
//! gives leaves the style of its side as it is.

use std::slice;

use crate::css_parser::{ComponentValue, TokenKind, lowercase};
use crate::css_values::parse::{parse_property, parts_of, try_ident};
use crate::css_values::property::CssValue;
use crate::css_values::types::length::Length;
use crate::layout::resolve::{ResolveContext, resolve_length};
use crate::layout::rules::CompiledDeclAction;

/// The bits for the top, right, bottom and left side of a box.
pub(super) const ALL_SIDES: u8 = 0b1111;

/// As wide as most borders are whose width is a variable.
const UNKNOWN_WIDTH: Length = Length::Px(1.0);

/// `border-width`.
pub(super) fn widths(value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    let widths: Option<Vec<_>> = parts_of(value)
        .map(|part| width_of(part).map(Some))
        .collect();
    on_all_sides(&widths?).map(CompiledDeclAction::BorderWidths)
}

/// `border-style`.
pub(super) fn styles(value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    let style_of = |part: &ComponentValue<'_>| match part {
        ComponentValue::Function(_) => Some(None),
        _ => parse_style(part).map(Some),
    };
    let styles: Option<Vec<_>> = parts_of(value).map(style_of).collect();
    on_all_sides(&styles?).map(CompiledDeclAction::BorderStyles)
}

/// The values of the top, right, bottom and left side if one to four of them
/// are written.
fn on_all_sides<T: Clone>(written: &[T]) -> Option<[T; 4]> {
    let places = match written.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        4 => [0, 1, 2, 3],
        _ => return None,
    };
    Some(places.map(|place| written[place].clone()))
}

/// `border-top-width` and the like.
pub(super) fn width(side: usize, value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    let mut widths = [None, None, None, None];
    widths[side] = Some(width_of(only_part(value)?)?);
    Some(CompiledDeclAction::BorderWidths(widths))
}

/// `border-top-style` and the like.
pub(super) fn style(side: usize, value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    let mut styles = [None; 4];
    styles[side] = Some(parse_style(only_part(value)?)?);
    Some(CompiledDeclAction::BorderStyles(styles))
}

fn only_part<'a, 'css>(value: &'a [ComponentValue<'css>]) -> Option<&'a ComponentValue<'css>> {
    let mut parts = parts_of(value);
    let part = parts.next()?;
    parts.next().is_none().then_some(part)
}

/// `border`, `border-top` and the like: a width, a style and a color in any order,
/// and not two widths or two styles.
pub(super) fn shorthand(
    value: &[ComponentValue<'_>],
    sides_mask: u8,
) -> Option<CompiledDeclAction> {
    let mut style: Option<bool> = None;
    let mut width: Option<Length> = None;
    let mut count = 0;
    // Behind the style a function mostly gives the color.
    let mut is_function_first = false;
    // Chrome allows a comma behind each of them, though not for a single side.
    let mut may_be_comma = false;
    for part in parts_of(value) {
        if may_be_comma && is_comma(part) {
            may_be_comma = false;
            continue;
        }
        may_be_comma = sides_mask == ALL_SIDES;
        count += 1;
        let is_wrong = if let Some(is_visible) = parse_style(part) {
            style.replace(is_visible).is_some()
        } else if let Some(length) = parse_width(part) {
            width.replace(length).is_some()
        } else {
            is_function_first |= style.is_none() && may_give_width(part);
            !may_be_color(part)
        };
        if is_wrong {
            return None;
        }
    }
    Some(CompiledDeclAction::BorderShorthand {
        sides_mask,
        // One of three parts is the style.
        visible: style.unwrap_or(is_function_first && count == 3),
        width: width.or_else(|| is_function_first.then_some(UNKNOWN_WIDTH)),
    })
}

fn is_comma(part: &ComponentValue<'_>) -> bool {
    matches!(part, ComponentValue::Token(token) if token.kind == TokenKind::Comma)
}

/// Whether `part` looks like a color, or like `var()`, `inherit` and the like.
fn may_be_color(part: &ComponentValue<'_>) -> bool {
    match part {
        ComponentValue::Token(token) => {
            matches!(token.kind, TokenKind::Ident(_) | TokenKind::Hash { .. })
        }
        ComponentValue::Function(_) => true,
        ComponentValue::SimpleBlock(_) => false,
    }
}

/// Whether `part` is a variable or a calculation.
fn may_give_width(part: &ComponentValue<'_>) -> bool {
    let ComponentValue::Function(function) = part else {
        return false;
    };
    matches!(
        &*lowercase(function.name),
        "var" | "env" | "attr" | "calc" | "min" | "max" | "clamp"
    )
}

/// Whether a border of this style shows, `None` if it is no style of a border.
fn parse_style(part: &ComponentValue<'_>) -> Option<bool> {
    match &*lowercase(try_ident(part)?) {
        "none" | "hidden" => Some(false),
        "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
            Some(true)
        }
        _ => None,
    }
}

fn width_of(part: &ComponentValue<'_>) -> Option<Length> {
    parse_width(part).or_else(|| may_give_width(part).then_some(UNKNOWN_WIDTH))
}

fn parse_width(part: &ComponentValue<'_>) -> Option<Length> {
    let parsed = parse_property("border-top-width", slice::from_ref(part), false).ok()?;
    match parsed.into_iter().next()?.value {
        CssValue::Length(width) => {
            let is_negative = resolve_length(&width, &ResolveContext::default()) < 0.0;
            (!is_negative).then_some(width)
        }
        _ => None,
    }
}
