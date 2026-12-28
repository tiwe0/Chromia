//! Native V8 HTML manipulation (`innerHTML`, `outerHTML`, `insertAdjacent*`)
//! and CSS selector / descendant element query methods for `Element`
//! (`querySelector*`, `matches`, `webkitMatchesSelector`, `closest`,
//! `getElementsByTagName*`, `getElementsByClassName`).

use deno_core::v8;

use super::arena_ops::{
    collect_custom_elements, element_matches_selector, is_in_active_document, is_svg_tag,
    mark_layout_dirty, parse_html_fragment_nodes, query_selector_in_root,
    replace_children_with_html, subtree_contains_tag, with_dom, with_dom_mut, HTML_NS, SVG_NS,
};
use super::node_mutations::{insert_node_before, notify_subtree_disconnected};
use super::wrapper::{
    call_hook_ce_connected, call_hook_register_appended_iframes, try_node_id, wrap_node,
};
use crate::css_selectors::{matches_any, parse_selector_list};
use crate::dom::element::DomElement;
use crate::dom::node::NodeData;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::collections::{new_html_collection, new_node_list};
use crate::js_runtime::webidl::observers::{
    has_active_mutation_observers, notify_mutation_direct, DirectMutation,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_WALK: usize = 200_000;

fn legacy_null_to_empty_string(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<String> {
    if val.is_null() {
        return Some(String::new());
    }
    to_rust_string(scope, val)
}

pub(super) fn wrap_ids_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ids: &[u32],
) -> Vec<v8::Local<'s, v8::Value>> {
    ids.iter()
        .filter_map(|&id| wrap_node(scope, id).map(Into::into))
        .collect()
}

fn emit_child_list_mo(
    scope: &mut v8::PinScope,
    target_id: u32,
    added_ids: &[u32],
    removed_ids: &[u32],
    prev_sib: Option<u32>,
    next_sib: Option<u32>,
) {
    if !has_active_mutation_observers(scope) || (added_ids.is_empty() && removed_ids.is_empty()) {
        return;
    }
    let Some(target) = wrap_node(scope, target_id) else {
        return;
    };
    let added_nodes = wrap_ids_values(scope, added_ids);
    let removed_nodes = wrap_ids_values(scope, removed_ids);
    let previous_sibling = prev_sib.and_then(|id| wrap_node(scope, id).map(Into::into));
    let next_sibling = next_sib.and_then(|id| wrap_node(scope, id).map(Into::into));
    notify_mutation_direct(
        scope,
        DirectMutation {
            record_type: "childList",
            target_node_id: target_id as i32,
            target: target.into(),
            added_nodes,
            removed_nodes,
            previous_sibling,
            next_sibling,
            attribute_name: None,
            attribute_namespace: None,
            old_value: None,
        },
    );
}

/// Fire post-HTML-parsing hooks (custom element `connectedCallback` + iframe
/// registration, WITHOUT executing `<script>` tags per HTML §13.3).
fn notify_html_inserted(scope: &mut v8::PinScope, inserted_ids: &[u32]) {
    for &id in inserted_ids {
        let info = with_dom(scope, |dom| {
            if !is_in_active_document(dom, id) {
                return None;
            }
            let ces = collect_custom_elements(dom, id);
            let has_iframe = subtree_contains_tag(dom, id, "iframe");
            Some((ces, has_iframe))
        })
        .flatten();
        let Some((ces, has_iframe)) = info else {
            continue;
        };
        for ce_id in ces {
            if let Some(el) = wrap_node(scope, ce_id) {
                call_hook_ce_connected(scope, el.into());
            }
        }
        if has_iframe {
            if let Some(obj) = wrap_node(scope, id) {
                call_hook_register_appended_iframes(scope, obj.into());
            }
        }
    }
}

// ============================================================================
// innerHTML / outerHTML / insertAdjacent*
// ============================================================================

pub(super) fn el_get_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let html = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| dom.serialize_inner_html(NodeId::from_raw(nid))))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &html) {
        rv.set(s.into());
    }
}

pub(super) fn el_set_inner_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(html) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let was_connected = with_dom(scope, |dom| is_in_active_document(dom, nid)).unwrap_or(false);
    let (old_kids, new_kids) =
        with_dom_mut(scope, |dom| replace_children_with_html(dom, nid, &html)).unwrap_or_default();
    mark_layout_dirty(scope);
    for &old in &old_kids {
        notify_subtree_disconnected(scope, old, was_connected);
    }
    emit_child_list_mo(scope, nid, &new_kids, &old_kids, None, None);
    notify_html_inserted(scope, &new_kids);
}

pub(super) fn el_get_outer_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let html = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| dom.serialize_html(NodeId::from_raw(nid))))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &html) {
        rv.set(s.into());
    }
}

pub(super) fn el_set_outer_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(html) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let info = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(nid))?;
        let pid = node.parent?.to_raw();
        let parent_is_doc = matches!(
            dom.get(NodeId::from_raw(pid)).map(|n| &n.data),
            Some(NodeData::Document)
        );
        Some((
            pid,
            parent_is_doc,
            node.prev_sibling.map(NodeId::to_raw),
            node.next_sibling.map(NodeId::to_raw),
            is_in_active_document(dom, nid),
        ))
    })
    .flatten();
    let Some((parent_id, parent_is_doc, prev_sib, next_sib, was_connected)) = info else {
        return;
    };
    if parent_is_doc {
        throw_dom_exception(
            scope,
            "Failed to set the 'outerHTML' property on 'Element': This element's parent is of type '#document', which is not an element node.",
            "NoModificationAllowedError",
        );
        return;
    }
    let new_kids = with_dom_mut(scope, |dom| {
        let parsed = parse_html_fragment_nodes(dom, &html);
        let pid = NodeId::from_raw(parent_id);
        let tid = NodeId::from_raw(nid);
        for &cid in &parsed {
            dom.insert_before(pid, NodeId::from_raw(cid), tid);
        }
        dom.detach(tid);
        parsed
    })
    .unwrap_or_default();
    mark_layout_dirty(scope);
    notify_subtree_disconnected(scope, nid, was_connected);
    emit_child_list_mo(scope, parent_id, &new_kids, &[nid], prev_sib, next_sib);
    notify_html_inserted(scope, &new_kids);
}

#[derive(Clone, Copy)]
enum AdjacentPos {
    BeforeBegin,
    AfterBegin,
    BeforeEnd,
    AfterEnd,
}

fn parse_adjacent_pos(scope: &mut v8::PinScope, pos: &str, method: &str) -> Option<AdjacentPos> {
    match pos.to_ascii_lowercase().as_str() {
        "beforebegin" => Some(AdjacentPos::BeforeBegin),
        "afterbegin" => Some(AdjacentPos::AfterBegin),
        "beforeend" => Some(AdjacentPos::BeforeEnd),
        "afterend" => Some(AdjacentPos::AfterEnd),
        _ => {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute '{method}' on 'Element': The value provided ('{pos}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'."
                ),
                "SyntaxError",
            );
            None
        }
    }
}

pub(super) fn el_insert_adjacent_html<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'insertAdjacentHTML' on 'Element': 2 arguments required.",
        );
        return;
    }
    let Some(pos_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(html) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(pos) = parse_adjacent_pos(scope, &pos_str, "insertAdjacentHTML") else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };

    let target_info = match pos {
        AdjacentPos::BeforeBegin | AdjacentPos::AfterEnd => {
            let info = with_dom(scope, |dom| {
                let node = dom.get(NodeId::from_raw(nid))?;
                let pid = node.parent?.to_raw();
                let is_doc = matches!(
                    dom.get(NodeId::from_raw(pid)).map(|n| &n.data),
                    Some(NodeData::Document)
                );
                let (prev, next) = match pos {
                    AdjacentPos::BeforeBegin => (node.prev_sibling.map(NodeId::to_raw), Some(nid)),
                    _ => (Some(nid), node.next_sibling.map(NodeId::to_raw)),
                };
                Some((pid, is_doc, prev, next))
            })
            .flatten();
            let Some((pid, is_doc, prev, next)) = info else {
                throw_dom_exception(
                    scope,
                    "Failed to execute 'insertAdjacentHTML' on 'Element': The element has no parent.",
                    "NoModificationAllowedError",
                );
                return;
            };
            if is_doc {
                throw_dom_exception(
                    scope,
                    "Failed to execute 'insertAdjacentHTML' on 'Element': The element's parent is a Document.",
                    "NoModificationAllowedError",
                );
                return;
            }
            (pid, prev, next)
        }
        AdjacentPos::AfterBegin => {
            let first = with_dom(scope, |dom| {
                dom.get(NodeId::from_raw(nid))
                    .and_then(|n| n.first_child)
                    .map(NodeId::to_raw)
            })
            .flatten();
            (nid, None, first)
        }
        AdjacentPos::BeforeEnd => {
            let last = with_dom(scope, |dom| {
                dom.get(NodeId::from_raw(nid))
                    .and_then(|n| n.last_child)
                    .map(NodeId::to_raw)
            })
            .flatten();
            (nid, last, None)
        }
    };

    let (target_id, prev_sib, next_sib) = target_info;
    let new_kids = with_dom_mut(scope, |dom| {
        let parsed = parse_html_fragment_nodes(dom, &html);
        let pid = NodeId::from_raw(target_id);
        for &cid in &parsed {
            match next_sib {
                Some(ref_id) => {
                    dom.insert_before(pid, NodeId::from_raw(cid), NodeId::from_raw(ref_id))
                }
                None => dom.append_child(pid, NodeId::from_raw(cid)),
            }
        }
        parsed
    })
    .unwrap_or_default();
    mark_layout_dirty(scope);
    emit_child_list_mo(scope, target_id, &new_kids, &[], prev_sib, next_sib);
    notify_html_inserted(scope, &new_kids);
}

fn insert_adjacent_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    nid: u32,
    pos: AdjacentPos,
    node_val: v8::Local<'s, v8::Value>,
    method: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    match pos {
        AdjacentPos::BeforeBegin => {
            let pid = with_dom(scope, |dom| {
                dom.get(NodeId::from_raw(nid))
                    .and_then(|n| n.parent)
                    .map(NodeId::to_raw)
            })
            .flatten()?;
            insert_node_before(scope, pid, node_val, Some(this.into()), method)
        }
        AdjacentPos::AfterBegin => {
            let first = with_dom(scope, |dom| {
                dom.get(NodeId::from_raw(nid))
                    .and_then(|n| n.first_child)
                    .map(NodeId::to_raw)
            })
            .flatten();
            let ref_val = first.and_then(|fid| wrap_node(scope, fid).map(Into::into));
            insert_node_before(scope, nid, node_val, ref_val, method)
        }
        AdjacentPos::BeforeEnd => insert_node_before(scope, nid, node_val, None, method),
        AdjacentPos::AfterEnd => {
            let (pid, next) = with_dom(scope, |dom| {
                let n = dom.get(NodeId::from_raw(nid))?;
                Some((n.parent?.to_raw(), n.next_sibling.map(NodeId::to_raw)))
            })
            .flatten()?;
            let ref_val = next.and_then(|rid| wrap_node(scope, rid).map(Into::into));
            insert_node_before(scope, pid, node_val, ref_val, method)
        }
    }
}

pub(super) fn el_insert_adjacent_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'insertAdjacentElement' on 'Element': 2 arguments required.",
        );
        return;
    }
    let Some(pos_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let elem_val = args.get(1);
    if !WebIdlStore::is_instance(scope, elem_val, InterfaceId::Element) {
        throw_type_error(
            scope,
            "Failed to execute 'insertAdjacentElement' on 'Element': parameter 2 is not of type 'Element'.",
        );
        return;
    }
    let Some(pos) = parse_adjacent_pos(scope, &pos_str, "insertAdjacentElement") else {
        return;
    };
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        rv.set_null();
        return;
    };
    match insert_adjacent_node(scope, this, nid, pos, elem_val, "insertAdjacentElement") {
        Some(inserted) => rv.set(inserted),
        None => rv.set_null(),
    }
}

pub(super) fn el_insert_adjacent_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'insertAdjacentText' on 'Element': 2 arguments required.",
        );
        return;
    }
    let Some(pos_str) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(data) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(pos) = parse_adjacent_pos(scope, &pos_str, "insertAdjacentText") else {
        return;
    };
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(txt_id) = with_dom_mut(scope, |dom| dom.create_text(data).to_raw()) else {
        return;
    };
    if let Some(txt_obj) = wrap_node(scope, txt_id) {
        let _ = insert_adjacent_node(scope, this, nid, pos, txt_obj.into(), "insertAdjacentText");
    }
}

// ============================================================================
// Selectors & Descendant Element Queries
// ============================================================================

fn require_str_arg(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    method: &str,
) -> Option<String> {
    if args.length() < 1 {
        throw_type_error(
            scope,
            &format!("Failed to execute '{method}' on 'Element': 1 argument required."),
        );
        return None;
    }
    to_rust_string(scope, args.get(0))
}

pub(super) fn el_query_selector<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sel) = require_str_arg(scope, &args, "querySelector") else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    match with_dom(scope, |dom| query_selector_in_root(dom, nid, &sel, true)) {
        Some(Ok(ids)) => match ids.first().and_then(|&id| wrap_node(scope, id)) {
            Some(obj) => rv.set(obj.into()),
            None => rv.set_null(),
        },
        Some(Err(e)) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'querySelector' on 'Element': '{sel}' is not a valid selector ({e})."),
            "SyntaxError",
        ),
        None => rv.set_null(),
    }
}

pub(super) fn el_query_selector_all<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sel) = require_str_arg(scope, &args, "querySelectorAll") else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        if let Some(nl) = new_node_list(scope, &[]) {
            rv.set(nl.into());
        }
        return;
    };
    match with_dom(scope, |dom| query_selector_in_root(dom, nid, &sel, false)) {
        Some(Ok(ids)) => {
            let items = wrap_ids_values(scope, &ids);
            if let Some(nl) = new_node_list(scope, &items) {
                rv.set(nl.into());
            }
        }
        Some(Err(e)) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'querySelectorAll' on 'Element': '{sel}' is not a valid selector ({e})."),
            "SyntaxError",
        ),
        None => {
            if let Some(nl) = new_node_list(scope, &[]) {
                rv.set(nl.into());
            }
        }
    }
}

pub(super) fn el_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sel) = require_str_arg(scope, &args, "matches") else {
        return;
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        rv.set_bool(false);
        return;
    };
    match with_dom(scope, |dom| element_matches_selector(dom, nid, &sel)) {
        Some(Ok(matched)) => rv.set_bool(matched),
        Some(Err(e)) => throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'matches' on 'Element': '{sel}' is not a valid selector ({e})."
            ),
            "SyntaxError",
        ),
        None => rv.set_bool(false),
    }
}

pub(super) fn el_closest<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sel) = require_str_arg(scope, &args, "closest") else {
        return;
    };
    let selectors = match parse_selector_list(&sel) {
        Ok(list) => list,
        Err(e) => {
            throw_dom_exception(
                scope,
                &format!("Failed to execute 'closest' on 'Element': '{sel}' is not a valid selector ({e:?})."),
                "SyntaxError",
            );
            return;
        }
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let found = with_dom(scope, |dom| {
        let mut cur = Some(NodeId::from_raw(nid));
        for _ in 0..10_000 {
            let Some(cid) = cur else { break };
            if let Some(el) = DomElement::new(dom, cid) {
                if matches_any(&el, &selectors) {
                    return Some(cid.to_raw());
                }
            }
            cur = dom.get(cid).and_then(|n| n.parent);
        }
        None
    })
    .flatten();
    match found.and_then(|id| wrap_node(scope, id)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn walk_descendant_elements(
    dom: &Dom,
    root_id: u32,
    mut predicate: impl FnMut(&crate::dom::node::ElementData) -> bool,
) -> Vec<u32> {
    let mut out = Vec::new();
    let mut stack = Vec::new();
    if let Some(root) = dom.get(NodeId::from_raw(root_id)) {
        let mut child = root.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|n| n.prev_sibling);
        }
    }
    let mut visited = 0usize;
    while let Some(nid) = stack.pop() {
        visited += 1;
        if visited > MAX_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            continue;
        };
        if let Some(el) = node.as_element() {
            if predicate(el) {
                out.push(nid.to_raw());
            }
        }
        let mut child = node.last_child;
        while let Some(cid) = child {
            stack.push(cid);
            child = dom.get(cid).and_then(|n| n.prev_sibling);
        }
    }
    out
}

pub(super) fn el_get_elements_by_tag_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(tag) = require_str_arg(scope, &args, "getElementsByTagName") else {
        return;
    };
    let ids = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let star = tag == "*";
                walk_descendant_elements(dom, nid, |el| {
                    star || el.name.local.eq_ignore_ascii_case(&tag)
                })
            })
        })
        .unwrap_or_default();
    let items = wrap_ids_values(scope, &ids);
    if let Some(col) = new_html_collection(scope, &items) {
        rv.set(col.into());
    }
}

pub(super) fn el_get_elements_by_tag_name_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'getElementsByTagNameNS' on 'Element': 2 arguments required.",
        );
        return;
    }
    let ns_arg = args.get(0);
    let ns = if ns_arg.is_null_or_undefined() {
        None
    } else {
        let Some(s) = to_rust_string(scope, ns_arg) else {
            return;
        };
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    };
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let ids = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let ns_star = ns.as_deref() == Some("*");
                let local_star = local == "*";
                walk_descendant_elements(dom, nid, |el| {
                    let eff_ns = match el.name.ns.as_deref() {
                        Some(uri) => Some(uri),
                        None if is_svg_tag(&el.name.local.to_ascii_lowercase()) => Some(SVG_NS),
                        None => Some(HTML_NS),
                    };
                    let ns_ok = ns_star || eff_ns == ns.as_deref();
                    let local_ok = local_star || el.name.local == local;
                    ns_ok && local_ok
                })
            })
        })
        .unwrap_or_default();
    let items = wrap_ids_values(scope, &ids);
    if let Some(col) = new_html_collection(scope, &items) {
        rv.set(col.into());
    }
}

pub(super) fn el_get_elements_by_class_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(raw) = require_str_arg(scope, &args, "getElementsByClassName") else {
        return;
    };
    let needed: Vec<&str> = raw
        .split(['\t', '\n', '\x0C', '\r', ' '])
        .filter(|s| !s.is_empty())
        .collect();
    let ids = if needed.is_empty() {
        Vec::new()
    } else {
        try_node_id(scope, args.this().into())
            .and_then(|nid| {
                with_dom(scope, |dom| {
                    walk_descendant_elements(dom, nid, |el| {
                        let Some(cls) = el
                            .attrs
                            .iter()
                            .find(|a| a.name.local.eq_ignore_ascii_case("class"))
                            .map(|a| a.value.as_str())
                        else {
                            return false;
                        };
                        needed.iter().all(|req| {
                            cls.split(['\t', '\n', '\x0C', '\r', ' '])
                                .any(|tok| tok == *req)
                        })
                    })
                })
            })
            .unwrap_or_default()
    };
    let items = wrap_ids_values(scope, &ids);
    if let Some(col) = new_html_collection(scope, &items) {
        rv.set(col.into());
    }
}
