//! Dirty-subtree incremental restyle and child-list diffing for
//! [`crate::layout::LayoutEngine`].
//!
//! Soundness contract: any mutation that could affect `:has(...)` anchors,
//! containing-block chains (`Static <-> Positioned`), out-of-flow attachments
//! escaping a dirty parent, non-leaf ancestor masks / parent child-rule
//! candidates, or affected scoped ancestor structural/sibling pseudo-classes
//! escalates cleanly (`return false`) so [`LayoutEngine::compute_for_root_with_index`]
//! falls back to a full rebuild with zero partial state corruption.

use taffy::TraversePartialTree;
use taffy::prelude::Dimension;

use crate::css_values::types::display::Position;
use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::layout::bloom::AncestorMask;
use crate::layout::engine::LayoutEngine;
use crate::layout::engine_subtree::{
    CachedNodeMeta, IncPassCtx, SubtreeParentAnchor, is_html_or_body, is_positioned,
    scan_dom_children_meta, text_taffy_style,
};
use crate::layout::fast_hash::{FastMap, FastSet};
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::{CompiledLayoutRuleIndex, TreeResolveInput};
use crate::layout::rules::is_non_rendered_tag;

#[path = "engine_oof.rs"]
mod oof;

struct IncStageState {
    rebuilt_nodes: FastSet<u32>,
    handled_style: FastSet<u32>,
    /// `(node_id, propagate_siblings)`: `true` when `node_id`'s own attributes
    /// or `:empty` status changed; `false` when queued solely as a following
    /// sibling of another dirty node.
    style_targets: Vec<(NodeId, bool)>,
    style_set: FastSet<u32>,
}

enum RestyleOutcome {
    Updated,
    BecameHidden,
    Escalate,
}

#[inline]
fn dom_is_empty(dom: &Dom, node_id: NodeId) -> bool {
    let mut cur = dom.get(node_id).and_then(|n| n.first_child);
    while let Some(cid) = cur {
        let Some(child) = dom.get(cid) else {
            break;
        };
        match &child.data {
            NodeData::Element(_) => return false,
            NodeData::Text(t) if !t.is_empty() => return false,
            _ => {}
        }
        cur = child.next_sibling;
    }
    true
}

/// Compute longest common prefix (`lcp`) and disjoint longest common suffix
/// (`lcs`) lengths between `old` and `new` element child lists.
#[inline]
fn compute_lcp_lcs(old: &[NodeId], new: &[NodeId]) -> (usize, usize) {
    let min_len = old.len().min(new.len());
    let mut lcp = 0;
    while lcp < min_len && old[lcp] == new[lcp] {
        lcp += 1;
    }
    let rem = min_len - lcp;
    let mut lcs = 0;
    while lcs < rem && old[old.len() - 1 - lcs] == new[new.len() - 1 - lcs] {
        lcs += 1;
    }
    (lcp, lcs)
}

/// Return `true` iff element at index `i` in `new` (len `new_n`, previous len
/// `old_m`) could have changed `:last-child` or `:only-child` status.
#[inline]
fn tail_last_changed(i: usize, old_m: usize, new_n: usize, lcp: usize, lcs: usize) -> bool {
    if i < lcp {
        i + 1 == old_m || i + 1 == new_n
    } else if i >= new_n - lcs {
        old_m == 1 || new_n == 1
    } else {
        true
    }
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
        if flags.has_unscoped_has_rule() {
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
        let mut initial_style_set: FastSet<u32> =
            FastSet::with_capacity_and_hasher(dirty_style.len(), Default::default());

        // Stage 1: Classify `dirty_style` nodes — check `:has(...)` safety and
        // promote hidden (`display: none`) nodes whose DOM parent is live into
        // `pending_children` in case they just became visible (or changed a
        // sibling-combinator trigger class on a still-hidden sibling).
        for nid in dirty_style {
            if nid == root_doc {
                return false;
            }
            let Some(node) = dom.get(nid) else {
                continue;
            };
            initial_style_set.insert(nid.to_raw());
            if let Some(meta) = self.meta_ref(nid) {
                if flags.may_affect_has_rule(meta.ancestor_mask.union(meta.self_mask)) {
                    return false;
                }
                if state.style_set.insert(nid.to_raw()) {
                    state.style_targets.push((nid, true));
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
            let (nid, propagate_siblings) = state.style_targets[s_idx];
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
                    {
                        let now_empty = dom_is_empty(dom, dp);
                        let toggled = self.meta_mut(dp).is_some_and(|pm| {
                            let changed = pm.was_dom_empty != now_empty;
                            pm.was_dom_empty = now_empty;
                            changed
                        });
                        if toggled && state.style_set.insert(dp.to_raw()) {
                            state.style_targets.push((dp, true));
                        }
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
                            if propagate_siblings {
                                if flags.has_nth_of_selector {
                                    return false;
                                }
                                if flags.has_sibling_rules || !flags.ancestor_sibling.is_empty() {
                                    let mut cur = node.next_sibling;
                                    while let Some(sib_id) = cur {
                                        let Some(sib_node) = dom.get(sib_id) else {
                                            break;
                                        };
                                        if matches!(sib_node.data, NodeData::Element(_)) {
                                            let Some(sib_meta) = self.meta_ref(sib_id) else {
                                                return false;
                                            };
                                            if sib_node.first_child.is_some()
                                                && flags.ancestor_sibling.matches(
                                                    sib_meta
                                                        .ancestor_mask
                                                        .union(sib_meta.self_mask),
                                                )
                                            {
                                                return false;
                                            }
                                            if flags.has_sibling_rules
                                                && state.style_set.insert(sib_id.to_raw())
                                            {
                                                state.style_targets.push((sib_id, false));
                                            }
                                        }
                                        cur = sib_node.next_sibling;
                                    }
                                }
                            }
                        }
                        RestyleOutcome::BecameHidden => {
                            if meta.attach_parent == meta.dom_parent
                                && meta.has_escaped_out_of_flow_descendant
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
        if pass.flags.may_affect_has_rule(child_anc_mask) {
            return false;
        }

        let (new_dom_kids, new_elems, is_now_empty) = scan_dom_children_meta(pass.dom, parent_id);
        let mut new_dom_kid_set: FastSet<u32> =
            FastSet::with_capacity_and_hasher(new_dom_kids.len(), Default::default());
        for &cid in &new_dom_kids {
            new_dom_kid_set.insert(cid.to_raw());
        }

        let first_styled_elem_idx = new_elems
            .iter()
            .position(|cid| style_set.contains(&cid.to_raw()));
        if first_styled_elem_idx.is_some() && pass.flags.has_nth_of_selector {
            return false;
        }

        let old_m = pm.direct_element_children.len();
        let new_n = new_elems.len();
        let (lcp, lcs) = compute_lcp_lcs(&pm.direct_element_children, &new_elems);
        let elems_changed = lcp != old_m || lcp != new_n;

        // Partition non-direct out-of-flow Taffy children attached to
        // `parent_id` by their immediately following direct Taffy child so
        // `set_children` reproduces `build_node`'s exact post-order Taffy
        // child sequence (including block `static_position` for `top: auto`).
        let mut oof_prefix: FastMap<usize, Vec<taffy::NodeId>> = FastMap::default();
        if pm.has_non_direct_taffy_children {
            let mut old_direct_taffy: FastSet<usize> =
                FastSet::with_capacity_and_hasher(pm.direct_dom_children.len(), Default::default());
            for &old_cid in &pm.direct_dom_children {
                let Some(om) = self.meta_ref(old_cid) else {
                    return false;
                };
                if om.attach_parent == Some(parent_id) {
                    old_direct_taffy.insert(usize::from(om.taffy_id));
                }
            }
            let mut pending_oof: Vec<taffy::NodeId> = Vec::new();
            for tid in self.tree.child_ids(pm.taffy_id) {
                let tid_key = usize::from(tid);
                if old_direct_taffy.contains(&tid_key) {
                    if !pending_oof.is_empty() {
                        oof_prefix.insert(tid_key, std::mem::take(&mut pending_oof));
                    }
                } else {
                    pending_oof.push(tid);
                }
            }
            if !pending_oof.is_empty() {
                return false;
            }
        }

        for &old_cid in &pm.direct_dom_children {
            if !new_dom_kid_set.contains(&old_cid.to_raw()) {
                let Some(om) = self.meta_ref(old_cid) else {
                    return false;
                };
                if om.attach_parent != Some(parent_id) {
                    if oof_prefix.contains_key(&usize::from(om.taffy_id))
                        || !self.detach_direct_oof_child(parent_id, old_cid)
                    {
                        return false;
                    }
                } else {
                    if om.has_escaped_out_of_flow_descendant
                        || oof_prefix.contains_key(&usize::from(om.taffy_id))
                    {
                        return false;
                    }
                    self.free_cached_subtree(old_cid);
                }
            }
        }

        // Scoped ancestor structural / sibling check: only escalate when an
        // actually-affected surviving sibling with DOM children matches a
        // relevant ancestor mask (never a global stylesheet-wide bailout).
        if pass.flags.has_any_ancestor_structural_or_sibling() {
            for (i, &cid) in new_elems.iter().enumerate() {
                let Some(cm) = self.meta_ref(cid) else {
                    continue;
                };
                if cm.dom_parent != Some(parent_id)
                    || pass.dom.get(cid).is_none_or(|n| n.first_child.is_none())
                {
                    continue;
                }
                let forward_hit = elems_changed && i >= lcp;
                let sibling_hit = forward_hit || first_styled_elem_idx.is_some_and(|s| i > s);
                let tail_last_hit = elems_changed && tail_last_changed(i, old_m, new_n, lcp, lcs);
                let tail_gen_hit = elems_changed && i < new_n - lcs;
                if !(forward_hit || sibling_hit || tail_last_hit || tail_gen_hit) {
                    continue;
                }
                let sib_mask = child_anc_mask.union(cm.self_mask);
                if (forward_hit && pass.flags.ancestor_forward.matches(sib_mask))
                    || (sibling_hit && pass.flags.ancestor_sibling.matches(sib_mask))
                    || (tail_last_hit && pass.flags.ancestor_tail_last.matches(sib_mask))
                    || (tail_gen_hit && pass.flags.ancestor_tail_general.matches(sib_mask))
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
        let mut elem_idx = 0usize;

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
                        if let Some(oofs) = oof_prefix.remove(&usize::from(cm.taffy_id)) {
                            new_direct_taffy_children.extend(oofs);
                        }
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
                    let i = elem_idx;
                    elem_idx += 1;
                    if let Some(cm) = self.meta_ref(cid).cloned() {
                        if cm.dom_parent != Some(parent_id) {
                            return false;
                        }
                        let is_direct_taffy = cm.attach_parent == Some(parent_id);
                        let needs_restyle = style_set.contains(&cid.to_raw())
                            || (pass.flags.has_sibling_rules
                                && first_styled_elem_idx.is_some_and(|s| i > s))
                            || (elems_changed
                                && ((i >= lcp
                                    && (pass.flags.has_forward_structural_pseudos
                                        || pass.flags.has_sibling_rules))
                                    || (tail_last_changed(i, old_m, new_n, lcp, lcs)
                                        && pass.flags.has_tail_last_pseudos)
                                    || (i < new_n - lcs && pass.flags.has_tail_general_pseudos)));
                        if !needs_restyle {
                            new_direct_dom_children.push(cid);
                            if is_direct_taffy {
                                if let Some(oofs) = oof_prefix.remove(&usize::from(cm.taffy_id)) {
                                    new_direct_taffy_children.extend(oofs);
                                }
                                new_direct_taffy_children.push(cm.taffy_id);
                            }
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
                                    if is_direct_taffy {
                                        if let Some(oofs) =
                                            oof_prefix.remove(&usize::from(cm.taffy_id))
                                        {
                                            new_direct_taffy_children.extend(oofs);
                                        }
                                        new_direct_taffy_children.push(cm.taffy_id);
                                    }
                                }
                                RestyleOutcome::BecameHidden => {
                                    if !is_direct_taffy {
                                        if oof_prefix.contains_key(&usize::from(cm.taffy_id))
                                            || !self.detach_direct_oof_child(parent_id, cid)
                                        {
                                            return false;
                                        }
                                    } else {
                                        if cm.has_escaped_out_of_flow_descendant
                                            || oof_prefix.contains_key(&usize::from(cm.taffy_id))
                                        {
                                            return false;
                                        }
                                        self.free_cached_subtree(cid);
                                    }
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
                            Ok(Some((new_tid, None))) => {
                                new_direct_dom_children.push(cid);
                                new_direct_taffy_children.push(new_tid);
                            }
                            Ok(Some((new_tid, Some(ap)))) => {
                                if !self.attach_direct_oof_child(parent_id, ap, new_tid) {
                                    return false;
                                }
                                new_direct_dom_children.push(cid);
                            }
                            Ok(None) => {}
                            Err(()) => return false,
                        }
                    }
                }
                _ => {}
            }
        }

        if !oof_prefix.is_empty() {
            return false;
        }

        let empty_toggled = pm.was_dom_empty != is_now_empty;
        if let Some(slot) = self.meta_mut(parent_id) {
            slot.direct_dom_children = new_direct_dom_children;
            slot.direct_element_children = new_elems;
            slot.was_dom_empty = is_now_empty;
        }
        self.tree
            .set_children(pm.taffy_id, &new_direct_taffy_children);

        if pass.flags.has_empty_pseudo
            && empty_toggled
            && state.style_set.insert(parent_id.to_raw())
        {
            state.style_targets.push((parent_id, true));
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

        let mut taffy_style = resolved.taffy;
        if pass.quirks_mode && !resolved.has_explicit_height && is_html_or_body(&elem.name.local) {
            taffy_style.min_size.height = Dimension::length(pass.ctx.viewport_h);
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

        self.tree.set_style(meta.taffy_id, taffy_style);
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

    fn record_new_text_meta(
        &mut self,
        node_id: NodeId,
        taffy_id: taffy::NodeId,
        dom_parent: NodeId,
        containing_block: NodeId,
        in_fixed_subtree: bool,
        ancestor_mask: AncestorMask,
    ) {
        let raw = node_id.to_raw() as usize;
        if self.dom_to_taffy.len() <= raw {
            self.dom_to_taffy.resize(raw + 1, None);
        }
        self.dom_to_taffy[raw] = Some(taffy_id);
        if in_fixed_subtree {
            self.fixed_subtree_nodes.insert(raw);
            self.fixed_taffy_nodes.insert(usize::from(taffy_id));
        }
        self.store_meta(
            node_id,
            CachedNodeMeta {
                taffy_id,
                dom_parent: Some(dom_parent),
                attach_parent: Some(dom_parent),
                containing_block,
                in_fixed_subtree,
                position: Position::Static,
                ancestor_mask,
                self_mask: AncestorMask::EMPTY,
                child_parent_cands: Vec::new(),
                scroll_clip_mask: 0,
                has_explicit_display: false,
                has_explicit_height: false,
                has_non_direct_taffy_children: false,
                has_escaped_out_of_flow_descendant: false,
                was_dom_empty: true,
                direct_dom_children: Vec::new(),
                direct_element_children: Vec::new(),
            },
        );
    }
}
