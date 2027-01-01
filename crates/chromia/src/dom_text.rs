//! Native Rust DOM-arena visible text extraction for [`Page`].
//!
//! Traverses `<body>` (falling back to document root), skips `<script>`,
//! `<style>`, `<noscript>`, `<template>`, `hidden` elements, and explicit
//! inline `display: none` subtrees, inserts clean line breaks around block
//! elements, and preserves `<pre>` whitespace verbatim.

use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::dom::walk::Edge;
use crate::page::Page;

pub(crate) const MAX_DOM_WALK_STEPS: usize = 500_000;

fn find_body_or_root(dom: &Dom) -> NodeId {
    dom.preorder(NodeId::DOCUMENT)
        .find(|node| {
            node.as_element()
                .is_some_and(|el| el.name.local.eq_ignore_ascii_case("body"))
        })
        .map_or(NodeId::DOCUMENT, |node| node.id)
}

pub(crate) fn is_skipped_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("script")
        || tag.eq_ignore_ascii_case("style")
        || tag.eq_ignore_ascii_case("noscript")
        || tag.eq_ignore_ascii_case("template")
        || tag.eq_ignore_ascii_case("head")
}

fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "p" | "div"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "tr"
            | "article"
            | "section"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "main"
            | "blockquote"
            | "pre"
            | "figure"
            | "figcaption"
            | "dt"
            | "dd"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "form"
            | "fieldset"
            | "hr"
            | "address"
    )
}

fn is_cell_tag(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("td") || tag.eq_ignore_ascii_case("th")
}

pub(crate) fn has_hidden_or_display_none(el: &ElementData) -> bool {
    for attr in &el.attrs {
        if attr.name.local.eq_ignore_ascii_case("hidden") {
            return true;
        }
        if attr.name.local.eq_ignore_ascii_case("style") && inline_style_display_none(&attr.value) {
            return true;
        }
    }
    false
}

/// Returns `true` when an inline `style="..."` attribute explicitly sets
/// `display: none` (with or without `!important`).
fn inline_style_display_none(style: &str) -> bool {
    let mut hidden = false;
    for decl in style.split(';') {
        let Some((prop, val)) = decl.split_once(':') else {
            continue;
        };
        if !prop.trim().eq_ignore_ascii_case("display") {
            continue;
        }
        let clean = val.split('!').next().unwrap_or("").trim();
        hidden = clean.eq_ignore_ascii_case("none");
    }
    hidden
}

fn push_newline(out: &mut String) {
    while out.ends_with(' ') || out.ends_with('\t') {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}

fn push_inline_text(out: &mut String, text: &str, preserve_ws: bool) {
    if preserve_ws {
        out.push_str(text);
        return;
    }
    let mut prev_ws = out.is_empty() || out.ends_with(' ') || out.ends_with('\n');
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
}

/// Extract clean human-visible text from `dom` (starting at `<body>` or
/// document root), excluding non-visible subtrees (`<script>`, `<style>`,
/// `<noscript>`, `<template>`, `hidden`, inline `display: none`).
pub(crate) fn extract_visible_text(dom: &Dom) -> String {
    let mut out = String::new();
    let mut pre_depth = 0usize;
    let mut edges = dom.edges(find_body_or_root(dom));

    while let Some(edge) = edges.next() {
        match edge {
            Edge::Open(node) => match &node.data {
                NodeData::Text(t) => push_inline_text(&mut out, t, pre_depth > 0),
                NodeData::Element(el) => {
                    if is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el) {
                        edges.skip_children();
                        continue;
                    }
                    if is_block_tag(&el.name.local) {
                        push_newline(&mut out);
                    }
                    if el.name.local.eq_ignore_ascii_case("br") {
                        push_newline(&mut out);
                        edges.skip_children(); // scripts can add some
                        continue;
                    }
                    if el.name.local.eq_ignore_ascii_case("pre") {
                        pre_depth += 1;
                    }
                }
                _ => {}
            },
            Edge::Close(node) => {
                let Some(el) = node.as_element() else {
                    continue;
                };
                if is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el) {
                    continue;
                }
                if el.name.local.eq_ignore_ascii_case("pre") {
                    pre_depth -= 1;
                }
                if is_block_tag(&el.name.local) {
                    push_newline(&mut out);
                } else if is_cell_tag(&el.name.local)
                    && !out.ends_with([' ', '\n'])
                    && !out.is_empty()
                {
                    out.push(' ');
                }
            }
        }
    }

    out.trim().to_string()
}

/// Read visible text directly from `page`'s Rust DOM arena (zero JS eval).
pub(crate) fn extract_page_visible_text(page: &mut Page) -> String {
    let op_state = page.event_loop().runtime_mut().op_state();
    let state = op_state.borrow();
    state
        .try_borrow::<crate::js_runtime::state::DomState>()
        .map(|ds| extract_visible_text(&ds.dom))
        .unwrap_or_default()
}

/// Serialize the document element (`<html>`, matching
/// `document.documentElement.outerHTML`) directly from the Rust DOM arena
/// without executing any JavaScript in V8's main world.
pub(crate) fn serialize_document_element_html(dom: &Dom) -> String {
    let mut child = dom.get(NodeId::DOCUMENT).and_then(|n| n.first_child);
    while let Some(cid) = child {
        let Some(node) = dom.get(cid) else {
            break;
        };
        if matches!(node.data, NodeData::Element(_)) {
            return dom.serialize_html(cid);
        }
        child = node.next_sibling;
    }
    dom.serialize_inner_html(NodeId::DOCUMENT)
}

/// Serialize `page`'s full HTML directly from the Rust DOM arena (zero V8
/// main-world execution, preventing `mainWorldExecution` detector triggers).
pub(crate) fn serialize_page_html(page: &mut Page) -> String {
    let op_state = page.event_loop().runtime_mut().op_state();
    let state = op_state.borrow();
    state
        .try_borrow::<crate::js_runtime::state::DomState>()
        .map(|ds| serialize_document_element_html(&ds.dom))
        .unwrap_or_default()
}

/// `document.body.outerHTML.length`, without building the string in V8. `0`
/// without a body, which may also be a `<frameset>`.
pub(crate) fn body_html_len(page: &mut Page) -> usize {
    let op_state = page.event_loop().runtime_mut().op_state();
    let state = op_state.borrow();
    let Some(ds) = state.try_borrow::<crate::js_runtime::state::DomState>() else {
        return 0;
    };
    let body = ds.dom.preorder(NodeId::DOCUMENT).find(|node| {
        node.as_element()
            .is_some_and(|el| matches!(el.name.local.as_str(), "body" | "frameset"))
    });
    body.map_or(0, |body| {
        ds.dom.serialize_html(body.id).encode_utf16().count()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `<br>` takes no content from a parser, but scripts can give it some.
    #[test]
    fn content_of_a_line_break_is_not_shown() {
        let mut dom = crate::html_parser::parse_html("<p>a<br>b</p>");
        let line_break = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "br")[0];
        let text = dom.create_text("hidden".to_string());
        dom.append_child(line_break, text);
        assert_eq!(extract_visible_text(&dom).trim(), "a\nb");
    }

    #[test]
    fn visible_text_strips_style_script_noscript_template_and_hidden() {
        let html = r#"<!doctype html>
<html>
<head>
  <title>Example Domain</title>
  <style>svg{display:block;width:100%} body{background:#eee}</style>
  <script>const secret = "inline-js-should-not-leak";</script>
</head>
<body>
  <style>.banner{color:red}</style>
  <script>window.__boot = 1;</script>
  <noscript>Please enable JavaScript</noscript>
  <template><p>Template content</p></template>
  <div hidden>Hidden attribute content</div>
  <div style="color: red; display: none !important;">Inline display none</div>
  <div style="display: block">
    <h1>Example Domain</h1>
    <p>This domain is for use in documentation examples.</p>
    <p>Line 1<br>Line 2</p>
    <pre>  keep   spacing
line b</pre>
  </div>
</body>
</html>"#;
        let dom = crate::html_parser::parse_html(html);
        let text = extract_visible_text(&dom);
        assert!(text.contains("Example Domain"), "got: {text:?}");
        assert!(
            text.contains("This domain is for use in documentation examples."),
            "got: {text:?}"
        );
        assert!(text.contains("Line 1\nLine 2"), "got: {text:?}");
        assert!(text.contains("  keep   spacing\nline b"), "got: {text:?}");
        for forbidden in [
            "svg{display:block",
            "background:#eee",
            ".banner",
            "inline-js-should-not-leak",
            "window.__boot",
            "Please enable JavaScript",
            "Template content",
            "Hidden attribute content",
            "Inline display none",
        ] {
            assert!(
                !text.contains(forbidden),
                "visible text leaked {forbidden:?}: {text:?}"
            );
        }
    }
}
