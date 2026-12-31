//! Native Rust DOM-arena visible text extraction for [`Page`].
//!
//! Traverses `<body>` (falling back to document root), skips `<script>`,
//! `<style>`, `<noscript>`, `<template>`, `hidden` elements, and explicit
//! inline `display: none` subtrees, inserts clean line breaks around block
//! elements, and preserves `<pre>` whitespace verbatim.

use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::page::Page;
use std::collections::HashSet;

pub(crate) const MAX_DOM_WALK_STEPS: usize = 500_000;

fn find_body_or_root(dom: &Dom) -> NodeId {
    let mut stack = vec![NodeId::DOCUMENT];
    let mut visited = HashSet::with_capacity(64);
    let mut steps = 0usize;
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        steps += 1;
        if steps > MAX_DOM_WALK_STEPS {
            break;
        }
        let Some(node) = dom.get(id) else { continue };
        if let NodeData::Element(el) = &node.data
            && el.name.local.eq_ignore_ascii_case("body")
        {
            return id;
        }
        let mut kids = Vec::new();
        let mut child = node.first_child;
        while let Some(c) = child {
            kids.push(c);
            child = dom.get(c).and_then(|n| n.next_sibling);
        }
        for c in kids.into_iter().rev() {
            stack.push(c);
        }
    }
    NodeId::DOCUMENT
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
    let root = find_body_or_root(dom);
    let mut out = String::new();
    let mut stack: Vec<(NodeId, bool)> = vec![(root, false)];
    let mut visited = HashSet::with_capacity(128);
    let mut pre_depth = 0usize;
    let mut steps = 0usize;

    while let Some((id, is_exit)) = stack.pop() {
        let Some(node) = dom.get(id) else { continue };
        if is_exit {
            if let NodeData::Element(el) = &node.data {
                if el.name.local.eq_ignore_ascii_case("pre") {
                    pre_depth = pre_depth.saturating_sub(1);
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
            continue;
        }
        if !visited.insert(id) {
            continue;
        }
        steps += 1;
        if steps > MAX_DOM_WALK_STEPS {
            break;
        }
        match &node.data {
            NodeData::Text(t) => push_inline_text(&mut out, t, pre_depth > 0),
            NodeData::Element(el) => {
                if is_skipped_tag(&el.name.local) || has_hidden_or_display_none(el) {
                    continue;
                }
                if el.name.local.eq_ignore_ascii_case("br") {
                    push_newline(&mut out);
                    continue;
                }
                if is_block_tag(&el.name.local) {
                    push_newline(&mut out);
                }
                if el.name.local.eq_ignore_ascii_case("pre") {
                    pre_depth += 1;
                }
                stack.push((id, true));
                push_children_rev(dom, node.first_child, &mut stack);
            }
            NodeData::Document | NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => {
                push_children_rev(dom, node.first_child, &mut stack);
            }
            NodeData::Comment(_)
            | NodeData::DocumentType { .. }
            | NodeData::ProcessingInstruction { .. } => {}
        }
    }

    out.trim().to_string()
}

fn push_children_rev(dom: &Dom, first: Option<NodeId>, stack: &mut Vec<(NodeId, bool)>) {
    let mut kids = Vec::new();
    let mut child = first;
    while let Some(c) = child {
        kids.push(c);
        child = dom.get(c).and_then(|n| n.next_sibling);
    }
    for c in kids.into_iter().rev() {
        stack.push((c, false));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
