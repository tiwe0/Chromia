//! Event-driven `<style>` stylesheet epoch invalidation helpers for DOM tree
//! mutations.
//!
//! Keeps [`crate::js_runtime::state::DomState::style_epoch`] untouched during
//! ordinary non-stylesheet DOM mutations (so `ensure_doc_rules` stays O(1) with
//! zero DOM walk) while bumping `style_epoch` whenever any `<style>` element or
//! descendant inside a `<style>` element is inserted, removed, moved, or edited.

use super::arena_ops::{subtree_contains_tag, with_dom_state_mut};
use crate::dom::node::NodeData;
use crate::dom::{Dom, NodeId};
use deno_core::v8;

/// Maximum ancestor walk depth for [`node_or_ancestor_is_style`].
const MAX_ANCESTOR_WALK: usize = 200_000;

/// Returns `true` iff `id` or any ancestor (stopping at `Document` or
/// `ShadowRoot`) is a `<style>` element.
pub(crate) fn node_or_ancestor_is_style(dom: &Dom, id: u32) -> bool {
    let mut cur = Some(NodeId::from_raw(id));
    let mut steps = 0usize;
    while let Some(nid) = cur {
        steps += 1;
        if steps > MAX_ANCESTOR_WALK {
            break;
        }
        let Some(node) = dom.get(nid) else {
            break;
        };
        if let Some(el) = node.as_element()
            && el.name.local.eq_ignore_ascii_case("style")
        {
            return true;
        }
        if matches!(node.data, NodeData::Document | NodeData::ShadowRoot { .. }) {
            break;
        }
        cur = node.parent;
    }
    false
}

/// Mark the Taffy layout engine dirty and, if any node in `parents` is inside
/// a `<style>` element OR any subtree in `removed`/`added` contains a `<style>`
/// element, also bump `DomState::style_epoch` in the same borrow.
pub(crate) fn mark_layout_and_maybe_style_dirty(
    scope: &v8::PinScope,
    parents: &[u32],
    removed: &[u32],
    added: &[u32],
) {
    let _ = with_dom_state_mut(scope, |ds| {
        ds.layout_engine.mark_dirty();
        let affects_style = parents
            .iter()
            .any(|&pid| node_or_ancestor_is_style(&ds.dom, pid))
            || removed
                .iter()
                .any(|&nid| subtree_contains_tag(&ds.dom, nid, "style"))
            || added
                .iter()
                .any(|&nid| subtree_contains_tag(&ds.dom, nid, "style"));
        if affects_style {
            ds.bump_style_epoch();
        }
    });
}

/// Convenience wrapper around [`mark_layout_and_maybe_style_dirty`] for node
/// moves/replacements that have a target `new_parent` and an optional previous
/// `old_parent`.
pub(crate) fn mark_move_dirty(
    scope: &v8::PinScope,
    new_parent: u32,
    old_parent: Option<u32>,
    removed: &[u32],
    added: &[u32],
) {
    let parents = [new_parent, old_parent.unwrap_or(new_parent)];
    let parent_slice = if old_parent.is_some() {
        &parents[..]
    } else {
        &parents[..1]
    };
    mark_layout_and_maybe_style_dirty(scope, parent_slice, removed, added);
}

/// Replace all direct children of `id` with a single optional `Text` node,
/// marking layout dirty and bumping `style_epoch` if any removed child subtree
/// contained `<style>` or `id` is/inside `<style>`.
pub(crate) fn replace_children_with_text(scope: &v8::PinScope, id: u32, text: String) {
    let _ = with_dom_state_mut(scope, |ds| {
        let nid = NodeId::from_raw(id);
        let mut affects_style = node_or_ancestor_is_style(&ds.dom, id);
        for child in ds.dom.children(nid) {
            if !affects_style && subtree_contains_tag(&ds.dom, child.to_raw(), "style") {
                affects_style = true;
            }
            ds.dom.detach(child);
        }
        if !text.is_empty() {
            let t = ds.dom.create_text(text);
            ds.dom.append_child(nid, t);
        }
        ds.layout_engine.mark_dirty();
        if affects_style {
            ds.bump_style_epoch();
        }
    });
}
