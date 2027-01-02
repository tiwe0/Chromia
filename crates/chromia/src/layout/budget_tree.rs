//! Budgeted Taffy layout tree with multi-entry associative measurement caching
//! and hard step/time/depth guards.
//!
//! Why this exists instead of `taffy::TaffyTree`:
//! 1. `taffy 0.12`'s built-in `Cache` uses 9 direct-mapped slots where
//!    `AvailableSpace::MaxContent` and every `AvailableSpace::Definite(w)`
//!    collide in Slot 5 (and distinct known widths collide in Slot 1). On deep
//!    nested `display: flex` trees (`react-native-web` on `x.com/home`, 20–30+
//!    levels deep), alternating `MaxContent` / `MinContent` / `Definite(w)`
//!    measurements thrash those single slots at every level, causing an
//!    exponential $O(2^d)$–$O(3^d)$ blowup (15–31 seconds per layout pass).
//!    A bounded associative per-node measurement cache eliminates slot
//!    thrashing and brings nested flex layout back to $O(N)$ (< 5 ms).
//! 2. Because layout runs synchronously on a tab's single-threaded Tokio OS
//!    thread, neither `V8DeadlineWatcher` nor `tokio::time::timeout` can
//!    preempt an unbounded Rust layout recursion. Hard caps on cache-miss
//!    steps, wall-clock duration, and recursion depth guarantee every layout
//!    pass returns finite boxes in bounded time even on adversarial CSS trees.

use std::time::{Duration, Instant};

use taffy::prelude::*;
use taffy::{
    BlockContext, CacheTree, DetailedGridInfo, LayoutBlockContainer, LayoutFlexboxContainer,
    LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree, MaybeResolve, Point,
    RequestedAxis, RoundTree, RunMode, SizingMode, TraversePartialTree, TraverseTree,
    compute_block_layout, compute_cached_layout, compute_flexbox_layout, compute_grid_layout,
    compute_hidden_layout, compute_leaf_layout, compute_root_layout,
};

/// Maximum distinct `RunMode::ComputeSize` measurements retained per node.
/// Real nested flexbox/grid containers typically query 3–10 distinct constraint
/// tuples per node; 64 eliminates cache-slot thrashing while bounding memory.
const MAX_MEASURE_CACHE_ENTRIES: usize = 64;

/// Default maximum cache-miss layout evaluations allowed in a single layout pass.
pub(crate) const DEFAULT_MAX_LAYOUT_STEPS: usize = 120_000;

/// Default maximum wall-clock duration allowed for a single layout pass.
/// Scaled 10× in unoptimized debug builds so large-DOM tests (`20,000+` nodes)
/// do not falsely trip the production `120ms` release-build deadline.
pub(crate) const DEFAULT_MAX_LAYOUT_DURATION: Duration = if cfg!(debug_assertions) {
    Duration::from_millis(1_200)
} else {
    Duration::from_millis(120)
};

/// Maximum recursive layout nesting depth before returning a bounded fallback.
const MAX_LAYOUT_DEPTH: usize = 96;

/// Sample `Instant::now()` every N cache-miss steps to avoid clock syscalls on
/// hot paths while keeping worst-case overshoot under a few milliseconds.
const DEADLINE_CHECK_STRIDE: usize = 256;

#[inline]
fn f32_bits_key(v: f32) -> u32 {
    if v == 0.0 {
        0.0f32.to_bits()
    } else if v.is_nan() {
        0x7fc0_0000
    } else {
        v.to_bits()
    }
}

#[inline]
fn opt_f32_key(v: Option<f32>) -> Option<u32> {
    v.map(f32_bits_key)
}

#[inline]
fn avail_space_key(a: AvailableSpace) -> (u8, u32) {
    match a {
        AvailableSpace::Definite(v) => (0, f32_bits_key(v)),
        AvailableSpace::MinContent => (1, 0),
        AvailableSpace::MaxContent => (2, 0),
    }
}

#[inline]
fn axis_key(axis: RequestedAxis) -> u8 {
    match axis {
        RequestedAxis::Horizontal => 0,
        RequestedAxis::Vertical => 1,
        RequestedAxis::Both => 2,
    }
}

#[inline]
fn sizing_mode_key(mode: SizingMode) -> u8 {
    match mode {
        SizingMode::ContentSize => 0,
        SizingMode::InherentSize => 1,
    }
}

/// Associative key for `RunMode::ComputeSize` measurements.
/// Mirrors `taffy::Cache`'s `x_axis_parent_size()` equivalence (matching
/// `parent_size.width` while ignoring `parent_size.height`) so vertical flex
/// measurements reuse cached widths without false misses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MeasureCacheKey {
    known_w: Option<u32>,
    known_h: Option<u32>,
    avail_w: (u8, u32),
    avail_h: (u8, u32),
    parent_w: Option<u32>,
    axis: u8,
    sizing_mode: u8,
    collapsible_margins: u8,
}

impl MeasureCacheKey {
    #[inline]
    fn from_input(input: &LayoutInput) -> Self {
        Self {
            known_w: opt_f32_key(input.known_dimensions.width),
            known_h: opt_f32_key(input.known_dimensions.height),
            avail_w: avail_space_key(input.available_space.width),
            avail_h: avail_space_key(input.available_space.height),
            parent_w: opt_f32_key(input.parent_size.width),
            axis: axis_key(input.axis),
            sizing_mode: sizing_mode_key(input.sizing_mode),
            collapsible_margins: u8::from(input.vertical_margins_are_collapsible.start)
                | (u8::from(input.vertical_margins_are_collapsible.end) << 1),
        }
    }
}

/// Exact key for `RunMode::PerformLayout` final layout caching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FinalCacheKey {
    measure: MeasureCacheKey,
    parent_h: Option<u32>,
}

impl FinalCacheKey {
    #[inline]
    fn from_input(input: &LayoutInput) -> Self {
        Self {
            measure: MeasureCacheKey::from_input(input),
            parent_h: opt_f32_key(input.parent_size.height),
        }
    }
}

struct LayoutNode {
    style: Style,
    children: Vec<NodeId>,
    parent: Option<NodeId>,
    unrounded_layout: Layout,
    final_layout: Layout,
    final_cache: Option<(FinalCacheKey, LayoutOutput)>,
    measure_cache: Vec<(MeasureCacheKey, Size<f32>)>,
    measure_cache_cursor: usize,
    alive: bool,
}

impl LayoutNode {
    fn new(style: Style, children: Vec<NodeId>) -> Self {
        Self {
            style,
            children,
            parent: None,
            unrounded_layout: Layout::new(),
            final_layout: Layout::new(),
            final_cache: None,
            measure_cache: Vec::new(),
            measure_cache_cursor: 0,
            alive: true,
        }
    }

    #[inline]
    fn cache_get(&self, input: &LayoutInput) -> Option<LayoutOutput> {
        match input.run_mode {
            RunMode::PerformLayout => {
                let key = FinalCacheKey::from_input(input);
                self.final_cache
                    .filter(|(k, _)| *k == key)
                    .map(|(_, out)| out)
            }
            RunMode::ComputeSize => {
                let key = MeasureCacheKey::from_input(input);
                for (k, size) in &self.measure_cache {
                    if *k == key {
                        return Some(LayoutOutput::from_outer_size(*size));
                    }
                }
                None
            }
            RunMode::PerformHiddenLayout => None,
        }
    }

    #[inline]
    fn cache_store(&mut self, input: &LayoutInput, output: LayoutOutput) {
        match input.run_mode {
            RunMode::PerformLayout => {
                let key = FinalCacheKey::from_input(input);
                self.final_cache = Some((key, output));
            }
            RunMode::ComputeSize => {
                let key = MeasureCacheKey::from_input(input);
                for (k, size) in &mut self.measure_cache {
                    if *k == key {
                        *size = output.size;
                        return;
                    }
                }
                if self.measure_cache.len() < MAX_MEASURE_CACHE_ENTRIES {
                    self.measure_cache.push((key, output.size));
                } else {
                    let slot = self.measure_cache_cursor % MAX_MEASURE_CACHE_ENTRIES;
                    self.measure_cache[slot] = (key, output.size);
                    self.measure_cache_cursor = slot.wrapping_add(1);
                }
            }
            RunMode::PerformHiddenLayout => {}
        }
    }

    #[inline]
    fn cache_clear(&mut self) {
        self.final_cache = None;
        self.measure_cache.clear();
        self.measure_cache_cursor = 0;
    }
}

/// Flat-arena Taffy tree with multi-entry associative measurement caching and
/// deterministic step/wall-clock/depth budgets.
pub(crate) struct BudgetedLayoutTree {
    nodes: Vec<LayoutNode>,
    free_slots: Vec<usize>,
    steps: usize,
    max_steps: usize,
    deadline: Instant,
    depth: usize,
    budget_exceeded: bool,
    last_budget_exceeded: bool,
}

impl BudgetedLayoutTree {
    pub(crate) fn new() -> Self {
        Self {
            nodes: Vec::new(),
            free_slots: Vec::new(),
            steps: 0,
            max_steps: DEFAULT_MAX_LAYOUT_STEPS,
            deadline: Instant::now() + DEFAULT_MAX_LAYOUT_DURATION,
            depth: 0,
            budget_exceeded: false,
            last_budget_exceeded: false,
        }
    }

    /// How many boxes there are.
    pub(crate) fn len(&self) -> usize {
        self.nodes.len() - self.free_slots.len()
    }

    fn alloc_slot(&mut self, style: Style, children: Vec<NodeId>) -> NodeId {
        if let Some(slot) = self.free_slots.pop() {
            let node = &mut self.nodes[slot];
            node.style = style;
            node.children = children;
            node.parent = None;
            node.unrounded_layout = Layout::new();
            node.final_layout = Layout::new();
            node.cache_clear();
            node.alive = true;
            NodeId::from(slot)
        } else {
            let id = NodeId::from(self.nodes.len());
            self.nodes.push(LayoutNode::new(style, children));
            id
        }
    }

    pub(crate) fn new_leaf(&mut self, style: Style) -> NodeId {
        self.alloc_slot(style, Vec::new())
    }

    pub(crate) fn new_with_children(&mut self, style: Style, children: &[NodeId]) -> NodeId {
        let id = self.alloc_slot(style, children.to_vec());
        for &child in children {
            let child_idx = usize::from(child);
            if let Some(node) = self.nodes.get_mut(child_idx) {
                node.parent = Some(id);
            }
        }
        id
    }

    /// Clear `final_cache` and `measure_cache` ONLY along the ancestor chain
    /// from `node_id` up to the layout root, leaving untouched subtrees cached.
    pub(crate) fn mark_dirty_ancestors(&mut self, node_id: NodeId) {
        let mut cur = Some(node_id);
        let limit = self.nodes.len().saturating_add(1);
        let mut guard = 0usize;
        while let Some(id) = cur {
            let Some(node) = self.nodes.get_mut(usize::from(id)) else {
                break;
            };
            node.cache_clear();
            cur = node.parent;
            guard += 1;
            if guard > limit {
                break;
            }
        }
    }

    /// Update `node_id`'s Taffy style in place. Returns `true` and invalidates
    /// ancestor caches iff `new_style != current_style`.
    pub(crate) fn set_style(&mut self, node_id: NodeId, new_style: Style) -> bool {
        let idx = usize::from(node_id);
        if self.nodes[idx].style == new_style {
            return false;
        }
        self.nodes[idx].style = new_style;
        self.mark_dirty_ancestors(node_id);
        true
    }

    /// Replace `parent_id`'s child list, updating `parent` links on detached
    /// and newly attached children and invalidating `parent_id`'s ancestor caches.
    pub(crate) fn set_children(&mut self, parent_id: NodeId, new_children: &[NodeId]) {
        let pidx = usize::from(parent_id);
        let old_children = std::mem::take(&mut self.nodes[pidx].children);
        for old_c in old_children {
            if let Some(node) = self.nodes.get_mut(usize::from(old_c))
                && node.parent == Some(parent_id)
            {
                node.parent = None;
            }
        }
        self.nodes[pidx].children.extend_from_slice(new_children);
        for &child in new_children {
            if let Some(node) = self.nodes.get_mut(usize::from(child)) {
                node.parent = Some(parent_id);
            }
        }
        self.mark_dirty_ancestors(parent_id);
    }

    /// Iteratively detach and recycle `root_taffy` and all of its Taffy
    /// descendants into `self.free_slots` so infinite scrolling never leaks slots.
    pub(crate) fn remove_subtree_slots(&mut self, root_taffy: NodeId) {
        let mut stack = vec![root_taffy];
        while let Some(id) = stack.pop() {
            let idx = usize::from(id);
            let Some(node) = self.nodes.get_mut(idx) else {
                continue;
            };
            if !node.alive {
                continue;
            }
            node.alive = false;
            node.parent = None;
            node.cache_clear();
            node.unrounded_layout = Layout::new();
            node.final_layout = Layout::new();
            let kids = std::mem::take(&mut node.children);
            self.free_slots.push(idx);
            stack.extend(kids);
        }
    }

    #[inline]
    pub(crate) fn parent(&self, node_id: NodeId) -> Option<NodeId> {
        self.nodes.get(usize::from(node_id)).and_then(|n| n.parent)
    }

    #[inline]
    pub(crate) fn layout(&self, node_id: NodeId) -> Option<&Layout> {
        self.nodes
            .get(usize::from(node_id))
            .map(|n| &n.final_layout)
    }

    /// Whether the most recent `compute_layout` pass hit its step or time guard.
    #[cfg(test)]
    pub(crate) fn budget_exceeded(&self) -> bool {
        self.budget_exceeded
    }

    /// Whether the previous completed layout pass hit its step or time guard
    /// (forces full cache invalidation before the next incremental pass).
    #[inline]
    pub(crate) fn last_budget_exceeded(&self) -> bool {
        self.last_budget_exceeded
    }

    /// Number of uncached node layout evaluations performed in the most recent pass.
    #[inline]
    pub(crate) fn layout_steps(&self) -> usize {
        self.steps
    }

    /// Run Taffy layout with the default step (`120_000`) and wall-clock (`120ms`)
    /// budgets, followed by Taffy's pixel-grid rounding pass.
    pub(crate) fn compute_layout(
        &mut self,
        root_id: NodeId,
        available_space: Size<AvailableSpace>,
    ) {
        self.compute_layout_with_budget(
            root_id,
            available_space,
            DEFAULT_MAX_LAYOUT_STEPS,
            DEFAULT_MAX_LAYOUT_DURATION,
        );
    }

    /// Run incremental Taffy layout preserving cached untouched subtrees unless
    /// the previous layout pass hit the step/time budget guard.
    pub(crate) fn compute_layout_incremental(
        &mut self,
        root_id: NodeId,
        available_space: Size<AvailableSpace>,
    ) {
        if self.last_budget_exceeded {
            for node in &mut self.nodes {
                node.cache_clear();
            }
        }
        self.steps = 0;
        self.max_steps = DEFAULT_MAX_LAYOUT_STEPS;
        self.deadline = Instant::now() + DEFAULT_MAX_LAYOUT_DURATION;
        self.depth = 0;
        self.budget_exceeded = false;

        compute_root_layout(self, root_id, available_space);
        self.round(root_id);
        self.last_budget_exceeded = self.budget_exceeded;

        if self.budget_exceeded {
            tracing::warn!(
                steps = self.steps,
                nodes = self.nodes.len(),
                "incremental layout budget reached; returned bounded fallback boxes"
            );
        }
    }

    /// Move all boxes to whole pixels like `taffy::round_layout`, which calls
    /// itself for each level of the page.
    fn round(&mut self, root: NodeId) {
        let mut open = vec![(root, Point::ZERO)];
        while let Some((id, parent)) = open.pop() {
            let node = &mut self.nodes[usize::from(id)];
            let exact = node.unrounded_layout;
            // Edges are rounded where they are on the page, so that boxes that
            // touch each other still do.
            let start = parent + exact.location;
            let end = Point {
                x: start.x + exact.size.width,
                y: start.y + exact.size.height,
            };
            let from = |start: f32, width: f32| (start + width).round() - start.round();
            let to = |end: f32, width: f32| end.round() - (end - width).round();
            let edges = |exact: Rect<f32>| Rect {
                left: from(start.x, exact.left),
                right: to(end.x, exact.right),
                top: from(start.y, exact.top),
                bottom: to(end.y, exact.bottom),
            };
            let size = |exact: Size<f32>| Size {
                width: from(start.x, exact.width),
                height: from(start.y, exact.height),
            };
            node.final_layout = Layout {
                location: exact.location.map(f32::round),
                size: size(exact.size),
                content_size: size(exact.content_size),
                scrollbar_size: exact.scrollbar_size.map(f32::round),
                border: edges(exact.border),
                padding: edges(exact.padding),
                ..exact
            };
            open.extend(node.children.iter().map(|&child| (child, start)));
        }
    }

    /// Run Taffy layout with explicit step and wall-clock budgets.
    pub(crate) fn compute_layout_with_budget(
        &mut self,
        root_id: NodeId,
        available_space: Size<AvailableSpace>,
        max_steps: usize,
        max_duration: Duration,
    ) {
        if self.steps > 0 {
            for node in &mut self.nodes {
                node.cache_clear();
            }
        }
        self.steps = 0;
        self.max_steps = max_steps;
        self.deadline = Instant::now() + max_duration;
        self.depth = 0;
        self.budget_exceeded = false;

        compute_root_layout(self, root_id, available_space);
        self.round(root_id);
        self.last_budget_exceeded = self.budget_exceeded;

        if self.budget_exceeded {
            tracing::warn!(
                steps = self.steps,
                nodes = self.nodes.len(),
                "layout budget reached; returned bounded fallback boxes"
            );
        }
    }

    fn fallback_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        let idx = usize::from(node_id);
        let style = &self.nodes[idx].style;
        let resolve_axis = |known: Option<f32>,
                            dim: Dimension,
                            parent: Option<f32>,
                            avail: AvailableSpace|
         -> f32 {
            if let Some(k) = known
                && k.is_finite()
            {
                return k.max(0.0);
            }
            if let Some(resolved) = dim.maybe_resolve(parent, |_, _| 0.0)
                && resolved.is_finite()
            {
                return resolved.max(0.0);
            }
            match avail {
                AvailableSpace::Definite(v) if v.is_finite() => v.max(0.0),
                _ => 0.0,
            }
        };
        let size = Size {
            width: resolve_axis(
                inputs.known_dimensions.width,
                style.size.width,
                inputs.parent_size.width,
                inputs.available_space.width,
            ),
            height: resolve_axis(
                inputs.known_dimensions.height,
                style.size.height,
                inputs.parent_size.height,
                inputs.available_space.height,
            ),
        };
        if inputs.run_mode == RunMode::PerformLayout {
            self.nodes[idx].unrounded_layout = Layout {
                size,
                ..Layout::new()
            };
        }
        LayoutOutput::from_outer_size(size)
    }

    fn compute_child_layout_inner(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return compute_hidden_layout(self, node_id);
        }
        if self.budget_exceeded || self.depth >= MAX_LAYOUT_DEPTH {
            return self.fallback_layout(node_id, inputs);
        }

        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            tree.steps = tree.steps.saturating_add(1);
            if tree.steps > tree.max_steps
                || (tree.steps.is_multiple_of(DEADLINE_CHECK_STRIDE)
                    && Instant::now() >= tree.deadline)
            {
                tree.budget_exceeded = true;
                return tree.fallback_layout(node_id, inputs);
            }

            tree.depth += 1;
            let idx = usize::from(node_id);
            let display_mode = tree.nodes[idx].style.display;
            let has_children = !tree.nodes[idx].children.is_empty();

            let out = match (display_mode, has_children) {
                (Display::None, _) => compute_hidden_layout(tree, node_id),
                (Display::Block, true) => compute_block_layout(tree, node_id, inputs, block_ctx),
                (Display::Flex, true) => compute_flexbox_layout(tree, node_id, inputs),
                (Display::Grid, true) => compute_grid_layout(tree, node_id, inputs),
                (_, false) => {
                    let style = &tree.nodes[idx].style;
                    compute_leaf_layout(inputs, style, |_, _| 0.0, |_, _| Size::ZERO)
                }
            };
            tree.depth -= 1;
            out
        })
    }
}

impl TraversePartialTree for BudgetedLayoutTree {
    type ChildIter<'a>
        = std::iter::Copied<std::slice::Iter<'a, NodeId>>
    where
        Self: 'a;

    #[inline(always)]
    fn child_ids(&self, parent_node_id: NodeId) -> Self::ChildIter<'_> {
        self.nodes[usize::from(parent_node_id)]
            .children
            .iter()
            .copied()
    }

    #[inline(always)]
    fn child_count(&self, parent_node_id: NodeId) -> usize {
        self.nodes[usize::from(parent_node_id)].children.len()
    }

    #[inline(always)]
    fn get_child_id(&self, parent_node_id: NodeId, child_index: usize) -> NodeId {
        self.nodes[usize::from(parent_node_id)].children[child_index]
    }
}

impl TraverseTree for BudgetedLayoutTree {}

impl LayoutPartialTree for BudgetedLayoutTree {
    type CoreContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;

    type CustomIdent = String;

    #[inline(always)]
    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    #[inline(always)]
    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.nodes[usize::from(node_id)].unrounded_layout = *layout;
    }

    #[inline(always)]
    fn resolve_calc_value(&self, _val: *const (), _basis: f32) -> f32 {
        0.0
    }

    #[inline(always)]
    fn compute_child_layout(&mut self, node_id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.compute_child_layout_inner(node_id, inputs, None)
    }
}

impl CacheTree for BudgetedLayoutTree {
    #[inline(always)]
    fn cache_get(&self, node_id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        self.nodes[usize::from(node_id)].cache_get(input)
    }

    #[inline(always)]
    fn cache_store(&mut self, node_id: NodeId, input: &LayoutInput, layout_output: LayoutOutput) {
        self.nodes[usize::from(node_id)].cache_store(input, layout_output);
    }

    #[inline(always)]
    fn cache_clear(&mut self, node_id: NodeId) {
        self.nodes[usize::from(node_id)].cache_clear();
    }
}

impl LayoutBlockContainer for BudgetedLayoutTree {
    type BlockContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type BlockItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    #[inline(always)]
    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    #[inline(always)]
    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        &self.nodes[usize::from(child_node_id)].style
    }

    #[inline(always)]
    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> LayoutOutput {
        self.compute_child_layout_inner(node_id, inputs, block_ctx)
    }
}

impl LayoutFlexboxContainer for BudgetedLayoutTree {
    type FlexboxContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    #[inline(always)]
    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    #[inline(always)]
    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        &self.nodes[usize::from(child_node_id)].style
    }
}

impl LayoutGridContainer for BudgetedLayoutTree {
    type GridContainerStyle<'a>
        = &'a Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a Style
    where
        Self: 'a;

    #[inline(always)]
    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        &self.nodes[usize::from(node_id)].style
    }

    #[inline(always)]
    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        &self.nodes[usize::from(child_node_id)].style
    }

    #[inline(always)]
    fn set_detailed_grid_info(&mut self, _node_id: NodeId, _detailed_grid_info: DetailedGridInfo) {}
}

impl RoundTree for BudgetedLayoutTree {
    #[inline(always)]
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        self.nodes[usize::from(node_id)].unrounded_layout
    }

    #[inline(always)]
    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        self.nodes[usize::from(node_id)].final_layout = *layout;
    }
}

#[cfg(test)]
#[path = "budget_tree_tests.rs"]
mod tests;
