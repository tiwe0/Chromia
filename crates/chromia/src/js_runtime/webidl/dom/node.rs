//! Native V8 implementation of WHATWG DOM §4.4 `Node` (`[Exposed=Window]`,
//! inherits `EventTarget`).
//!
//! All 18 Chrome constants (`ELEMENT_NODE..NOTATION_NODE` and
//! `DOCUMENT_POSITION_*`), 14 accessors, and 15 methods live natively on
//! `Node.prototype` with `v8::Signature` brand checks and zero JS shims.
//! Detached and owned `Attr` receivers (`InterfaceId::Attr`) delegate cleanly
//! to `attr::{is_attr, attr_node_name, read_attr_value, write_attr_value}`.

use super::arena_ops::{
    child_node_ids, is_connected, is_in_active_document, mark_children_and_maybe_style_dirty,
    mark_node_style_and_maybe_style_epoch_dirty, node_type, with_dom, with_dom_mut, with_dom_state,
};
use super::attr::{
    attr_node_name, clone_attr_state, copy_attr, is_attr, read_attr_value, write_attr_value,
};
use super::document::iframe_doc::resolve_owner_document;
use super::names::node_name;
use super::node_mutations::{
    clone_node, insert, notify_subtree_disconnected, parent_of, remove, replace,
};
use super::node_queries::{
    node_compare_document_position, node_contains, node_get_root_node, node_is_default_namespace,
    node_is_equal_node, node_is_same_node, node_lookup_namespace_uri, node_lookup_prefix,
    node_normalize,
};
use super::placement::{Call, NO_PARENT};
use super::spa_loader;
use super::wrapper::{emit_child_list_mo, get_or_create_document, try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::dom::node::{Node, NodeData};
use crate::js_runtime::webidl::builder::{InterfaceBuilder, get_prop, to_rust_string, v8_str};
use crate::js_runtime::webidl::collections::new_node_list;
use crate::js_runtime::webidl::observers::{
    DirectMutation, has_active_mutation_observers, notify_mutation_direct,
};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

/// Convert `[LegacyNullToEmptyString] DOMString` (`null` -> `""`).
pub(crate) fn legacy_null_to_empty_string(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<String> {
    if val.is_null() {
        Some(String::new())
    } else {
        to_rust_string(scope, val)
    }
}

/// Mutate a `Text` / `Comment` / `ProcessingInstruction` node's string payload
/// IN-PLACE in `DomState.dom` and emit a direct Rust `"characterData"` MO record.
pub(crate) fn set_char_data_in_place(
    scope: &mut v8::PinScope,
    target_obj: v8::Local<v8::Object>,
    node_id: u32,
    new_data: String,
) {
    let old_opt = with_dom_mut(scope, |dom| {
        let node = dom.get_mut(NodeId::from_raw(node_id))?;
        match &mut node.data {
            NodeData::Text(s)
            | NodeData::Comment(s)
            | NodeData::ProcessingInstruction { data: s, .. } => {
                Some(std::mem::replace(s, new_data))
            }
            _ => None,
        }
    })
    .flatten();
    if let Some(old_val) = old_opt {
        mark_node_style_and_maybe_style_epoch_dirty(scope, node_id);
        if has_active_mutation_observers(scope) {
            notify_mutation_direct(
                scope,
                DirectMutation {
                    record_type: "characterData",
                    target_node_id: node_id as i32,
                    target: target_obj.into(),
                    added_nodes: Vec::new(),
                    removed_nodes: Vec::new(),
                    previous_sibling: None,
                    next_sibling: None,
                    attribute_name: None,
                    attribute_namespace: None,
                    old_value: Some(old_val),
                },
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Node.prototype accessors
// ---------------------------------------------------------------------------

fn node_get_node_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if is_attr(scope, this.into()) {
        rv.set_uint32(2);
        return;
    }
    let nt = try_node_id(scope, this.into())
        .and_then(|id| with_dom(scope, |dom| node_type(dom, id)))
        .unwrap_or(0);
    rv.set_uint32(nt);
}

fn node_get_node_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if is_attr(scope, this.into()) {
        let name = attr_node_name(scope, this.into()).unwrap_or_default();
        if let Some(s) = v8_str(scope, &name) {
            rv.set(s.into());
        }
        return;
    }
    let name = try_node_id(scope, this.into())
        .and_then(|id| node_name(scope, id))
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn node_get_base_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let global = scope.get_current_context().global(scope);
    if let Some(loc_val) = get_prop(scope, global, "location")
        && let Ok(loc) = v8::Local::<v8::Object>::try_from(loc_val)
        && let Some(href_val) = get_prop(scope, loc, "href")
        && href_val.is_string()
    {
        rv.set(href_val);
        return;
    }
    let fallback = with_dom_state(scope, |ds| {
        ds.base_url
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| "about:blank".to_string())
    })
    .unwrap_or_else(|| "about:blank".to_string());
    if let Some(s) = v8_str(scope, &fallback) {
        rv.set(s.into());
    }
}

fn node_get_is_connected<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if is_attr(scope, this.into()) {
        rv.set_bool(false);
        return;
    }
    let conn = try_node_id(scope, this.into())
        .and_then(|id| with_dom(scope, |dom| is_connected(dom, id)))
        .unwrap_or(false);
    rv.set_bool(conn);
}

fn node_get_owner_document<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(id) = try_node_id(scope, this.into()) {
        match resolve_owner_document(scope, id) {
            Some(doc) => rv.set(doc.into()),
            None => rv.set_null(),
        }
        return;
    }
    if let Some(owner_el_id) =
        clone_attr_state(scope, this.into()).and_then(|rc| rc.borrow().owner_node_id)
    {
        match resolve_owner_document(scope, owner_el_id) {
            Some(doc) => rv.set(doc.into()),
            None => rv.set_null(),
        }
        return;
    }
    match get_or_create_document(scope) {
        Some(doc) => rv.set(doc.into()),
        None => rv.set_null(),
    }
}

fn node_get_parent_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let pid = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(id))
            .and_then(|n| n.parent)
            .map(NodeId::to_raw)
    })
    .flatten();
    match pid.and_then(|p| wrap_node(scope, p)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn node_get_parent_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        rv.set_null();
        return;
    };
    let pid = with_dom(scope, |dom| {
        let p = dom.get(NodeId::from_raw(id))?.parent?;
        if dom.get(p)?.is_element() {
            Some(p.to_raw())
        } else {
            None
        }
    })
    .flatten();
    match pid.and_then(|p| wrap_node(scope, p)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn node_get_child_nodes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ids = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| child_node_ids(dom, id)))
        .unwrap_or_default();
    let items: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|cid| wrap_node(scope, cid).map(Into::into))
        .collect();
    if let Some(nl) = new_node_list(scope, &items) {
        rv.set(nl.into());
    }
}

fn node_get_edge_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    mut rv: v8::ReturnValue,
    pick: impl FnOnce(&crate::dom::node::Node) -> Option<NodeId>,
) {
    let Some(id) = try_node_id(scope, this.into()) else {
        rv.set_null();
        return;
    };
    let target = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(id))
            .and_then(pick)
            .map(NodeId::to_raw)
    })
    .flatten();
    match target.and_then(|tid| wrap_node(scope, tid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn node_get_first_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    node_get_edge_sibling(scope, args.this(), rv, |n| n.first_child);
}

fn node_get_last_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    node_get_edge_sibling(scope, args.this(), rv, |n| n.last_child);
}

fn node_get_previous_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    node_get_edge_sibling(scope, args.this(), rv, |n| n.prev_sibling);
}

fn node_get_next_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    node_get_edge_sibling(scope, args.this(), rv, |n| n.next_sibling);
}

fn node_get_node_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if is_attr(scope, this.into()) {
        let v = read_attr_value(scope, this.into()).unwrap_or_default();
        if let Some(s) = v8_str(scope, &v) {
            rv.set(s.into());
        }
        return;
    }
    let Some(id) = try_node_id(scope, this.into()) else {
        rv.set_null();
        return;
    };
    let val = with_dom(scope, |dom| match &dom.get(NodeId::from_raw(id))?.data {
        NodeData::Text(s)
        | NodeData::Comment(s)
        | NodeData::ProcessingInstruction { data: s, .. } => Some(s.clone()),
        _ => None,
    })
    .flatten();
    match val {
        Some(s) => {
            if let Some(v) = v8_str(scope, &s) {
                rv.set(v.into());
            }
        }
        None => rv.set_null(),
    }
}

fn node_set_node_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(val) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    if is_attr(scope, this.into()) {
        write_attr_value(scope, this, val);
        return;
    }
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    set_char_data_in_place(scope, this, id, val);
}

fn node_get_text_content<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if is_attr(scope, this.into()) {
        let v = read_attr_value(scope, this.into()).unwrap_or_default();
        if let Some(s) = v8_str(scope, &v) {
            rv.set(s.into());
        }
        return;
    }
    let Some(id) = try_node_id(scope, this.into()) else {
        rv.set_null();
        return;
    };
    let text = with_dom(scope, |dom| {
        let nid = NodeId::from_raw(id);
        match &dom.get(nid)?.data {
            NodeData::Document | NodeData::DocumentType { .. } => None,
            NodeData::Text(s)
            | NodeData::Comment(s)
            | NodeData::ProcessingInstruction { data: s, .. } => Some(s.clone()),
            NodeData::Element(_) | NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => {
                Some(dom.text_content(nid))
            }
        }
    })
    .flatten();
    match text {
        Some(s) => {
            if let Some(v) = v8_str(scope, &s) {
                rv.set(v.into());
            }
        }
        None => rv.set_null(),
    }
}

fn node_set_text_content<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(val) = legacy_null_to_empty_string(scope, args.get(0)) else {
        return;
    };
    if is_attr(scope, this.into()) {
        write_attr_value(scope, this, val);
        return;
    }
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let nt = with_dom(scope, |dom| node_type(dom, id)).unwrap_or(0);
    match nt {
        3 | 7 | 8 => set_char_data_in_place(scope, this, id, val),
        1 | 11 => {
            let was_conn = with_dom(scope, |dom| is_in_active_document(dom, id)).unwrap_or(false);
            let (old_kids, new_tid) = with_dom_mut(scope, |dom| {
                let nid = NodeId::from_raw(id);
                let olds: Vec<u32> = dom.children(nid).into_iter().map(NodeId::to_raw).collect();
                for &cid in &olds {
                    dom.detach(NodeId::from_raw(cid));
                }
                let added = if !val.is_empty() {
                    let t = dom.create_text(val);
                    dom.append_child(nid, t);
                    Some(t.to_raw())
                } else {
                    None
                };
                (olds, added)
            })
            .unwrap_or_default();
            mark_children_and_maybe_style_dirty(scope, &[id], &old_kids, &[]);
            for &cid in &old_kids {
                notify_subtree_disconnected(scope, cid, was_conn);
            }
            emit_child_list_mo(scope, id, new_tid.as_slice(), &old_kids, None, None);
            spa_loader::script_changed(scope, id);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Node.prototype mutation & core methods
// ---------------------------------------------------------------------------

fn node_append_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let call = Call::node("appendChild");
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if call.has_args(scope, &args, 1)
        && let Some(node) = call.node_arg(scope, &args, 0)
        && insert(scope, this, node, None, call)
    {
        rv.set(args.get(0));
    }
}

fn node_insert_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let call = Call::node("insertBefore");
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if call.has_args(scope, &args, 2)
        && let Some(node) = call.node_arg(scope, &args, 0)
        && let Ok(next) = call.child_arg(scope, &args, 1)
        && insert(scope, this, node, next, call)
    {
        rv.set(args.get(0));
    }
}

fn node_remove_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let call = Call::node("removeChild");
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !call.has_args(scope, &args, 1) {
        return;
    }
    let Some(child) = call.node_arg(scope, &args, 0) else {
        return;
    };
    if parent_of(scope, child) != Some(this) {
        let can_have_children = with_dom(scope, |dom| {
            let node = dom.get(NodeId::from_raw(this));
            node.is_some_and(Node::can_have_children)
        });
        let reason = match can_have_children {
            Some(false) => NO_PARENT,
            _ => "The node to be removed is not a child of this node.",
        };
        call.throw(scope, "NotFoundError", reason);
        return;
    }
    remove(scope, child);
    rv.set(args.get(0));
}

fn node_replace_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let call = Call::node("replaceChild");
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !call.has_args(scope, &args, 2) {
        return;
    }
    let Some(node) = call.node_arg(scope, &args, 0) else {
        return;
    };
    let Some(old) = call.node_arg(scope, &args, 1) else {
        return;
    };
    if replace(scope, this, old, node, call) {
        rv.set(args.get(1));
    }
}

fn node_clone_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(copy) = copy_attr(scope, this.into()) {
        rv.set(copy.into());
        return;
    }
    let deep = args.length() >= 1 && args.get(0).boolean_value(scope);
    let Some(src_id) = try_node_id(scope, this.into()) else {
        return;
    };
    let host = with_dom(scope, |dom| dom.host_of(NodeId::from_raw(src_id)));
    if host.flatten().is_some() {
        let reason = "ShadowRoot nodes are not clonable.";
        Call::node("cloneNode").throw(scope, "NotSupportedError", reason);
        return;
    }
    if let Some(copy) = clone_node(scope, src_id, deep) {
        rv.set(copy.into());
    }
}

fn node_has_child_nodes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let has = try_node_id(scope, args.this().into())
        .and_then(|id| with_dom(scope, |dom| dom.get(NodeId::from_raw(id))?.first_child))
        .flatten()
        .is_some();
    rv.set_bool(has);
}

/// Install native `Node` (`EventTarget` subclass) into the current Window context.
pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Node)
        .inherit(InterfaceId::EventTarget)
        .constant_u32("ELEMENT_NODE", 1)
        .constant_u32("ATTRIBUTE_NODE", 2)
        .constant_u32("TEXT_NODE", 3)
        .constant_u32("CDATA_SECTION_NODE", 4)
        .constant_u32("ENTITY_REFERENCE_NODE", 5)
        .constant_u32("ENTITY_NODE", 6)
        .constant_u32("PROCESSING_INSTRUCTION_NODE", 7)
        .constant_u32("COMMENT_NODE", 8)
        .constant_u32("DOCUMENT_NODE", 9)
        .constant_u32("DOCUMENT_TYPE_NODE", 10)
        .constant_u32("DOCUMENT_FRAGMENT_NODE", 11)
        .constant_u32("NOTATION_NODE", 12)
        .constant_u32("DOCUMENT_POSITION_DISCONNECTED", 1)
        .constant_u32("DOCUMENT_POSITION_PRECEDING", 2)
        .constant_u32("DOCUMENT_POSITION_FOLLOWING", 4)
        .constant_u32("DOCUMENT_POSITION_CONTAINS", 8)
        .constant_u32("DOCUMENT_POSITION_CONTAINED_BY", 16)
        .constant_u32("DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC", 32)
        .getter("nodeType", node_get_node_type)
        .getter("nodeName", node_get_node_name)
        .getter("baseURI", node_get_base_uri)
        .getter("isConnected", node_get_is_connected)
        .getter("ownerDocument", node_get_owner_document)
        .getter("parentNode", node_get_parent_node)
        .getter("parentElement", node_get_parent_element)
        .getter("childNodes", node_get_child_nodes)
        .getter("firstChild", node_get_first_child)
        .getter("lastChild", node_get_last_child)
        .getter("previousSibling", node_get_previous_sibling)
        .getter("nextSibling", node_get_next_sibling)
        .getter_setter("nodeValue", node_get_node_value, node_set_node_value)
        .getter_setter("textContent", node_get_text_content, node_set_text_content)
        .method("appendChild", node_append_child, 1)
        .method("insertBefore", node_insert_before, 2)
        .method("removeChild", node_remove_child, 1)
        .method("replaceChild", node_replace_child, 2)
        .method("cloneNode", node_clone_node, 0)
        .method("hasChildNodes", node_has_child_nodes, 0)
        .method("getRootNode", node_get_root_node, 0)
        .method("contains", node_contains, 1)
        .method("compareDocumentPosition", node_compare_document_position, 1)
        .method("isSameNode", node_is_same_node, 1)
        .method("isEqualNode", node_is_equal_node, 1)
        .method("normalize", node_normalize, 0)
        .method("lookupPrefix", node_lookup_prefix, 1)
        .method("lookupNamespaceURI", node_lookup_namespace_uri, 1)
        .method("isDefaultNamespace", node_is_default_namespace, 1)
        .finish();
}
