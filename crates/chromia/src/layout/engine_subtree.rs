//! Full-tree and localized-subtree Taffy builder + per-DOM-node metadata cache
//! helpers for [`crate::layout::LayoutEngine`].

use taffy::prelude::*;

use crate::css_values::types::display::Position;
use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::layout::bloom::AncestorMask;
use crate::layout::engine::{LAYOUT_BUILD_LIMIT, LayoutEngine};
use crate::layout::fast_hash::{DenseBitSet, FastMap, FastSet};
use crate::layout::invalidation::StyleInvalidationFlags;
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::{CompiledLayoutRuleIndex, TreeResolveInput};
use crate::layout::rules::is_non_rendered_tag;

/// Cached per-DOM-node layout metadata retained across incremental passes.
#[derive(Debug, Clone)]
pub(crate) struct CachedNodeMeta {
    pub(crate) taffy_id: taffy::NodeId,
    pub(crate) dom_parent: Option<NodeId>,
    pub(crate) attach_parent: Option<NodeId>,
    pub(crate) containing_block: NodeId,
    pub(crate) in_fixed_subtree: bool,
    pub(crate) position: Position,
    pub(crate) ancestor_mask: AncestorMask,
    pub(crate) self_mask: AncestorMask,
    pub(crate) child_parent_cands: Vec<u32>,
    pub(crate) scroll_clip_mask: u8,
    pub(crate) has_explicit_display: bool,
    pub(crate) has_explicit_height: bool,
    pub(crate) has_non_direct_taffy_children: bool,
    pub(crate) has_escaped_out_of_flow_descendant: bool,
    pub(crate) direct_dom_children: Vec<NodeId>,
}

/// Intermediate post-order node metadata passed from `Visit` to `Finish`.
pub(crate) struct FinishMeta {
    pub(crate) dom_parent: Option<NodeId>,
    pub(crate) attach_parent: Option<NodeId>,
    pub(crate) containing_block: NodeId,
    pub(crate) position: Position,
    pub(crate) ancestor_mask: AncestorMask,
    pub(crate) self_mask: AncestorMask,
    pub(crate) child_parent_cands: Vec<u32>,
    pub(crate) has_explicit_display: bool,
    pub(crate) has_explicit_height: bool,
    pub(crate) in_fixed_subtree: bool,
    pub(crate) scroll_clip_mask: u8,
}

/// Shared read-only context threaded through an incremental layout pass.
pub(crate) struct IncPassCtx<'a> {
    pub(crate) dom: &'a Dom,
    pub(crate) root_doc: NodeId,
    pub(crate) ctx: &'a ResolveContext,
    pub(crate) rule_index: &'a CompiledLayoutRuleIndex,
    pub(crate) quirks_mode: bool,
    pub(crate) flags: &'a StyleInvalidationFlags,
}

/// Parent inheritance anchor for building a newly inserted DOM subtree.
pub(crate) struct SubtreeParentAnchor<'a> {
    pub(crate) dom_parent: NodeId,
    pub(crate) containing_block: NodeId,
    pub(crate) in_fixed_subtree: bool,
    pub(crate) ancestor_mask: AncestorMask,
    pub(crate) parent_cands: &'a [u32],
}

#[inline]
pub(crate) fn is_positioned(pos: Position) -> bool {
    matches!(
        pos,
        Position::Relative | Position::Absolute | Position::Fixed | Position::Sticky
    )
}

#[inline]
pub(crate) fn text_taffy_style(text: &str, ctx: &ResolveContext) -> taffy::Style {
    let char_count = text.chars().count() as f32;
    taffy::Style {
        size: taffy::Size {
            width: Dimension::length(char_count * ctx.font_size * 0.6),
            height: Dimension::length(ctx.font_size * 1.2),
        },
        ..Default::default()
    }
}

#[inline]
pub(crate) fn is_html_or_body(tag: &str) -> bool {
    tag.eq_ignore_ascii_case("html") || tag.eq_ignore_ascii_case("body")
}

impl LayoutEngine {
    /// Build a full Taffy tree rooted at `root`. Iterative pre-order `Visit` +
    /// post-order `Finish`:
    /// - `Visit` resolves styles, skips `display: none` subtrees, and tracks
    ///   each element's CSS containing block (CSS 2.2 §10.1: `position: fixed`
    ///   uses the Initial Containing Block `root`; `position: absolute` uses
    ///   the nearest positioned ancestor, or `root` if none exists).
    /// - `Finish` constructs the Taffy node from its collected children,
    ///   populates [`CachedNodeMeta`], and attaches it to its containing
    ///   block's child list.
    pub(crate) fn build_node(
        &mut self,
        dom: &Dom,
        root: NodeId,
        ctx: &ResolveContext,
        rule_index: &CompiledLayoutRuleIndex,
        quirks_mode: bool,
    ) -> Option<taffy::NodeId> {
        enum Work {
            Visit {
                node_id: NodeId,
                dom_parent: Option<NodeId>,
                containing_block: NodeId,
                in_fixed_subtree: bool,
                ancestor_mask: AncestorMask,
                parent_cand_start: u32,
                parent_cand_len: u32,
            },
            Finish {
                node_id: NodeId,
                style: Box<taffy::Style>,
                is_leaf: bool,
                truncate_parent_cands: u32,
                meta: Box<FinishMeta>,
            },
        }
        let mut stack: Vec<Work> = vec![Work::Visit {
            node_id: root,
            dom_parent: None,
            containing_block: root,
            in_fixed_subtree: false,
            ancestor_mask: AncestorMask::EMPTY,
            parent_cand_start: 0,
            parent_cand_len: 0,
        }];
        self.visited.clear_zeroed(self.dom_to_taffy.len());
        self.parent_cand_buf.clear();
        let mut taffy_children: FastMap<u32, Vec<taffy::NodeId>> = FastMap::default();
        let mut direct_dom_children_map: FastMap<u32, Vec<NodeId>> = FastMap::default();
        let mut non_direct_cb = DenseBitSet::default();
        let mut escaped_subtree = DenseBitSet::default();
        let mut steps: usize = 0;

        while let Some(work) = stack.pop() {
            match work {
                Work::Visit {
                    node_id,
                    dom_parent,
                    containing_block,
                    in_fixed_subtree,
                    ancestor_mask,
                    parent_cand_start,
                    parent_cand_len,
                } => {
                    if !self.visited.insert(node_id.to_raw() as usize) {
                        continue;
                    }
                    steps += 1;
                    if steps > LAYOUT_BUILD_LIMIT {
                        panic!(
                            "Layout build cycle from {:?} — exceeded {} steps",
                            root, LAYOUT_BUILD_LIMIT
                        );
                    }
                    let Some(node) = dom.get(node_id) else {
                        continue;
                    };

                    match &node.data {
                        NodeData::Document | NodeData::DocumentFragment => {
                            let style = taffy::Style {
                                display: taffy::Display::Block,
                                size: taffy::Size {
                                    width: Dimension::length(ctx.viewport_w),
                                    height: Dimension::length(ctx.viewport_h),
                                },
                                ..Default::default()
                            };
                            let trunc = self.parent_cand_buf.len() as u32;
                            stack.push(Work::Finish {
                                node_id,
                                style: Box::new(style),
                                is_leaf: false,
                                truncate_parent_cands: trunc,
                                meta: Box::new(FinishMeta {
                                    dom_parent,
                                    attach_parent: dom_parent,
                                    containing_block,
                                    position: Position::Static,
                                    ancestor_mask,
                                    self_mask: AncestorMask::EMPTY,
                                    child_parent_cands: Vec::new(),
                                    has_explicit_display: false,
                                    has_explicit_height: false,
                                    in_fixed_subtree,
                                    scroll_clip_mask: 0,
                                }),
                            });
                            for c in dom.children(node_id).into_iter().rev() {
                                stack.push(Work::Visit {
                                    node_id: c,
                                    dom_parent: Some(node_id),
                                    containing_block: node_id,
                                    in_fixed_subtree,
                                    ancestor_mask,
                                    parent_cand_start: 0,
                                    parent_cand_len: 0,
                                });
                            }
                        }
                        NodeData::Element(elem) => {
                            let has_children = node.first_child.is_some();
                            let child_cand_start = self.parent_cand_buf.len();
                            let (resolved, elem_mask) = rule_index.resolve_element_for_tree(
                                TreeResolveInput {
                                    dom,
                                    node_id,
                                    elem,
                                    ctx,
                                    ancestor_mask,
                                    parent_cand_range: (
                                        parent_cand_start as usize,
                                        parent_cand_len as usize,
                                    ),
                                },
                                &mut self.parent_cand_buf,
                            );
                            if (!resolved.has_explicit_display
                                && is_non_rendered_tag(&elem.name.local))
                                || resolved.is_display_none
                            {
                                self.parent_cand_buf.truncate(child_cand_start);
                                continue;
                            }

                            let mut taffy_style = resolved.taffy;
                            if quirks_mode
                                && !resolved.has_explicit_height
                                && is_html_or_body(&elem.name.local)
                            {
                                taffy_style.min_size.height = Dimension::length(ctx.viewport_h);
                            }

                            let pos = resolved.position;
                            let is_fixed_subtree =
                                in_fixed_subtree || matches!(pos, Position::Fixed);
                            let attach_parent = match pos {
                                Position::Fixed => Some(root),
                                Position::Absolute => Some(containing_block),
                                _ => dom_parent,
                            };
                            let child_cb = if is_positioned(pos) {
                                node_id
                            } else {
                                containing_block
                            };
                            let scroll_clip_mask = if elem.name.local.eq_ignore_ascii_case("body") {
                                0
                            } else {
                                resolved.scroll_clip_mask
                            };

                            let child_cand_len =
                                (self.parent_cand_buf.len() - child_cand_start) as u32;
                            let saved_cands = if child_cand_len > 0 {
                                self.parent_cand_buf[child_cand_start..].to_vec()
                            } else {
                                Vec::new()
                            };
                            stack.push(Work::Finish {
                                node_id,
                                style: Box::new(taffy_style),
                                is_leaf: !has_children,
                                truncate_parent_cands: child_cand_start as u32,
                                meta: Box::new(FinishMeta {
                                    dom_parent,
                                    attach_parent,
                                    containing_block,
                                    position: pos,
                                    ancestor_mask,
                                    self_mask: elem_mask,
                                    child_parent_cands: saved_cands,
                                    has_explicit_display: resolved.has_explicit_display,
                                    has_explicit_height: resolved.has_explicit_height,
                                    in_fixed_subtree: is_fixed_subtree,
                                    scroll_clip_mask,
                                }),
                            });
                            if has_children {
                                let child_mask = ancestor_mask.union(elem_mask);
                                for c in dom.children(node_id).into_iter().rev() {
                                    stack.push(Work::Visit {
                                        node_id: c,
                                        dom_parent: Some(node_id),
                                        containing_block: child_cb,
                                        in_fixed_subtree: is_fixed_subtree,
                                        ancestor_mask: child_mask,
                                        parent_cand_start: child_cand_start as u32,
                                        parent_cand_len: child_cand_len,
                                    });
                                }
                            }
                        }
                        NodeData::Text(text) => {
                            let trunc = self.parent_cand_buf.len() as u32;
                            stack.push(Work::Finish {
                                node_id,
                                style: Box::new(text_taffy_style(text, ctx)),
                                is_leaf: true,
                                truncate_parent_cands: trunc,
                                meta: Box::new(FinishMeta {
                                    dom_parent,
                                    attach_parent: dom_parent,
                                    containing_block,
                                    position: Position::Static,
                                    ancestor_mask,
                                    self_mask: AncestorMask::EMPTY,
                                    child_parent_cands: Vec::new(),
                                    has_explicit_display: false,
                                    has_explicit_height: false,
                                    in_fixed_subtree,
                                    scroll_clip_mask: 0,
                                }),
                            });
                        }
                        _ => {}
                    }
                }
                Work::Finish {
                    node_id,
                    style,
                    is_leaf,
                    truncate_parent_cands,
                    meta,
                } => {
                    self.parent_cand_buf
                        .truncate(truncate_parent_cands as usize);
                    let taffy_id = if is_leaf {
                        self.tree.new_leaf(*style)
                    } else {
                        let children = taffy_children.remove(&node_id.to_raw()).unwrap_or_default();
                        self.tree.new_with_children(*style, &children)
                    };
                    let (ap, dp) = (meta.attach_parent, meta.dom_parent);
                    self.commit_finished_node(
                        node_id,
                        taffy_id,
                        *meta,
                        &mut non_direct_cb,
                        &mut escaped_subtree,
                        &mut direct_dom_children_map,
                        true,
                    );
                    if let Some(parent_id) = ap {
                        taffy_children
                            .entry(parent_id.to_raw())
                            .or_default()
                            .push(taffy_id);
                    }
                    if let Some(dom_p) = dp {
                        direct_dom_children_map
                            .entry(dom_p.to_raw())
                            .or_default()
                            .push(node_id);
                    }
                }
            }
        }
        self.dom_to_taffy
            .get(root.to_raw() as usize)
            .copied()
            .flatten()
    }

    /// Build a newly inserted (or newly visible) DOM subtree rooted at
    /// `subtree_root` underneath an already-cached `anchor`.
    ///
    /// Escalates (`Err(())`) if any node in the new subtree escapes above
    /// `anchor.dom_parent` via `position: absolute | fixed`, collides with an
    /// already-cached `NodeId`, or inserts `html`/`body` in quirks mode.
    pub(crate) fn build_new_subtree(
        &mut self,
        pass: &IncPassCtx<'_>,
        subtree_root: NodeId,
        anchor: &SubtreeParentAnchor<'_>,
        rebuilt_nodes: &mut FastSet<u32>,
    ) -> Result<Option<taffy::NodeId>, ()> {
        enum Work {
            Visit {
                node_id: NodeId,
                dom_parent: NodeId,
                containing_block: NodeId,
                in_fixed_subtree: bool,
                ancestor_mask: AncestorMask,
                parent_cand_start: u32,
                parent_cand_len: u32,
            },
            Finish {
                node_id: NodeId,
                style: Box<taffy::Style>,
                is_leaf: bool,
                truncate_parent_cands: u32,
                meta: Box<FinishMeta>,
            },
        }

        let mut cand_buf: Vec<u32> = anchor.parent_cands.to_vec();
        let mut stack: Vec<Work> = vec![Work::Visit {
            node_id: subtree_root,
            dom_parent: anchor.dom_parent,
            containing_block: anchor.containing_block,
            in_fixed_subtree: anchor.in_fixed_subtree,
            ancestor_mask: anchor.ancestor_mask,
            parent_cand_start: 0,
            parent_cand_len: anchor.parent_cands.len() as u32,
        }];
        let mut local_visited = DenseBitSet::default();
        let mut local_built: FastSet<u32> = FastSet::default();
        let mut taffy_children: FastMap<u32, Vec<taffy::NodeId>> = FastMap::default();
        let mut direct_dom_children_map: FastMap<u32, Vec<NodeId>> = FastMap::default();
        let mut non_direct_cb = DenseBitSet::default();
        let mut escaped_subtree = DenseBitSet::default();
        let mut root_taffy_out: Option<taffy::NodeId> = None;

        while let Some(work) = stack.pop() {
            match work {
                Work::Visit {
                    node_id,
                    dom_parent: dp,
                    containing_block: cb,
                    in_fixed_subtree: in_fix,
                    ancestor_mask: anc_mask,
                    parent_cand_start,
                    parent_cand_len,
                } => {
                    if !local_visited.insert(node_id.to_raw() as usize) {
                        continue;
                    }
                    if self.meta_ref(node_id).is_some() {
                        return Err(());
                    }
                    let Some(node) = pass.dom.get(node_id) else {
                        continue;
                    };
                    match &node.data {
                        NodeData::Element(elem) => {
                            if pass.quirks_mode && is_html_or_body(&elem.name.local) {
                                return Err(());
                            }
                            let has_children = node.first_child.is_some();
                            let child_cand_start = cand_buf.len();
                            let (resolved, elem_mask) = pass.rule_index.resolve_element_for_tree(
                                TreeResolveInput {
                                    dom: pass.dom,
                                    node_id,
                                    elem,
                                    ctx: pass.ctx,
                                    ancestor_mask: anc_mask,
                                    parent_cand_range: (
                                        parent_cand_start as usize,
                                        parent_cand_len as usize,
                                    ),
                                },
                                &mut cand_buf,
                            );
                            if (!resolved.has_explicit_display
                                && is_non_rendered_tag(&elem.name.local))
                                || resolved.is_display_none
                            {
                                cand_buf.truncate(child_cand_start);
                                continue;
                            }
                            let pos = resolved.position;
                            let is_fix = in_fix || matches!(pos, Position::Fixed);
                            let attach_parent = match pos {
                                Position::Fixed => pass.root_doc,
                                Position::Absolute => cb,
                                _ => dp,
                            };
                            let attaches_outside = if node_id == subtree_root {
                                attach_parent != anchor.dom_parent
                            } else {
                                attach_parent != dp
                                    && !local_built.contains(&attach_parent.to_raw())
                            };
                            if attaches_outside {
                                return Err(());
                            }
                            let child_cb = if is_positioned(pos) { node_id } else { cb };
                            let scroll_clip_mask = if elem.name.local.eq_ignore_ascii_case("body") {
                                0
                            } else {
                                resolved.scroll_clip_mask
                            };
                            let child_cand_len = (cand_buf.len() - child_cand_start) as u32;
                            let saved_cands = cand_buf[child_cand_start..].to_vec();
                            local_built.insert(node_id.to_raw());
                            stack.push(Work::Finish {
                                node_id,
                                style: Box::new(resolved.taffy),
                                is_leaf: !has_children,
                                truncate_parent_cands: child_cand_start as u32,
                                meta: Box::new(FinishMeta {
                                    dom_parent: Some(dp),
                                    attach_parent: Some(attach_parent),
                                    containing_block: cb,
                                    position: pos,
                                    ancestor_mask: anc_mask,
                                    self_mask: elem_mask,
                                    child_parent_cands: saved_cands,
                                    has_explicit_display: resolved.has_explicit_display,
                                    has_explicit_height: resolved.has_explicit_height,
                                    in_fixed_subtree: is_fix,
                                    scroll_clip_mask,
                                }),
                            });
                            if has_children {
                                let child_mask = anc_mask.union(elem_mask);
                                for c in pass.dom.children(node_id).into_iter().rev() {
                                    stack.push(Work::Visit {
                                        node_id: c,
                                        dom_parent: node_id,
                                        containing_block: child_cb,
                                        in_fixed_subtree: is_fix,
                                        ancestor_mask: child_mask,
                                        parent_cand_start: child_cand_start as u32,
                                        parent_cand_len: child_cand_len,
                                    });
                                }
                            }
                        }
                        NodeData::Text(text) => {
                            let trunc = cand_buf.len() as u32;
                            local_built.insert(node_id.to_raw());
                            stack.push(Work::Finish {
                                node_id,
                                style: Box::new(text_taffy_style(text, pass.ctx)),
                                is_leaf: true,
                                truncate_parent_cands: trunc,
                                meta: Box::new(FinishMeta {
                                    dom_parent: Some(dp),
                                    attach_parent: Some(dp),
                                    containing_block: cb,
                                    position: Position::Static,
                                    ancestor_mask: anc_mask,
                                    self_mask: AncestorMask::EMPTY,
                                    child_parent_cands: Vec::new(),
                                    has_explicit_display: false,
                                    has_explicit_height: false,
                                    in_fixed_subtree: in_fix,
                                    scroll_clip_mask: 0,
                                }),
                            });
                        }
                        _ => {}
                    }
                }
                Work::Finish {
                    node_id,
                    style,
                    is_leaf,
                    truncate_parent_cands,
                    meta,
                } => {
                    cand_buf.truncate(truncate_parent_cands as usize);
                    let taffy_id = if is_leaf {
                        self.tree.new_leaf(*style)
                    } else {
                        let children = taffy_children.remove(&node_id.to_raw()).unwrap_or_default();
                        self.tree.new_with_children(*style, &children)
                    };
                    let (ap, dp) = (meta.attach_parent, meta.dom_parent);
                    self.commit_finished_node(
                        node_id,
                        taffy_id,
                        *meta,
                        &mut non_direct_cb,
                        &mut escaped_subtree,
                        &mut direct_dom_children_map,
                        node_id != subtree_root,
                    );
                    rebuilt_nodes.insert(node_id.to_raw());
                    if node_id == subtree_root {
                        root_taffy_out = Some(taffy_id);
                    } else {
                        if let Some(attach) = ap {
                            taffy_children
                                .entry(attach.to_raw())
                                .or_default()
                                .push(taffy_id);
                        }
                        if let Some(dom_p) = dp {
                            direct_dom_children_map
                                .entry(dom_p.to_raw())
                                .or_default()
                                .push(node_id);
                        }
                    }
                }
            }
        }

        Ok(root_taffy_out)
    }

    pub(crate) fn commit_finished_node(
        &mut self,
        node_id: NodeId,
        taffy_id: taffy::NodeId,
        meta: FinishMeta,
        non_direct_cb: &mut DenseBitSet,
        escaped_subtree: &mut DenseBitSet,
        direct_dom_children_map: &mut FastMap<u32, Vec<NodeId>>,
        propagate_escape_to_parent: bool,
    ) {
        let raw = node_id.to_raw() as usize;
        if self.dom_to_taffy.len() <= raw {
            self.dom_to_taffy.resize(raw + 1, None);
        }
        self.dom_to_taffy[raw] = Some(taffy_id);
        if meta.in_fixed_subtree {
            self.fixed_subtree_nodes.insert(raw);
            self.fixed_taffy_nodes.insert(usize::from(taffy_id));
        }
        self.write_scroll_clip(taffy_id, meta.scroll_clip_mask);

        let self_escaped = meta.attach_parent != meta.dom_parent;
        if self_escaped && let Some(ap) = meta.attach_parent {
            non_direct_cb.insert(ap.to_raw() as usize);
        }
        let has_escaped = self_escaped || escaped_subtree.contains(raw);
        if has_escaped
            && propagate_escape_to_parent
            && let Some(dp) = meta.dom_parent
        {
            escaped_subtree.insert(dp.to_raw() as usize);
        }
        let direct_kids = direct_dom_children_map
            .remove(&node_id.to_raw())
            .unwrap_or_default();
        self.store_meta(
            node_id,
            CachedNodeMeta {
                taffy_id,
                dom_parent: meta.dom_parent,
                attach_parent: meta.attach_parent,
                containing_block: meta.containing_block,
                in_fixed_subtree: meta.in_fixed_subtree,
                position: meta.position,
                ancestor_mask: meta.ancestor_mask,
                self_mask: meta.self_mask,
                child_parent_cands: meta.child_parent_cands,
                scroll_clip_mask: meta.scroll_clip_mask,
                has_explicit_display: meta.has_explicit_display,
                has_explicit_height: meta.has_explicit_height,
                has_non_direct_taffy_children: non_direct_cb.contains(raw),
                has_escaped_out_of_flow_descendant: has_escaped,
                direct_dom_children: direct_kids,
            },
        );
    }

    #[inline]
    pub(crate) fn write_scroll_clip(&mut self, taffy_id: taffy::NodeId, mask: u8) {
        let tidx = usize::from(taffy_id);
        if mask != 0 {
            if self.scroll_clip_axes.len() <= tidx {
                self.scroll_clip_axes.resize(tidx + 1, 0);
            }
            self.scroll_clip_axes[tidx] = mask;
        } else if tidx < self.scroll_clip_axes.len() {
            self.scroll_clip_axes[tidx] = 0;
        }
    }

    pub(crate) fn free_cached_subtree(&mut self, root_node: NodeId) {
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

    pub(crate) fn record_new_text_meta(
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
                direct_dom_children: Vec::new(),
            },
        );
    }

    #[inline]
    pub(crate) fn meta_ref(&self, node_id: NodeId) -> Option<&CachedNodeMeta> {
        self.node_meta.get(node_id.to_raw() as usize)?.as_ref()
    }

    #[inline]
    pub(crate) fn meta_mut(&mut self, node_id: NodeId) -> Option<&mut CachedNodeMeta> {
        self.node_meta.get_mut(node_id.to_raw() as usize)?.as_mut()
    }

    #[inline]
    pub(crate) fn store_meta(&mut self, node_id: NodeId, meta: CachedNodeMeta) {
        let raw = node_id.to_raw() as usize;
        if self.node_meta.len() <= raw {
            self.node_meta.resize(raw + 1, None);
        }
        self.node_meta[raw] = Some(meta);
    }
}
