//! Dirty-subtree incremental restyle and child-list diffing for
//! [`crate::layout::LayoutEngine`].
//!
//! Soundness contract: any mutation that could affect `:has(...)` anchors,
//! containing-block chains (`Static <-> Positioned`), out-of-flow attachments
//! escaping a dirty parent, non-leaf ancestor masks / parent child-rule
//! candidates, or ancestor structural/sibling pseudo-classes escalates cleanly
//! (`return false`) so [`LayoutEngine::compute_for_root_with_index`] falls back
//! to a full rebuild with zero partial state corruption.

use crate::css_values::types::display::Position;
use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::layout::bloom::AncestorMask;
use crate::layout::engine::LayoutEngine;
use crate::layout::engine_subtree::{
    CachedNodeMeta, IncPassCtx, SubtreeParentAnchor, is_html_or_body, is_positioned,
    text_taffy_style,
};
use crate::layout::fast_hash::FastSet;
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::{CompiledLayoutRuleIndex, TreeResolveInput};
use crate::layout::rules::is_non_rendered_tag;

struct IncStageState {
    rebuilt_nodes: FastSet<u32>,
    handled_style: FastSet<u32>,
    style_targets: Vec<NodeId>,
    style_set: FastSet<u32>,
}

enum RestyleOutcome {
    Updated,
    BecameHidden,
    Escalate,
}

impl LayoutEngine {
    /// Attempt to apply localized `dirty_style` and `dirty_children` mutations
    /// directly onto the persistent `BudgetedLayoutTree` + `node_meta` cache.
    ///
    /// Returns `true` iff all dirty updates were applied soundly in place
    /// (caller runs `compute_layout_incremental`), or `false` to escalate to a
    /// clean full rebuild.
    pub(crate) fn apply_incremental_updates(
        &mut self,
        dom: &Dom,
        root_doc: NodeId,
        ctx: &ResolveContext,
        rule_index: &CompiledLayoutRuleIndex,
        quirks_mode: bool,
    ) -> bool {
        let flags = rule_index.invalidation_flags();
        if flags.has_unscoped_has_rule {
            return false;
        }
        let pass = IncPassCtx {
            dom,
            root_doc,
            ctx,
            rule_index,
            quirks_mode,
            flags,
        };

        let dirty_style = std::mem::take(&mut self.dirty_style);
        let dirty_children = std::mem::take(&mut self.dirty_children);

        let mut pending_children: Vec<NodeId> = Vec::with_capacity(dirty_children.len());
        let mut pending_children_set: FastSet<u32> = FastSet::default();
        for pid in dirty_children {
            if pid == root_doc {
                return false;
            }
            if pending_children_set.insert(pid.to_raw()) {
                pending_children.push(pid);
            }
        }

        let mut state = IncStageState {
            rebuilt_nodes: FastSet::default(),
            handled_style: FastSet::default(),
            style_targets: Vec::with_capacity(dirty_style.len()),
            style_set: FastSet::default(),
        };

        // Stage 1: Classify `dirty_style` nodes — check `:has(...)` safety and
        // promote hidden (`display: none`) nodes whose DOM parent is live into
        // `pending_children` in case they just became visible.
        for nid in dirty_style {
            if nid == root_doc {
                return false;
            }
            let Some(node) = dom.get(nid) else {
                continue;
            };
            if let Some(meta) = self.meta_ref(nid) {
                if flags.may_affect_has_rule(meta.ancestor_mask.union(meta.self_mask)) {
                    return false;
                }
                if state.style_set.insert(nid.to_raw()) {
                    state.style_targets.push(nid);
                }
            } else {
                if flags.has_any_has_rules() && self.nearest_live_ancestor_hits_has(&pass, nid) {
                    return false;
                }
                if let Some(dp) = node.parent {
                    if self.meta_ref(dp).is_some() {
                        if dp == root_doc {
                            return false;
                        }
                        if pending_children_set.insert(dp.to_raw()) {
                            pending_children.push(dp);
                        }
                    } else if flags.has_empty_pseudo
                        && matches!(node.data, NodeData::Text(_))
                        && dom
                            .get(dp)
                            .and_then(|p| p.parent)
                            .is_some_and(|gp| self.meta_ref(gp).is_some())
                    {
                        return false;
                    }
                }
            }
        }

        // Stage 2: Process all localized child-list updates (`dirty_children`).
        let initial_style_set = state.style_set.clone();
        for pid in pending_children {
            if state.rebuilt_nodes.contains(&pid.to_raw()) {
                continue;
            }
            if !self.apply_dirty_children_one(&pass, pid, &initial_style_set, &mut state) {
                return false;
            }
        }

        // Stage 3: Process remaining localized style/text updates.
        let mut s_idx = 0;
        while s_idx < state.style_targets.len() {
            let nid = state.style_targets[s_idx];
            s_idx += 1;
            if state.handled_style.contains(&nid.to_raw())
                || state.rebuilt_nodes.contains(&nid.to_raw())
            {
                continue;
            }
            state.handled_style.insert(nid.to_raw());
            let Some(meta) = self.meta_ref(nid).cloned() else {
                continue;
            };
            let Some(node) = dom.get(nid) else {
                return false;
            };

            match &node.data {
                NodeData::Text(text) => {
                    self.tree
                        .set_style(meta.taffy_id, text_taffy_style(text, ctx));
                    if flags.has_empty_pseudo
                        && let Some(dp) = meta.dom_parent
                        && dp != root_doc
                        && state.style_set.insert(dp.to_raw())
                    {
                        state.style_targets.push(dp);
                    }
                }
                NodeData::Element(elem) => {
                    let parent_cands: Vec<u32> = meta
                        .dom_parent
                        .and_then(|dp| self.meta_ref(dp))
                        .map(|pm| pm.child_parent_cands.clone())
                        .unwrap_or_default();
                    match self.restyle_element_in_place(&pass, nid, elem, &meta, &parent_cands) {
                        RestyleOutcome::Updated => {
                            if flags.has_nth_of_selector {
                                return false;
                            }
                            if flags.has_sibling_rules {
                                if flags.has_ancestor_structural_or_sibling_pseudos {
                                    return false;
                                }
                                let mut cur = node.next_sibling;
                                while let Some(sib_id) = cur {
                                    if let Some(sib_node) = dom.get(sib_id) {
                                        if matches!(sib_node.data, NodeData::Element(_)) {
                                            if self.meta_ref(sib_id).is_none() {
                                                return false;
                                            }
                                            if state.style_set.insert(sib_id.to_raw()) {
                                                state.style_targets.push(sib_id);
                                            }
                                        }
                                        cur = sib_node.next_sibling;
                                    } else {
                                        break;
                                    }
                                }
                            }
                        }
                        RestyleOutcome::BecameHidden => {
                            if meta.has_escaped_out_of_flow_descendant
                                || meta.attach_parent != meta.dom_parent
                            {
                                return false;
                            }
                            let Some(dp) = meta.dom_parent else {
                                return false;
                            };
                            if dp == root_doc {
                                return false;
                            }
                            let mut single_dirty = FastSet::default();
                            single_dirty.insert(nid.to_raw());
                            if !self.apply_dirty_children_one(&pass, dp, &single_dirty, &mut state)
                            {
                                return false;
                            }
                        }
                        RestyleOutcome::Escalate => return false,
                    }
                }
                _ => return false,
            }
        }

        true
    }

    fn apply_dirty_children_one(
        &mut self,
        pass: &IncPassCtx<'_>,
        parent_id: NodeId,
        style_set: &FastSet<u32>,
        state: &mut IncStageState,
    ) -> bool {
        if parent_id == pass.root_doc {
            return false;
        }
        let Some(pm) = self.meta_ref(parent_id).cloned() else {
            if pass.flags.has_any_has_rules()
                && self.nearest_live_ancestor_hits_has(pass, parent_id)
            {
                return false;
            }
            if pass.flags.has_empty_pseudo
                && pass
                    .dom
                    .get(parent_id)
                    .and_then(|n| n.parent)
                    .is_some_and(|gp| self.meta_ref(gp).is_some())
            {
                return false;
            }
            return true;
        };

        let child_anc_mask = pm.ancestor_mask.union(pm.self_mask);
        if pass.flags.may_affect_has_rule(child_anc_mask) || pm.has_non_direct_taffy_children {
            return false;
        }

        let new_dom_kids = pass.dom.children(parent_id);
        let mut new_dom_kid_set: FastSet<u32> =
            FastSet::with_capacity_and_hasher(new_dom_kids.len(), Default::default());
        for &cid in &new_dom_kids {
            new_dom_kid_set.insert(cid.to_raw());
        }

        for &old_cid in &pm.direct_dom_children {
            if !new_dom_kid_set.contains(&old_cid.to_raw()) {
                let Some(om) = self.meta_ref(old_cid) else {
                    return false;
                };
                if om.has_escaped_out_of_flow_descendant || om.attach_parent != Some(parent_id) {
                    return false;
                }
                self.free_cached_subtree(old_cid);
            }
        }

        if pass.flags.has_ancestor_structural_or_sibling_pseudos {
            for &cid in &new_dom_kids {
                if let Some(cm) = self.meta_ref(cid)
                    && cm.dom_parent == Some(parent_id)
                    && pass.dom.get(cid).is_some_and(|n| n.first_child.is_some())
                {
                    return false;
                }
            }
        }

        let child_cb = if is_positioned(pm.position) {
            parent_id
        } else {
            pm.containing_block
        };
        let mut new_direct_dom_children: Vec<NodeId> = Vec::with_capacity(new_dom_kids.len());
        let mut new_direct_taffy_children: Vec<taffy::NodeId> =
            Vec::with_capacity(new_dom_kids.len());

        for &cid in &new_dom_kids {
            let Some(cnode) = pass.dom.get(cid) else {
                continue;
            };
            match &cnode.data {
                NodeData::Text(text) => {
                    if let Some(cm) = self.meta_ref(cid).cloned() {
                        if cm.dom_parent != Some(parent_id) || cm.attach_parent != Some(parent_id) {
                            return false;
                        }
                        if style_set.contains(&cid.to_raw()) {
                            self.tree
                                .set_style(cm.taffy_id, text_taffy_style(text, pass.ctx));
                            state.handled_style.insert(cid.to_raw());
                        }
                        new_direct_dom_children.push(cid);
                        new_direct_taffy_children.push(cm.taffy_id);
                    } else {
                        let tid = self.tree.new_leaf(text_taffy_style(text, pass.ctx));
                        self.record_new_text_meta(
                            cid,
                            tid,
                            parent_id,
                            child_cb,
                            pm.in_fixed_subtree,
                            child_anc_mask,
                        );
                        state.rebuilt_nodes.insert(cid.to_raw());
                        new_direct_dom_children.push(cid);
                        new_direct_taffy_children.push(tid);
                    }
                }
                NodeData::Element(elem) => {
                    if let Some(cm) = self.meta_ref(cid).cloned() {
                        if cm.dom_parent != Some(parent_id) || cm.attach_parent != Some(parent_id) {
                            return false;
                        }
                        let needs_restyle = pass.flags.has_structural_child_pseudos
                            || pass.flags.has_sibling_rules
                            || style_set.contains(&cid.to_raw());
                        if !needs_restyle {
                            new_direct_dom_children.push(cid);
                            new_direct_taffy_children.push(cm.taffy_id);
                        } else {
                            match self.restyle_element_in_place(
                                pass,
                                cid,
                                elem,
                                &cm,
                                &pm.child_parent_cands,
                            ) {
                                RestyleOutcome::Updated => {
                                    state.handled_style.insert(cid.to_raw());
                                    new_direct_dom_children.push(cid);
                                    new_direct_taffy_children.push(cm.taffy_id);
                                }
                                RestyleOutcome::BecameHidden => {
                                    if cm.has_escaped_out_of_flow_descendant {
                                        return false;
                                    }
                                    self.free_cached_subtree(cid);
                                    state.handled_style.insert(cid.to_raw());
                                }
                                RestyleOutcome::Escalate => return false,
                            }
                        }
                    } else {
                        let anchor = SubtreeParentAnchor {
                            dom_parent: parent_id,
                            containing_block: child_cb,
                            in_fixed_subtree: pm.in_fixed_subtree,
                            ancestor_mask: child_anc_mask,
                            parent_cands: &pm.child_parent_cands,
                        };
                        match self.build_new_subtree(pass, cid, &anchor, &mut state.rebuilt_nodes) {
                            Ok(Some(new_tid)) => {
                                new_direct_dom_children.push(cid);
                                new_direct_taffy_children.push(new_tid);
                            }
                            Ok(None) => {}
                            Err(()) => return false,
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(slot) = self.meta_mut(parent_id) {
            slot.direct_dom_children = new_direct_dom_children;
        }
        self.tree
            .set_children(pm.taffy_id, &new_direct_taffy_children);

        if pass.flags.has_empty_pseudo && state.style_set.insert(parent_id.to_raw()) {
            state.style_targets.push(parent_id);
        }

        true
    }

    fn restyle_element_in_place(
        &mut self,
        pass: &IncPassCtx<'_>,
        node_id: NodeId,
        elem: &ElementData,
        meta: &CachedNodeMeta,
        parent_cands: &[u32],
    ) -> RestyleOutcome {
        if pass.quirks_mode && is_html_or_body(&elem.name.local) {
            return RestyleOutcome::Escalate;
        }
        let has_dom_children = pass
            .dom
            .get(node_id)
            .is_some_and(|n| n.first_child.is_some());
        let mut scratch: Vec<u32> = Vec::with_capacity(parent_cands.len());
        scratch.extend_from_slice(parent_cands);
        let child_cand_start = scratch.len();
        let (resolved, new_self_mask) = pass.rule_index.resolve_element_for_tree(
            TreeResolveInput {
                dom: pass.dom,
                node_id,
                elem,
                ctx: pass.ctx,
                ancestor_mask: meta.ancestor_mask,
                parent_cand_range: (0, parent_cands.len()),
            },
            &mut scratch,
        );

        // Check `:has(...)` safety before hiding so an element that adds a
        // `:has(...)` trigger class and becomes `display: none` in the same
        // frame still escalates cleanly.
        if pass
            .flags
            .may_affect_has_rule(meta.ancestor_mask.union(new_self_mask))
        {
            return RestyleOutcome::Escalate;
        }

        if (!resolved.has_explicit_display && is_non_rendered_tag(&elem.name.local))
            || resolved.is_display_none
        {
            return RestyleOutcome::BecameHidden;
        }

        let new_pos = resolved.position;
        if is_positioned(new_pos) != is_positioned(meta.position) {
            return RestyleOutcome::Escalate;
        }
        let new_attach = match new_pos {
            Position::Fixed => Some(pass.root_doc),
            Position::Absolute => Some(meta.containing_block),
            _ => meta.dom_parent,
        };
        if new_attach != meta.attach_parent {
            return RestyleOutcome::Escalate;
        }
        let parent_in_fixed = meta
            .dom_parent
            .and_then(|dp| self.meta_ref(dp))
            .is_some_and(|pm| pm.in_fixed_subtree);
        let new_in_fixed = parent_in_fixed || matches!(new_pos, Position::Fixed);
        if new_in_fixed != meta.in_fixed_subtree {
            return RestyleOutcome::Escalate;
        }

        let new_child_cands = &scratch[child_cand_start..];
        let mask_or_cands_changed = new_self_mask != meta.self_mask
            || new_child_cands != meta.child_parent_cands.as_slice();
        if mask_or_cands_changed && has_dom_children {
            return RestyleOutcome::Escalate;
        }

        let new_clip = if elem.name.local.eq_ignore_ascii_case("body") {
            0
        } else {
            resolved.scroll_clip_mask
        };
        self.write_scroll_clip(meta.taffy_id, new_clip);

        if let Some(slot) = self.meta_mut(node_id) {
            slot.position = new_pos;
            slot.self_mask = new_self_mask;
            if mask_or_cands_changed {
                slot.child_parent_cands.clear();
                slot.child_parent_cands.extend_from_slice(new_child_cands);
            }
            slot.scroll_clip_mask = new_clip;
            slot.has_explicit_display = resolved.has_explicit_display;
            slot.has_explicit_height = resolved.has_explicit_height;
        }

        self.tree.set_style(meta.taffy_id, resolved.taffy);
        RestyleOutcome::Updated
    }

    fn nearest_live_ancestor_hits_has(&self, pass: &IncPassCtx<'_>, node_id: NodeId) -> bool {
        let mut hidden_mask = AncestorMask::EMPTY;
        let mut cur = Some(node_id);
        let mut steps = 0usize;
        while let Some(nid) = cur {
            if let Some(meta) = self.meta_ref(nid) {
                let full_mask = meta.ancestor_mask.union(meta.self_mask).union(hidden_mask);
                return pass.flags.may_affect_has_rule(full_mask);
            }
            let Some(node) = pass.dom.get(nid) else {
                return false;
            };
            if let NodeData::Element(elem) = &node.data {
                hidden_mask = hidden_mask.union(pass.rule_index.element_ancestor_mask(elem));
            }
            cur = node.parent;
            steps += 1;
            if steps > 10_000 {
                return true;
            }
        }
        false
    }
}
