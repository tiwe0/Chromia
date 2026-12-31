//! Tree mutation algorithms for native `Node` (`appendChild`, `insertBefore`,
//! `removeChild`, `replaceChild`, `cloneNode`, `normalize`) plus shared
//! `ParentNode` (`append`, `prepend`, `replaceChildren`) and `ChildNode`
//! (`before`, `after`, `replaceWith`, `remove`) helpers.
//!
//! All mutations:
//! - Unwrap non-`ShadowRoot` `DocumentFragment`s per WHATWG DOM §4.2.5
//! - Enforce cycle guards (`HierarchyRequestError`) and child checks (`NotFoundError`)
//! - Drop every `DomState` borrow BEFORE calling V8, MutationObserver, custom
//!   element callbacks, `<script>` execution, or iframe registration hooks.

use super::arena_ops::{
    child_node_ids, clone_node_in_dom, collect_custom_elements, is_ancestor_or_self,
    is_in_active_document, mark_children_and_maybe_style_dirty, mark_move_children_dirty,
    subtree_contains_tag, with_dom, with_dom_mut,
};
use super::custom_elements;
use super::document::iframe_doc::{
    has_active_loadable_tag, node_document_id, notify_iframe_tree_inserted, on_detached_from_doc,
    owner_doc_id, root_document_id, set_subtree_owner_doc,
};
use super::iframe_realm;
use super::spa_loader;
use super::wrapper::{emit_child_list_mo, try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, to_rust_string};
use deno_core::v8;

/// Fire post-insertion ecosystem hooks (custom element `connectedCallback`,
/// iframe `window[N]` registration, and dynamic `<script>` / `<link>` loading)
/// for each node ID in `inserted_ids` when connected to the active document,
/// plus nested-iframe registration for native iframe documents.
pub(crate) fn notify_subtree_inserted(
    scope: &mut v8::PinScope,
    inserted_ids: &[u32],
    sync_scripts: bool,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomNotifyInserted);
    for &id in inserted_ids {
        let info = with_dom(scope, |dom| {
            if !is_in_active_document(dom, id) {
                return None;
            }
            Some((
                collect_custom_elements(dom, id),
                subtree_contains_tag(dom, id, "iframe"),
                has_active_loadable_tag(dom, id),
            ))
        })
        .flatten();
        let Some((ces, has_iframe, has_loadable)) = info else {
            continue;
        };
        for ce_id in ces {
            if let Some(el) = wrap_node(scope, ce_id) {
                custom_elements::lifecycle::notify_connected(scope, el);
            }
        }
        if has_iframe && let Some(obj) = wrap_node(scope, id) {
            iframe_realm::register_appended_iframes(scope, obj);
        }
        if has_loadable && let Some(obj) = wrap_node(scope, id) {
            spa_loader::on_node_inserted(scope, obj.into(), sync_scripts);
        }
    }
    notify_iframe_tree_inserted(scope, inserted_ids);
}

/// Fire `disconnectedCallback` for any custom elements inside `removed_id`
/// when `removed_id` was previously connected to the document.
pub(crate) fn notify_subtree_disconnected(
    scope: &mut v8::PinScope,
    removed_id: u32,
    was_connected: bool,
) {
    if !was_connected {
        return;
    }
    iframe_realm::unregister_removed_iframes(scope, removed_id);
    let ces = with_dom(scope, |dom| collect_custom_elements(dom, removed_id)).unwrap_or_default();
    for ce_id in ces {
        if let Some(el) = wrap_node(scope, ce_id) {
            custom_elements::lifecycle::notify_disconnected(scope, el);
        }
    }
}

fn is_plain_document_fragment(scope: &v8::PinScope, id: u32) -> bool {
    with_dom(scope, |dom| {
        matches!(
            dom.get(NodeId::from_raw(id)).map(|n| &n.data),
            Some(NodeData::DocumentFragment)
        )
    })
    .unwrap_or(false)
}

fn require_arena_node_arg(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
    method: &str,
    param_idx: usize,
) -> Option<u32> {
    if let Some(id) = try_node_id(scope, val) {
        return Some(id);
    }
    throw_type_error(
        scope,
        &format!(
            "Failed to execute '{method}' on 'Node': parameter {param_idx} is not of type 'Node'."
        ),
    );
    None
}

fn validate_parent_and_child(
    scope: &mut v8::PinScope,
    parent_id: u32,
    child_id: u32,
    method: &str,
) -> bool {
    let (valid_parent, valid_child) = with_dom(scope, |dom| {
        let p = matches!(
            dom.get(NodeId::from_raw(parent_id)).map(|n| &n.data),
            Some(
                NodeData::Element(_)
                    | NodeData::Document
                    | NodeData::DocumentFragment
                    | NodeData::ShadowRoot { .. }
            )
        );
        let c = !matches!(
            dom.get(NodeId::from_raw(child_id)).map(|n| &n.data),
            Some(NodeData::Document | NodeData::ShadowRoot { .. })
        );
        (p, c)
    })
    .unwrap_or((false, false));
    if !valid_parent {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method}' on 'Node': \
                 This node type does not support this method."
            ),
            "HierarchyRequestError",
        );
        return false;
    }
    if !valid_child {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method}' on 'Node': \
                 Nodes of this type may not be inserted."
            ),
            "HierarchyRequestError",
        );
        return false;
    }
    true
}

/// Compute WHATWG DOM §4.2.6 viable next sibling: first sibling at or after
/// `start_id` not present in `exclude_ids`.
fn viable_next_sibling(
    scope: &v8::PinScope,
    start_id: Option<u32>,
    exclude_ids: &[u32],
) -> Option<u32> {
    let mut cur = start_id?;
    with_dom(scope, |dom| {
        for _ in 0..100_000 {
            if !exclude_ids.contains(&cur) {
                return Some(cur);
            }
            cur = dom.get(NodeId::from_raw(cur))?.next_sibling?.to_raw();
        }
        None
    })
    .flatten()
}

/// Shared WHATWG DOM `insertBefore` / `appendChild` algorithm.
///
/// If `ref_node_val` is `None` or JS `null`/`undefined`, appends to `parent_id`.
/// Returns `Some(new_child_val)` on success, `None` if an exception was thrown.
pub(crate) fn insert_node_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_id: u32,
    new_child_val: v8::Local<'s, v8::Value>,
    ref_node_val: Option<v8::Local<'s, v8::Value>>,
    method: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomTreeMut);
    let child_id = require_arena_node_arg(scope, new_child_val, method, 1)?;
    if !validate_parent_and_child(scope, parent_id, child_id, method) {
        return None;
    }

    let ref_id = match ref_node_val {
        Some(rv) if !rv.is_null_or_undefined() => {
            let rid = require_arena_node_arg(scope, rv, method, 2)?;
            let is_child = with_dom(scope, |dom| {
                dom.get(NodeId::from_raw(rid)).and_then(|n| n.parent)
                    == Some(NodeId::from_raw(parent_id))
            })
            .unwrap_or(false);
            if !is_child {
                throw_dom_exception(
                    scope,
                    &format!(
                        "Failed to execute '{method}' on 'Node': \
                         The node before which the new node is to be inserted is not a child of this node."
                    ),
                    "NotFoundError",
                );
                return None;
            }
            Some(rid)
        }
        _ => None,
    };

    if is_plain_document_fragment(scope, child_id) {
        let frag_kids = with_dom(scope, |dom| child_node_ids(dom, child_id)).unwrap_or_default();
        if frag_kids.is_empty() {
            return Some(new_child_val);
        }
        let has_cycle = with_dom(scope, |dom| {
            frag_kids
                .iter()
                .any(|&kid| is_ancestor_or_self(dom, kid, parent_id))
        })
        .unwrap_or(false);
        if has_cycle {
            throw_dom_exception(
                scope,
                &format!(
                    "Failed to execute '{method}' on 'Node': \
                     The new child element contains the parent."
                ),
                "HierarchyRequestError",
            );
            return None;
        }

        let (prev_sib, next_sib) = with_dom_mut(scope, |dom| {
            let pid = NodeId::from_raw(parent_id);
            let prev = match ref_id {
                Some(rid) => dom
                    .get(NodeId::from_raw(rid))
                    .and_then(|n| n.prev_sibling)
                    .map(NodeId::to_raw),
                None => dom.get(pid).and_then(|n| n.last_child).map(NodeId::to_raw),
            };
            for &kid in &frag_kids {
                match ref_id {
                    Some(rid) => {
                        dom.insert_before(pid, NodeId::from_raw(kid), NodeId::from_raw(rid))
                    }
                    None => dom.append_child(pid, NodeId::from_raw(kid)),
                }
            }
            (prev, ref_id)
        })
        .unwrap_or((None, ref_id));
        if let Some(target_doc) = node_document_id(scope, parent_id) {
            for &kid in &frag_kids {
                set_subtree_owner_doc(scope, kid, target_doc);
            }
        }
        mark_children_and_maybe_style_dirty(scope, &[parent_id], &[], &frag_kids);

        emit_child_list_mo(scope, child_id, &[], &frag_kids, None, None);
        emit_child_list_mo(scope, parent_id, &frag_kids, &[], prev_sib, next_sib);
        notify_subtree_inserted(scope, &frag_kids, false);
        return Some(new_child_val);
    }

    // Single node insertion
    let has_cycle =
        with_dom(scope, |dom| is_ancestor_or_self(dom, child_id, parent_id)).unwrap_or(false);
    if has_cycle {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute '{method}' on 'Node': The new child element contains the parent."
            ),
            "HierarchyRequestError",
        );
        return None;
    }

    if ref_id == Some(child_id) {
        return Some(new_child_val);
    }

    let old_info = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(child_id))?;
        Some((
            node.parent.map(NodeId::to_raw),
            node.prev_sibling.map(NodeId::to_raw),
            node.next_sibling.map(NodeId::to_raw),
            is_in_active_document(dom, child_id),
            root_document_id(dom, child_id),
        ))
    })
    .flatten();
    let (old_parent, old_prev, old_next, was_connected, old_doc) =
        old_info.unwrap_or((None, None, None, false, None));

    let (prev_sib, next_sib) = with_dom_mut(scope, |dom| {
        let pid = NodeId::from_raw(parent_id);
        let cid = NodeId::from_raw(child_id);
        dom.detach(cid);
        let prev = match ref_id {
            Some(rid) => dom
                .get(NodeId::from_raw(rid))
                .and_then(|n| n.prev_sibling)
                .map(NodeId::to_raw),
            None => dom.get(pid).and_then(|n| n.last_child).map(NodeId::to_raw),
        };
        match ref_id {
            Some(rid) => dom.insert_before(pid, cid, NodeId::from_raw(rid)),
            None => dom.append_child(pid, cid),
        }
        (prev, ref_id)
    })
    .unwrap_or((None, ref_id));
    let target_doc = node_document_id(scope, parent_id);
    if let Some(pd) = old_doc
        && pd != NodeId::DOCUMENT.to_raw()
        && Some(pd) != target_doc
    {
        iframe_realm::unregister_nested_iframes(scope, pd, child_id);
    }
    if let Some(td) = target_doc {
        set_subtree_owner_doc(scope, child_id, td);
    }
    mark_move_children_dirty(scope, old_parent, parent_id, &[], &[child_id]);

    if let Some(old_pid) = old_parent {
        emit_child_list_mo(scope, old_pid, &[], &[child_id], old_prev, old_next);
    }
    emit_child_list_mo(scope, parent_id, &[child_id], &[], prev_sib, next_sib);

    let now_connected =
        with_dom(scope, |dom| is_in_active_document(dom, child_id)).unwrap_or(false);
    if was_connected && !now_connected {
        notify_subtree_disconnected(scope, child_id, true);
    } else if !was_connected && now_connected {
        notify_subtree_inserted(scope, &[child_id], false);
    }
    if !now_connected {
        notify_iframe_tree_inserted(scope, &[child_id]);
    }
    Some(new_child_val)
}

/// Shared WHATWG DOM `removeChild` algorithm.
pub(crate) fn remove_child_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_id: u32,
    child_val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let child_id = require_arena_node_arg(scope, child_val, "removeChild", 1)?;

    let check = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(child_id))?;
        if node.parent != Some(NodeId::from_raw(parent_id)) {
            return None;
        }
        Some((
            node.prev_sibling.map(NodeId::to_raw),
            node.next_sibling.map(NodeId::to_raw),
            is_in_active_document(dom, child_id),
            root_document_id(dom, child_id),
        ))
    })
    .flatten();

    let Some((prev_sib, next_sib, was_connected, prev_doc)) = check else {
        throw_dom_exception(
            scope,
            "Failed to execute 'removeChild' on 'Node': \
             The node to be removed is not a child of this node.",
            "NotFoundError",
        );
        return None;
    };

    let _ = with_dom_mut(scope, |dom| dom.detach(NodeId::from_raw(child_id)));
    on_detached_from_doc(scope, child_id, prev_doc);
    mark_children_and_maybe_style_dirty(scope, &[parent_id], &[child_id], &[]);

    notify_subtree_disconnected(scope, child_id, was_connected);
    emit_child_list_mo(scope, parent_id, &[], &[child_id], prev_sib, next_sib);
    Some(child_val)
}

/// Shared WHATWG DOM `replaceChild` algorithm (including `DocumentFragment` unwrapping).
pub(crate) fn replace_child_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_id: u32,
    new_child_val: v8::Local<'s, v8::Value>,
    old_child_val: v8::Local<'s, v8::Value>,
) -> Option<v8::Local<'s, v8::Value>> {
    let new_id = require_arena_node_arg(scope, new_child_val, "replaceChild", 1)?;
    let old_id = require_arena_node_arg(scope, old_child_val, "replaceChild", 2)?;
    if !validate_parent_and_child(scope, parent_id, new_id, "replaceChild") {
        return None;
    }

    let old_info = with_dom(scope, |dom| {
        let node = dom.get(NodeId::from_raw(old_id))?;
        if node.parent != Some(NodeId::from_raw(parent_id)) {
            return None;
        }
        Some((
            node.prev_sibling.map(NodeId::to_raw),
            node.next_sibling.map(NodeId::to_raw),
            is_in_active_document(dom, old_id),
            root_document_id(dom, old_id),
        ))
    })
    .flatten();

    let Some((old_prev, old_next, old_connected, old_prev_doc)) = old_info else {
        throw_dom_exception(
            scope,
            "Failed to execute 'replaceChild' on 'Node': \
             The node to be replaced is not a child of this node.",
            "NotFoundError",
        );
        return None;
    };

    if new_id == old_id {
        return Some(old_child_val);
    }

    let is_frag = is_plain_document_fragment(scope, new_id);
    let added_ids: Vec<u32> = if is_frag {
        with_dom(scope, |dom| child_node_ids(dom, new_id)).unwrap_or_default()
    } else {
        vec![new_id]
    };

    let has_cycle = with_dom(scope, |dom| {
        added_ids
            .iter()
            .any(|&aid| is_ancestor_or_self(dom, aid, parent_id))
    })
    .unwrap_or(false);
    if has_cycle {
        throw_dom_exception(
            scope,
            "Failed to execute 'replaceChild' on 'Node': \
             The new child element contains the parent.",
            "HierarchyRequestError",
        );
        return None;
    }

    let prev_parent_info = if !is_frag {
        with_dom(scope, |dom| {
            let n = dom.get(NodeId::from_raw(new_id))?;
            Some((
                n.parent.map(NodeId::to_raw),
                n.prev_sibling.map(NodeId::to_raw),
                n.next_sibling.map(NodeId::to_raw),
                is_in_active_document(dom, new_id),
            ))
        })
        .flatten()
    } else {
        None
    };

    // If `new_id` was the immediate sibling of `old_id`, adjust `ref_after` so
    // we don't reference a detached node.
    let mut ref_after = old_next;
    if ref_after == Some(new_id) {
        ref_after = with_dom(scope, |dom| {
            dom.get(NodeId::from_raw(new_id))
                .and_then(|n| n.next_sibling)
                .map(NodeId::to_raw)
        })
        .flatten();
    }

    let _ = with_dom_mut(scope, |dom| {
        let pid = NodeId::from_raw(parent_id);
        dom.detach(NodeId::from_raw(old_id));
        for &aid in &added_ids {
            dom.detach(NodeId::from_raw(aid));
            match ref_after {
                Some(rid) => dom.insert_before(pid, NodeId::from_raw(aid), NodeId::from_raw(rid)),
                None => dom.append_child(pid, NodeId::from_raw(aid)),
            }
        }
    });
    on_detached_from_doc(scope, old_id, old_prev_doc);
    if let Some(target_doc) = node_document_id(scope, parent_id) {
        for &aid in &added_ids {
            set_subtree_owner_doc(scope, aid, target_doc);
        }
    }
    let old_new_pid = prev_parent_info.and_then(|(p, _, _, _)| p);
    mark_move_children_dirty(scope, old_new_pid, parent_id, &[old_id], &added_ids);

    notify_subtree_disconnected(scope, old_id, old_connected);
    let new_was_connected = prev_parent_info.is_some_and(|(_, _, _, c)| c);
    if is_frag && !added_ids.is_empty() {
        emit_child_list_mo(scope, new_id, &[], &added_ids, None, None);
    } else if let Some((Some(old_new_pid), pprev, pnext, _)) = prev_parent_info
        && old_new_pid != parent_id
    {
        emit_child_list_mo(scope, old_new_pid, &[], &[new_id], pprev, pnext);
    }
    emit_child_list_mo(scope, parent_id, &added_ids, &[old_id], old_prev, ref_after);
    let parent_connected =
        with_dom(scope, |dom| is_in_active_document(dom, parent_id)).unwrap_or(false);
    if !is_frag && new_was_connected && !parent_connected {
        notify_subtree_disconnected(scope, new_id, true);
    } else if parent_connected && (is_frag || !new_was_connected) {
        notify_subtree_inserted(scope, &added_ids, false);
    }
    if !parent_connected {
        notify_iframe_tree_inserted(scope, &added_ids);
    }
    Some(old_child_val)
}

/// Clone `src_id` (shallow or deep, incl. recursive `<template>.content`) and
/// wrap the cloned node in its native V8 prototype (upgrading custom elements).
pub(crate) fn clone_node_for<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    src_id: u32,
    deep: bool,
) -> Option<v8::Local<'s, v8::Object>> {
    let is_shadow = with_dom(scope, |dom| {
        matches!(
            dom.get(NodeId::from_raw(src_id)).map(|n| &n.data),
            Some(NodeData::ShadowRoot { .. })
        )
    })
    .unwrap_or(false);
    if is_shadow {
        throw_dom_exception(
            scope,
            "Failed to execute 'cloneNode' on 'Node': ShadowRoot nodes are not clonable.",
            "NotSupportedError",
        );
        return None;
    }
    let src_owner = owner_doc_id(scope, src_id);
    let new_id = clone_node_in_dom(scope, src_id, deep)?;
    if let Some(owner_id) = src_owner {
        set_subtree_owner_doc(scope, new_id, owner_id);
    }
    super::html_elements::mark_cloned_scripts_force_async(scope, new_id);
    let obj = wrap_node(scope, new_id)?;
    let ces = with_dom(scope, |dom| collect_custom_elements(dom, new_id)).unwrap_or_default();
    for ce_id in ces {
        if let Some(el) = wrap_node(scope, ce_id) {
            custom_elements::lifecycle::upgrade_element(scope, el);
        }
    }
    Some(obj)
}

// ---------------------------------------------------------------------------
// Shared `ParentNode` & `ChildNode` mixin helpers (Element, Fragment, CharacterData, DocumentType)
// ---------------------------------------------------------------------------

/// Convert variadic `(Node | DOMString)...` arguments starting at `start_idx`
/// into a `Vec` of `Node` JS values (creating native `Text` nodes for strings).
pub(crate) fn convert_nodes_or_strings<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    start_idx: i32,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    let mut out = Vec::with_capacity((args.length() - start_idx).max(0) as usize);
    for i in start_idx..args.length() {
        let val = args.get(i);
        if try_node_id(scope, val).is_some() {
            out.push(val);
        } else {
            let s = to_rust_string(scope, val)?;
            let tid = with_dom_mut(scope, |dom| dom.create_text(s).to_raw())?;
            if let Some(txt) = wrap_node(scope, tid) {
                out.push(txt.into());
            }
        }
    }
    Some(out)
}

/// `ParentNode.prototype.append(...nodes)`
pub(crate) fn parent_node_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_id: u32,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(nodes) = convert_nodes_or_strings(scope, args, 0) else {
        return;
    };
    for node in nodes {
        if insert_node_before(scope, parent_id, node, None, "append").is_none() {
            return;
        }
    }
}

/// `ParentNode.prototype.prepend(...nodes)`
pub(crate) fn parent_node_prepend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_id: u32,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(nodes) = convert_nodes_or_strings(scope, args, 0) else {
        return;
    };
    let exclude: Vec<u32> = nodes
        .iter()
        .filter_map(|v| try_node_id(scope, *v))
        .collect();
    let first_child = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(parent_id))
            .and_then(|n| n.first_child)
            .map(NodeId::to_raw)
    })
    .flatten();
    let ref_id = viable_next_sibling(scope, first_child, &exclude);
    let ref_val = ref_id.and_then(|fid| wrap_node(scope, fid).map(Into::into));
    for node in nodes {
        if insert_node_before(scope, parent_id, node, ref_val, "prepend").is_none() {
            return;
        }
    }
}

/// `ParentNode.prototype.replaceChildren(...nodes)`
pub(crate) fn parent_node_replace_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_id: u32,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(nodes) = convert_nodes_or_strings(scope, args, 0) else {
        return;
    };
    let old_kids = with_dom(scope, |dom| child_node_ids(dom, parent_id)).unwrap_or_default();
    for kid in old_kids {
        if let Some(kobj) = wrap_node(scope, kid) {
            let _ = remove_child_node(scope, parent_id, kobj.into());
        }
    }
    for node in nodes {
        if insert_node_before(scope, parent_id, node, None, "replaceChildren").is_none() {
            return;
        }
    }
}

/// `ChildNode.prototype.before(...nodes)`
pub(crate) fn child_node_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _child_obj: v8::Local<'s, v8::Object>,
    child_id: u32,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some(parent_id) = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(child_id))
            .and_then(|n| n.parent)
            .map(NodeId::to_raw)
    })
    .flatten() else {
        return;
    };
    let Some(nodes) = convert_nodes_or_strings(scope, args, 0) else {
        return;
    };
    let exclude: Vec<u32> = nodes
        .iter()
        .filter_map(|v| try_node_id(scope, *v))
        .collect();
    let ref_id = viable_next_sibling(scope, Some(child_id), &exclude);
    let ref_val = ref_id.and_then(|nid| wrap_node(scope, nid).map(Into::into));
    for node in nodes {
        if insert_node_before(scope, parent_id, node, ref_val, "before").is_none() {
            return;
        }
    }
}

/// `ChildNode.prototype.after(...nodes)`
pub(crate) fn child_node_after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    child_id: u32,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some((parent_id, next_sib)) = with_dom(scope, |dom| {
        let n = dom.get(NodeId::from_raw(child_id))?;
        let pid = n.parent?.to_raw();
        Some((pid, n.next_sibling.map(NodeId::to_raw)))
    })
    .flatten() else {
        return;
    };
    let Some(nodes) = convert_nodes_or_strings(scope, args, 0) else {
        return;
    };
    let exclude: Vec<u32> = nodes
        .iter()
        .filter_map(|v| try_node_id(scope, *v))
        .collect();
    let ref_id = viable_next_sibling(scope, next_sib, &exclude);
    let ref_val = ref_id.and_then(|nid| wrap_node(scope, nid).map(Into::into));
    for node in nodes {
        if insert_node_before(scope, parent_id, node, ref_val, "after").is_none() {
            return;
        }
    }
}

/// `ChildNode.prototype.replaceWith(...nodes)`
pub(crate) fn child_node_replace_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    child_obj: v8::Local<'s, v8::Object>,
    child_id: u32,
    args: &v8::FunctionCallbackArguments<'s>,
) {
    let Some((parent_id, next_sib)) = with_dom(scope, |dom| {
        let n = dom.get(NodeId::from_raw(child_id))?;
        let pid = n.parent?.to_raw();
        Some((pid, n.next_sibling.map(NodeId::to_raw)))
    })
    .flatten() else {
        return;
    };
    let Some(nodes) = convert_nodes_or_strings(scope, args, 0) else {
        return;
    };
    let mut exclude: Vec<u32> = nodes
        .iter()
        .filter_map(|v| try_node_id(scope, *v))
        .collect();
    exclude.push(child_id);
    let ref_id = viable_next_sibling(scope, next_sib, &exclude);
    let ref_val = ref_id.and_then(|nid| wrap_node(scope, nid).map(Into::into));
    let _ = remove_child_node(scope, parent_id, child_obj.into());
    for node in nodes {
        if insert_node_before(scope, parent_id, node, ref_val, "replaceWith").is_none() {
            return;
        }
    }
}

/// `ChildNode.prototype.remove()`
pub(crate) fn child_node_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    child_obj: v8::Local<'s, v8::Object>,
    child_id: u32,
) {
    let Some(parent_id) = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(child_id))
            .and_then(|n| n.parent)
            .map(NodeId::to_raw)
    })
    .flatten() else {
        return;
    };
    let _ = remove_child_node(scope, parent_id, child_obj.into());
}
