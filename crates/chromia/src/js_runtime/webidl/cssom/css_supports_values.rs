//! Strict CSS property value validators backing `CSS.supports(prop, value)`.

use super::blink_props::{is_color_property, resolve_system_color};

/// Validate a lowercased CSS property value against Chrome's supported value
/// grammar for high-signal properties.
pub(super) fn validate_property_value(prop: &str, val: &str) -> bool {
    match prop {
        "display" => matches!(
            val,
            "none"
                | "block"
                | "inline"
                | "inline-block"
                | "flex"
                | "inline-flex"
                | "grid"
                | "inline-grid"
                | "grid-lanes"
                | "contents"
                | "flow"
                | "flow-root"
                | "list-item"
                | "table"
                | "inline-table"
                | "table-row"
                | "table-row-group"
                | "table-header-group"
                | "table-footer-group"
                | "table-cell"
                | "table-column"
                | "table-column-group"
                | "table-caption"
                | "ruby"
                | "ruby-base"
                | "ruby-text"
                | "math"
                | "block flex"
                | "block grid"
                | "block flow"
                | "block flow-root"
                | "inline flex"
                | "inline grid"
                | "inline flow"
                | "inline flow-root"
                | "-webkit-box"
                | "-webkit-inline-box"
        ),
        "position" => matches!(val, "static" | "relative" | "absolute" | "fixed" | "sticky"),
        "visibility" => matches!(val, "visible" | "hidden" | "collapse"),
        "box-sizing" => matches!(val, "content-box" | "border-box"),
        "float" => matches!(
            val,
            "none" | "left" | "right" | "inline-start" | "inline-end"
        ),
        "clear" => matches!(
            val,
            "none" | "left" | "right" | "both" | "inline-start" | "inline-end"
        ),
        "flex-direction" => matches!(val, "row" | "row-reverse" | "column" | "column-reverse"),
        "flex-wrap" => matches!(val, "nowrap" | "wrap" | "wrap-reverse"),
        "overflow" | "overflow-x" | "overflow-y" | "overflow-block" | "overflow-inline" => {
            val.split_whitespace().all(|t| {
                matches!(
                    t,
                    "visible" | "hidden" | "clip" | "scroll" | "auto" | "overlay"
                )
            })
        }
        "container-type" => val.split_whitespace().all(|t| {
            matches!(
                t,
                "normal" | "size" | "inline-size" | "scroll-state" | "anchored"
            )
        }),
        "text-wrap" | "text-wrap-mode" | "text-wrap-style" => val.split_whitespace().all(|t| {
            matches!(
                t,
                "wrap" | "nowrap" | "balance" | "pretty" | "stable" | "auto"
            )
        }),
        "content-visibility" => matches!(val, "visible" | "auto" | "hidden"),
        "field-sizing" => matches!(val, "fixed" | "content"),
        "interpolate-size" => matches!(val, "numeric-only" | "allow-keywords"),
        "isolation" => matches!(val, "auto" | "isolate"),
        "user-select" => matches!(val, "auto" | "text" | "none" | "contain" | "all"),
        "pointer-events" => matches!(
            val,
            "auto"
                | "none"
                | "visiblepainted"
                | "visiblefill"
                | "visiblestroke"
                | "visible"
                | "painted"
                | "fill"
                | "stroke"
                | "all"
                | "bounding-box"
        ),
        "color-scheme" => val
            .split_whitespace()
            .all(|t| matches!(t, "normal" | "light" | "dark" | "only")),
        "opacity" => is_css_number(val) || is_css_percentage(val) || is_math_func(val),
        "flex-grow" | "flex-shrink" => is_css_number(val) || is_math_func(val),
        "z-index" => val == "auto" || val.parse::<i32>().is_ok() || is_math_func(val),
        "order" => val.parse::<i32>().is_ok() || is_math_func(val),
        "width" | "height" | "min-width" | "max-width" | "min-height" | "max-height"
        | "inline-size" | "block-size" | "min-inline-size" | "max-inline-size"
        | "min-block-size" | "max-block-size" => {
            is_css_length_or_pct(val)
                || is_math_func(val)
                || matches!(
                    val,
                    "auto"
                        | "none"
                        | "min-content"
                        | "max-content"
                        | "fit-content"
                        | "stretch"
                        | "-webkit-fill-available"
                )
                || val.starts_with("fit-content(")
                || val.starts_with("anchor-size(")
        }
        "top" | "right" | "bottom" | "left" | "inset-block-start" | "inset-block-end"
        | "inset-inline-start" | "inset-inline-end" => {
            val == "auto"
                || is_css_length_or_pct(val)
                || is_math_func(val)
                || val.starts_with("anchor(")
        }
        "margin-top"
        | "margin-right"
        | "margin-bottom"
        | "margin-left"
        | "margin-block-start"
        | "margin-block-end"
        | "margin-inline-start"
        | "margin-inline-end" => val == "auto" || is_css_length_or_pct(val) || is_math_func(val),
        "padding-top"
        | "padding-right"
        | "padding-bottom"
        | "padding-left"
        | "padding-block-start"
        | "padding-block-end"
        | "padding-inline-start"
        | "padding-inline-end"
        | "gap"
        | "row-gap"
        | "column-gap" => val == "normal" || is_css_length_or_pct(val) || is_math_func(val),
        "font-size" => {
            is_css_length_or_pct(val)
                || is_math_func(val)
                || matches!(
                    val,
                    "xx-small"
                        | "x-small"
                        | "small"
                        | "medium"
                        | "large"
                        | "x-large"
                        | "xx-large"
                        | "xxx-large"
                        | "smaller"
                        | "larger"
                        | "math"
                )
        }
        "line-height" => {
            val == "normal" || is_css_number(val) || is_css_length_or_pct(val) || is_math_func(val)
        }
        p if is_color_property(p) && p != "background" => is_valid_css_color(val, p),
        _ => true,
    }
}

fn is_css_number(s: &str) -> bool {
    s.parse::<f64>().ok().is_some_and(f64::is_finite)
}

fn is_css_percentage(s: &str) -> bool {
    s.strip_suffix('%').is_some_and(is_css_number)
}

fn is_math_func(s: &str) -> bool {
    const FUNCS: &[&str] = &[
        "calc(", "min(", "max(", "clamp(", "abs(", "sign(", "round(", "mod(", "rem(", "sin(",
        "cos(", "tan(", "pow(", "sqrt(", "hypot(", "log(", "exp(",
    ];
    FUNCS.iter().any(|f| s.starts_with(f)) && s.ends_with(')')
}

fn is_css_length_or_pct(s: &str) -> bool {
    if s == "0" || is_css_percentage(s) {
        return true;
    }
    let idx = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '+' || c == '-'))
        .unwrap_or(s.len());
    if idx == 0 || idx == s.len() || !is_css_number(&s[..idx]) {
        return false;
    }
    matches!(
        &s[idx..],
        "px" | "em"
            | "rem"
            | "ex"
            | "rex"
            | "cap"
            | "rcap"
            | "ch"
            | "rch"
            | "ic"
            | "ric"
            | "lh"
            | "rlh"
            | "vw"
            | "vh"
            | "vi"
            | "vb"
            | "vmin"
            | "vmax"
            | "svw"
            | "svh"
            | "svi"
            | "svb"
            | "svmin"
            | "svmax"
            | "lvw"
            | "lvh"
            | "lvi"
            | "lvb"
            | "lvmin"
            | "lvmax"
            | "dvw"
            | "dvh"
            | "dvi"
            | "dvb"
            | "dvmin"
            | "dvmax"
            | "cqw"
            | "cqh"
            | "cqi"
            | "cqb"
            | "cqmin"
            | "cqmax"
            | "cm"
            | "mm"
            | "q"
            | "in"
            | "pt"
            | "pc"
    )
}

fn is_valid_css_color(val: &str, prop: &str) -> bool {
    if val == "transparent" || val == "currentcolor" || resolve_system_color(val).is_some() {
        return true;
    }
    if matches!(prop, "accent-color" | "caret-color") && val == "auto" {
        return true;
    }
    if matches!(prop, "fill" | "stroke") && (val == "none" || val.starts_with("url(")) {
        return true;
    }
    if let Some(hex) = val.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    const COLOR_FUNCS: &[&str] = &[
        "rgb(",
        "rgba(",
        "hsl(",
        "hsla(",
        "hwb(",
        "lab(",
        "lch(",
        "oklab(",
        "oklch(",
        "color(",
        "color-mix(",
        "light-dark(",
        "contrast-color(",
    ];
    if COLOR_FUNCS.iter().any(|f| val.starts_with(f)) && val.ends_with(')') {
        return true;
    }
    NAMED_COLORS.binary_search(&val).is_ok()
}

const NAMED_COLORS: &[&str] = &[
    "aliceblue",
    "antiquewhite",
    "aqua",
    "aquamarine",
    "azure",
    "beige",
    "bisque",
    "black",
    "blanchedalmond",
    "blue",
    "blueviolet",
    "brown",
    "burlywood",
    "cadetblue",
    "chartreuse",
    "chocolate",
    "coral",
    "cornflowerblue",
    "cornsilk",
    "crimson",
    "cyan",
    "darkblue",
    "darkcyan",
    "darkgoldenrod",
    "darkgray",
    "darkgreen",
    "darkgrey",
    "darkkhaki",
    "darkmagenta",
    "darkolivegreen",
    "darkorange",
    "darkorchid",
    "darkred",
    "darksalmon",
    "darkseagreen",
    "darkslateblue",
    "darkslategray",
    "darkslategrey",
    "darkturquoise",
    "darkviolet",
    "deeppink",
    "deepskyblue",
    "dimgray",
    "dimgrey",
    "dodgerblue",
    "firebrick",
    "floralwhite",
    "forestgreen",
    "fuchsia",
    "gainsboro",
    "ghostwhite",
    "gold",
    "goldenrod",
    "gray",
    "green",
    "greenyellow",
    "grey",
    "honeydew",
    "hotpink",
    "indianred",
    "indigo",
    "ivory",
    "khaki",
    "lavender",
    "lavenderblush",
    "lawngreen",
    "lemonchiffon",
    "lightblue",
    "lightcoral",
    "lightcyan",
    "lightgoldenrodyellow",
    "lightgray",
    "lightgreen",
    "lightgrey",
    "lightpink",
    "lightsalmon",
    "lightseagreen",
    "lightskyblue",
    "lightslategray",
    "lightslategrey",
    "lightsteelblue",
    "lightyellow",
    "lime",
    "limegreen",
    "linen",
    "magenta",
    "maroon",
    "mediumaquamarine",
    "mediumblue",
    "mediumorchid",
    "mediumpurple",
    "mediumseagreen",
    "mediumslateblue",
    "mediumspringgreen",
    "mediumturquoise",
    "mediumvioletred",
    "midnightblue",
    "mintcream",
    "mistyrose",
    "moccasin",
    "navajowhite",
    "navy",
    "oldlace",
    "olive",
    "olivedrab",
    "orange",
    "orangered",
    "orchid",
    "palegoldenrod",
    "palegreen",
    "paleturquoise",
    "palevioletred",
    "papayawhip",
    "peachpuff",
    "peru",
    "pink",
    "plum",
    "powderblue",
    "purple",
    "rebeccapurple",
    "red",
    "rosybrown",
    "royalblue",
    "saddlebrown",
    "salmon",
    "sandybrown",
    "seagreen",
    "seashell",
    "sienna",
    "silver",
    "skyblue",
    "slateblue",
    "slategray",
    "slategrey",
    "snow",
    "springgreen",
    "steelblue",
    "tan",
    "teal",
    "thistle",
    "tomato",
    "turquoise",
    "violet",
    "wheat",
    "white",
    "whitesmoke",
    "yellow",
    "yellowgreen",
];
