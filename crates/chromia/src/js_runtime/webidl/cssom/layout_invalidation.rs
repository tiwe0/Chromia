//! Selective layout-invalidation helpers shared by inline `CSSStyleDeclaration`
//! writes (`style_engine.rs`), DOM attribute mutations (`element_attrs.rs`), and
//! `DOMTokenList` mutations (`dom_token_list.rs`).
//!
//! Avoids spurious full Taffy layout rebuilds on paint-only inline writes
//! (`transform`, `opacity`, `color`, `pointer-events`, `z-index`, `will-change`),
//! unrelated `data-*`/`aria-*` attributes, no-op mutations, and off-DOM nodes,
//! while still invalidating layout whenever a layout-affecting CSS declaration,
//! `--*` custom property, intrinsic HTML/SVG geometry attribute, or CSS
//! selector-referenced attribute actually changes on a connected element.

use super::style_engine::{DeclList, normalize_css_name, split_top_level};
use crate::dom::NodeId;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::dom::style_epoch::Place;
use deno_core::{JsRuntime, v8};
use std::borrow::Cow;

/// Sorted list of lowercase HTML/SVG attribute names that intrinsically affect
/// element geometry, visibility, or intrinsic sizing independent of author CSS
/// attribute selectors.
const INTRINSIC_LAYOUT_ATTRS: &[&str] = &[
    "class",
    "cols",
    "colspan",
    "cx",
    "cy",
    "d",
    "dir",
    "disabled",
    "height",
    "hidden",
    "id",
    "open",
    "points",
    "popover",
    "preserveaspectratio",
    "r",
    "rows",
    "rowspan",
    "rx",
    "ry",
    "size",
    "transform",
    "type",
    "viewbox",
    "width",
    "x",
    "x1",
    "x2",
    "y",
    "y1",
    "y2",
];

/// Returns `true` if CSS property `name` (normalized lowercase for standard
/// properties, or original case for `--*` custom properties) can affect Taffy
/// layout geometry in `LayoutEngine`.
#[inline]
pub(super) fn is_layout_affecting_prop(name: &str) -> bool {
    name.starts_with("--") || crate::layout::rules::is_layout_property(name)
}

/// Compare raw previous inline `style` text against a newly serialized
/// [`DeclList`] in cascade order, returning `true` iff any layout-affecting
/// declaration (or `--*` custom property) changed.
pub(super) fn inline_layout_decls_changed(old_raw: Option<&str>, new: &DeclList) -> bool {
    let old_layout = parse_effective_layout_decls(old_raw.unwrap_or(""));
    let mut old_it = old_layout.iter();
    let mut new_it = new
        .decls
        .iter()
        .filter(|d| is_layout_affecting_prop(&d.name));
    loop {
        match (old_it.next(), new_it.next()) {
            (None, None) => return false,
            (Some((on, ov, oi)), Some(b))
                if on == &b.name && ov == &b.value && *oi == b.important => {}
            _ => return true,
        }
    }
}

/// Strip CSS `/* ... */` comments outside single/double-quoted strings
/// (respecting `\` escapes inside quotes and unclosed comments to EOF per
/// CSS Syntax §4.3.2), preserving a zero-allocation fast path when no `/*`
/// appears in `raw`.
fn strip_css_comments(raw: &str) -> Cow<'_, str> {
    if !raw.contains("/*") {
        return Cow::Borrowed(raw);
    }
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    while idx < bytes.len() {
        let Some(ch) = raw[idx..].chars().next() else {
            break;
        };
        if escaped {
            out.push(ch);
            escaped = false;
            idx += ch.len_utf8();
            continue;
        }
        if let Some(q) = quote {
            out.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            idx += ch.len_utf8();
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
            out.push(ch);
            idx += 1;
            continue;
        }
        if bytes.get(idx..idx + 2) == Some(b"/*") {
            out.push(' ');
            if let Some(rel) = raw[idx + 2..].find("*/") {
                idx += 2 + rel + 2;
            } else {
                break;
            }
            continue;
        }
        out.push(ch);
        idx += ch.len_utf8();
    }
    Cow::Owned(out)
}

/// Parse raw inline `style="..."` text into all layout-affecting
/// `(name, value, important)` declarations in source order (retaining duplicate
/// declarations so CSS fallback / invalid-value pairs like
/// `width: 100px; width: fit-content;` -> `width: 300px; width: fit-content;`
/// never collapse away and miss layout invalidation).
fn parse_effective_layout_decls(raw: &str) -> Vec<(String, String, bool)> {
    let stripped = strip_css_comments(raw);
    let mut out: Vec<(String, String, bool)> = Vec::new();
    for chunk in split_top_level(&stripped, ';') {
        let trimmed = chunk.trim();
        let Some(colon) = trimmed.find(':') else {
            continue;
        };
        let raw_name = trimmed[..colon].trim();
        if raw_name.is_empty() {
            continue;
        }
        let name = normalize_css_name(raw_name);
        if !is_layout_affecting_prop(&name) {
            continue;
        }
        let rhs = trimmed[colon + 1..].trim();
        let (val, important) = if let Some(bang) = rhs.rfind('!')
            && rhs[bang + 1..].trim().eq_ignore_ascii_case("important")
        {
            (rhs[..bang].trim_end(), true)
        } else {
            (rhs, false)
        };
        if val.is_empty() {
            continue;
        }
        out.push((name, val.to_string(), important));
    }
    out
}

/// Returns `true` iff changing an element's raw `style` attribute from
/// `old_raw` to `new_raw` adds, removes, reorders, or alters any
/// layout-affecting CSS declaration (or `--*` custom property).
pub(crate) fn style_attr_affects_layout(old_raw: Option<&str>, new_raw: Option<&str>) -> bool {
    let old_s = old_raw.unwrap_or("").trim();
    let new_s = new_raw.unwrap_or("").trim();
    if old_s == new_s {
        return false;
    }
    parse_effective_layout_decls(old_s) != parse_effective_layout_decls(new_s)
}

/// Returns `true` for HTML/SVG attributes that intrinsically affect element
/// geometry, visibility, stylesheets, or intrinsic sizing independent of
/// author CSS attribute selectors.
fn is_intrinsic_layout_attr(attr_lower: &str, tag_lower: &str) -> bool {
    if INTRINSIC_LAYOUT_ATTRS.binary_search(&attr_lower).is_ok() {
        return true;
    }
    match attr_lower {
        "media" => matches!(tag_lower, "style" | "link" | "source"),
        "disabled" | "type" => tag_lower == "style",
        "href" => matches!(tag_lower, "link" | "use" | "image"),
        "src" => matches!(tag_lower, "img" | "iframe" | "video" | "canvas"),
        _ => false,
    }
}

/// Mark `LayoutEngine` dirty after an element attribute mutation ONLY if the
/// attribute actually changed on an element with a [`Place`] AND can affect layout
/// (layout-affecting inline `style` delta, intrinsic HTML/SVG layout attribute,
/// or an attribute referenced by a layout-affecting CSS selector in the
/// element's document). Also bumps `DomState::style_epoch` when a `<style>`
/// element's `media`, `disabled`, or `type` attribute mutates.
pub(crate) fn maybe_mark_layout_dirty_for_attr(
    scope: &v8::PinScope,
    node_id: u32,
    attr_lower: &str,
    old_val: Option<&str>,
    new_val: Option<&str>,
) {
    if old_val == new_val {
        return;
    }
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    let Some(ds) = op_state.try_borrow_mut::<DomState>() else {
        return;
    };
    let id = NodeId::from_raw(node_id);
    let Some(Place { document, .. }) = Place::of(ds, id) else {
        return;
    };
    // `:lang()` and `:dir()` ask the elements above as well.
    let is_inherited = match attr_lower {
        "lang" | "xml:lang" => ds.attr_affects_layout(document, "lang"),
        "dir" => ds.attr_affects_layout(document, "dir"),
        _ => false,
    };
    let (dirty, style_sheet_meta) = if attr_lower == "style" {
        (
            style_attr_affects_layout(old_val, new_val)
                || ds.attr_affects_layout(document, "style"),
            false,
        )
    } else {
        let tag_lower = ds
            .dom
            .get(id)
            .and_then(|n| n.as_element())
            .map(|e| e.name.local.to_ascii_lowercase())
            .unwrap_or_default();
        let is_style_meta =
            tag_lower == "style" && matches!(attr_lower, "media" | "disabled" | "type");
        if is_style_meta {
            ds.bump_style_epoch();
        }
        (
            is_intrinsic_layout_attr(attr_lower, &tag_lower)
                || ds.attr_affects_layout(document, attr_lower),
            is_style_meta,
        )
    };
    if style_sheet_meta || is_inherited {
        ds.layout_engine.mark_dirty();
    } else {
        let values = [old_val, new_val];
        (ds.layout_engine).attribute_changed(&ds.dom, id, attr_lower, values, dirty);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intrinsic_layout_attrs_table_is_strictly_sorted() {
        for pair in INTRINSIC_LAYOUT_ATTRS.windows(2) {
            assert!(
                pair[0] < pair[1],
                "INTRINSIC_LAYOUT_ATTRS out of order: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn style_diff_skips_paint_only_and_detects_layout_or_custom_prop_changes() {
        assert!(!style_attr_affects_layout(
            Some("transform: translateY(0px); width: 200px;"),
            Some("transform: translateY(700px); opacity: 0.5; color: red; width: 200px;"),
        ));
        assert!(!style_attr_affects_layout(
            None,
            Some("transform: translateY(120px); pointer-events: none; z-index: 3;"),
        ));
        assert!(style_attr_affects_layout(
            Some("width: 200px;"),
            Some("width: 240px;"),
        ));
        assert!(style_attr_affects_layout(
            Some("width: 200px;"),
            Some("width: 200px !important;"),
        ));
        assert!(style_attr_affects_layout(
            Some("margin: 10px; margin-top: 20px;"),
            Some("margin-top: 20px; margin: 10px;"),
        ));
        assert!(style_attr_affects_layout(
            Some("--gap: 4px;"),
            Some("--gap: 8px;"),
        ));
        assert!(style_attr_affects_layout(
            Some("width: 100px !important; width: 200px;"),
            Some("width: 200px;"),
        ));
        // CSS fallback / invalid-value duplicate declarations must invalidate.
        assert!(style_attr_affects_layout(
            Some("width: 100px; width: fit-content;"),
            Some("width: 300px; width: fit-content;"),
        ));
        assert!(style_attr_affects_layout(
            Some("display: block; display: -webkit-box;"),
            Some("display: none; display: -webkit-box;"),
        ));
        // CSS `/* ... */` comments (including semicolons, quotes, and non-ASCII).
        assert!(style_attr_affects_layout(
            None,
            Some("/* hide */ display: none"),
        ));
        assert!(style_attr_affects_layout(
            Some("/* hide */ display: block"),
            Some("/* hide */ display: none"),
        ));
        assert!(style_attr_affects_layout(
            Some("/* 中文 */ display: none"),
            Some(""),
        ));
        assert!(style_attr_affects_layout(
            Some("color: red;"),
            Some("color: red; /* ; */ width: 400px"),
        ));
        assert!(!style_attr_affects_layout(
            Some("content: \"/* ; */\"; width: 400px; /* 未闭合"),
            Some("width: 400px;"),
        ));
    }

    #[test]
    fn intrinsic_layout_attrs_gate_tag_scoped_src_href_media() {
        assert!(is_intrinsic_layout_attr("hidden", "div"));
        assert!(is_intrinsic_layout_attr("viewbox", "svg"));
        assert!(is_intrinsic_layout_attr("href", "link"));
        assert!(!is_intrinsic_layout_attr("href", "a"));
        assert!(is_intrinsic_layout_attr("src", "img"));
        assert!(!is_intrinsic_layout_attr("src", "script"));
        assert!(is_intrinsic_layout_attr("media", "style"));
        assert!(!is_intrinsic_layout_attr("media", "div"));
        assert!(!is_intrinsic_layout_attr("data-testid", "article"));
        assert!(!is_intrinsic_layout_attr("aria-label", "button"));
    }
}
