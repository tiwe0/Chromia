//! Lazy, incremental, tree-order-preserving DOM query index (`DomQueryIndex`)
//! for `NodeId::DOCUMENT`.
//!
//! # Architecture & Spec Guarantees
//! - **Zero parse overhead**: starts unbuilt (`built == false`), so HTML
//!   parsing pays a single branch per tree mutation. The index is built in one
//!   cache-friendly pre-order DFS pass when queries have cost as much without it.
//! - **Strict main-document scoping**: indexes ONLY nodes reachable via
//!   `first_child`/`next_sibling` from `NodeId::DOCUMENT`. `ShadowRoot`
//!   subtrees, `<template>.content` fragments, detached subtrees, and
//!   secondary/iframe `Document`s are never inserted, preventing any
//!   cross-boundary leakage and keeping off-DOM mutations O(1) no-ops.
//! - **Exact HTML document tree order**: every indexed node receives a spaced
//!   `u64` pre-order rank (`(i + 1) << 32` on build; interpolated strictly
//!   between predecessor/successor ranks on incremental attach). Every bucket
//!   in `by_id`, `by_tag`, and `by_class` is kept sorted by rank, so duplicate
//!   `#id`s always resolve to the first connected element in tree order and any
//!   connected subtree query answers in `O(log N + K)` via binary-searched
//!   `(lo, hi)` rank ranges.
//! - **Mutation-proof attribute tracking**: `Dom::get_mut` records connected
//!   elements with the id and classes they had before the change in a
//!   deduplicated dirty map flushed lazily before the next query, so even direct
//!   `attrs` edits outside `Dom` methods can never leave stale `#id` or `.class`
//!   entries.
//! - **No copies of names**: what an element is called is read from the element;
//!   the index costs a rank per node and an id per entry of a bucket.

#[path = "query_fast.rs"]
mod query_fast;

use crate::dom::arena::Dom;
use crate::dom::node::{ElementData, Node, NodeId};
use crate::layout::fast_hash::{DenseBitSet, FastMap, split_ascii_whitespace};
use std::borrow::Cow;

/// Maximum ancestor/descendant chain walk before deferring to rebuild/walk.
const MAX_TREE_DEPTH: usize = 10_000;
/// Maximum size of a subtree that comes or goes before deferring to a single
/// linear lazy rebuild on the next query.
const MAX_INCREMENTAL_NODES: usize = 256;
/// How many entries of its lists, for each node of the page, the index moves
/// between two queries before it is cheaper to build it anew. To take all items
/// out of a long list would move the rest of it every time.
const MOVES_PER_NODE: usize = 64;
/// Building the index costs about as much as looking at every node so often.
const LOOKS_PER_INDEX: usize = 8;
/// Maximum pending attribute-dirty elements before deferring to a lazy rebuild.
const MAX_DIRTY_ELEMENTS: usize = 512;
/// Initial pre-order rank stride (`2^32` gap between adjacent nodes).
const RANK_SHIFT: u32 = 32;
/// Cap on per-node stride during incremental rank interpolation so repeated
/// appends preserve ample headroom for future insertions.
const MAX_INSERT_STEP: u64 = 1u64 << 24;

/// The id and the classes under which an element is in the buckets.
#[derive(Debug, Clone, Default, PartialEq)]
struct Filed {
    id: Option<Box<str>>,
    classes: Vec<Box<str>>,
}

impl Filed {
    fn of(el: &ElementData) -> Self {
        Self {
            id: id_of(el).map(Box::from),
            classes: classes_of(el).map(Box::from).collect(),
        }
    }
}

/// Lazy incremental `#id` / `tag` / `.class` index for `NodeId::DOCUMENT`.
#[derive(Debug, Default)]
pub(crate) struct DomQueryIndex {
    built: bool,
    /// How many nodes queries have looked at while there was no index.
    looked_at: usize,
    in_main_doc: DenseBitSet,
    ranks: Vec<u64>,
    pub(super) by_id: FastMap<Box<str>, Vec<NodeId>>,
    pub(super) by_tag: FastMap<Box<str>, Vec<NodeId>>,
    pub(super) by_class: FastMap<Box<str>, Vec<NodeId>>,
    /// The elements that may have changed since the last query, with what they
    /// were called before.
    dirty: FastMap<NodeId, Filed>,
    /// How many entries of the lists have moved since the last query.
    moved: usize,
}

impl DomQueryIndex {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub(crate) fn is_built(&self) -> bool {
        self.built
    }

    /// Whether queries have cost as much as an index for `nodes` nodes.
    pub(super) fn is_due(&self, nodes: usize) -> bool {
        self.looked_at >= nodes.saturating_mul(LOOKS_PER_INDEX)
    }

    /// A query has looked at so many nodes, one after the other.
    pub(super) fn looked_at(&mut self, nodes: usize) {
        self.looked_at = self.looked_at.saturating_add(nodes);
    }

    /// Forget everything until it is worth it again.
    fn give_up(&mut self) {
        *self = Self::default();
    }

    /// Whether keeping up with the changes costs more than starting again.
    fn is_too_costly(&self) -> bool {
        self.moved > self.ranks.len().saturating_mul(MOVES_PER_NODE)
    }

    /// Record a potential attribute edit on `node` from `Dom::get_mut`, before
    /// it happens. O(1) (~2 ns) when unbuilt or off-document.
    #[inline]
    pub(crate) fn before_change(&mut self, node: &Node) {
        if self.built && self.in_main_doc.contains(node.id.index()) {
            self.mark_dirty(node);
        }
    }

    fn mark_dirty(&mut self, node: &Node) {
        let Some(el) = node.as_element() else {
            return;
        };
        self.dirty.entry(node.id).or_insert_with(|| Filed::of(el));
        if self.dirty.len() > MAX_DIRTY_ELEMENTS {
            self.give_up();
        }
    }

    #[inline]
    fn rank_of(&self, id: NodeId) -> u64 {
        self.ranks.get(id.index()).copied().unwrap_or(0)
    }

    #[inline]
    fn set_rank(&mut self, id: NodeId, rank: u64) {
        if self.ranks.len() <= id.index() {
            self.ranks.resize(id.index() + 1, 0);
        }
        self.ranks[id.index()] = rank;
    }

    /// Build the index in a single pre-order DFS pass over `NodeId::DOCUMENT`.
    fn rebuild(&mut self, dom: &Dom) {
        self.give_up();
        self.ranks.resize(dom.raw_node_capacity(), 0);
        for (order, node) in (1..).zip(dom.preorder(NodeId::DOCUMENT)) {
            let rank = order << RANK_SHIFT;
            self.in_main_doc.insert(node.id.index());
            self.set_rank(node.id, rank);
            self.file(node, rank);
        }
        self.built = true;
    }

    /// Put `node` into the buckets of its name, its id and its classes.
    fn file(&mut self, node: &Node, rank: u64) {
        let Some(el) = node.as_element() else {
            return;
        };
        if let Some(tag) = tag_of(el) {
            self.moved += insert_sorted(&mut self.by_tag, &tag, node.id, rank, &self.ranks);
        }
        if let Some(id) = id_of(el) {
            self.moved += insert_sorted(&mut self.by_id, id, node.id, rank, &self.ranks);
        }
        for class in classes_of(el) {
            self.moved += insert_sorted(&mut self.by_class, class, node.id, rank, &self.ranks);
        }
    }

    pub(super) fn ensure_ready(&mut self, dom: &Dom) {
        if !self.built {
            self.rebuild(dom);
        } else if !self.dirty.is_empty() {
            self.flush_dirty_elements(dom);
        }
        self.moved = 0;
    }

    /// Reconcile `#id` and `.class` buckets for elements mutated via `Dom::get_mut`.
    fn flush_dirty_elements(&mut self, dom: &Dom) {
        for (nid, old) in std::mem::take(&mut self.dirty) {
            let Some(el) = dom.get(nid).and_then(|n| n.as_element()) else {
                continue;
            };
            let new = Filed::of(el);
            let rank = self.rank_of(nid);
            if old.id != new.id {
                if let Some(prev) = &old.id {
                    remove_sorted(&mut self.by_id, prev, nid, &self.ranks);
                }
                if let Some(next) = &new.id {
                    insert_sorted(&mut self.by_id, next, nid, rank, &self.ranks);
                }
            }
            for prev in old.classes.iter().filter(|c| !new.classes.contains(c)) {
                remove_sorted(&mut self.by_class, prev, nid, &self.ranks);
            }
            for next in new.classes.iter().filter(|c| !old.classes.contains(c)) {
                insert_sorted(&mut self.by_class, next, nid, rank, &self.ranks);
            }
        }
    }

    /// Incrementally remove `root` and its descendants from the main-document index.
    pub(crate) fn on_detach(&mut self, dom: &Dom, root: NodeId) {
        if !self.built || !self.in_main_doc.contains(root.index()) {
            return;
        }
        for (before, node) in dom.preorder(root).enumerate() {
            if before == MAX_INCREMENTAL_NODES || self.is_too_costly() {
                self.give_up();
                return;
            }
            self.in_main_doc.remove(node.id.index());
            self.unfile(node);
        }
        // Only now: the buckets are in the order of the ranks.
        for node in dom.preorder(root) {
            self.set_rank(node.id, 0);
        }
    }

    /// Take `node` out of its buckets.
    fn unfile(&mut self, node: &Node) {
        let Some(el) = node.as_element() else {
            return;
        };
        if let Some(tag) = tag_of(el) {
            self.moved += remove_sorted(&mut self.by_tag, &tag, node.id, &self.ranks);
        }
        if let Some(old) = self.dirty.remove(&node.id) {
            if let Some(id) = &old.id {
                self.moved += remove_sorted(&mut self.by_id, id, node.id, &self.ranks);
            }
            for class in &old.classes {
                self.moved += remove_sorted(&mut self.by_class, class, node.id, &self.ranks);
            }
            return;
        }
        if let Some(id) = id_of(el) {
            self.moved += remove_sorted(&mut self.by_id, id, node.id, &self.ranks);
        }
        for class in classes_of(el) {
            self.moved += remove_sorted(&mut self.by_class, class, node.id, &self.ranks);
        }
    }

    /// Incrementally insert `child`'s subtree into the main-document index after
    /// `child` has already been linked under `parent`.
    pub(crate) fn on_attach(&mut self, dom: &Dom, parent: NodeId, child: NodeId) {
        if !self.built || !self.in_main_doc.contains(parent.index()) {
            return;
        }
        let most = MAX_INCREMENTAL_NODES + 1;
        let count = dom.preorder(child).take(most).count();
        let gap = self.ranks_around(dom, parent, child);
        let Some((lo, hi)) = gap.filter(|(lo, hi)| {
            count < most
                && !self.is_too_costly()
                && hi.checked_sub(*lo).is_some_and(|gap| gap > count as u64)
        }) else {
            self.give_up();
            return;
        };
        let step = ((hi - lo) / (count as u64 + 1)).clamp(1, MAX_INSERT_STEP);
        for (i, node) in (1..).zip(dom.preorder(child)) {
            let rank = lo + i * step;
            self.in_main_doc.insert(node.id.index());
            self.set_rank(node.id, rank);
            self.file(node, rank);
        }
    }

    /// The ranks of the nodes before and after the subtree of `child`, a new
    /// child of `parent`. `None` if one of them has no rank.
    fn ranks_around(&self, dom: &Dom, parent: NodeId, child: NodeId) -> Option<(u64, u64)> {
        let node = dom.get(child)?;
        let before = match node.prev_sibling {
            Some(prev) => rightmost_descendant(dom, prev)?,
            None => parent,
        };
        let hi = match node.next_sibling {
            Some(next) => self.known_rank(next)?,
            None => self.next_rank_after_subtree(dom, parent)?,
        };
        Some((self.known_rank(before)?, hi))
    }

    fn known_rank(&self, id: NodeId) -> Option<u64> {
        Some(self.rank_of(id)).filter(|rank| *rank > 0)
    }

    /// Return the pre-order rank of the first node strictly following `root`'s
    /// entire subtree (`Some(u64::MAX)` at EOF, `None` on depth overflow).
    fn next_rank_after_subtree(&self, dom: &Dom, root: NodeId) -> Option<u64> {
        let mut cur = Some(root);
        let mut depth = 0usize;
        while let Some(nid) = cur {
            depth += 1;
            if depth > MAX_TREE_DEPTH {
                return None;
            }
            let Some(node) = dom.get(nid) else {
                break;
            };
            if let Some(next_sib) = node.next_sibling {
                let r = self.rank_of(next_sib);
                if r > 0 {
                    return Some(r);
                }
            }
            cur = node.parent;
        }
        Some(u64::MAX)
    }

    /// Return `(lo, hi)` such that a node `n` in `NodeId::DOCUMENT` is a strict
    /// descendant of `root` iff `lo < rank[n] < hi`. Returns `None` when `root`
    /// is off-document or exceeds the depth guard.
    pub(super) fn subtree_rank_range(&self, dom: &Dom, root: NodeId) -> Option<(u64, u64)> {
        if !self.in_main_doc.contains(root.index()) {
            return None;
        }
        let lo = self.rank_of(root);
        let hi = if root == NodeId::DOCUMENT {
            u64::MAX
        } else {
            self.next_rank_after_subtree(dom, root)?
        };
        Some((lo, hi))
    }

    /// Restrict a rank-sorted bucket slice to strict descendants in `(lo, hi)`.
    #[inline]
    pub(super) fn slice_in_range<'a>(
        &self,
        bucket: &'a [NodeId],
        lo: u64,
        hi: u64,
    ) -> &'a [NodeId] {
        if bucket.is_empty() {
            return bucket;
        }
        if hi == u64::MAX && self.rank_of(bucket[0]) > lo {
            return bucket;
        }
        let start = bucket.partition_point(|&n| self.rank_of(n) <= lo);
        let end = start + bucket[start..].partition_point(|&n| self.rank_of(n) < hi);
        &bucket[start..end]
    }
}

fn rightmost_descendant(dom: &Dom, mut id: NodeId) -> Option<NodeId> {
    let mut depth = 0usize;
    while let Some(last) = dom.get(id).and_then(|n| n.last_child) {
        depth += 1;
        if depth > MAX_TREE_DEPTH {
            return None;
        }
        id = last;
    }
    Some(id)
}

/// What `el` is called in the buckets of names. Selectors and
/// `getElementsByTagName` ask an HTML document for names in small letters, and
/// so they never find an HTML element with a capital in its name.
pub(super) fn tag_of(el: &ElementData) -> Option<Cow<'_, str>> {
    let name: &str = &el.name.local;
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        Some(Cow::Borrowed(name))
    } else if el.name.is_html() {
        None
    } else {
        Some(Cow::Owned(name.to_ascii_lowercase()))
    }
}

#[inline]
fn id_of(el: &ElementData) -> Option<&str> {
    el.attribute("id").filter(|id| !id.is_empty())
}

fn classes_of(el: &ElementData) -> impl Iterator<Item = &str> {
    split_ascii_whitespace(el.attribute("class").unwrap_or_default())
}

#[inline]
pub(super) fn has_class(el: &ElementData, class: &str) -> bool {
    classes_of(el).any(|own| own == class)
}

/// Returns how many entries had to move.
fn insert_sorted(
    map: &mut FastMap<Box<str>, Vec<NodeId>>,
    key: &str,
    nid: NodeId,
    rank: u64,
    ranks: &[u64],
) -> usize {
    let vec = if let Some(v) = map.get_mut(key) {
        v
    } else {
        map.entry(Box::from(key)).or_default()
    };
    let is_before = |n: &NodeId| ranks.get(n.index()).copied().unwrap_or(0) < rank;
    // Most elements come after all others.
    if vec.last().is_none_or(is_before) {
        vec.push(nid);
        return 0;
    }
    let pos = vec.partition_point(is_before);
    // An element may have the same class twice.
    if vec.get(pos).copied() != Some(nid) {
        vec.insert(pos, nid);
    }
    vec.len() - pos
}

/// Returns how many entries had to move.
fn remove_sorted(
    map: &mut FastMap<Box<str>, Vec<NodeId>>,
    key: &str,
    nid: NodeId,
    ranks: &[u64],
) -> usize {
    let Some(vec) = map.get_mut(key) else {
        return 0;
    };
    let rank = ranks.get(nid.index()).copied().unwrap_or(0);
    let pos = vec.partition_point(|&n| ranks.get(n.index()).copied().unwrap_or(0) < rank);
    if vec.get(pos).copied() == Some(nid) {
        vec.remove(pos);
    } else {
        debug_assert!(!vec.contains(&nid), "{nid:?} is at another place");
    }
    let moved = vec.len() - pos;
    if vec.is_empty() {
        map.remove(key);
    }
    moved
}
