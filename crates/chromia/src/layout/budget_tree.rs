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
    LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree, MaybeResolve, RequestedAxis,
    RoundTree, RunMode, SizingMode, TraversePartialTree, TraverseTree, compute_block_layout,
    compute_cached_layout, compute_flexbox_layout, compute_grid_layout, compute_hidden_layout,
    compute_leaf_layout, compute_root_layout, round_layout,
};

/// Maximum distinct `RunMode::ComputeSize` measurements retained per node.
/// Real nested flexbox/grid containers typically query 3–10 distinct constraint
/// tuples per node; 64 eliminates cache-slot thrashing while bounding memory.
const MAX_MEASURE_CACHE_ENTRIES: usize = 64;

/// Default maximum cache-miss layout evaluations allowed in a single layout pass.
pub(crate) const DEFAULT_MAX_LAYOUT_STEPS: usize = 120_000;

/// Default maximum wall-clock duration allowed for a single layout pass.
pub(crate) const DEFAULT_MAX_LAYOUT_DURATION: Duration = Duration::from_millis(120);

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
    steps: usize,
    max_steps: usize,
    deadline: Instant,
    depth: usize,
    budget_exceeded: bool,
}

impl BudgetedLayoutTree {
    pub(crate) fn new() -> Self {
        Self {
            nodes: Vec::with_capacity(64),
            steps: 0,
            max_steps: DEFAULT_MAX_LAYOUT_STEPS,
            deadline: Instant::now() + DEFAULT_MAX_LAYOUT_DURATION,
            depth: 0,
            budget_exceeded: false,
        }
    }

    pub(crate) fn new_leaf(&mut self, style: Style) -> NodeId {
        let id = NodeId::from(self.nodes.len());
        self.nodes.push(LayoutNode::new(style, Vec::new()));
        id
    }

    pub(crate) fn new_with_children(&mut self, style: Style, children: &[NodeId]) -> NodeId {
        let id = NodeId::from(self.nodes.len());
        self.nodes.push(LayoutNode::new(style, children.to_vec()));
        for &child in children {
            let child_idx = usize::from(child);
            if let Some(node) = self.nodes.get_mut(child_idx) {
                node.parent = Some(id);
            }
        }
        id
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

    /// Number of uncached node layout evaluations performed in the most recent pass.
    #[cfg(test)]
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
        round_layout(self, root_id);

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
mod tests {
    use super::*;

    #[test]
    fn nested_30_level_alternating_flexbox_runs_in_linear_time() {
        let mut tree = BudgetedLayoutTree::new();
        let leaf = tree.new_leaf(Style {
            size: Size {
                width: Dimension::length(120.0),
                height: Dimension::length(24.0),
            },
            ..Default::default()
        });
        let mut child = leaf;
        for depth in 0..30 {
            let dir = if depth % 2 == 0 {
                FlexDirection::Column
            } else {
                FlexDirection::Row
            };
            let sibling = tree.new_leaf(Style {
                size: Size {
                    width: Dimension::length(16.0),
                    height: Dimension::length(16.0),
                },
                ..Default::default()
            });
            let style = Style {
                display: Display::Flex,
                flex_direction: dir,
                flex_wrap: if depth % 5 == 0 {
                    FlexWrap::Wrap
                } else {
                    FlexWrap::NoWrap
                },
                flex_shrink: 1.0,
                padding: Rect {
                    left: LengthPercentage::length(2.0),
                    right: LengthPercentage::length(2.0),
                    top: LengthPercentage::length(1.0),
                    bottom: LengthPercentage::length(1.0),
                },
                ..Default::default()
            };
            child = tree.new_with_children(style, &[child, sibling]);
        }

        let root = tree.new_with_children(
            Style {
                display: Display::Block,
                size: Size {
                    width: Dimension::length(1280.0),
                    height: Dimension::length(900.0),
                },
                ..Default::default()
            },
            &[child],
        );

        let t0 = Instant::now();
        tree.compute_layout(
            root,
            Size {
                width: AvailableSpace::Definite(1280.0),
                height: AvailableSpace::Definite(900.0),
            },
        );
        let elapsed = t0.elapsed();

        let limit = if cfg!(debug_assertions) {
            Duration::from_millis(1_500)
        } else {
            Duration::from_millis(100)
        };
        assert!(
            elapsed < limit,
            "30-level nested flex tree took {elapsed:?} (limit {limit:?}, steps={})",
            tree.layout_steps()
        );
        assert!(
            !tree.budget_exceeded(),
            "associative cache should keep 30-level nested flex well within step budget (steps={})",
            tree.layout_steps()
        );
        let leaf_layout = tree.layout(leaf).expect("leaf layout");
        assert!(leaf_layout.size.width > 0.0 && leaf_layout.size.height > 0.0);
        let outer_layout = tree.layout(child).expect("outer flex layout");
        assert!(outer_layout.size.width > 0.0 && outer_layout.size.height > 0.0);
    }

    #[test]
    fn hard_step_budget_bounds_adversarial_layout_cleanly() {
        let mut tree = BudgetedLayoutTree::new();
        let mut child = tree.new_leaf(Style {
            size: Size {
                width: Dimension::length(80.0),
                height: Dimension::length(20.0),
            },
            ..Default::default()
        });
        for depth in 0..40 {
            child = tree.new_with_children(
                Style {
                    display: Display::Flex,
                    flex_direction: if depth % 2 == 0 {
                        FlexDirection::Column
                    } else {
                        FlexDirection::Row
                    },
                    ..Default::default()
                },
                &[child],
            );
        }

        // Enforce a tight 15-step budget to verify immediate bounded termination.
        tree.compute_layout_with_budget(
            child,
            Size {
                width: AvailableSpace::Definite(800.0),
                height: AvailableSpace::Definite(600.0),
            },
            15,
            Duration::from_secs(1),
        );

        assert!(tree.budget_exceeded(), "expected tight step budget to trip");
        assert!(tree.layout_steps() <= 16);
        let root_layout = tree.layout(child).expect("root layout");
        assert!(root_layout.size.width.is_finite() && root_layout.size.height.is_finite());
    }

    #[test]
    fn matches_taffy_tree_pixel_for_pixel_on_mixed_layout() {
        let styles = [
            Style {
                display: Display::Flex,
                flex_direction: FlexDirection::Row,
                gap: Size {
                    width: LengthPercentage::length(12.0),
                    height: LengthPercentage::length(8.0),
                },
                padding: Rect {
                    left: LengthPercentage::length(10.0),
                    right: LengthPercentage::length(10.0),
                    top: LengthPercentage::length(6.0),
                    bottom: LengthPercentage::length(6.0),
                },
                size: Size {
                    width: Dimension::length(600.0),
                    height: Dimension::auto(),
                },
                ..Default::default()
            },
            Style {
                flex_grow: 1.0,
                size: Size {
                    width: Dimension::auto(),
                    height: Dimension::length(40.0),
                },
                ..Default::default()
            },
            Style {
                size: Size {
                    width: Dimension::length(150.0),
                    height: Dimension::length(60.0),
                },
                ..Default::default()
            },
        ];

        let mut budgeted = BudgetedLayoutTree::new();
        let bc1 = budgeted.new_leaf(styles[1].clone());
        let bc2 = budgeted.new_leaf(styles[2].clone());
        let broot = budgeted.new_with_children(styles[0].clone(), &[bc1, bc2]);
        let avail = Size {
            width: AvailableSpace::Definite(800.0),
            height: AvailableSpace::Definite(600.0),
        };
        budgeted.compute_layout(broot, avail);

        let mut raw: TaffyTree<()> = TaffyTree::new();
        let rc1 = raw.new_leaf(styles[1].clone()).unwrap();
        let rc2 = raw.new_leaf(styles[2].clone()).unwrap();
        let rroot = raw
            .new_with_children(styles[0].clone(), &[rc1, rc2])
            .unwrap();
        raw.compute_layout(rroot, avail).unwrap();

        for (bid, rid) in [(broot, rroot), (bc1, rc1), (bc2, rc2)] {
            let bl = budgeted.layout(bid).unwrap();
            let rl = raw.layout(rid).unwrap();
            assert_eq!(bl.location, rl.location);
            assert_eq!(bl.size, rl.size);
        }
    }
}
