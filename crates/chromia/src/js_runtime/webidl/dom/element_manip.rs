//! Native V8 `insertAdjacentElement`, `insertAdjacentText` and CSS selector /
//! descendant element query methods for `Element`
//! (`querySelector*`, `matches`, `webkitMatchesSelector`, `closest`,
//! `getElementsByTagName*`, `getElementsByClassName`).

use deno_core::v8;

use super::arena_ops::{
    element_matches_selector, elements_below, query_selector_in_root, with_dom, with_dom_mut,
};
use super::document::iframe_doc::in_xml_document;
use super::node_mutations::{Place, insert};
use super::placement::Call;
use super::wrapper::{try_node_id, wrap_node};
use crate::css_selectors::{matches_any, parse_selector_list};
use crate::dom::element::{DomElement, ScopeMode};
use crate::dom::node::ElementData;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, to_rust_string};
use crate::js_runtime::webidl::collections::{new_html_collection, new_node_list};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

pub(super) fn wrap_ids_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ids: &[u32],
) -> Vec<v8::Local<'s, v8::Value>> {
    ids.iter()
        .filter_map(|&id| wrap_node(scope, id).map(Into::into))
        .collect()
}

// ============================================================================
// insertAdjacentElement / insertAdjacentText
// ============================================================================

#[derive(Clone, Copy)]
pub(super) enum AdjacentPos {
    BeforeBegin,
    AfterBegin,
    BeforeEnd,
    AfterEnd,
}

pub(super) fn parse_adjacent_pos(
    scope: &mut v8::PinScope,
    pos: &str,
    method: &str,
) -> Option<AdjacentPos> {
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

impl AdjacentPos {
    /// This place at the element `id`. There is none next to an element without
    /// a parent.
    pub(super) fn place(self, dom: &Dom, id: u32) -> Option<Place> {
        let node = dom.get(NodeId::from_raw(id))?;
        match self {
            Self::BeforeBegin => Some(Place {
                next: Some(id),
                ..Place::of(dom, id)?
            }),
            Self::AfterBegin => {
                let first = node.first_child.map(NodeId::to_raw);
                Some(Place::before(dom, id, first))
            }
            Self::BeforeEnd => Some(Place::before(dom, id, None)),
            Self::AfterEnd => Some(Place {
                previous: Some(id),
                ..Place::of(dom, id)?
            }),
        }
    }
}

/// Insert `node` at `position` of the element `id`. Returns whether it is there.
fn insert_adjacent(
    scope: &mut v8::PinScope,
    id: u32,
    position: AdjacentPos,
    node: u32,
    call: Call,
) -> bool {
    match with_dom(scope, |dom| position.place(dom, id)).flatten() {
        Some(place) => insert(scope, place.parent, node, place.next, call),
        None => false,
    }
}

pub(super) fn el_insert_adjacent_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::on(id, "insertAdjacentElement");
    if !call.has_args(scope, &args, 2) {
        return;
    }
    let Some(position) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let element = args.get(1);
    let node = try_node_id(scope, element)
        .filter(|_| WebIdlStore::is_instance(scope, element, InterfaceId::Element));
    let Some(node) = node else {
        throw_type_error(
            scope,
            "Failed to execute 'insertAdjacentElement' on 'Element': parameter 2 is not of type 'Element'.",
        );
        return;
    };
    let Some(position) = parse_adjacent_pos(scope, &position, "insertAdjacentElement") else {
        return;
    };
    if insert_adjacent(scope, id, position, node, call) {
        rv.set(element);
    } else {
        rv.set_null();
    }
}

pub(super) fn el_insert_adjacent_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::on(id, "insertAdjacentText");
    if !call.has_args(scope, &args, 2) {
        return;
    }
    let Some(position) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(text) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(position) = parse_adjacent_pos(scope, &position, "insertAdjacentText") else {
        return;
    };
    if let Some(text) = with_dom_mut(scope, |dom| dom.create_text(text).to_raw()) {
        insert_adjacent(scope, id, position, text, call);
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
    match query_selector_in_root(scope, nid, &sel, true) {
        Some(Ok(ids)) => match ids.first().and_then(|&id| wrap_node(scope, id)) {
            Some(obj) => rv.set(obj.into()),
            None => rv.set_null(),
        },
        Some(Err(_)) => throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'querySelector' on 'Element': '{sel}' is not a valid selector."
            ),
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
    match query_selector_in_root(scope, nid, &sel, false) {
        Some(Ok(ids)) => {
            let items = wrap_ids_values(scope, &ids);
            if let Some(nl) = new_node_list(scope, &items) {
                rv.set(nl.into());
            }
        }
        Some(Err(_)) => throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'querySelectorAll' on 'Element': '{sel}' is not a valid selector."
            ),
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
    match element_matches_selector(scope, nid, &sel) {
        Some(Ok(matched)) => rv.set_bool(matched),
        Some(Err(_)) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'matches' on 'Element': '{sel}' is not a valid selector."),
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
        Err(_) => {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute 'closest' on 'Element': '{sel}' is not a valid selector."
                ),
                "SyntaxError",
            );
            return;
        }
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let in_xml = in_xml_document(scope, nid);
    let found = with_dom(scope, |dom| {
        let scope_mode = ScopeMode::Element(NodeId::from_raw(nid));
        let mut cur = Some(NodeId::from_raw(nid));
        for _ in 0..10_000 {
            let Some(cid) = cur else { break };
            if let Some(el) = DomElement::with_scope_mode(dom, cid, scope_mode)
                && matches_any(&el.in_xml(in_xml), &selectors)
            {
                return Some(cid.to_raw());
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

/// The elements below `root` that `getElementsByTagName(tag)` finds.
pub(super) fn elements_by_tag(scope: &v8::PinScope, root: u32, tag: &str) -> Vec<u32> {
    let in_xml = in_xml_document(scope, root);
    let html_tag = match in_xml {
        true => tag.to_string(),
        false => tag.to_ascii_lowercase(),
    };
    let has_tag = |el: &ElementData| {
        let tag = if el.name.is_html() { &html_tag } else { tag };
        el.name.is_written(tag)
    };
    let elements = with_dom(scope, |dom| match tag {
        "*" => elements_below(dom, root, |_| true),
        _ if in_xml || tag.contains(':') => elements_below(dom, root, has_tag),
        _ => dom
            .get_elements_by_tag_name(NodeId::from_raw(root), tag)
            .into_iter()
            .filter(|id| {
                dom.get(*id)
                    .and_then(|n| n.as_element())
                    .is_some_and(has_tag)
            })
            .map(NodeId::to_raw)
            .collect(),
    });
    elements.unwrap_or_default()
}

/// Whether `getElementsByTagNameNS(ns, local)` finds `el`.
pub(super) fn is_in_namespace(el: &ElementData, ns: Option<&str>, local: &str) -> bool {
    (ns == Some("*") || el.name.namespace() == ns) && (local == "*" || el.name.local == local)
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
        .map(|id| elements_by_tag(scope, id, &tag))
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
        if s.is_empty() { None } else { Some(s) }
    };
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let ids = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            let is_wanted = |el: &ElementData| is_in_namespace(el, ns.as_deref(), &local);
            with_dom(scope, |dom| elements_below(dom, nid, is_wanted))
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
                    dom.get_elements_by_class_names(NodeId::from_raw(nid), &needed)
                        .into_iter()
                        .map(NodeId::to_raw)
                        .collect::<Vec<_>>()
                })
            })
            .unwrap_or_default()
    };
    let items = wrap_ids_values(scope, &ids);
    if let Some(col) = new_html_collection(scope, &items) {
        rv.set(col.into());
    }
}
