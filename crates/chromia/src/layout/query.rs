#[cfg(test)]
use crate::css_cascade::ComputedStyle;
#[cfg(test)]
use crate::css_values::property::{CssValue, PropertyId};
#[cfg(test)]
use crate::css_values::types::display::{BoxSizing, Display};
use crate::layout::budget_tree::BudgetedLayoutTree;
use crate::layout::fast_hash::DenseBitSet;
use crate::layout::layout_unit::LayoutUnit;
use serde::Serialize;
#[cfg(test)]
use std::collections::HashMap;
use taffy::TraversePartialTree;

/// A DOMRect returned by getBoundingClientRect().
///
/// Floats are quantized to 1/64 px (Blink LayoutUnit) at construction time
/// so anti-bot probes that hash these values (the challenge vendor's pHash, CreepJS) see
/// Chrome-coherent output. Direct `new` callers can pass arbitrary `f64`
/// values; the constructor quantizes.
#[derive(Debug, Clone, Copy, Serialize, Default)]
pub struct DOMRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub left: f64,
}

impl DOMRect {
    /// Construct a DOMRect with all values quantized to 1/64 px.
    /// Mirrors Blink's LayoutUnit emission pipeline.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        let qx = LayoutUnit::from_f64_px(x).to_f64_px();
        let qy = LayoutUnit::from_f64_px(y).to_f64_px();
        let qw = LayoutUnit::from_f64_px(width).to_f64_px();
        let qh = LayoutUnit::from_f64_px(height).to_f64_px();
        Self {
            x: qx,
            y: qy,
            width: qw,
            height: qh,
            top: qy,
            right: qx + qw,
            bottom: qy + qh,
            left: qx,
        }
    }

    pub fn from_taffy_layout(layout: &taffy::Layout) -> Self {
        let x = LayoutUnit::from_taffy_f32(layout.location.x).to_f64_px();
        let y = LayoutUnit::from_taffy_f32(layout.location.y).to_f64_px();
        let w = LayoutUnit::from_taffy_f32(layout.size.width).to_f64_px();
        let h = LayoutUnit::from_taffy_f32(layout.size.height).to_f64_px();
        Self::new(x, y, w, h)
    }
}

/// Compute CSSOM View `(scrollWidth, scrollHeight)` for `taffy_id` by folding
/// its own border-box size with unclipped descendant extents.
///
/// Direct children always start with `(contrib_x = true, contrib_y = true)` so
/// a clipped/scrollable container's own `scrollWidth`/`scrollHeight` reports
/// its full overflowing content, while any intermediate descendant carrying
/// X/Y overflow clipping (`hidden | clip | scroll | auto`) caps propagation
/// along the clipped axis to that descendant's own box.
pub(crate) fn compute_scroll_size(
    tree: &BudgetedLayoutTree,
    taffy_id: taffy::NodeId,
    is_doc_root: bool,
    fixed_taffy_nodes: &DenseBitSet,
    scroll_clip_axes: &[u8],
    step_limit: usize,
) -> (f64, f64) {
    let Some(layout) = tree.layout(taffy_id) else {
        return (0.0, 0.0);
    };
    let mut max_w = layout.size.width;
    let mut max_h = layout.size.height;
    let mut stack: Vec<(taffy::NodeId, f32, f32, bool, bool)> = tree
        .child_ids(taffy_id)
        .filter(|&cid| !(is_doc_root && fixed_taffy_nodes.contains(usize::from(cid))))
        .map(|c| (c, 0.0f32, 0.0f32, true, true))
        .collect();
    let mut steps = 0usize;
    while let Some((cid, ox, oy, contrib_x, contrib_y)) = stack.pop() {
        steps += 1;
        if steps > step_limit {
            break;
        }
        let Some(cl) = tree.layout(cid) else {
            continue;
        };
        let rx = ox + cl.location.x;
        let ry = oy + cl.location.y;
        if contrib_x {
            max_w = max_w.max(rx + cl.size.width);
        }
        if contrib_y {
            max_h = max_h.max(ry + cl.size.height);
        }
        let clip_mask = scroll_clip_axes.get(usize::from(cid)).copied().unwrap_or(0);
        let next_x = contrib_x && (clip_mask & 1) == 0;
        let next_y = contrib_y && (clip_mask & 2) == 0;
        if next_x || next_y {
            for grand in tree.child_ids(cid) {
                stack.push((grand, rx, ry, next_x, next_y));
            }
        }
    }
    (
        LayoutUnit::from_taffy_f32(max_w).to_f64_px(),
        LayoutUnit::from_taffy_f32(max_h).to_f64_px(),
    )
}

/// Build a minimal [`ComputedStyle`] containing only cascaded layout values
/// plus the two CSS initial values that differ from `taffy::Style::default()`
/// (`display: inline` -> `Block`, `box-sizing: content-box`). Avoids inserting
/// all ~95 paint/typography CSS initial values per element during layout.
#[cfg(test)]
pub(crate) fn resolve_layout_computed(cascaded: HashMap<PropertyId, CssValue>) -> ComputedStyle {
    let mut style = ComputedStyle::new();
    style.set(PropertyId::Display, CssValue::Display(Display::Inline));
    style.set(
        PropertyId::BoxSizing,
        CssValue::BoxSizing(BoxSizing::ContentBox),
    );
    for (prop, val) in cascaded {
        if !matches!(
            val,
            CssValue::Initial
                | CssValue::Inherit
                | CssValue::Unset
                | CssValue::Revert
                | CssValue::RevertLayer
        ) {
            style.set(prop, val);
        }
    }
    style
}

pub(crate) fn taffy_node_size(
    tree: &BudgetedLayoutTree,
    dom_to_taffy: &[Option<taffy::NodeId>],
    node_id: u32,
) -> (f64, f64) {
    match dom_to_taffy
        .get(node_id as usize)
        .copied()
        .flatten()
        .and_then(|id| tree.layout(id))
    {
        Some(layout) => (
            LayoutUnit::from_taffy_f32(layout.size.width).to_f64_px(),
            LayoutUnit::from_taffy_f32(layout.size.height).to_f64_px(),
        ),
        None => (0.0, 0.0),
    }
}

pub(crate) fn taffy_node_client_size(
    tree: &BudgetedLayoutTree,
    dom_to_taffy: &[Option<taffy::NodeId>],
    node_id: u32,
) -> (f64, f64) {
    match dom_to_taffy
        .get(node_id as usize)
        .copied()
        .flatten()
        .and_then(|id| tree.layout(id))
    {
        Some(layout) => {
            let w = (layout.size.width - layout.border.left - layout.border.right).max(0.0);
            let h = (layout.size.height - layout.border.top - layout.border.bottom).max(0.0);
            (
                LayoutUnit::from_taffy_f32(w).to_f64_px(),
                LayoutUnit::from_taffy_f32(h).to_f64_px(),
            )
        }
        None => (0.0, 0.0),
    }
}

pub(crate) fn taffy_node_position(
    tree: &BudgetedLayoutTree,
    dom_to_taffy: &[Option<taffy::NodeId>],
    node_id: u32,
) -> (f64, f64) {
    match dom_to_taffy
        .get(node_id as usize)
        .copied()
        .flatten()
        .and_then(|id| tree.layout(id))
    {
        Some(layout) => (
            LayoutUnit::from_taffy_f32(layout.location.x).to_f64_px(),
            LayoutUnit::from_taffy_f32(layout.location.y).to_f64_px(),
        ),
        None => (0.0, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dom_rect_new() {
        let r = DOMRect::new(10.0, 20.0, 100.0, 50.0);
        assert_eq!(r.x, 10.0);
        assert_eq!(r.y, 20.0);
        assert_eq!(r.width, 100.0);
        assert_eq!(r.height, 50.0);
        assert_eq!(r.top, 20.0);
        assert_eq!(r.right, 110.0);
        assert_eq!(r.bottom, 70.0);
        assert_eq!(r.left, 10.0);
    }
}
