//! CSS Cascading Level 5 declaration ranking (`CssomRank`) and shorthand
//! expansion (`margin`, `padding`, `inset`, `border*`, `overflow`, `gap`,
//! `background`, `flex`) for [`super::compiled_index::CompiledCssomIndex`].

use crate::layout::fast_hash::FastMap;

use super::style_engine::split_top_level;

/// Full CSS Cascading Level 5 declaration priority:
/// `(important, is_inline, effective_layer, spec_a, spec_b, spec_c, source_order, decl_order)`.
///
/// Natural tuple ordering gives exact CSS Cascade 5 semantics:
/// - Normal: `layer_0 < layer_1 < ... < unlayered < inline`
/// - `!important`: `unlayered < layer_N < ... < layer_0 < inline`
pub(super) type CssomRank = (bool, bool, u32, u32, u32, u32, u32, u32);

#[inline]
pub(super) fn make_rank(
    important: bool,
    is_inline: bool,
    layer_rank: u32,
    spec: (u32, u32, u32),
    source_order: u32,
    decl_order: u32,
) -> CssomRank {
    let eff_layer = if is_inline {
        0
    } else if important {
        u32::MAX - layer_rank
    } else {
        layer_rank
    };
    (
        important,
        is_inline,
        eff_layer,
        spec.0,
        spec.1,
        spec.2,
        source_order,
        decl_order,
    )
}

#[inline]
fn upsert_decl(
    winning: &mut FastMap<Box<str>, (CssomRank, Box<str>)>,
    prop: &str,
    val: &str,
    rank: CssomRank,
) {
    if let Some((best_rank, best_val)) = winning.get_mut(prop) {
        if rank >= *best_rank {
            *best_rank = rank;
            *best_val = Box::from(val);
        }
    } else {
        winning.insert(Box::from(prop), (rank, Box::from(val)));
    }
}

fn is_css_wide_kw(val: &str) -> bool {
    val.eq_ignore_ascii_case("initial")
        || val.eq_ignore_ascii_case("inherit")
        || val.eq_ignore_ascii_case("unset")
        || val.eq_ignore_ascii_case("revert")
        || val.eq_ignore_ascii_case("revert-layer")
}

/// Split a shorthand value on top-level ASCII whitespace (preserving
/// parentheses like `calc(10px + 5px)` and `rgb(1, 2, 3)` as single tokens).
pub(super) fn split_top_level_ws(raw: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut paren = 0u32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && quote.is_some() {
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' => {
                start.get_or_insert(idx);
                quote = Some(ch);
            }
            '(' => {
                start.get_or_insert(idx);
                paren += 1;
            }
            ')' => paren = paren.saturating_sub(1),
            c if c.is_ascii_whitespace() && paren == 0 => {
                if let Some(s) = start.take() {
                    out.push(&raw[s..idx]);
                }
            }
            _ => {
                start.get_or_insert(idx);
            }
        }
    }
    if let Some(s) = start {
        out.push(&raw[s..]);
    }
    out
}

fn expand_4_sides<'a>(tokens: &[&'a str]) -> Option<[&'a str; 4]> {
    match tokens {
        [a] => Some([a, a, a, a]),
        [a, b] => Some([a, b, a, b]),
        [a, b, c] => Some([a, b, c, b]),
        [a, b, c, d] => Some([a, b, c, d]),
        _ => None,
    }
}

fn is_border_style_kw(tok: &str) -> bool {
    matches!(
        tok.to_ascii_lowercase().as_str(),
        "none"
            | "hidden"
            | "dotted"
            | "dashed"
            | "solid"
            | "double"
            | "groove"
            | "ridge"
            | "inset"
            | "outset"
    )
}

fn is_border_width_tok(tok: &str) -> bool {
    let low = tok.to_ascii_lowercase();
    matches!(low.as_str(), "thin" | "medium" | "thick")
        || low.starts_with("calc(")
        || low
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.')
}

fn expand_border_side(
    sides: &[&str],
    val: &str,
    rank: CssomRank,
    winning: &mut FastMap<Box<str>, (CssomRank, Box<str>)>,
) {
    if is_css_wide_kw(val) {
        for side in sides {
            for suffix in ["width", "style", "color"] {
                upsert_decl(winning, &format!("border-{side}-{suffix}"), val, rank);
            }
        }
        return;
    }
    let tokens = split_top_level_ws(val);
    if tokens.is_empty() || tokens.len() > 3 {
        return;
    }
    let (mut width, mut style, mut color) = (None, None, None);
    for &tok in &tokens {
        if style.is_none() && is_border_style_kw(tok) {
            style = Some(tok);
        } else if width.is_none() && is_border_width_tok(tok) {
            width = Some(tok);
        } else if color.is_none() {
            color = Some(tok);
        }
    }
    let eff_style = style.unwrap_or("none");
    let eff_width = match (width, eff_style.eq_ignore_ascii_case("none")) {
        (Some(w), _) => w,
        (None, true) => "0px",
        (None, false) => "medium",
    };
    let eff_color = color.unwrap_or("currentcolor");
    for side in sides {
        upsert_decl(winning, &format!("border-{side}-width"), eff_width, rank);
        upsert_decl(winning, &format!("border-{side}-style"), eff_style, rank);
        upsert_decl(winning, &format!("border-{side}-color"), eff_color, rank);
    }
}

/// Apply one declaration `(prop, raw_val)` with its full [`CssomRank`] and
/// expand recognized CSS shorthands into their longhands at identical rank.
pub(super) fn apply_decl_with_shorthands(
    prop: &str,
    raw_val: &str,
    rank: CssomRank,
    winning: &mut FastMap<Box<str>, (CssomRank, Box<str>)>,
) {
    let val = raw_val.trim();
    if val.is_empty() {
        return;
    }
    upsert_decl(winning, prop, val, rank);
    if prop.starts_with("--") {
        return;
    }

    match prop {
        "margin" | "padding" => {
            let targets = if prop == "margin" {
                ["margin-top", "margin-right", "margin-bottom", "margin-left"]
            } else {
                [
                    "padding-top",
                    "padding-right",
                    "padding-bottom",
                    "padding-left",
                ]
            };
            let tokens = split_top_level_ws(val);
            if let Some(sides) = expand_4_sides(&tokens) {
                for (t, v) in targets.iter().zip(sides) {
                    upsert_decl(winning, t, v, rank);
                }
            }
        }
        "inset" => {
            let tokens = split_top_level_ws(val);
            if let Some(sides) = expand_4_sides(&tokens) {
                for (t, v) in ["top", "right", "bottom", "left"].iter().zip(sides) {
                    upsert_decl(winning, t, v, rank);
                }
            }
        }
        "border-width" | "border-style" | "border-color" => {
            let suffix = &prop["border-".len()..];
            let tokens = split_top_level_ws(val);
            if let Some(sides) = expand_4_sides(&tokens) {
                for (side, v) in ["top", "right", "bottom", "left"].iter().zip(sides) {
                    upsert_decl(winning, &format!("border-{side}-{suffix}"), v, rank);
                }
            }
        }
        "border" => expand_border_side(&["top", "right", "bottom", "left"], val, rank, winning),
        "border-top" => expand_border_side(&["top"], val, rank, winning),
        "border-right" => expand_border_side(&["right"], val, rank, winning),
        "border-bottom" => expand_border_side(&["bottom"], val, rank, winning),
        "border-left" => expand_border_side(&["left"], val, rank, winning),
        "overflow" => match split_top_level_ws(val).as_slice() {
            [a] => {
                upsert_decl(winning, "overflow-x", a, rank);
                upsert_decl(winning, "overflow-y", a, rank);
            }
            [a, b] => {
                upsert_decl(winning, "overflow-x", a, rank);
                upsert_decl(winning, "overflow-y", b, rank);
            }
            _ => {}
        },
        "gap" => match split_top_level_ws(val).as_slice() {
            [a] => {
                upsert_decl(winning, "row-gap", a, rank);
                upsert_decl(winning, "column-gap", a, rank);
            }
            [a, b] => {
                upsert_decl(winning, "row-gap", a, rank);
                upsert_decl(winning, "column-gap", b, rank);
            }
            _ => {}
        },
        "background" => {
            if is_css_wide_kw(val) {
                upsert_decl(winning, "background-color", val, rank);
            } else if !val.trim().is_empty()
                && let Some(last_layer) = split_top_level(val, ',').last()
            {
                let bg_color = extract_background_color(last_layer);
                upsert_decl(winning, "background-color", bg_color, rank);
            }
        }
        "flex" => {
            if is_css_wide_kw(val) {
                for t in ["flex-grow", "flex-shrink", "flex-basis"] {
                    upsert_decl(winning, t, val, rank);
                }
            } else {
                match split_top_level_ws(val).as_slice() {
                    [a] if a.eq_ignore_ascii_case("none") => {
                        upsert_decl(winning, "flex-grow", "0", rank);
                        upsert_decl(winning, "flex-shrink", "0", rank);
                        upsert_decl(winning, "flex-basis", "auto", rank);
                    }
                    [a] if a.eq_ignore_ascii_case("auto") => {
                        upsert_decl(winning, "flex-grow", "1", rank);
                        upsert_decl(winning, "flex-shrink", "1", rank);
                        upsert_decl(winning, "flex-basis", "auto", rank);
                    }
                    [g] if g.parse::<f64>().is_ok() => {
                        upsert_decl(winning, "flex-grow", g, rank);
                        upsert_decl(winning, "flex-shrink", "1", rank);
                        upsert_decl(winning, "flex-basis", "0%", rank);
                    }
                    [g, s] if g.parse::<f64>().is_ok() && s.parse::<f64>().is_ok() => {
                        upsert_decl(winning, "flex-grow", g, rank);
                        upsert_decl(winning, "flex-shrink", s, rank);
                        upsert_decl(winning, "flex-basis", "0%", rank);
                    }
                    [g, s, b] if g.parse::<f64>().is_ok() && s.parse::<f64>().is_ok() => {
                        upsert_decl(winning, "flex-grow", g, rank);
                        upsert_decl(winning, "flex-shrink", s, rank);
                        upsert_decl(winning, "flex-basis", b, rank);
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

/// Extract `<color>` from the final comma-separated layer of a `background:`
/// shorthand per CSS Backgrounds §3.10, returning `"transparent"` when omitted
/// so prior `background-color` declarations are reset.
fn extract_background_color(last_layer: &str) -> &str {
    for tok in split_top_level_ws(last_layer.trim()) {
        if tok.is_empty() || tok == "/" {
            continue;
        }
        let low = tok.to_ascii_lowercase();
        if let Some(paren_idx) = low.find('(') {
            let fn_name = &low[..paren_idx];
            if matches!(
                fn_name,
                "rgb"
                    | "rgba"
                    | "hsl"
                    | "hsla"
                    | "hwb"
                    | "lab"
                    | "lch"
                    | "oklab"
                    | "oklch"
                    | "color"
                    | "color-mix"
                    | "light-dark"
                    | "var"
            ) {
                return tok;
            }
            continue;
        }
        if tok.contains('/') {
            continue;
        }
        if matches!(
            low.as_str(),
            "none"
                | "auto"
                | "cover"
                | "contain"
                | "repeat"
                | "repeat-x"
                | "repeat-y"
                | "no-repeat"
                | "space"
                | "round"
                | "scroll"
                | "fixed"
                | "local"
                | "left"
                | "right"
                | "top"
                | "bottom"
                | "center"
                | "border-box"
                | "padding-box"
                | "content-box"
                | "text"
        ) {
            continue;
        }
        if low
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-'))
        {
            continue;
        }
        return tok;
    }
    "transparent"
}
