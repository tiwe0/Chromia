use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::display::{Display, Overflow, Position};
use crate::dom::Dom;
use crate::dom::node::{NodeData, NodeId};
use crate::layout::bloom::AncestorMask;
use crate::layout::budget_tree::BudgetedLayoutTree;
use crate::layout::query::{
    DOMRect, compute_scroll_size, resolve_layout_computed, taffy_node_client_size,
    taffy_node_position, taffy_node_size,
};
use crate::layout::resolve::ResolveContext;
use crate::layout::rule_index::CompiledLayoutRuleIndex;
use crate::layout::rules::{LayoutRule, is_non_rendered_tag};
use crate::layout::style_map::computed_to_taffy_with_extras;
use crate::layout::viewport::Viewport;
use std::collections::{HashMap, HashSet};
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
    dom_to_taffy: HashMap<u32, taffy::NodeId>,
    fixed_subtree_nodes: HashSet<u32>,
    fixed_taffy_nodes: HashSet<taffy::NodeId>,
    /// Per-taffy-node overflow clipping mask (`bit 0` = X clips, `bit 1` = Y clips)
    /// for CSSOM View `scrollWidth`/`scrollHeight` propagation.
    scroll_clip_axes: HashMap<taffy::NodeId, u8>,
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
            dom_to_taffy: HashMap::new(),
            fixed_subtree_nodes: HashSet::new(),
            fixed_taffy_nodes: HashSet::new(),
            scroll_clip_axes: HashMap::new(),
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
        // Clear previous tree
        self.tree = BudgetedLayoutTree::new();
        self.dom_to_taffy.clear();
        self.fixed_subtree_nodes.clear();
        self.fixed_taffy_nodes.clear();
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
        self.dom_to_taffy.contains_key(&node_id.to_raw())
    }

    /// Return `true` iff `node_id` or any ancestor in the most recent layout
    /// tree has computed `position: fixed` (O(1) lookup, zero CSS/JS scans).
    pub fn is_in_fixed_subtree(&self, node_id: NodeId) -> bool {
        self.fixed_subtree_nodes.contains(&node_id.to_raw())
    }

    /// Read CSSOM View scrollable `(scrollWidth, scrollHeight)` for `node_id`
    /// from an already-computed layout tree, incorporating unclipped overflowing
    /// descendants while respecting `overflow: hidden | clip | scroll | auto`
    /// on intermediate containers.
    pub fn computed_scroll_size(&self, node_id: NodeId) -> (f64, f64) {
        let Some(&taffy_id) = self.dom_to_taffy.get(&node_id.to_raw()) else {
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
        let taffy_id = match self.dom_to_taffy.get(&node_id.to_raw()) {
            Some(id) => *id,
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
            },
            Finish {
                node_id: NodeId,
                attach_parent: Option<NodeId>,
                style: Box<taffy::Style>,
                is_leaf: bool,
                in_fixed_subtree: bool,
                scroll_clip_mask: u8,
            },
        }
        let mut stack: Vec<Work> = vec![Work::Visit {
            node_id: root,
            dom_parent: None,
            containing_block: root,
            in_fixed_subtree: false,
            ancestor_mask: AncestorMask::EMPTY,
        }];
        let mut visited: HashSet<NodeId> = HashSet::with_capacity(64);
        let mut taffy_children: HashMap<NodeId, Vec<taffy::NodeId>> = HashMap::new();
        let mut steps: usize = 0;

        while let Some(work) = stack.pop() {
            match work {
                Work::Visit {
                    node_id,
                    dom_parent,
                    containing_block,
                    in_fixed_subtree,
                    ancestor_mask,
                } => {
                    if !visited.insert(node_id) {
                        continue;
                    }
                    steps += 1;
                    if steps > LAYOUT_BUILD_LIMIT {
                        panic!(
                            "Layout build cycle from {:?} — visited {} unique nodes",
                            root,
                            visited.len()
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
                            stack.push(Work::Finish {
                                node_id,
                                attach_parent: dom_parent,
                                style: Box::new(style),
                                is_leaf: false,
                                in_fixed_subtree,
                                scroll_clip_mask: 0,
                            });
                            let kids = dom.children(node_id);
                            for c in kids.into_iter().rev() {
                                stack.push(Work::Visit {
                                    node_id: c,
                                    dom_parent: Some(node_id),
                                    containing_block: node_id,
                                    in_fixed_subtree,
                                    ancestor_mask,
                                });
                            }
                        }
                        NodeData::Element(elem) => {
                            let resolved = rule_index.resolve_element_with_mask(
                                dom,
                                node_id,
                                elem,
                                ctx,
                                ancestor_mask,
                            );
                            if !resolved.has_explicit_display
                                && is_non_rendered_tag(&elem.name.local)
                            {
                                continue;
                            }
                            let computed = resolve_layout_computed(resolved.cascaded);
                            if let Some(CssValue::Display(Display::None)) =
                                computed.get(&PropertyId::Display)
                            {
                                continue;
                            }

                            let mut taffy_style = computed_to_taffy_with_extras(
                                &computed,
                                ctx,
                                &resolved.insets,
                                &resolved.explicit_borders,
                            );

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

                            let pos = match computed.get(&PropertyId::Position) {
                                Some(CssValue::Position(p)) => *p,
                                _ => Position::Static,
                            };
                            let is_fixed_subtree =
                                in_fixed_subtree || matches!(pos, Position::Fixed);
                            if is_fixed_subtree {
                                self.fixed_subtree_nodes.insert(node_id.to_raw());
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

                            let clips_axis = |prop: PropertyId| {
                                matches!(
                                    computed.get(&prop),
                                    Some(CssValue::Overflow(
                                        Overflow::Hidden
                                            | Overflow::Scroll
                                            | Overflow::Auto
                                            | Overflow::Clip
                                    ))
                                )
                            };
                            // CSS Overflow §3: `<body>` overflow propagates to the viewport
                            // (`<html>`), so never trap scroll extent inside `<body>`.
                            let scroll_clip_mask = if elem.name.local.eq_ignore_ascii_case("body") {
                                0
                            } else {
                                u8::from(clips_axis(PropertyId::OverflowX))
                                    | (u8::from(clips_axis(PropertyId::OverflowY)) << 1)
                            };

                            stack.push(Work::Finish {
                                node_id,
                                attach_parent,
                                style: Box::new(taffy_style),
                                is_leaf: false,
                                in_fixed_subtree: is_fixed_subtree,
                                scroll_clip_mask,
                            });
                            let kids = dom.children(node_id);
                            if !kids.is_empty() {
                                let child_mask =
                                    ancestor_mask.union(rule_index.element_ancestor_mask(elem));
                                for c in kids.into_iter().rev() {
                                    stack.push(Work::Visit {
                                        node_id: c,
                                        dom_parent: Some(node_id),
                                        containing_block: child_cb,
                                        in_fixed_subtree: is_fixed_subtree,
                                        ancestor_mask: child_mask,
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
                            stack.push(Work::Finish {
                                node_id,
                                attach_parent: dom_parent,
                                style: Box::new(style),
                                is_leaf: true,
                                in_fixed_subtree,
                                scroll_clip_mask: 0,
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
                } => {
                    let taffy_id = if is_leaf {
                        self.tree.new_leaf(*style)
                    } else {
                        let children = taffy_children.remove(&node_id).unwrap_or_default();
                        self.tree.new_with_children(*style, &children)
                    };
                    self.dom_to_taffy.insert(node_id.to_raw(), taffy_id);
                    if in_fixed_subtree {
                        self.fixed_taffy_nodes.insert(taffy_id);
                    }
                    if scroll_clip_mask != 0 {
                        self.scroll_clip_axes.insert(taffy_id, scroll_clip_mask);
                    }
                    if let Some(parent_id) = attach_parent {
                        taffy_children.entry(parent_id).or_default().push(taffy_id);
                    }
                }
            }
        }
        self.dom_to_taffy.get(&root.to_raw()).copied()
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
