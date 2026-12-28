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
    is_in_active_document, mark_layout_dirty, subtree_contains_tag, with_dom, with_dom_mut,
};
use super::wrapper::{
    call_hook_ce_connected, call_hook_ce_disconnected, call_hook_ce_upgrade,
    call_hook_on_node_inserted, call_hook_register_appended_iframes, try_node_id, wrap_node,
};
use crate::dom::node::NodeData;
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error, to_rust_string};
use crate::js_runtime::webidl::observers::{
    has_active_mutation_observers, notify_mutation_direct, DirectMutation,
};
use deno_core::v8;

fn wrap_ids<'s>(scope: &mut v8::PinScope<'s, '_>, ids: &[u32]) -> Vec<v8::Local<'s, v8::Value>> {
    ids.iter()
        .filter_map(|&id| wrap_node(scope, id).map(Into::into))
        .collect()
}

fn wrap_opt<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    id: Option<u32>,
) -> Option<v8::Local<'s, v8::Value>> {
    id.and_then(|nid| wrap_node(scope, nid).map(Into::into))
}

fn emit_child_list_mo(
    scope: &mut v8::PinScope,
    target_id: u32,
    added_ids: &[u32],
    removed_ids: &[u32],
    prev_sib_id: Option<u32>,
    next_sib_id: Option<u32>,
) {
    if !has_active_mutation_observers(scope) {
        return;
    }
    if added_ids.is_empty() && removed_ids.is_empty() {
        return;
    }
    let Some(target) = wrap_node(scope, target_id) else {
        return;
    };
    let added_nodes = wrap_ids(scope, added_ids);
    let removed_nodes = wrap_ids(scope, removed_ids);
    let previous_sibling = wrap_opt(scope, prev_sib_id);
    let next_sibling = wrap_opt(scope, next_sib_id);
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

/// Fire post-insertion ecosystem hooks (custom element `connectedCallback`,
/// iframe `window[N]` registration, and dynamic `<script>` execution) for each
/// node ID in `inserted_ids` when connected to the document.
pub(crate) fn notify_subtree_inserted(
    scope: &mut v8::PinScope,
    inserted_ids: &[u32],
    sync_scripts: bool,
) {
    for &id in inserted_ids {
        let info = with_dom(scope, |dom| {
            let conn = is_in_active_document(dom, id);
            if !conn {
                return None;
            }
            let ces = collect_custom_elements(dom, id);
            let has_iframe = subtree_contains_tag(dom, id, "iframe");
            let has_script = subtree_contains_tag(dom, id, "script");
            Some((ces, has_iframe, has_script))
        })
        .flatten();
        let Some((ces, has_iframe, has_script)) = info else {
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
        if has_script {
            if let Some(obj) = wrap_node(scope, id) {
                call_hook_on_node_inserted(scope, obj.into(), sync_scripts);
            }
        }
    }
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
    let ces = with_dom(scope, |dom| collect_custom_elements(dom, removed_id)).unwrap_or_default();
    for ce_id in ces {
        if let Some(el) = wrap_node(scope, ce_id) {
            call_hook_ce_disconnected(scope, el.into());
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

fn is_valid_container_parent(scope: &v8::PinScope, parent_id: u32) -> bool {
    with_dom(scope, |dom| {
        matches!(
            dom.get(NodeId::from_raw(parent_id)).map(|n| &n.data),
            Some(
                NodeData::Element(_)
                    | NodeData::Document
                    | NodeData::DocumentFragment
                    | NodeData::ShadowRoot { .. }
            )
        )
    })
    .unwrap_or(false)
}

fn is_insertable_child(scope: &v8::PinScope, child_id: u32) -> bool {
    with_dom(scope, |dom| {
        !matches!(
            dom.get(NodeId::from_raw(child_id)).map(|n| &n.data),
            Some(NodeData::Document | NodeData::ShadowRoot { .. })
        )
    })
    .unwrap_or(false)
}

fn validate_parent_and_child(
    scope: &mut v8::PinScope,
    parent_id: u32,
    child_id: u32,
    method: &str,
) -> bool {
    if !is_valid_container_parent(scope, parent_id) {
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
    if !is_insertable_child(scope, child_id) {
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
        mark_layout_dirty(scope);

        emit_child_list_mo(scope, child_id, &[], &frag_kids, None, None);
        emit_child_list_mo(scope, parent_id, &frag_kids, &[], prev_sib, next_sib);
        notify_subtree_inserted(scope, &frag_kids, true);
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
        ))
    })
    .flatten();
    let (old_parent, old_prev, old_next, was_connected) =
        old_info.unwrap_or((None, None, None, false));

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
    mark_layout_dirty(scope);

    if let Some(old_pid) = old_parent {
        emit_child_list_mo(scope, old_pid, &[], &[child_id], old_prev, old_next);
    }
    emit_child_list_mo(scope, parent_id, &[child_id], &[], prev_sib, next_sib);

    let now_connected =
        with_dom(scope, |dom| is_in_active_document(dom, child_id)).unwrap_or(false);
    if was_connected && !now_connected {
        notify_subtree_disconnected(scope, child_id, true);
    } else if !was_connected && now_connected {
        notify_subtree_inserted(scope, &[child_id], true);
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
        ))
    })
    .flatten();

    let Some((prev_sib, next_sib, was_connected)) = check else {
        throw_dom_exception(
            scope,
            "Failed to execute 'removeChild' on 'Node': \
             The node to be removed is not a child of this node.",
            "NotFoundError",
        );
        return None;
    };

    let _ = with_dom_mut(scope, |dom| dom.detach(NodeId::from_raw(child_id)));
    mark_layout_dirty(scope);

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
        ))
    })
    .flatten();

    let Some((old_prev, old_next, old_connected)) = old_info else {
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
    mark_layout_dirty(scope);

    notify_subtree_disconnected(scope, old_id, old_connected);
    let new_was_connected = prev_parent_info.is_some_and(|(_, _, _, c)| c);
    if is_frag && !added_ids.is_empty() {
        emit_child_list_mo(scope, new_id, &[], &added_ids, None, None);
    } else if let Some((Some(old_new_pid), pprev, pnext, _)) = prev_parent_info {
        if old_new_pid != parent_id {
            emit_child_list_mo(scope, old_new_pid, &[], &[new_id], pprev, pnext);
        }
    }
    emit_child_list_mo(scope, parent_id, &added_ids, &[old_id], old_prev, ref_after);
    let parent_connected =
        with_dom(scope, |dom| is_in_active_document(dom, parent_id)).unwrap_or(false);
    if !is_frag && new_was_connected && !parent_connected {
        notify_subtree_disconnected(scope, new_id, true);
    } else if parent_connected && (is_frag || !new_was_connected) {
        notify_subtree_inserted(scope, &added_ids, true);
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
    let new_id = clone_node_in_dom(scope, src_id, deep)?;
    let obj = wrap_node(scope, new_id)?;
    let ces = with_dom(scope, |dom| collect_custom_elements(dom, new_id)).unwrap_or_default();
    for ce_id in ces {
        if let Some(el) = wrap_node(scope, ce_id) {
            call_hook_ce_upgrade(scope, el.into());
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
