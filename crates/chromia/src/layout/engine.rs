use crate::css_values::types::display::Position;
use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::layout::bloom::AncestorMask;
use crate::layout::budget_tree::BudgetedLayoutTree;
use crate::layout::fast_hash::{DenseBitSet, FastMap};
use crate::layout::query::{
    DOMRect, compute_scroll_size, taffy_node_client_size, taffy_node_position, taffy_node_size,
};
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::{CompiledLayoutRuleIndex, TreeResolveInput};
use crate::layout::rules::{LayoutRule, is_non_rendered_tag};
use crate::layout::viewport::Viewport;
use taffy::prelude::*;

/// Step limit for the iterative DOM walk in `build_node`. A correct DOM has
/// at most `nodes.len()` unique ids; if the walker takes more steps than this
/// it is iterating a cycle and we panic with a clear message rather than
/// running until OS abort. 100K is several orders of magnitude beyond any
/// real document.
const LAYOUT_BUILD_LIMIT: usize = 100_000;

/// The layout engine. Converts a DOM + styles into positioned elements.
pub struct LayoutEngine {
    tree: BudgetedLayoutTree,
    /// Dense table indexed by `node_id.to_raw() as usize` (O(1) slice lookup).
    dom_to_taffy: Vec<Option<taffy::NodeId>>,
    /// Dense bitset indexed by `node_id.to_raw() as usize`.
    fixed_subtree_nodes: DenseBitSet,
    /// Dense bitset indexed by `usize::from(taffy_id)`.
    fixed_taffy_nodes: DenseBitSet,
    /// Dense byte table indexed by `usize::from(taffy_id)` storing overflow
    /// clipping masks (`bit 0` = X clips, `bit 1` = Y clips) for CSSOM View
    /// `scrollWidth`/`scrollHeight` propagation.
    scroll_clip_axes: Vec<u8>,
    /// Reusable DFS visited bitset (avoids per-rebuild allocation).
    visited: DenseBitSet,
    /// Reusable LIFO scratch buffer for pre-collected parent child-rule indices.
    parent_cand_buf: Vec<u32>,
    viewport: Viewport,
    dirty: bool,
    last_rules_len: usize,
    last_rules_version: u64,
    last_root_doc: NodeId,
    generation: u64,
    root_taffy: Option<taffy::NodeId>,
}

impl LayoutEngine {
    pub fn new(viewport: Viewport) -> Self {
        Self {
            tree: BudgetedLayoutTree::new(),
            dom_to_taffy: Vec::new(),
            fixed_subtree_nodes: DenseBitSet::default(),
            fixed_taffy_nodes: DenseBitSet::default(),
            scroll_clip_axes: Vec::new(),
            visited: DenseBitSet::default(),
            parent_cand_buf: Vec::new(),
            viewport,
            dirty: true,
            last_rules_len: 0,
            last_rules_version: 0,
            last_root_doc: NodeId::DOCUMENT,
            generation: 0,
            root_taffy: None,
        }
    }

    /// Current layout viewport.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Update the layout viewport (e.g. from the active `StealthProfile`).
    /// Marks layout dirty when width, height, or DPR changes.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        if (viewport.width - self.viewport.width).abs() > f32::EPSILON
            || (viewport.height - self.viewport.height).abs() > f32::EPSILON
            || (viewport.device_pixel_ratio - self.viewport.device_pixel_ratio).abs() > f32::EPSILON
        {
            self.viewport = viewport;
            self.dirty = true;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Mark layout as dirty (needs recomputation).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Monotonic counter incremented on every DOM, stylesheet, or viewport
    /// invalidation (`mark_dirty` / `set_viewport`), used to cache per-document
    /// CSS rules cleanly.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns true if layout needs to be (re)computed for `NodeId::DOCUMENT`
    /// with `rules_len` rules.
    pub fn needs_layout(&self, rules_len: usize) -> bool {
        self.needs_layout_for(NodeId::DOCUMENT, rules_len)
    }

    /// Returns true if layout needs to be (re)computed for `root_doc` with
    /// `rules_len` rules.
    pub fn needs_layout_for(&self, root_doc: NodeId, rules_len: usize) -> bool {
        self.dirty || self.last_rules_len != rules_len || self.last_root_doc != root_doc
    }

    /// Returns true if layout needs to be (re)computed for `root_doc` using a
    /// pre-compiled [`CompiledLayoutRuleIndex`] stamped with `rules_version`.
    pub fn needs_layout_for_index(&self, root_doc: NodeId, rules_version: u64) -> bool {
        self.dirty || self.last_rules_version != rules_version || self.last_root_doc != root_doc
    }

    /// Compute layout for the entire DOM tree (inline styles only).
    pub fn compute(&mut self, dom: &Dom) {
        self.compute_with_rules(dom, &[]);
    }

    /// Compute layout for the main document (`NodeId::DOCUMENT`) using parsed
    /// stylesheet rules plus inline `style="..."` attributes.
    pub fn compute_with_rules(&mut self, dom: &Dom, rules: &[LayoutRule<'_>]) {
        self.compute_for_root_with_rules(dom, NodeId::DOCUMENT, rules);
    }

    /// Compute layout for any `NodeData::Document` root (`NodeId::DOCUMENT` or
    /// an iframe's document node) using its scoped stylesheet rules plus inline
    /// `style="..."` attributes.
    pub fn compute_for_root_with_rules(
        &mut self,
        dom: &Dom,
        root_doc: NodeId,
        rules: &[LayoutRule<'_>],
    ) {
        let rule_index = CompiledLayoutRuleIndex::from_layout_rules(rules);
        // Use sentinel version `0` (never emitted by `DomState::rules_version_seq`
        // which starts at `1`) so slice-based and index-based cache namespaces
        // can never alias.
        self.compute_for_root_with_index(dom, root_doc, &rule_index, 0);
        self.last_rules_len = rules.len();
    }

    /// Compute layout for `root_doc` using a cached [`CompiledLayoutRuleIndex`]
    /// (avoids rebuilding selector buckets and re-parsing static CSS rules).
    pub fn compute_for_root_with_index(
        &mut self,
        dom: &Dom,
        root_doc: NodeId,
        rule_index: &CompiledLayoutRuleIndex,
        rules_version: u64,
    ) {
        // Clear previous tree while reusing dense buffer capacities.
        self.tree = BudgetedLayoutTree::new();
        let prev_len = self.dom_to_taffy.len();
        self.dom_to_taffy.fill(None);
        self.fixed_subtree_nodes.clear_zeroed(prev_len);
        self.fixed_taffy_nodes.clear_zeroed(prev_len);
        self.scroll_clip_axes.clear();

        let ctx = ResolveContext {
            font_size: 16.0,
            root_font_size: 16.0,
            viewport_w: self.viewport.width,
            viewport_h: self.viewport.height,
        };

        // Quirks mode applies when the document has no `<!DOCTYPE ...>` node.
        let quirks_mode = !dom.children(root_doc).into_iter().any(|cid| {
            matches!(
                dom.get(cid).map(|n| &n.data),
                Some(NodeData::DocumentType { .. })
            )
        });

        // Build taffy tree from DOM rooted at `root_doc`
        let root = self.build_node(dom, root_doc, &ctx, rule_index, quirks_mode);
        self.root_taffy = root;

        // Run layout
        if let Some(root_id) = self.root_taffy {
            let avail = taffy::Size {
                width: AvailableSpace::Definite(self.viewport.width),
                height: AvailableSpace::Definite(self.viewport.height),
            };
            self.tree.compute_layout(root_id, avail);
        }

        self.dirty = false;
        self.last_rules_len = usize::MAX;
        self.last_rules_version = rules_version;
        self.last_root_doc = root_doc;
    }

    /// Ensure layout is computed (lazy, inline styles only).
    pub fn ensure_computed(&mut self, dom: &Dom) {
        self.ensure_computed_with_rules(dom, &[]);
    }

    /// Ensure layout is computed (lazy) using parsed stylesheet rules.
    pub fn ensure_computed_with_rules(&mut self, dom: &Dom, rules: &[LayoutRule<'_>]) {
        if self.needs_layout(rules.len()) {
            self.compute_with_rules(dom, rules);
        }
    }

    /// Return `true` iff `node_id` has a live node in the most recent layout tree
    /// (i.e. connected and not skipped by `display: none` or non-rendered tags).
    pub fn has_layout_node(&self, node_id: NodeId) -> bool {
        self.dom_to_taffy
            .get(node_id.to_raw() as usize)
            .copied()
            .flatten()
            .is_some()
    }

    /// Return `true` iff `node_id` or any ancestor in the most recent layout
    /// tree has computed `position: fixed` (O(1) lookup, zero CSS/JS scans).
    pub fn is_in_fixed_subtree(&self, node_id: NodeId) -> bool {
        self.fixed_subtree_nodes.contains(node_id.to_raw() as usize)
    }

    /// Read CSSOM View scrollable `(scrollWidth, scrollHeight)` for `node_id`
    /// from an already-computed layout tree, incorporating unclipped overflowing
    /// descendants while respecting `overflow: hidden | clip | scroll | auto`
    /// on intermediate containers.
    pub fn computed_scroll_size(&self, node_id: NodeId) -> (f64, f64) {
        let Some(taffy_id) = self
            .dom_to_taffy
            .get(node_id.to_raw() as usize)
            .copied()
            .flatten()
        else {
            return (0.0, 0.0);
        };
        compute_scroll_size(
            &self.tree,
            taffy_id,
            Some(taffy_id) == self.root_taffy,
            &self.fixed_taffy_nodes,
            &self.scroll_clip_axes,
            LAYOUT_BUILD_LIMIT,
        )
    }

    /// Read the bounding rect from an already-computed layout tree.
    pub fn computed_bounding_rect(&self, node_id: NodeId) -> DOMRect {
        // Accumulate absolute position by walking up the taffy tree
        let taffy_id = match self
            .dom_to_taffy
            .get(node_id.to_raw() as usize)
            .copied()
            .flatten()
        {
            Some(id) => id,
            None => return DOMRect::default(),
        };

        let layout = match self.tree.layout(taffy_id) {
            Some(l) => *l,
            None => return DOMRect::default(),
        };

        // Get absolute position by summing ancestor positions
        let (abs_x, abs_y) = self.absolute_position(taffy_id);

        // DOMRect::new quantizes to 1/64 px via LayoutUnit (Blink-coherent).
        DOMRect::new(
            abs_x as f64,
            abs_y as f64,
            layout.size.width as f64,
            layout.size.height as f64,
        )
    }

    /// Read offsetWidth from an already-computed layout tree.
    pub fn computed_offset_width(&self, node_id: NodeId) -> f64 {
        self.taffy_size(node_id).0
    }

    /// Read offsetHeight from an already-computed layout tree.
    pub fn computed_offset_height(&self, node_id: NodeId) -> f64 {
        self.taffy_size(node_id).1
    }

    /// Read clientWidth (padding box) from an already-computed layout tree.
    pub fn computed_client_width(&self, node_id: NodeId) -> f64 {
        self.taffy_client_size(node_id).0
    }

    /// Read clientHeight (padding box) from an already-computed layout tree.
    pub fn computed_client_height(&self, node_id: NodeId) -> f64 {
        self.taffy_client_size(node_id).1
    }

    /// Read offsetTop from an already-computed layout tree.
    pub fn computed_offset_top(&self, node_id: NodeId) -> f64 {
        self.taffy_position(node_id).1
    }

    /// Read offsetLeft from an already-computed layout tree.
    pub fn computed_offset_left(&self, node_id: NodeId) -> f64 {
        self.taffy_position(node_id).0
    }

    /// Get the bounding rect of a node (inline styles only).
    pub fn get_bounding_rect(&mut self, dom: &Dom, node_id: NodeId) -> DOMRect {
        self.get_bounding_rect_with_rules(dom, &[], node_id)
    }

    /// Get the bounding rect of a node using stylesheet rules + inline styles.
    pub fn get_bounding_rect_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> DOMRect {
        self.ensure_computed_with_rules(dom, rules);
        self.computed_bounding_rect(node_id)
    }

    /// Get offsetWidth (width including padding + border).
    pub fn get_offset_width(&mut self, dom: &Dom, node_id: NodeId) -> f64 {
        self.get_offset_width_with_rules(dom, &[], node_id)
    }

    /// Get offsetWidth using stylesheet rules + inline styles.
    pub fn get_offset_width_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> f64 {
        self.ensure_computed_with_rules(dom, rules);
        self.taffy_size(node_id).0
    }

    /// Get offsetHeight.
    pub fn get_offset_height(&mut self, dom: &Dom, node_id: NodeId) -> f64 {
        self.get_offset_height_with_rules(dom, &[], node_id)
    }

    /// Get offsetHeight using stylesheet rules + inline styles.
    pub fn get_offset_height_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> f64 {
        self.ensure_computed_with_rules(dom, rules);
        self.taffy_size(node_id).1
    }

    /// Get clientWidth (padding-box width: content + padding, excluding border).
    pub fn get_client_width(&mut self, dom: &Dom, node_id: NodeId) -> f64 {
        self.get_client_width_with_rules(dom, &[], node_id)
    }

    /// Get clientWidth using stylesheet rules + inline styles.
    pub fn get_client_width_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> f64 {
        self.ensure_computed_with_rules(dom, rules);
        self.taffy_client_size(node_id).0
    }

    /// Get clientHeight (padding-box height: content + padding, excluding border).
    pub fn get_client_height(&mut self, dom: &Dom, node_id: NodeId) -> f64 {
        self.get_client_height_with_rules(dom, &[], node_id)
    }

    /// Get clientHeight using stylesheet rules + inline styles.
    pub fn get_client_height_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> f64 {
        self.ensure_computed_with_rules(dom, rules);
        self.taffy_client_size(node_id).1
    }

    /// Get offsetTop (position relative to offsetParent).
    pub fn get_offset_top(&mut self, dom: &Dom, node_id: NodeId) -> f64 {
        self.get_offset_top_with_rules(dom, &[], node_id)
    }

    /// Get offsetTop using stylesheet rules + inline styles.
    pub fn get_offset_top_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> f64 {
        self.ensure_computed_with_rules(dom, rules);
        self.taffy_position(node_id).1
    }

    /// Get offsetLeft.
    pub fn get_offset_left(&mut self, dom: &Dom, node_id: NodeId) -> f64 {
        self.get_offset_left_with_rules(dom, &[], node_id)
    }

    /// Get offsetLeft using stylesheet rules + inline styles.
    pub fn get_offset_left_with_rules(
        &mut self,
        dom: &Dom,
        rules: &[LayoutRule<'_>],
        node_id: NodeId,
    ) -> f64 {
        self.ensure_computed_with_rules(dom, rules);
        self.taffy_position(node_id).0
    }

    // --- Internal ---

    /// Build a taffy subtree rooted at `root`. Iterative pre-order Visit +
    /// post-order Finish:
    /// - `Visit` resolves styles, skips `display: none` subtrees, and tracks
    ///   each element's CSS containing block (CSS 2.2 §10.1: `position: fixed`
    ///   uses the Initial Containing Block `NodeId::DOCUMENT`; `position:
    ///   absolute` uses the nearest positioned ancestor, or `NodeId::DOCUMENT`
    ///   if none exists).
    /// - `Finish` constructs the taffy node from its collected children and
    ///   attaches it to its containing block's child list.
    /// `visited` + step counter guard against arena cycles (impossible given
    /// the cycle assertions in `Dom::append_child`/`insert_before`, but
    /// provides a clear panic if state ever becomes corrupt).
    fn build_node(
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
                attach_parent: Option<NodeId>,
                style: Box<taffy::Style>,
                is_leaf: bool,
                in_fixed_subtree: bool,
                scroll_clip_mask: u8,
                truncate_parent_cands: u32,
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
                            // Initial Containing Block (CSS 2.2 §10.1):
                            // definite viewport width × viewport height so
                            // `height: 100%` and ICB-attached `position:
                            // absolute/fixed` elements resolve to the layout
                            // viewport while normal-flow block children can
                            // still grow taller than the viewport.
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
                                attach_parent: dom_parent,
                                style: Box::new(style),
                                is_leaf: false,
                                in_fixed_subtree,
                                scroll_clip_mask: 0,
                                truncate_parent_cands: trunc,
                            });
                            let kids = dom.children(node_id);
                            for c in kids.into_iter().rev() {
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
                                    has_children,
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

                            // Quirks Mode: an unstyled `<html>`/`<body>`
                            // stretches to the viewport height (CSS Quirks
                            // Mode §3.3).
                            if quirks_mode
                                && !resolved.has_explicit_height
                                && (elem.name.local.eq_ignore_ascii_case("html")
                                    || elem.name.local.eq_ignore_ascii_case("body"))
                            {
                                taffy_style.min_size.height = Dimension::length(ctx.viewport_h);
                            }

                            let pos = resolved.position;
                            let is_fixed_subtree =
                                in_fixed_subtree || matches!(pos, Position::Fixed);
                            if is_fixed_subtree {
                                self.fixed_subtree_nodes.insert(node_id.to_raw() as usize);
                            }
                            let attach_parent = match pos {
                                Position::Fixed => Some(root),
                                Position::Absolute => Some(containing_block),
                                _ => dom_parent,
                            };
                            let child_cb = match pos {
                                Position::Relative
                                | Position::Absolute
                                | Position::Fixed
                                | Position::Sticky => node_id,
                                Position::Static => containing_block,
                            };

                            // CSS Overflow §3: `<body>` overflow propagates to the viewport
                            // (`<html>`), so never trap scroll extent inside `<body>`.
                            let scroll_clip_mask = if elem.name.local.eq_ignore_ascii_case("body") {
                                0
                            } else {
                                resolved.scroll_clip_mask
                            };

                            let child_cand_len =
                                (self.parent_cand_buf.len() - child_cand_start) as u32;
                            stack.push(Work::Finish {
                                node_id,
                                attach_parent,
                                style: Box::new(taffy_style),
                                is_leaf: !has_children,
                                in_fixed_subtree: is_fixed_subtree,
                                scroll_clip_mask,
                                truncate_parent_cands: child_cand_start as u32,
                            });
                            if has_children {
                                let child_mask = ancestor_mask.union(elem_mask);
                                let kids = dom.children(node_id);
                                for c in kids.into_iter().rev() {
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
                            let char_count = text.chars().count() as f32;
                            let width = char_count * ctx.font_size * 0.6;
                            let height = ctx.font_size * 1.2;
                            let style = taffy::Style {
                                size: taffy::Size {
                                    width: Dimension::length(width),
                                    height: Dimension::length(height),
                                },
                                ..Default::default()
                            };
                            let trunc = self.parent_cand_buf.len() as u32;
                            stack.push(Work::Finish {
                                node_id,
                                attach_parent: dom_parent,
                                style: Box::new(style),
                                is_leaf: true,
                                in_fixed_subtree,
                                scroll_clip_mask: 0,
                                truncate_parent_cands: trunc,
                            });
                        }
                        _ => {}
                    }
                }
                Work::Finish {
                    node_id,
                    attach_parent,
                    style,
                    is_leaf,
                    in_fixed_subtree,
                    scroll_clip_mask,
                    truncate_parent_cands,
                } => {
                    self.parent_cand_buf
                        .truncate(truncate_parent_cands as usize);
                    let taffy_id = if is_leaf {
                        self.tree.new_leaf(*style)
                    } else {
                        let children = taffy_children.remove(&node_id.to_raw()).unwrap_or_default();
                        self.tree.new_with_children(*style, &children)
                    };
                    let raw = node_id.to_raw() as usize;
                    if self.dom_to_taffy.len() <= raw {
                        self.dom_to_taffy.resize(raw + 1, None);
                    }
                    self.dom_to_taffy[raw] = Some(taffy_id);
                    let tidx = usize::from(taffy_id);
                    if in_fixed_subtree {
                        self.fixed_taffy_nodes.insert(tidx);
                    }
                    if scroll_clip_mask != 0 {
                        if self.scroll_clip_axes.len() <= tidx {
                            self.scroll_clip_axes.resize(tidx + 1, 0);
                        }
                        self.scroll_clip_axes[tidx] = scroll_clip_mask;
                    }
                    if let Some(parent_id) = attach_parent {
                        taffy_children
                            .entry(parent_id.to_raw())
                            .or_default()
                            .push(taffy_id);
                    }
                }
            }
        }
        self.dom_to_taffy
            .get(root.to_raw() as usize)
            .copied()
            .flatten()
    }

    fn absolute_position(&self, taffy_id: taffy::NodeId) -> (f32, f32) {
        let mut x = 0.0f32;
        let mut y = 0.0f32;
        let mut current = taffy_id;
        loop {
            if let Some(layout) = self.tree.layout(current) {
                x += layout.location.x;
                y += layout.location.y;
            }
            match self.tree.parent(current) {
                Some(parent) => current = parent,
                None => break,
            }
        }
        (x, y)
    }

    fn taffy_size(&self, node_id: NodeId) -> (f64, f64) {
        taffy_node_size(&self.tree, &self.dom_to_taffy, node_id.to_raw())
    }

    fn taffy_client_size(&self, node_id: NodeId) -> (f64, f64) {
        taffy_node_client_size(&self.tree, &self.dom_to_taffy, node_id.to_raw())
    }

    fn taffy_position(&self, node_id: NodeId) -> (f64, f64) {
        taffy_node_position(&self.tree, &self.dom_to_taffy, node_id.to_raw())
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
