//! Incremental attach/detach helpers for direct out-of-flow (`position: absolute`
//! or `position: fixed`) children whose containing block is a live ancestor above
//! their DOM parent (e.g., jQuery `computeStyleTests` / `reliableTrDimensions`
//! probes appended to `<html>` or static `<body>` and then removed).
//!
//! Soundness contract:
//! - On attach, the new OOF Taffy node is inserted into its containing block's
//!   Taffy children immediately before the direct child of that containing block
//!   that contains `parent_id`, matching [`LayoutEngine::build_node`]'s exact
//!   post-order child sequence and `static_position` for `top: auto`.
//! - On detach, every proper descendant of the removed OOF element must attach
//!   strictly within that OOF element's own subtree (no nested `position: fixed`
//!   escape); otherwise we return `false` to escalate cleanly to a full rebuild.

use taffy::TraversePartialTree;

use crate::dom::node::NodeId;
use crate::layout::engine::LayoutEngine;
use crate::layout::fast_hash::FastSet;

const MAX_OOF_ANCESTOR_WALK: usize = 10_000;
const MAX_OOF_DETACH_SUBTREE: usize = 512;

impl LayoutEngine {
    /// Attach a newly built direct out-of-flow child `new_tid` (whose DOM parent
    /// is `parent_id`) into its live ancestor containing block `attach_parent`
    /// (`attach_parent != parent_id`).
    ///
    /// Returns `false` to escalate cleanly to a full rebuild if the ancestor
    /// chain or anchor Taffy child cannot be matched cleanly.
    pub(super) fn attach_direct_oof_child(
        &mut self,
        parent_id: NodeId,
        attach_parent: NodeId,
        new_tid: taffy::NodeId,
    ) -> bool {
        if attach_parent == parent_id {
            return false;
        }
        let Some(ap_taffy) = self.meta_ref(attach_parent).map(|m| m.taffy_id) else {
            return false;
        };

        // Walk `dom_parent` upward from `parent_id` until reaching the direct
        // DOM child of `attach_parent` (`anchor_child`) that encloses `parent_id`.
        let mut ancestors_to_mark: Vec<NodeId> = Vec::with_capacity(8);
        let mut cur = parent_id;
        let mut anchor_taffy = None;
        for _ in 0..MAX_OOF_ANCESTOR_WALK {
            let Some(cm) = self.meta_ref(cur) else {
                return false;
            };
            ancestors_to_mark.push(cur);
            if cm.dom_parent == Some(attach_parent) {
                if cm.attach_parent != Some(attach_parent) {
                    return false;
                }
                anchor_taffy = Some(cm.taffy_id);
                break;
            }
            let Some(next) = cm.dom_parent else {
                return false;
            };
            cur = next;
        }
        let Some(anchor_tid) = anchor_taffy else {
            return false;
        };

        let mut ap_kids: Vec<taffy::NodeId> = self.tree.child_ids(ap_taffy).collect();
        let Some(pos) = ap_kids.iter().position(|&t| t == anchor_tid) else {
            return false;
        };
        ap_kids.insert(pos, new_tid);
        self.tree.set_children(ap_taffy, &ap_kids);

        if let Some(ap_meta) = self.meta_mut(attach_parent) {
            ap_meta.has_non_direct_taffy_children = true;
        }
        for anc in ancestors_to_mark {
            if let Some(am) = self.meta_mut(anc) {
                am.has_escaped_out_of_flow_descendant = true;
            }
        }
        true
    }

    /// Detach a removed (or newly `display: none`) direct DOM child `old_cid` of
    /// `parent_id` whose `attach_parent` is a live ancestor `ap != parent_id`,
    /// removing its Taffy node from `ap` and freeing its cached subtree.
    ///
    /// Returns `false` to escalate cleanly to a full rebuild if any proper
    /// descendant of `old_cid` attached outside `old_cid`'s subtree (e.g. a
    /// nested `position: fixed` descendant) or if the subtree exceeds the cap.
    pub(super) fn detach_direct_oof_child(&mut self, parent_id: NodeId, old_cid: NodeId) -> bool {
        let Some(om) = self.meta_ref(old_cid) else {
            return false;
        };
        if om.dom_parent != Some(parent_id) {
            return false;
        }
        let Some(ap) = om.attach_parent else {
            return false;
        };
        if ap == parent_id {
            return false;
        }
        let old_taffy = om.taffy_id;
        let Some(ap_taffy) = self.meta_ref(ap).map(|m| m.taffy_id) else {
            return false;
        };

        // Verify no proper descendant of `old_cid` escaped outside `old_cid`'s
        // subtree before mutating `ap`'s Taffy children or freeing metadata.
        let mut subtree_nodes: FastSet<u32> = FastSet::default();
        subtree_nodes.insert(old_cid.to_raw());
        let mut stack: Vec<NodeId> = om.direct_dom_children.clone();
        let mut visited = 1usize;
        while let Some(nid) = stack.pop() {
            visited += 1;
            if visited > MAX_OOF_DETACH_SUBTREE {
                return false;
            }
            let Some(dm) = self.meta_ref(nid) else {
                return false;
            };
            let Some(dap) = dm.attach_parent else {
                return false;
            };
            if !subtree_nodes.contains(&dap.to_raw()) {
                return false;
            }
            subtree_nodes.insert(nid.to_raw());
            stack.extend_from_slice(&dm.direct_dom_children);
        }

        let mut ap_kids: Vec<taffy::NodeId> = self.tree.child_ids(ap_taffy).collect();
        let prev_len = ap_kids.len();
        ap_kids.retain(|&t| t != old_taffy);
        if ap_kids.len() + 1 != prev_len {
            return false;
        }
        self.tree.set_children(ap_taffy, &ap_kids);
        self.free_cached_subtree(old_cid);
        true
    }

    pub(super) fn free_cached_subtree(&mut self, root_node: NodeId) {
        let mut stack = vec![root_node];
        let mut root_taffy = None;
        while let Some(nid) = stack.pop() {
            let raw = nid.to_raw() as usize;
            if let Some(meta) = self.node_meta.get_mut(raw).and_then(Option::take) {
                if root_taffy.is_none() {
                    root_taffy = Some(meta.taffy_id);
                }
                if raw < self.dom_to_taffy.len() {
                    self.dom_to_taffy[raw] = None;
                }
                self.fixed_subtree_nodes.remove(raw);
                let tidx = usize::from(meta.taffy_id);
                self.fixed_taffy_nodes.remove(tidx);
                if tidx < self.scroll_clip_axes.len() {
                    self.scroll_clip_axes[tidx] = 0;
                }
                stack.extend(meta.direct_dom_children);
            }
        }
        if let Some(tid) = root_taffy {
            self.tree.remove_subtree_slots(tid);
        }
    }
}
