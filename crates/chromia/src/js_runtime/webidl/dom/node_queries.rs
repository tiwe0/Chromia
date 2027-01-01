//! Query, comparison, normalization, and namespace-lookup methods for native
//! `Node` (`getRootNode`, `contains`, `compareDocumentPosition`, `isSameNode`,
//! `isEqualNode`, `normalize`, `lookupPrefix`, `lookupNamespaceURI`,
//! `isDefaultNamespace`).

use super::arena_ops::{is_ancestor_or_self, mark_layout_dirty, with_dom, with_dom_mut};
use super::attr::{clone_attr_state, is_attr, read_attr_value};
use super::placement::Call;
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
        let same_name = {
            let (a, b) = (rc_a.borrow(), rc_b.borrow());
            a.name.is(b.name.ns.as_deref(), &b.name.local)
        };
        let val_a = read_attr_value(scope, this.into()).unwrap_or_default();
        let val_b = read_attr_value(scope, other).unwrap_or_default();
        rv.set_bool(same_name && val_a == val_b);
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

fn normalize_recursive(dom: &mut Dom, parent_id: NodeId, depth: usize) {
    if depth > 256 {
        return;
    }
    let kids = dom.children(parent_id);
    let mut prev_text: Option<NodeId> = None;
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
            } else if let Some(prev_id) = prev_text {
                if let Some(NodeData::Text(s)) = dom.get_mut(prev_id).map(|n| &mut n.data) {
                    s.push_str(&cur_text);
                }
                dom.detach(cid);
            } else {
                prev_text = Some(cid);
            }
        } else {
            prev_text = None;
            normalize_recursive(dom, cid, depth + 1);
        }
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
    let _ = with_dom_mut(scope, |dom| {
        normalize_recursive(dom, NodeId::from_raw(id), 0);
    });
    mark_layout_dirty(scope);
}

/// The argument of a method that looks for a namespace. `None` if reading it
/// threw, `Some(None)` if it is null or empty.
fn nullable_arg(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    call: Call,
) -> Option<Option<String>> {
    if !call.has_args(scope, args, 1) {
        return None;
    }
    if args.get(0).is_null_or_undefined() {
        return Some(None);
    }
    Some(to_rust_string(scope, args.get(0)).filter(|text| !text.is_empty()))
}

/// The namespace that names with `prefix` have at the node `this`.
fn namespace_at(
    scope: &v8::PinScope,
    this: v8::Local<v8::Object>,
    prefix: Option<&str>,
) -> Option<String> {
    let id = NodeId::from_raw(try_node_id(scope, this.into())?);
    with_dom(scope, |dom| {
        dom.namespace_of_prefix(id, prefix).map(str::to_string)
    })?
}

/// Set `rv` to `text` or null.
fn set_nullable(scope: &mut v8::PinScope, mut rv: v8::ReturnValue, text: Option<String>) {
    match text.and_then(|text| v8_str(scope, &text)) {
        Some(text) => rv.set(text.into()),
        None => rv.set_null(),
    }
}

pub(super) fn node_lookup_namespace_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    if let Some(prefix) = nullable_arg(scope, &args, Call::node("lookupNamespaceURI")) {
        let ns = namespace_at(scope, args.this(), prefix.as_deref());
        set_nullable(scope, rv, ns);
    }
}

pub(super) fn node_lookup_prefix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let Some(ns) = nullable_arg(scope, &args, Call::node("lookupPrefix")) else {
        return;
    };
    let id = try_node_id(scope, args.this().into());
    let prefix = ns.zip(id).and_then(|(ns, id)| {
        with_dom(scope, |dom| {
            let prefix = dom.prefix_of_namespace(NodeId::from_raw(id), &ns);
            prefix.map(str::to_string)
        })?
    });
    set_nullable(scope, rv, prefix);
}

pub(super) fn node_is_default_namespace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(ns) = nullable_arg(scope, &args, Call::node("isDefaultNamespace")) {
        rv.set_bool(ns == namespace_at(scope, args.this(), None));
    }
}
