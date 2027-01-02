//! What has changed since the last layout.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::concerned::{Gap, Search, TooMany};
use super::engine::LayoutEngine;
use crate::dom::Dom;
use crate::dom::node::NodeId;

/// Each change may look at so many elements for each box of the page until a new
/// layout is the shorter way.
const LOOKS_PER_BOX: usize = 16;

/// The same for small pages.
const MIN_LOOKS: usize = 4096;

/// What has changed since the last layout, unless everything has.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    /// Elements and texts that may have another style, and whether they have
    /// changed themselves. The style of those behind them may depend on that.
    pub(crate) styles: BTreeMap<u32, bool>,
    /// Nodes that have other children.
    pub(crate) parents: BTreeSet<u32>,
    /// How many elements the search for those concerned may still look at.
    patience: usize,
    /// Whether the style of some elements may be another one because of what
    /// happened above them or beside them. Trees that were not in the page then
    /// have missed it.
    include_dependents: bool,
}

impl Changes {
    /// Begin anew after a layout with so many boxes.
    pub(crate) fn forget(&mut self, boxes: usize) {
        *self = Self {
            patience: boxes.saturating_mul(LOOKS_PER_BOX).max(MIN_LOOKS),
            ..Self::default()
        };
    }

    /// Whether there are few of them in a page with so many boxes.
    pub(crate) fn are_few(&self, boxes: usize) -> bool {
        self.styles.len() + self.parents.len() <= (boxes / 4).max(256)
    }
}

impl LayoutEngine {
    /// Mark layout as dirty (forces a full rebuild on the next layout pass).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.dirty_full = true;
        self.generation = self.generation.wrapping_add(1);
    }

    /// The style of the element or text `id` may be another one. If there are rules
    /// by which that of others may depend on it, such as those with `:has()`, the
    /// page is laid out anew: those who know what has changed use
    /// [`Self::attribute_changed`] or [`Self::text_changed`].
    pub fn mark_node_style_dirty(&mut self, id: NodeId) {
        if self.dependencies.is_empty() {
            self.style_changed(id);
        } else {
            self.mark_dirty();
        }
    }

    /// The node `parent` has other children. If there are rules with `:has()`, by
    /// which the style of others may depend on them, the page is laid out anew:
    /// those who know which they are use [`Self::children_changed`].
    pub fn mark_children_dirty(&mut self, parent: NodeId) {
        if self.dependencies.include_has() {
            self.mark_dirty();
        } else {
            self.parent_changed(parent);
        }
    }

    /// The trees `gone` left the place `gap`, and `came` are there now.
    pub fn children_changed(
        &mut self,
        dom: &Dom,
        gap: Gap,
        gone: impl Iterator<Item = NodeId>,
        came: impl Iterator<Item = NodeId> + Clone,
    ) {
        self.parent_changed(gap.parent);
        self.look_at_direction(dom, gap.parent);
        if !self.dependencies.include_has() && !self.changes.include_dependents {
            return;
        }
        // Some may be back with the boxes of the last layout. They have missed
        // what happened meanwhile.
        let has_boxes = |id: &NodeId| self.meta_ref(*id).is_some();
        let back: Vec<_> = came.clone().filter(has_boxes).collect();
        if !back.is_empty() && self.changes.include_dependents {
            return self.mark_dirty();
        }
        self.find_concerned(dom, |search| {
            search.after_exchange(gap, gone.chain(came))?;
            back.iter().try_for_each(|&root| search.after_return(root))
        });
    }

    /// The attribute `name`, in small letters, of the element `id` has another
    /// value. `has_own_effect` tells whether the boxes of the element itself may
    /// depend on it.
    pub fn attribute_changed(
        &mut self,
        dom: &Dom,
        id: NodeId,
        name: &str,
        [old, new]: [Option<&str>; 2],
        has_own_effect: bool,
    ) {
        if has_own_effect {
            self.style_changed(id);
        }
        self.find_concerned(dom, |search| search.after_attribute(id, name, old, new));
    }

    /// The text `id` is another one.
    pub fn text_changed(&mut self, dom: &Dom, id: NodeId) {
        self.style_changed(id);
        if let Some(parent) = dom.get(id).and_then(|node| node.parent) {
            self.look_at_direction(dom, parent);
            self.find_concerned(dom, |search| search.after_filling(parent));
        }
    }

    /// The text in the element `id` is another one. If somebody asks for its direction,
    /// the rules for everything in there may be others.
    fn look_at_direction(&mut self, dom: &Dom, id: NodeId) {
        if self.dependencies.ask_for_direction && dom.has_text_for_direction(id) {
            self.mark_dirty();
        }
    }

    /// The custom element `id` is `:defined` now.
    pub(crate) fn element_defined(&mut self, dom: &Dom, id: NodeId) {
        self.style_changed(id);
        self.find_concerned(dom, |search| search.after_definition(id));
    }

    fn style_changed(&mut self, id: NodeId) {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
        if !self.dirty_full {
            self.changes.styles.insert(id.to_raw(), true);
        }
    }

    fn parent_changed(&mut self, parent: NodeId) {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
        if !self.dirty_full {
            self.changes.parents.insert(parent.to_raw());
        }
    }

    /// Note the elements whose style may be another one because of a change at
    /// others.
    fn find_concerned(
        &mut self,
        dom: &Dom,
        look: impl FnOnce(&mut Search<'_>) -> Result<(), TooMany>,
    ) {
        if self.dirty_full || self.dependencies.is_empty() {
            return;
        }
        let rules = Arc::clone(&self.dependencies);
        let mut search = Search::new(dom, &rules, self.changes.patience);
        let concerned = match look(&mut search) {
            Ok(()) if !rules.is_unclear => search.finish(),
            _ => Err(TooMany),
        };
        let Ok(concerned) = concerned else {
            return self.mark_dirty();
        };
        self.changes.patience = concerned.patience;
        self.changes.include_dependents |= concerned.include_dependents;
        for id in concerned.elements {
            self.dirty = true;
            self.changes.styles.entry(id.to_raw()).or_insert(false);
        }
    }
}
