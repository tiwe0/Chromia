use crate::css_selectors::completely;
use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::layout::budget_tree::BudgetedLayoutTree;
use crate::layout::engine_subtree::CachedNodeMeta;
use crate::layout::fast_hash::DenseBitSet;
use crate::layout::query::{
    DOMRect, compute_scroll_size, taffy_node_client_size, taffy_node_position, taffy_node_size,
};
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::CompiledLayoutRuleIndex;
use crate::layout::rules::LayoutRule;
use crate::layout::viewport::Viewport;
use taffy::prelude::*;

/// The layout engine. Converts a DOM + styles into positioned elements.
pub struct LayoutEngine {
    pub(crate) tree: BudgetedLayoutTree,
    /// Dense table indexed by `node_id.to_raw() as usize` (O(1) slice lookup).
    pub(crate) dom_to_taffy: Vec<Option<taffy::NodeId>>,
    /// Per-DOM-node layout metadata cache for incremental restyle & subtree reuse.
    pub(crate) node_meta: Vec<Option<CachedNodeMeta>>,
    /// Dense bitset indexed by `node_id.to_raw() as usize`.
    pub(crate) fixed_subtree_nodes: DenseBitSet,
    /// Dense bitset indexed by `usize::from(taffy_id)`.
    pub(crate) fixed_taffy_nodes: DenseBitSet,
    /// Dense byte table indexed by `usize::from(taffy_id)` storing overflow
    /// clipping masks (`bit 0` = X clips, `bit 1` = Y clips) for CSSOM View
    /// `scrollWidth`/`scrollHeight` propagation.
    pub(crate) scroll_clip_axes: Vec<u8>,
    /// Reusable DFS visited bitset (avoids per-rebuild allocation).
    pub(crate) visited: DenseBitSet,
    /// Reusable LIFO scratch buffer for pre-collected parent child-rule indices.
    pub(crate) parent_cand_buf: Vec<u32>,
    viewport: Viewport,
    dirty: bool,
    dirty_full: bool,
    pub(crate) dirty_style: Vec<NodeId>,
    pub(crate) dirty_children: Vec<NodeId>,
    last_rules_len: usize,
    last_rules_version: u64,
    last_root_doc: NodeId,
    last_quirks_mode: bool,
    generation: u64,
    root_taffy: Option<taffy::NodeId>,
    incremental_passes: u64,
    full_rebuilds: u64,
}

impl LayoutEngine {
    pub fn new(viewport: Viewport) -> Self {
        Self {
            tree: BudgetedLayoutTree::new(),
            dom_to_taffy: Vec::new(),
            node_meta: Vec::new(),
            fixed_subtree_nodes: DenseBitSet::default(),
            fixed_taffy_nodes: DenseBitSet::default(),
            scroll_clip_axes: Vec::new(),
            visited: DenseBitSet::default(),
            parent_cand_buf: Vec::new(),
            viewport,
            dirty: true,
            dirty_full: true,
            dirty_style: Vec::new(),
            dirty_children: Vec::new(),
            last_rules_len: 0,
            last_rules_version: 0,
            last_root_doc: NodeId::DOCUMENT,
            last_quirks_mode: false,
            generation: 0,
            root_taffy: None,
            incremental_passes: 0,
            full_rebuilds: 0,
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
            self.dirty_full = true;
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Mark layout as dirty (forces a full rebuild on the next layout pass).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.dirty_full = true;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Queue a localized style, class, attribute, or text-content mutation on
    /// `node_id` for incremental restyle without forcing a full-tree rebuild.
    pub fn mark_node_style_dirty(&mut self, node_id: NodeId) {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
        if !self.dirty_full {
            self.dirty_style.push(node_id);
        }
    }

    /// Queue a localized child-list structural mutation on `parent_id` for
    /// incremental dirty-subtree update without forcing a full-tree rebuild.
    pub fn mark_children_dirty(&mut self, parent_id: NodeId) {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
        if !self.dirty_full && self.dirty_children.last() != Some(&parent_id) {
            self.dirty_children.push(parent_id);
        }
    }

    /// The document of the last layout pass.
    pub(crate) fn document(&self) -> NodeId {
        self.last_root_doc
    }

    /// Number of incremental layout passes completed by this engine.
    pub fn incremental_pass_count(&self) -> u64 {
        self.incremental_passes
    }

    /// Number of full layout rebuilds completed by this engine.
    pub fn full_rebuild_count(&self) -> u64 {
        self.full_rebuilds
    }

    /// Number of uncached Taffy layout evaluations executed in the last pass.
    pub fn last_layout_steps(&self) -> usize {
        self.tree.layout_steps()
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
        self.dirty_full = true;
        // Use sentinel version `0` (never emitted by `DomState::rules_version_seq`
        // which starts at `1`) so slice-based and index-based cache namespaces
        // can never alias.
        self.compute_for_root_with_index(dom, root_doc, &rule_index, 0);
        self.last_rules_len = rules.len();
    }

    /// Compute layout for `root_doc` using a cached [`CompiledLayoutRuleIndex`]
    /// (avoids rebuilding selector buckets and re-parsing static CSS rules).
    ///
    /// If the script that asks has to end meanwhile, rules may be missing in the
    /// result, so the next one who asks gets another.
    pub fn compute_for_root_with_index(
        &mut self,
        dom: &Dom,
        root_doc: NodeId,
        rule_index: &CompiledLayoutRuleIndex,
        rules_version: u64,
    ) {
        let ((), is_complete) =
            completely(|| self.lay_out(dom, root_doc, rule_index, rules_version));
        if !is_complete {
            self.mark_dirty();
        }
    }

    fn lay_out(
        &mut self,
        dom: &Dom,
        root_doc: NodeId,
        rule_index: &CompiledLayoutRuleIndex,
        rules_version: u64,
    ) {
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

        let avail = taffy::Size {
            width: AvailableSpace::Definite(self.viewport.width),
            height: AvailableSpace::Definite(self.viewport.height),
        };

        if !self.dirty_full
            && self.last_rules_version == rules_version
            && self.last_root_doc == root_doc
            && self.last_quirks_mode == quirks_mode
            && !self.tree.last_budget_exceeded()
            && self.root_taffy.is_some()
            && self
                .dirty_style
                .len()
                .saturating_add(self.dirty_children.len())
                <= 256
        {
            let _hp_inc = crate::perf_profile::scope(crate::perf_profile::OpKind::LayoutIncr);
            if self.apply_incremental_updates(dom, root_doc, &ctx, rule_index, quirks_mode) {
                if let Some(root_id) = self.root_taffy {
                    self.tree.compute_layout_incremental(root_id, avail);
                }
                self.dirty = false;
                self.dirty_full = false;
                self.dirty_style.clear();
                self.dirty_children.clear();
                self.incremental_passes = self.incremental_passes.saturating_add(1);
                return;
            }
        }

        let _hp_full = crate::perf_profile::scope(crate::perf_profile::OpKind::LayoutFull);
        // Clear previous tree while reusing dense buffer capacities.
        self.tree = BudgetedLayoutTree::new();
        let prev_len = self.dom_to_taffy.len();
        self.dom_to_taffy.fill(None);
        self.node_meta.fill(None);
        self.fixed_subtree_nodes.clear_zeroed(prev_len);
        self.fixed_taffy_nodes.clear_zeroed(prev_len);
        self.scroll_clip_axes.clear();

        // Build taffy tree from DOM rooted at `root_doc`
        let root = self.build_node(dom, root_doc, &ctx, rule_index, quirks_mode);
        self.root_taffy = root;

        // Run layout
        if let Some(root_id) = self.root_taffy {
            self.tree.compute_layout(root_id, avail);
        }

        self.dirty = false;
        self.dirty_full = false;
        self.dirty_style.clear();
        self.dirty_children.clear();
        self.last_rules_len = usize::MAX;
        self.last_rules_version = rules_version;
        self.last_root_doc = root_doc;
        self.last_quirks_mode = quirks_mode;
        self.full_rebuilds = self.full_rebuilds.saturating_add(1);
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

    /// The margins around the box of a node, or `None` if it has no box.
    pub fn computed_margins(&self, node_id: NodeId) -> Option<taffy::Rect<f32>> {
        let box_id = self.dom_to_taffy.get(node_id.to_raw() as usize)?;
        Some(self.tree.layout((*box_id)?)?.margin)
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
