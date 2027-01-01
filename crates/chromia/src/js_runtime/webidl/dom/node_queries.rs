//! Query, comparison, normalization, and namespace-lookup methods for native
//! `Node` (`getRootNode`, `contains`, `compareDocumentPosition`, `isSameNode`,
//! `isEqualNode`, `normalize`, `lookupPrefix`, `lookupNamespaceURI`,
//! `isDefaultNamespace`).

use super::arena_ops::{HTML_NS, SVG_NS, is_ancestor_or_self, with_dom, with_dom_mut};
use super::attr::{clone_attr_state, is_attr, read_attr_value};
use super::style_epoch::{
    mark_children_and_maybe_style_dirty, mark_node_style_and_maybe_style_epoch_dirty,
};
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::node::NodeData;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    throw_type_error, to_rust_string, try_get_opt_bool, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

pub(super) fn node_get_root_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let composed = if args.length() >= 1 && !args.get(0).is_null_or_undefined() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to execute 'getRootNode' on 'Node': parameter 1 is not an object.",
            );
            return;
        };
        let Ok(c) = try_get_opt_bool(scope, opts, "composed") else {
            return;
        };
        c.unwrap_or(false)
    } else {
        false
    };
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        rv.set(this.into());
        return;
    };
    let root_id = with_dom(scope, |dom| {
        let mut cur = NodeId::from_raw(id);
        for _ in 0..10_000 {
            let Some(node) = dom.get(cur) else {
                break;
            };
            if let Some(p) = node.parent {
                cur = p;
            } else if composed {
                if let NodeData::ShadowRoot { host, .. } = node.data {
                    cur = host;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        cur.to_raw()
    })
    .unwrap_or(id);
    if let Some(obj) = wrap_node(scope, root_id) {
        rv.set(obj.into());
    }
}

pub(super) fn node_contains<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'contains' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    let other = args.get(0);
    if other.is_null_or_undefined() {
        rv.set_bool(false);
        return;
    }
    if !WebIdlStore::is_instance(scope, other, InterfaceId::Node) {
        throw_type_error(
            scope,
            "Failed to execute 'contains' on 'Node': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    let this = args.this();
    if this.strict_equals(other) {
        rv.set_bool(true);
        return;
    }
    let (Some(a), Some(b)) = (try_node_id(scope, this.into()), try_node_id(scope, other)) else {
        rv.set_bool(false);
        return;
    };
    let res = with_dom(scope, |dom| is_ancestor_or_self(dom, a, b)).unwrap_or(false);
    rv.set_bool(res);
}

fn ancestor_chain(dom: &Dom, id: u32) -> Vec<u32> {
    let mut chain = vec![id];
    let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
    let mut steps = 0usize;
    while let Some(nid) = cur {
        chain.push(nid.to_raw());
        cur = dom.get(nid).and_then(|n| n.parent);
        steps += 1;
        if steps > 10_000 {
            break;
        }
    }
    chain.reverse();
    chain
}

fn child_index(dom: &Dom, parent: u32, child: u32) -> usize {
    let target = NodeId::from_raw(child);
    let mut cur = dom
        .get(NodeId::from_raw(parent))
        .and_then(|n| n.first_child);
    let mut idx = 0usize;
    while let Some(cid) = cur {
        if cid == target {
            return idx;
        }
        idx += 1;
        cur = dom.get(cid).and_then(|n| n.next_sibling);
    }
    idx
}

pub(super) fn node_compare_document_position<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'compareDocumentPosition' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    let other = args.get(0);
    if !WebIdlStore::is_instance(scope, other, InterfaceId::Node) {
        throw_type_error(
            scope,
            "Failed to execute 'compareDocumentPosition' on 'Node': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    let this = args.this();
    if this.strict_equals(other) {
        rv.set_uint32(0);
        return;
    }
    let (Some(a), Some(b)) = (try_node_id(scope, this.into()), try_node_id(scope, other)) else {
        rv.set_uint32(1 | 32 | 4);
        return;
    };
    let mask = with_dom(scope, |dom| {
        if a == b {
            return 0u32;
        }
        if is_ancestor_or_self(dom, a, b) {
            return 16 | 4; // CONTAINED_BY | FOLLOWING
        }
        if is_ancestor_or_self(dom, b, a) {
            return 8 | 2; // CONTAINS | PRECEDING
        }
        let ca = ancestor_chain(dom, a);
        let cb = ancestor_chain(dom, b);
        if ca.first() != cb.first() {
            let dir = if a < b { 4 } else { 2 };
            return 1 | 32 | dir;
        }
        let mut i = 0usize;
        while i < ca.len() && i < cb.len() && ca[i] == cb[i] {
            i += 1;
        }
        if i > 0 && i < ca.len() && i < cb.len() {
            let parent = ca[i - 1];
            if child_index(dom, parent, ca[i]) < child_index(dom, parent, cb[i]) {
                4
            } else {
                2
            }
        } else {
            4
        }
    })
    .unwrap_or(1 | 32 | 4);
    rv.set_uint32(mask);
}

pub(super) fn node_is_same_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'isSameNode' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    let other = args.get(0);
    if other.is_null_or_undefined() {
        rv.set_bool(false);
        return;
    }
    if !WebIdlStore::is_instance(scope, other, InterfaceId::Node) {
        throw_type_error(
            scope,
            "Failed to execute 'isSameNode' on 'Node': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    rv.set_bool(args.this().strict_equals(other));
}

fn nodes_equal_deep(dom: &Dom, a: NodeId, b: NodeId, depth: usize) -> bool {
    if depth > 256 {
        return false;
    }
    let (Some(na), Some(nb)) = (dom.get(a), dom.get(b)) else {
        return false;
    };
    let data_eq = match (&na.data, &nb.data) {
        (NodeData::Element(ea), NodeData::Element(eb)) => {
            ea.name == eb.name
                && ea.attrs.len() == eb.attrs.len()
                && ea.attrs.iter().all(|at| {
                    eb.attrs
                        .iter()
                        .any(|bt| bt.name == at.name && bt.value == at.value)
                })
        }
        (NodeData::Text(sa), NodeData::Text(sb))
        | (NodeData::Comment(sa), NodeData::Comment(sb)) => sa == sb,
        (
            NodeData::DocumentType {
                name: n1,
                public_id: p1,
                system_id: s1,
            },
            NodeData::DocumentType {
                name: n2,
                public_id: p2,
                system_id: s2,
            },
        ) => n1 == n2 && p1 == p2 && s1 == s2,
        (
            NodeData::ProcessingInstruction {
                target: t1,
                data: d1,
            },
            NodeData::ProcessingInstruction {
                target: t2,
                data: d2,
            },
        ) => t1 == t2 && d1 == d2,
        (NodeData::Document, NodeData::Document)
        | (NodeData::DocumentFragment, NodeData::DocumentFragment) => true,
        _ => false,
    };
    if !data_eq {
        return false;
    }
    let ka = dom.children(a);
    let kb = dom.children(b);
    ka.len() == kb.len()
        && ka
            .into_iter()
            .zip(kb)
            .all(|(ca, cb)| nodes_equal_deep(dom, ca, cb, depth + 1))
}

pub(super) fn node_is_equal_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'isEqualNode' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    let other = args.get(0);
    if other.is_null_or_undefined() {
        rv.set_bool(false);
        return;
    }
    if !WebIdlStore::is_instance(scope, other, InterfaceId::Node) {
        throw_type_error(
            scope,
            "Failed to execute 'isEqualNode' on 'Node': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    let this = args.this();
    if this.strict_equals(other) {
        rv.set_bool(true);
        return;
    }
    if is_attr(scope, this.into()) || is_attr(scope, other) {
        if !is_attr(scope, this.into()) || !is_attr(scope, other) {
            rv.set_bool(false);
            return;
        }
        let (Some(rc_a), Some(rc_b)) = (
            clone_attr_state(scope, this.into()),
            clone_attr_state(scope, other),
        ) else {
            rv.set_bool(false);
            return;
        };
        let (ns_a, local_a) = {
            let st = rc_a.borrow();
            (st.namespace.clone(), st.local_name.clone())
        };
        let (ns_b, local_b) = {
            let st = rc_b.borrow();
            (st.namespace.clone(), st.local_name.clone())
        };
        let val_a = read_attr_value(scope, this.into()).unwrap_or_default();
        let val_b = read_attr_value(scope, other).unwrap_or_default();
        rv.set_bool(ns_a == ns_b && local_a == local_b && val_a == val_b);
        return;
    }
    let (Some(a), Some(b)) = (try_node_id(scope, this.into()), try_node_id(scope, other)) else {
        rv.set_bool(false);
        return;
    };
    let eq = with_dom(scope, |dom| {
        nodes_equal_deep(dom, NodeId::from_raw(a), NodeId::from_raw(b), 0)
    })
    .unwrap_or(false);
    rv.set_bool(eq);
}

fn normalize_recursive(
    dom: &mut Dom,
    parent_id: NodeId,
    depth: usize,
    dirty_parents: &mut Vec<u32>,
    dirty_texts: &mut Vec<u32>,
) {
    if depth > 256 {
        return;
    }
    let kids = dom.children(parent_id);
    let mut prev_text: Option<NodeId> = None;
    let mut mutated_here = false;
    for cid in kids {
        let is_text = matches!(dom.get(cid).map(|n| &n.data), Some(NodeData::Text(_)));
        if is_text {
            let cur_text = dom
                .get(cid)
                .and_then(|n| n.as_text())
                .unwrap_or("")
                .to_string();
            if cur_text.is_empty() {
                dom.detach(cid);
                mutated_here = true;
            } else if let Some(prev_id) = prev_text {
                if let Some(NodeData::Text(s)) = dom.get_mut(prev_id).map(|n| &mut n.data) {
                    s.push_str(&cur_text);
                }
                dom.detach(cid);
                dirty_texts.push(prev_id.to_raw());
                mutated_here = true;
            } else {
                prev_text = Some(cid);
            }
        } else {
            prev_text = None;
            normalize_recursive(dom, cid, depth + 1, dirty_parents, dirty_texts);
        }
    }
    if mutated_here {
        dirty_parents.push(parent_id.to_raw());
    }
}

pub(super) fn node_normalize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let (dirty_parents, dirty_texts) = with_dom_mut(scope, |dom| {
        let mut parents = Vec::new();
        let mut texts = Vec::new();
        normalize_recursive(dom, NodeId::from_raw(id), 0, &mut parents, &mut texts);
        (parents, texts)
    })
    .unwrap_or_default();
    if !dirty_parents.is_empty() {
        mark_children_and_maybe_style_dirty(scope, &dirty_parents, &[], &[]);
    }
    for tid in dirty_texts {
        mark_node_style_and_maybe_style_epoch_dirty(scope, tid);
    }
}

fn element_ns_of(dom: &Dom, id: u32) -> Option<&'static str> {
    let node = dom.get(NodeId::from_raw(id))?;
    match &node.data {
        NodeData::Element(el) => {
            if el.name.ns.as_deref() == Some(SVG_NS) {
                Some(SVG_NS)
            } else {
                Some(HTML_NS)
            }
        }
        NodeData::Document => Some(HTML_NS),
        _ => None,
    }
}

pub(super) fn node_lookup_namespace_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'lookupNamespaceURI' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    let prefix = if args.get(0).is_null_or_undefined() {
        None
    } else {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        if s.is_empty() { None } else { Some(s) }
    };
    if prefix.is_some() {
        rv.set_null();
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let ns = with_dom(scope, |dom| element_ns_of(dom, id)).flatten();
    match ns {
        Some(uri) => {
            if let Some(s) = v8_str(scope, uri) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

pub(super) fn node_lookup_prefix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'lookupPrefix' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    rv.set_null();
}

pub(super) fn node_is_default_namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'isDefaultNamespace' on 'Node': 1 argument required, but only 0 present.",
        );
        return;
    }
    let target = if args.get(0).is_null_or_undefined() {
        None
    } else {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        if s.is_empty() { None } else { Some(s) }
    };
    let ns = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| element_ns_of(dom, id)))
        .flatten();
    rv.set_bool(target.as_deref() == ns);
}
