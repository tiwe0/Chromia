//! What `getComputedStyle()` makes of a value that has won the cascade.

use super::blink_props::{is_color_property, resolve_system_color};
use super::shorthand::split_top_level_ws;
use crate::css_values::calc::resolve_computed_value;
use crate::css_values::types::length::CalcContext;
use crate::dom::node::NodeId;
use crate::js_runtime::webidl::dom::element_layout::with_computed_layout_for_node;
use deno_core::v8;
use taffy::Rect;

/// The value of `property` with functions calculated, system colors looked up,
/// and a unit at every length.
pub(super) fn finish(property: &str, value: &str, context: &CalcContext) -> String {
    let value = value.trim();
    if property.starts_with("--") {
        return value.to_string();
    }
    let value = resolve_computed_value(value, context);
    if is_color_property(property) {
        if value.eq_ignore_ascii_case("transparent") {
            return "rgba(0, 0, 0, 0)".to_string();
        }
        if let Some(color) = resolve_system_color(&value) {
            return color.to_string();
        }
    }
    if takes_lengths(property) {
        return with_units(value);
    }
    value
}

/// The pixels of a margin that depends on what is around the element, such as
/// `auto`. `None` if they are known already or if the element has no box.
pub(super) fn used_margin(
    scope: &v8::PinScope,
    element: u32,
    property: &str,
    value: &str,
) -> Option<String> {
    let side = match property {
        "margin-top" => |margins: Rect<f32>| margins.top,
        "margin-right" => |margins: Rect<f32>| margins.right,
        "margin-bottom" => |margins: Rect<f32>| margins.bottom,
        "margin-left" => |margins: Rect<f32>| margins.left,
        _ => return None,
    };
    if value.ends_with("px") {
        return None;
    }
    let margins = with_computed_layout_for_node(scope, element, |layout| {
        layout.computed_margins(NodeId::from_raw(element))
    });
    let pixels = f64::from(side(margins??));
    Some(format!("{}px", (pixels * 1000.0).round() / 1000.0))
}

/// Whether a number in the value of `property` can only be a length. For
/// others, such as `opacity` or `flex`, a zero is just a number.
fn takes_lengths(property: &str) -> bool {
    const BOXES: [&str; 5] = [
        "margin",
        "padding",
        "inset",
        "scroll-margin",
        "scroll-padding",
    ];
    const ENDS: [&str; 5] = ["-width", "-radius", "-height", "-spacing", "-offset"];
    const OTHERS: [&str; 27] = [
        "background-position",
        "background-size",
        "block-size",
        "bottom",
        "column-gap",
        "flex-basis",
        "font-size",
        "gap",
        "grid-auto-columns",
        "grid-auto-rows",
        "grid-template-columns",
        "grid-template-rows",
        "height",
        "inline-size",
        "left",
        "object-position",
        "perspective",
        "right",
        "row-gap",
        "shape-margin",
        "stroke-dashoffset",
        "text-decoration-thickness",
        "text-indent",
        "top",
        "transform-origin",
        "vertical-align",
        "width",
    ];
    let is_of_box = |name: &str| {
        let rest = property.strip_prefix(name);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
    };
    BOXES.into_iter().any(is_of_box)
        || ENDS.iter().any(|end| property.ends_with(end))
        || OTHERS.binary_search(&property).is_ok()
}

/// `0 auto` as `0px auto`.
fn with_units(value: String) -> String {
    let is_zero = |word: &str| {
        word.ends_with(|last: char| last.is_ascii_digit())
            && word.trim_start_matches(['+', '-']).starts_with(['0', '.'])
            && word.parse::<f64>().is_ok_and(|number| number == 0.0)
    };
    // Most values have none.
    if !value.contains('0') {
        return value;
    }
    let words = split_top_level_ws(&value);
    if !words.iter().any(|word| is_zero(word)) {
        return value;
    }
    let with_unit = |word: &str| {
        if is_zero(word) {
            "0px".to_string()
        } else {
            word.to_string()
        }
    };
    let words: Vec<String> = words.into_iter().map(with_unit).collect();
    words.join(" ")
}
