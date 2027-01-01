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
/// - If any parent is inside `<style>` or any `removed`/`added` subtree
///   contains `<style>`, bumps `style_epoch` and forces full `mark_dirty()`.
/// - If `parents` is empty or includes a `ShadowRoot`, forces full
///   `mark_dirty()`.
/// - Otherwise queues `LayoutEngine::mark_children_dirty(parent)` for every
///   parent in `parents` (preserving the persistent Taffy tree).
pub(crate) fn mark_children_and_maybe_style_dirty(
    scope: &v8::PinScope,
    parents: &[u32],
    removed: &[u32],
    added: &[u32],
) {
    let _ = with_dom_state_mut(scope, |ds| {
        if mutation_affects_style(&ds.dom, parents, removed, added) {
            ds.bump_style_epoch();
            ds.layout_engine.mark_dirty();
            return;
        }
        if parents.is_empty() || parents.iter().any(|&pid| is_shadow_root(&ds.dom, pid)) {
            ds.layout_engine.mark_dirty();
            return;
        }
        for &pid in parents {
            ds.layout_engine.mark_children_dirty(NodeId::from_raw(pid));
        }
    });
}

/// Granular style/character-data dirty hook for a single `node_id` (e.g.
/// in-place `Text` mutation): bumps `style_epoch` + full `mark_dirty()` when
/// inside `<style>`, otherwise calls `LayoutEngine::mark_node_style_dirty`.
pub(crate) fn mark_node_style_and_maybe_style_epoch_dirty(scope: &v8::PinScope, node_id: u32) {
    let _ = with_dom_state_mut(scope, |ds| {
        if node_or_ancestor_is_style(&ds.dom, node_id) {
            ds.bump_style_epoch();
            ds.layout_engine.mark_dirty();
        } else {
            ds.layout_engine
                .mark_node_style_dirty(NodeId::from_raw(node_id));
        }
    });
}
