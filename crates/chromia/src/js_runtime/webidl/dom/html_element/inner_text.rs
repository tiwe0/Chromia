//! Native WHATWG `HTMLElement.prototype.innerText` and `outerText`
//! implementation (pure Rust traversal over `DomState.dom`).

use super::require_html_id;
use crate::css_selectors::matches_selector;
use crate::dom::node::{NodeData, QualName};
use crate::dom::{Dom, DomElement, NodeId};
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{throw_dom_exception, to_rust_string, v8_str};
use crate::js_runtime::webidl::dom::arena_ops::{
    child_node_ids, mark_children_and_maybe_style_dirty, with_dom, with_dom_mut, with_dom_state_mut,
};
use crate::js_runtime::webidl::dom::wrapper::wrap_node;
use crate::js_runtime::webidl::observers::{
    DirectMutation, has_active_mutation_observers, notify_mutation_direct,
};
use deno_core::v8;

fn is_skip_inner_text_tag(tag_upper: &str) -> bool {
    matches!(
        tag_upper,
        "SCRIPT" | "STYLE" | "NOSCRIPT" | "TEMPLATE" | "TITLE" | "HEAD" | "META" | "LINK"
    )
}

fn is_block_tag(tag_upper: &str) -> bool {
    matches!(
        tag_upper,
        "ADDRESS"
            | "ARTICLE"
            | "ASIDE"
            | "BLOCKQUOTE"
            | "CENTER"
            | "DD"
            | "DETAILS"
            | "DIALOG"
            | "DIV"
            | "DL"
            | "DT"
            | "FIELDSET"
            | "FIGCAPTION"
            | "FIGURE"
            | "FOOTER"
            | "FORM"
            | "H1"
            | "H2"
            | "H3"
            | "H4"
            | "H5"
            | "H6"
            | "HEADER"
            | "HR"
            | "LI"
            | "MAIN"
            | "NAV"
            | "OL"
            | "P"
            | "PRE"
            | "SECTION"
            | "SUMMARY"
            | "TABLE"
            | "TBODY"
            | "TFOOT"
            | "THEAD"
            | "TR"
            | "UL"
    )
}

pub(super) fn inline_style_prop<'a>(style: &'a str, prop: &str) -> Option<&'a str> {
    let mut found = None;
    for part in style.split(';') {
        if let Some(colon) = part.find(':')
            && part[..colon].trim().eq_ignore_ascii_case(prop)
        {
            let rhs = part[colon + 1..].trim();
            let clean = rhs.rfind('!').map(|i| rhs[..i].trim_end()).unwrap_or(rhs);
            found = Some(clean);
        }
    }
    found
}

fn element_css_prop(ds: &DomState, id: NodeId, style_attr: &str, prop: &str) -> Option<String> {
    if let Some(inline) = inline_style_prop(style_attr, prop) {
        return Some(inline.to_ascii_lowercase());
    }
    let dom_el = DomElement::new(&ds.dom, id)?;
    let mut best: Option<(u32, u32, &str)> = None;
    for (order, rule) in ds.cached_rules.iter().enumerate() {
        let mut best_spec: Option<u32> = None;
        for sel in &rule.selectors {
            if matches_selector(&dom_el, sel) {
                let s = crate::css_selectors::compute_specificity(sel);
                let spec = s.a * 10000 + s.b * 100 + s.c;
                best_spec = Some(best_spec.map_or(spec, |p| p.max(spec)));
            }
        }
        if let Some(spec) = best_spec
            && let Some(val) = rule.declarations.get(prop)
        {
            let ord = order as u32;
            let replace = match best {
                None => true,
                Some((ps, po, _)) => spec > ps || (spec == ps && ord >= po),
            };
            if replace {
                best = Some((spec, ord, val.as_str()));
            }
        }
    }
    best.map(|(_, _, v)| v.trim().to_ascii_lowercase())
}

fn element_display_value(ds: &DomState, id: NodeId, style_attr: &str) -> Option<String> {
    element_css_prop(ds, id, style_attr, "display")
}

/// CSSOM View §7.1: `offsetParent` is `null` if the element (or an ancestor)
/// is `display: none` / `hidden`, or if the element itself has `position: fixed`.
pub(super) fn is_offset_parent_null_style(scope: &v8::PinScope, id: u32) -> bool {
    with_dom_state_mut(scope, |ds| {
        if ds.cached_rules.is_empty() && !ds.stylesheets.is_empty() {
            ds.update_cached_rules();
        }
        let mut cur = Some(NodeId::from_raw(id));
        let mut is_self = true;
        for _ in 0..256 {
            let Some(nid) = cur else { break };
            if let Some(el) = ds.dom.get(nid).and_then(|n| n.as_element()) {
                let st = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("style"))
                    .map(|a| a.value.as_str())
                    .unwrap_or("");
                let has_hidden = el
                    .attrs
                    .iter()
                    .any(|a| a.name.local.eq_ignore_ascii_case("hidden"));
                if has_hidden || element_css_prop(ds, nid, st, "display").as_deref() == Some("none")
                {
                    return true;
                }
                if is_self && element_css_prop(ds, nid, st, "position").as_deref() == Some("fixed")
                {
                    return true;
                }
            }
            is_self = false;
            cur = ds.dom.get(nid).and_then(|n| n.parent);
        }
        false
    })
    .unwrap_or(false)
}

fn is_ws_pre(style_attr: &str) -> bool {
    inline_style_prop(style_attr, "white-space").is_some_and(|v| {
        v.eq_ignore_ascii_case("pre")
            || v.eq_ignore_ascii_case("pre-wrap")
            || v.eq_ignore_ascii_case("break-spaces")
    })
}

enum InnerTextItem {
    Break(usize),
    Text(String),
    Pre(String),
    Br,
}

fn collapse_ascii_ws(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_ws = false;
    for ch in raw.chars() {
        if matches!(ch, ' ' | '\t' | '\r' | '\n' | '\u{000C}') {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out
}

fn walk_inner_text(
    ds: &DomState,
    node_id: NodeId,
    in_pre: bool,
    vis_hidden: bool,
    items: &mut Vec<InnerTextItem>,
    depth: usize,
) {
    if depth > 256 {
        return;
    }
    let kids = ds.dom.children(node_id);
    for (i, &cid) in kids.iter().enumerate() {
        let Some(node) = ds.dom.get(cid) else {
            continue;
        };
        match &node.data {
            NodeData::Text(raw) => {
                if vis_hidden || raw.is_empty() {
                    continue;
                }
                if in_pre {
                    let norm = raw.replace("\r\n", "\n").replace('\r', "\n");
                    items.push(InnerTextItem::Pre(norm));
                } else {
                    let collapsed = collapse_ascii_ws(raw);
                    if !collapsed.is_empty() {
                        items.push(InnerTextItem::Text(collapsed));
                    }
                }
            }
            NodeData::Element(el) => {
                let tag = el.name.local.to_ascii_uppercase();
                if is_skip_inner_text_tag(&tag) {
                    continue;
                }
                if el
                    .attrs
                    .iter()
                    .any(|a| a.name.local.eq_ignore_ascii_case("hidden"))
                {
                    continue;
                }
                let style_attr = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("style"))
                    .map(|a| a.value.as_str())
                    .unwrap_or("");
                if element_display_value(ds, cid, style_attr).as_deref() == Some("none") {
                    continue;
                }
                if tag == "BR" {
                    if !vis_hidden {
                        items.push(InnerTextItem::Br);
                    }
                    continue;
                }
                let next_vis = match inline_style_prop(style_attr, "visibility") {
                    Some(v)
                        if v.eq_ignore_ascii_case("hidden")
                            || v.eq_ignore_ascii_case("collapse") =>
                    {
                        true
                    }
                    Some(v) if v.eq_ignore_ascii_case("visible") => false,
                    _ => vis_hidden,
                };
                let next_pre = in_pre || tag == "PRE" || is_ws_pre(style_attr);
                let req = if tag == "P" {
                    2
                } else if is_block_tag(&tag) {
                    1
                } else {
                    0
                };
                if req > 0 {
                    items.push(InnerTextItem::Break(req));
                }
                walk_inner_text(ds, cid, next_pre, next_vis, items, depth + 1);
                if req > 0 {
                    items.push(InnerTextItem::Break(req));
                }
                if (tag == "TD" || tag == "TH")
                    && i + 1 < kids.len()
                    && let Some(next_el) = ds.dom.get(kids[i + 1]).and_then(|n| n.as_element())
                {
                    let nt = next_el.name.local.to_ascii_uppercase();
                    if nt == "TD" || nt == "TH" {
                        items.push(InnerTextItem::Pre("\t".to_string()));
                    }
                }
            }
            _ => {}
        }
    }
}

fn collect_inner_text(scope: &v8::PinScope, root_id: u32) -> String {
    let mut items = Vec::new();
    let _ = with_dom_state_mut(scope, |ds| {
        if ds.cached_rules.is_empty() && !ds.stylesheets.is_empty() {
            ds.update_cached_rules();
        }
        let nid = NodeId::from_raw(root_id);
        let root_pre = ds
            .dom
            .get(nid)
            .and_then(|n| n.as_element())
            .is_some_and(|el| {
                let tag_pre = el.name.local.eq_ignore_ascii_case("pre");
                let st = el
                    .attrs
                    .iter()
                    .find(|a| a.name.local.eq_ignore_ascii_case("style"))
                    .map(|a| a.value.as_str())
                    .unwrap_or("");
                tag_pre || is_ws_pre(st)
            });
        walk_inner_text(ds, nid, root_pre, false, &mut items, 0);
    });

    let mut out: Vec<(String, bool)> = Vec::new();
    let mut pending_break = 0usize;
    let mut has_content = false;

    let trim_trailing = |buf: &mut Vec<(String, bool)>| {
        while let Some((last, is_pre)) = buf.last_mut() {
            if *is_pre {
                break;
            }
            let trimmed_len = last.trim_end_matches(' ').len();
            if trimmed_len > 0 {
                last.truncate(trimmed_len);
                break;
            }
            buf.pop();
        }
    };

    for item in items {
        match item {
            InnerTextItem::Break(n) => {
                if has_content && n > pending_break {
                    pending_break = n;
                }
            }
            InnerTextItem::Text(seg) => {
                let prev_ends_ws = out
                    .last()
                    .is_some_and(|(s, _)| s.ends_with('\n') || s.ends_with(' '));
                let s = if !has_content || pending_break > 0 || prev_ends_ws {
                    seg.trim_start_matches(' ')
                } else {
                    seg.as_str()
                };
                if s.is_empty() {
                    continue;
                }
                if pending_break > 0 {
                    trim_trailing(&mut out);
                    out.push(("\n".repeat(pending_break), false));
                    pending_break = 0;
                }
                out.push((s.to_string(), false));
                has_content = true;
            }
            InnerTextItem::Br => {
                if pending_break > 0 {
                    trim_trailing(&mut out);
                    out.push(("\n".repeat(pending_break), false));
                    pending_break = 0;
                } else {
                    trim_trailing(&mut out);
                }
                out.push(("\n".to_string(), false));
                has_content = true;
            }
            InnerTextItem::Pre(s) => {
                if pending_break > 0 {
                    trim_trailing(&mut out);
                    out.push(("\n".repeat(pending_break), false));
                    pending_break = 0;
                }
                out.push((s, true));
                has_content = true;
            }
        }
    }
    trim_trailing(&mut out);
    let mut joined = String::new();
    for (s, _) in out {
        joined.push_str(&s);
    }
    joined
}

fn build_text_and_br_nodes(dom: &mut Dom, text: &str) -> Vec<u32> {
    if text.is_empty() {
        return Vec::new();
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let parts: Vec<&str> = normalized.split('\n').collect();
    let mut out = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        if !part.is_empty() {
            out.push(dom.create_text((*part).to_string()).to_raw());
        }
        if i + 1 < parts.len() {
            out.push(dom.create_element(QualName::new("br"), Vec::new()).to_raw());
        }
    }
    out
}

pub(super) fn html_get_inner_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_html_id(scope, args.this()) else {
        return;
    };
    let text = collect_inner_text(scope, id);
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

pub(super) fn html_set_inner_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let val = args.get(0);
    let text = if val.is_null() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return;
        };
        s
    };
    let old_kids = with_dom(scope, |dom| child_node_ids(dom, id)).unwrap_or_default();
    let new_kids = with_dom_mut(scope, |dom| {
        let tid = NodeId::from_raw(id);
        for &cid in &old_kids {
            dom.detach(NodeId::from_raw(cid));
        }
        let created = build_text_and_br_nodes(dom, &text);
        for &cid in &created {
            dom.append_child(tid, NodeId::from_raw(cid));
        }
        created
    })
    .unwrap_or_default();
    mark_children_and_maybe_style_dirty(scope, &[id], &old_kids, &[]);

    if has_active_mutation_observers(scope) && (!old_kids.is_empty() || !new_kids.is_empty()) {
        let added = new_kids
            .iter()
            .filter_map(|&cid| wrap_node(scope, cid).map(Into::into))
            .collect();
        let removed = old_kids
            .iter()
            .filter_map(|&cid| wrap_node(scope, cid).map(Into::into))
            .collect();
        notify_mutation_direct(
            scope,
            DirectMutation {
                record_type: "childList",
                target_node_id: id as i32,
                target: this.into(),
                added_nodes: added,
                removed_nodes: removed,
                previous_sibling: None,
                next_sibling: None,
                attribute_name: None,
                attribute_namespace: None,
                old_value: None,
            },
        );
    }
}

pub(super) fn html_set_outer_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_html_id(scope, this) else {
        return;
    };
    let val = args.get(0);
    let text = if val.is_null() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return;
        };
        s
    };
    let parent_id = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(id))
            .and_then(|n| n.parent)
            .map(NodeId::to_raw)
    })
    .flatten();
    let Some(pid) = parent_id else {
        throw_dom_exception(
            scope,
            "Failed to set the 'outerText' property on 'HTMLElement': This element has no parent node.",
            "NoModificationAllowedError",
        );
        return;
    };
    let _ = with_dom_mut(scope, |dom| {
        let tid = NodeId::from_raw(id);
        let p = NodeId::from_raw(pid);
        let created = build_text_and_br_nodes(dom, &text);
        for cid in created {
            dom.insert_before(p, NodeId::from_raw(cid), tid);
        }
        dom.detach(tid);
    });
    mark_children_and_maybe_style_dirty(scope, &[pid], &[id], &[]);
}
