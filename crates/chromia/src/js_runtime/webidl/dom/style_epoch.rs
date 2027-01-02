//! Event-driven `<style>` stylesheet epoch & granular layout invalidation
//! helpers for DOM tree mutations.
//!
//! Keeps [`crate::js_runtime::state::DomState::style_epoch`] untouched during
//! ordinary non-stylesheet DOM mutations (so `ensure_doc_rules` stays O(1) with
//! zero DOM walk) and routes localized non-`<style>` mutations to
//! `LayoutEngine::children_changed` / `text_changed` so persistent
//! Taffy subtrees are reused incrementally. Any mutation touching `<style>` or
//! a `ShadowRoot` escalates cleanly to full `LayoutEngine::mark_dirty`.

use super::arena_ops::{subtree_contains_tag, with_dom_state_mut};
use crate::dom::node::NodeData;
use crate::dom::{Dom, NodeId};
use crate::js_runtime::state::DomState;
use crate::layout::Gap;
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

/// Where a changed node is, as far as style and layout are concerned.
pub(crate) struct Place {
    /// The document that it is in, or was in at the last layout.
    pub(crate) document: NodeId,
    /// Whether it is a `<style>` or in one.
    in_style: bool,
}

impl Place {
    /// `None` if style and layout have nothing to do with the node `id`: it is not
    /// in a document, not even through the hosts of shadow trees, and there are no
    /// boxes from the time when it was in one. With those it may come back to its
    /// place before the next layout.
    pub(crate) fn of(state: &DomState, id: NodeId) -> Option<Self> {
        let (mut in_style, mut in_own_tree, mut has_boxes) = (false, true, false);
        let mut document = state.layout_engine.document();
        let mut id = id;
        for _ in 0..MAX_ANCESTOR_WALK {
            let node = state.dom.get(id)?;
            has_boxes |= state.layout_engine.meta_ref(id).is_some();
            let above = match &node.data {
                NodeData::Document => {
                    document = id;
                    break;
                }
                NodeData::ShadowRoot { host, .. } => {
                    in_own_tree = false;
                    Some(*host)
                }
                NodeData::Element(el) => {
                    in_style |= in_own_tree && el.name.local.eq_ignore_ascii_case("style");
                    node.parent
                }
                _ => node.parent,
            };
            match above {
                Some(above) => id = above,
                None if has_boxes => break,
                None => return None,
            }
        }
        Some(Self { document, in_style })
    }
}

/// Style and layout after the trees `gone` left the place `gap` and `came` took
/// theirs. `has_style` tells whether there is a `<style>` in them. Trees that
/// scripts build outside of a document concern neither of them.
pub(super) fn children_changed(
    state: &mut DomState,
    gap: Gap,
    gone: &[u32],
    came: &[u32],
    has_style: bool,
) {
    let Some(place) = Place::of(state, gap.parent) else {
        return;
    };
    if has_style || place.in_style {
        state.bump_style_epoch();
        state.layout_engine.mark_dirty();
    } else if is_shadow_root(&state.dom, gap.parent.to_raw()) {
        state.layout_engine.mark_dirty();
    } else {
        let [gone, came] = [gone, came].map(|ids| ids.iter().map(|&id| NodeId::from_raw(id)));
        (state.layout_engine).children_changed(&state.dom, gap, gone, came);
    }
}

/// Granular character-data dirty hook for a single `node_id` (in-place `Text`
/// mutation): bumps `style_epoch` + full `mark_dirty()` when inside `<style>`,
/// otherwise calls `LayoutEngine::text_changed`.
pub(crate) fn mark_node_style_and_maybe_style_epoch_dirty(scope: &v8::PinScope, node_id: u32) {
    let _ = with_dom_state_mut(scope, |ds| {
        let nid = NodeId::from_raw(node_id);
        let Some(place) = Place::of(ds, nid) else {
            return;
        };
        if place.in_style {
            ds.bump_style_epoch();
            ds.layout_engine.mark_dirty();
        } else {
            ds.layout_engine.text_changed(&ds.dom, nid);
        }
    });
}
