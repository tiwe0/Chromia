//! Event-driven `<style>` stylesheet epoch & granular layout invalidation
//! helpers for DOM tree mutations.
//!
//! Keeps [`crate::js_runtime::state::DomState::style_epoch`] untouched during
//! ordinary non-stylesheet DOM mutations (so `ensure_doc_rules` stays O(1) with
//! zero DOM walk) and routes localized non-`<style>` mutations to
//! `LayoutEngine::mark_children_dirty` / `mark_node_style_dirty` so persistent
//! Taffy subtrees are reused incrementally. Any mutation touching `<style>` or
//! a `ShadowRoot` escalates cleanly to full `LayoutEngine::mark_dirty`.

use super::arena_ops::{subtree_contains_tag, with_dom_state_mut};
use crate::dom::node::NodeData;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::state::root_document_id;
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

fn is_shadow_root(dom: &Dom, id: u32) -> bool {
    matches!(
        dom.get(NodeId::from_raw(id)).map(|n| &n.data),
        Some(NodeData::ShadowRoot { .. })
    )
}

fn mutation_affects_style(dom: &Dom, parents: &[u32], removed: &[u32], added: &[u32]) -> bool {
    parents
        .iter()
        .any(|&pid| node_or_ancestor_is_style(dom, pid))
        || removed
            .iter()
            .any(|&nid| subtree_contains_tag(dom, nid, "style"))
        || added
            .iter()
            .any(|&nid| subtree_contains_tag(dom, nid, "style"))
}

/// Mark the Taffy layout engine for a **full rebuild** and, if any node in
/// `parents` is inside a `<style>` element OR any subtree in `removed`/`added`
/// contains a `<style>` element, also bump `DomState::style_epoch`.
///
/// Use for whole-document / `ShadowRoot` / `document.write` / `iframe`
/// mutations that must not take the incremental path.
pub(crate) fn mark_layout_and_maybe_style_dirty(
    scope: &v8::PinScope,
    parents: &[u32],
    removed: &[u32],
    added: &[u32],
) {
    let _ = with_dom_state_mut(scope, |ds| {
        ds.layout_engine.mark_dirty();
        if mutation_affects_style(&ds.dom, parents, removed, added) {
            ds.bump_style_epoch();
        }
    });
}

/// Granular child-list mutation dirty hook:
/// - If `parents` is non-empty and NONE of them are connected to a `Document`
///   (e.g. off-DOM `DocumentFragment` / jQuery `buildFragment` mutations),
///   skips layout dirtying and `style_epoch` bumps completely so off-DOM work
///   never overflows `dirty_children` into a spurious `layout_full`.
/// - If any connected parent is inside `<style>` or any `removed`/`added`
///   subtree contains `<style>`, bumps `style_epoch` and forces full `mark_dirty()`.
/// - If `parents` is empty or includes a connected `ShadowRoot`, forces full
///   `mark_dirty()`.
/// - Otherwise queues `LayoutEngine::mark_children_dirty(parent)` for every
///   connected parent in `parents` (preserving the persistent Taffy tree).
pub(crate) fn mark_children_and_maybe_style_dirty(
    scope: &v8::PinScope,
    parents: &[u32],
    removed: &[u32],
    added: &[u32],
) {
    let _ = with_dom_state_mut(scope, |ds| {
        if parents.is_empty() {
            if mutation_affects_style(&ds.dom, parents, removed, added) {
                ds.bump_style_epoch();
            }
            ds.layout_engine.mark_dirty();
            return;
        }
        let connected: Vec<u32> = parents
            .iter()
            .copied()
            .filter(|&pid| root_document_id(&ds.dom, NodeId::from_raw(pid)).is_some())
            .collect();
        if connected.is_empty() {
            return;
        }
        if mutation_affects_style(&ds.dom, &connected, removed, added) {
            ds.bump_style_epoch();
            ds.layout_engine.mark_dirty();
            return;
        }
        if connected.iter().any(|&pid| is_shadow_root(&ds.dom, pid)) {
            ds.layout_engine.mark_dirty();
            return;
        }
        for pid in connected {
            ds.layout_engine.mark_children_dirty(NodeId::from_raw(pid));
        }
    });
}

/// Granular dirty hook for node moves/replacements that may detach a node from
/// `old_parent` before inserting under `new_parent`.
///
/// Marks `old_parent` **before** `new_parent` when `old_parent != Some(new_parent)`
/// so `LayoutEngine`'s incremental pass frees the moved node's old cache slots
/// first and builds it cleanly under `new_parent` without escalating.
pub(crate) fn mark_move_children_dirty(
    scope: &v8::PinScope,
    old_parent: Option<u32>,
    new_parent: u32,
    removed: &[u32],
    added: &[u32],
) {
    match old_parent {
        Some(op) if op != new_parent => {
            mark_children_and_maybe_style_dirty(scope, &[op, new_parent], removed, added);
        }
        _ => {
            mark_children_and_maybe_style_dirty(scope, &[new_parent], removed, added);
        }
    }
}

/// Granular style/character-data dirty hook for a single `node_id` (e.g.
/// in-place `Text` mutation): bumps `style_epoch` + full `mark_dirty()` when
/// inside `<style>`, otherwise calls `LayoutEngine::mark_node_style_dirty`.
pub(crate) fn mark_node_style_and_maybe_style_epoch_dirty(scope: &v8::PinScope, node_id: u32) {
    let _ = with_dom_state_mut(scope, |ds| {
        let nid = NodeId::from_raw(node_id);
        if root_document_id(&ds.dom, nid).is_none() {
            return;
        }
        if node_or_ancestor_is_style(&ds.dom, node_id) {
            ds.bump_style_epoch();
            ds.layout_engine.mark_dirty();
        } else {
            ds.layout_engine.mark_node_style_dirty(nid);
        }
    });
}

/// Replace all direct children of `id` with a single optional `Text` node,
/// marking `id`'s children dirty incrementally (or bumping `style_epoch` +
/// full `mark_dirty()` if any removed child subtree contained `<style>` or `id`
/// is/inside `<style>` or a `ShadowRoot`). Detached nodes skip layout dirtying.
pub(crate) fn replace_children_with_text(scope: &v8::PinScope, id: u32, text: String) {
    let _ = with_dom_state_mut(scope, |ds| {
        let nid = NodeId::from_raw(id);
        let connected = root_document_id(&ds.dom, nid).is_some();
        let mut affects_style = connected && node_or_ancestor_is_style(&ds.dom, id);
        for child in ds.dom.children(nid) {
            if connected && !affects_style && subtree_contains_tag(&ds.dom, child.to_raw(), "style")
            {
                affects_style = true;
            }
            ds.dom.detach(child);
        }
        if !text.is_empty() {
            let t = ds.dom.create_text(text);
            ds.dom.append_child(nid, t);
        }
        if !connected {
            return;
        }
        if affects_style {
            ds.bump_style_epoch();
            ds.layout_engine.mark_dirty();
        } else if is_shadow_root(&ds.dom, id) {
            ds.layout_engine.mark_dirty();
        } else {
            ds.layout_engine.mark_children_dirty(nid);
        }
    });
}
