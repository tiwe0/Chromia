//! Pure-Rust element-scoped visible text extraction for [`super::Page::extract`].
//!
//! Walks the Rust `Dom` arena directly (zero JS `eval`), stripping `<script>`,
//! `<style>`, `<noscript>`, `<template>`, `<head>`, `hidden` descendants, and
//! inline `display: none` descendants while preserving `<pre>` whitespace and
//! block/table-cell boundaries.

use std::collections::HashSet;

use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::dom_text::{MAX_DOM_WALK_STEPS, has_hidden_or_display_none, is_skipped_tag};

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

/// Extract clean human-visible text from the DOM subtree rooted at `root`.
pub(super) fn extract_node_visible_text(dom: &Dom, root: NodeId) -> String {
    let mut out = String::new();
    let mut stack: Vec<(NodeId, bool)> = vec![(root, false)];
    let mut visited = HashSet::with_capacity(64);
    let mut pre_depth = 0usize;
    let mut steps = 0usize;

    while let Some((id, is_exit)) = stack.pop() {
        let Some(node) = dom.get(id) else {
            continue;
        };
        if is_exit {
            if let NodeData::Element(el) = &node.data {
                if el.name.local.eq_ignore_ascii_case("pre") {
                    pre_depth = pre_depth.saturating_sub(1);
                }
                if is_block_tag(&el.name.local) {
                    push_newline(&mut out);
                } else if (el.name.local.eq_ignore_ascii_case("td")
                    || el.name.local.eq_ignore_ascii_case("th"))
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
                if is_skipped_tag(&el.name.local) || (id != root && has_hidden_or_display_none(el))
                {
                    continue;
                }
                if el.name.local.eq_ignore_ascii_case("br") {
                    push_newline(&mut out);
                    continue;
                }
                if id != root && is_block_tag(&el.name.local) {
                    push_newline(&mut out);
                }
                if el.name.local.eq_ignore_ascii_case("pre") {
                    pre_depth += 1;
                }
                if el.name.local.eq_ignore_ascii_case("details")
                    && !el
                        .attrs
                        .iter()
                        .any(|a| a.name.local.eq_ignore_ascii_case("open"))
                {
                    stack.push((id, true));
                    let mut child = node.first_child;
                    while let Some(c) = child {
                        if let Some(cn) = dom.get(c) {
                            if cn
                                .as_element()
                                .is_some_and(|e| e.name.local.eq_ignore_ascii_case("summary"))
                            {
                                stack.push((c, false));
                                break;
                            }
                            child = cn.next_sibling;
                        } else {
                            break;
                        }
                    }
                    continue;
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
