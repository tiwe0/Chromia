//! Lazy, incremental, tree-order-preserving DOM query index (`DomQueryIndex`)
//! for `NodeId::DOCUMENT`.
//!
//! # Architecture & Spec Guarantees
//! - **Zero parse overhead**: starts unbuilt (`built == false`), so HTML
//!   parsing pays a single branch per tree mutation and builds the index in one
//!   cache-friendly pre-order DFS pass on the first query.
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
//! - **Mutation-proof attribute tracking**: `Dom::get_mut` records mutated
//!   connected nodes in a deduplicated dirty queue flushed lazily before the
//!   next query, so even direct `attrs` edits outside `Dom` methods can never
//!   leave stale `#id` or `.class` entries.

#[path = "query_fast.rs"]
mod query_fast;

use crate::dom::arena::Dom;
use crate::dom::node::{ElementData, NodeId};
use crate::layout::fast_hash::{DenseBitSet, FastMap, split_ascii_whitespace};

/// Mirror of `arena::WALK_LIMIT` for cycle-safe iterative walkers.
pub(super) const WALK_LIMIT: usize = 2_000_000;
/// Maximum ancestor/descendant chain walk before deferring to rebuild/walk.
const MAX_TREE_DEPTH: usize = 10_000;
/// Maximum incremental subtree attach size before deferring to a single linear
/// lazy rebuild on the next query.
const MAX_INCREMENTAL_ATTACH_NODES: usize = 256;
/// Maximum pending attribute-dirty elements before deferring to a lazy rebuild.
const MAX_DIRTY_ELEMENTS: usize = 512;
/// Initial pre-order rank stride (`2^32` gap between adjacent nodes).
const RANK_SHIFT: u32 = 32;
/// Cap on per-node stride during incremental rank interpolation so repeated
/// appends preserve ample headroom for future insertions.
const MAX_INSERT_STEP: u64 = 1u64 << 24;

#[derive(Debug, Clone)]
struct IndexedElemSlot {
    id_val: Option<Box<str>>,
    tag_lower: Box<str>,
    classes: Vec<Box<str>>,
}

/// Lazy incremental `#id` / `tag` / `.class` index for `NodeId::DOCUMENT`.
#[derive(Debug, Default)]
pub(crate) struct DomQueryIndex {
    built: bool,
    in_main_doc: DenseBitSet,
    ranks: Vec<u64>,
    slots: Vec<Option<IndexedElemSlot>>,
    pub(super) by_id: FastMap<Box<str>, Vec<NodeId>>,
    pub(super) by_tag: FastMap<Box<str>, Vec<NodeId>>,
    pub(super) by_class: FastMap<Box<str>, Vec<NodeId>>,
    dirty_bitset: DenseBitSet,
    dirty_elements: Vec<NodeId>,
}

impl DomQueryIndex {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[inline]
    pub(crate) fn is_built(&self) -> bool {
        self.built
    }

    /// Record a potential attribute edit on `id` from `Dom::get_mut`.
    /// O(1) (~2 ns) when unbuilt or off-document; deduplicated via `dirty_bitset`.
    #[inline]
    pub(crate) fn mark_node_mutated(&mut self, id: NodeId) {
        if !self.built || !self.in_main_doc.contains(id.0) {
            return;
        }
        if self.dirty_bitset.insert(id.0) {
            self.dirty_elements.push(id);
            if self.dirty_elements.len() > MAX_DIRTY_ELEMENTS {
                self.built = false;
            }
        }
    }

    fn clear_storage(&mut self) {
        let cap = self.ranks.len();
        self.in_main_doc.clear_zeroed(cap);
        self.dirty_bitset.clear_zeroed(cap);
        self.dirty_elements.clear();
        self.ranks.clear();
        self.slots.clear();
        self.by_id.clear();
        self.by_tag.clear();
        self.by_class.clear();
    }

    #[inline]
    fn rank_of(&self, id: NodeId) -> u64 {
        self.ranks.get(id.0).copied().unwrap_or(0)
    }

    #[inline]
    fn set_rank(&mut self, id: NodeId, rank: u64) {
        if self.ranks.len() <= id.0 {
            self.ranks.resize(id.0 + 1, 0);
        }
        self.ranks[id.0] = rank;
    }

    #[inline]
    fn set_slot(&mut self, id: NodeId, slot: Option<IndexedElemSlot>) {
        if self.slots.len() <= id.0 {
            self.slots.resize_with(id.0 + 1, || None);
        }
        self.slots[id.0] = slot;
    }

    /// Build the index in a single pre-order DFS pass over `NodeId::DOCUMENT`.
    fn rebuild(&mut self, dom: &Dom) {
        self.clear_storage();
        let node_cap = dom.raw_node_capacity();
        self.ranks.resize(node_cap, 0);
        self.slots.resize_with(node_cap, || None);

        let mut stack: Vec<NodeId> = vec![NodeId::DOCUMENT];
        let mut visited = DenseBitSet::default();
        let mut order: u64 = 0;

        while let Some(nid) = stack.pop() {
            if !visited.insert(nid.0) {
                continue;
            }
            if (order as usize) >= WALK_LIMIT {
                break;
            }
            let Some(node) = dom.get(nid) else {
                continue;
            };
            order += 1;
            let rank = order << RANK_SHIFT;
            self.in_main_doc.insert(nid.0);
            self.set_rank(nid, rank);

            if let Some(el) = node.as_element() {
                let slot = extract_elem_slot(el);
                if let Some(ref id_val) = slot.id_val {
                    self.by_id.entry(id_val.clone()).or_default().push(nid);
                }
                self.by_tag
                    .entry(slot.tag_lower.clone())
                    .or_default()
                    .push(nid);
                for cls in &slot.classes {
                    self.by_class.entry(cls.clone()).or_default().push(nid);
                }
                self.set_slot(nid, Some(slot));
            }

            let mut child = node.last_child;
            while let Some(cid) = child {
                stack.push(cid);
                child = dom.get(cid).and_then(|n| n.prev_sibling);
            }
        }
        self.built = true;
    }

    pub(super) fn ensure_ready(&mut self, dom: &Dom) {
        if !self.built {
            self.rebuild(dom);
        } else if !self.dirty_elements.is_empty() {
            self.flush_dirty_elements(dom);
        }
    }

    /// Reconcile `#id` and `.class` buckets for elements mutated via `Dom::get_mut`.
    fn flush_dirty_elements(&mut self, dom: &Dom) {
        let dirty = std::mem::take(&mut self.dirty_elements);
        for nid in dirty {
            self.dirty_bitset.remove(nid.0);
            if !self.in_main_doc.contains(nid.0) {
                continue;
            }
            let Some(el) = dom.get(nid).and_then(|n| n.as_element()) else {
                continue;
            };
            let new_id = extract_id_attr(el);
            let new_classes = extract_class_tokens(el);

            let Some(old_slot) = self.slots.get(nid.0).and_then(Option::as_ref) else {
                continue;
            };
            let id_changed = old_slot.id_val.as_deref() != new_id;
            let classes_changed = old_slot.classes.len() != new_classes.len()
                || old_slot
                    .classes
                    .iter()
                    .zip(new_classes.iter())
                    .any(|(a, b)| a.as_ref() != *b);
            if !id_changed && !classes_changed {
                continue;
            }

            let rank = self.rank_of(nid);
            let old_id = old_slot.id_val.clone();
            let old_classes = if classes_changed {
                old_slot.classes.clone()
            } else {
                Vec::new()
            };

            if id_changed {
                if let Some(ref prev) = old_id {
                    remove_sorted(&mut self.by_id, prev, nid, &self.ranks);
                }
                if let Some(next) = new_id {
                    insert_sorted(&mut self.by_id, next, nid, rank, &self.ranks);
                }
            }
            if classes_changed {
                for prev in &old_classes {
                    if !new_classes.contains(&prev.as_ref()) {
                        remove_sorted(&mut self.by_class, prev, nid, &self.ranks);
                    }
                }
                for &next in &new_classes {
                    if !old_classes.iter().any(|c| c.as_ref() == next) {
                        insert_sorted(&mut self.by_class, next, nid, rank, &self.ranks);
                    }
                }
            }
            if let Some(slot) = self.slots.get_mut(nid.0).and_then(Option::as_mut) {
                if id_changed {
                    slot.id_val = new_id.map(Box::from);
                }
                if classes_changed {
                    slot.classes = new_classes.into_iter().map(Box::from).collect();
                }
            }
        }
    }

    /// Incrementally remove `root` and its descendants from the main-document index.
    pub(crate) fn on_detach(&mut self, dom: &Dom, root: NodeId) {
        if !self.built || !self.in_main_doc.contains(root.0) {
            return;
        }
        let mut stack = vec![root];
        let mut steps = 0usize;
        while let Some(nid) = stack.pop() {
            steps += 1;
            if steps > WALK_LIMIT {
                self.built = false;
                return;
            }
            if !self.in_main_doc.contains(nid.0) {
                continue;
            }
            self.in_main_doc.remove(nid.0);
            self.dirty_bitset.remove(nid.0);
            if let Some(slot) = self.slots.get_mut(nid.0).and_then(Option::take) {
                if let Some(ref id_val) = slot.id_val {
                    remove_sorted(&mut self.by_id, id_val, nid, &self.ranks);
                }
                remove_sorted(&mut self.by_tag, &slot.tag_lower, nid, &self.ranks);
                for cls in &slot.classes {
                    remove_sorted(&mut self.by_class, cls, nid, &self.ranks);
                }
            }
            if nid.0 < self.ranks.len() {
                self.ranks[nid.0] = 0;
            }
            if let Some(node) = dom.get(nid) {
                let mut child = node.last_child;
                while let Some(cid) = child {
                    stack.push(cid);
                    child = dom.get(cid).and_then(|n| n.prev_sibling);
                }
            }
        }
    }

    /// Incrementally insert `child`'s subtree into the main-document index after
    /// `child` has already been linked under `parent`.
    pub(crate) fn on_attach(&mut self, dom: &Dom, parent: NodeId, child: NodeId) {
        if !self.built || !self.in_main_doc.contains(parent.0) {
            return;
        }
        let mut preorder: Vec<NodeId> = Vec::with_capacity(8);
        let mut stack = vec![child];
        while let Some(nid) = stack.pop() {
            if preorder.len() >= MAX_INCREMENTAL_ATTACH_NODES {
                self.built = false;
                return;
            }
            preorder.push(nid);
            if let Some(node) = dom.get(nid) {
                let mut c = node.last_child;
                while let Some(cid) = c {
                    stack.push(cid);
                    c = dom.get(cid).and_then(|n| n.prev_sibling);
                }
            }
        }
        if preorder.is_empty() {
            return;
        }

        let Some(child_node) = dom.get(child) else {
            return;
        };
        let lo = match child_node.prev_sibling {
            Some(prev) => {
                let Some(rm) = rightmost_descendant(dom, prev) else {
                    self.built = false;
                    return;
                };
                if !self.in_main_doc.contains(rm.0) {
                    self.built = false;
                    return;
                }
                self.rank_of(rm)
            }
            None => self.rank_of(parent),
        };
        let hi = match child_node.next_sibling {
            Some(next) => {
                if !self.in_main_doc.contains(next.0) {
                    self.built = false;
                    return;
                }
                self.rank_of(next)
            }
            None => {
                let Some(r) = self.next_rank_after_subtree(dom, parent) else {
                    self.built = false;
                    return;
                };
                r
            }
        };

        let count = preorder.len() as u64;
        if hi <= lo || (hi - lo) <= count {
            self.built = false;
            return;
        }
        let step = ((hi - lo) / (count + 1)).clamp(1, MAX_INSERT_STEP);

        for (i, nid) in preorder.into_iter().enumerate() {
            let rank = lo + ((i as u64) + 1) * step;
            self.in_main_doc.insert(nid.0);
            self.dirty_bitset.remove(nid.0);
            self.set_rank(nid, rank);
            if let Some(el) = dom.get(nid).and_then(|n| n.as_element()) {
                let slot = extract_elem_slot(el);
                if let Some(ref id_val) = slot.id_val {
                    insert_sorted(&mut self.by_id, id_val, nid, rank, &self.ranks);
                }
                insert_sorted(&mut self.by_tag, &slot.tag_lower, nid, rank, &self.ranks);
                for cls in &slot.classes {
                    insert_sorted(&mut self.by_class, cls, nid, rank, &self.ranks);
                }
                self.set_slot(nid, Some(slot));
            } else {
                self.set_slot(nid, None);
            }
        }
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
        if !self.in_main_doc.contains(root.0) {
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

    pub(super) fn find_id_in_range(&self, target: &str, lo: u64, hi: u64) -> Option<NodeId> {
        let bucket = self.by_id.get(target)?;
        self.slice_in_range(bucket, lo, hi).first().copied()
    }

    pub(super) fn query_id_all_in_range(
        &self,
        target: &str,
        lo: u64,
        hi: u64,
        first_only: bool,
    ) -> Vec<u32> {
        let Some(bucket) = self.by_id.get(target) else {
            return Vec::new();
        };
        let slice = self.slice_in_range(bucket, lo, hi);
        if first_only {
            slice.first().map(|n| vec![n.to_raw()]).unwrap_or_default()
        } else {
            slice.iter().map(|n| n.to_raw()).collect()
        }
    }

    pub(super) fn query_tag_in_range(
        &self,
        tag_lower: &str,
        lo: u64,
        hi: u64,
        first_only: bool,
    ) -> Vec<u32> {
        let Some(bucket) = self.by_tag.get(tag_lower) else {
            return Vec::new();
        };
        let slice = self.slice_in_range(bucket, lo, hi);
        if first_only {
            slice.first().map(|n| vec![n.to_raw()]).unwrap_or_default()
        } else {
            slice.iter().map(|n| n.to_raw()).collect()
        }
    }

    pub(super) fn query_classes_in_range(
        &self,
        dom: &Dom,
        classes: &[&str],
        lo: u64,
        hi: u64,
        first_only: bool,
    ) -> Vec<u32> {
        if classes.is_empty() {
            return Vec::new();
        }
        let mut best_idx = 0usize;
        let mut best_slice: &[NodeId] = &[];
        for (i, &cls) in classes.iter().enumerate() {
            let Some(bucket) = self.by_class.get(cls) else {
                return Vec::new();
            };
            let s = self.slice_in_range(bucket, lo, hi);
            if s.is_empty() {
                return Vec::new();
            }
            if i == 0 || s.len() < best_slice.len() {
                best_idx = i;
                best_slice = s;
            }
        }
        if classes.len() == 1 {
            return if first_only {
                vec![best_slice[0].to_raw()]
            } else {
                best_slice.iter().map(|n| n.to_raw()).collect()
            };
        }
        let mut out = Vec::new();
        for &nid in best_slice {
            let Some(el) = dom.get(nid).and_then(|n| n.as_element()) else {
                continue;
            };
            if classes
                .iter()
                .enumerate()
                .all(|(i, &req)| i == best_idx || elem_has_class_ascii(el, req))
            {
                out.push(nid.to_raw());
                if first_only {
                    break;
                }
            }
        }
        out
    }

    pub(super) fn query_tag_class_in_range(
        &self,
        dom: &Dom,
        tag_lower: &str,
        cls: &str,
        lo: u64,
        hi: u64,
        first_only: bool,
    ) -> Vec<u32> {
        let Some(cls_bucket) = self.by_class.get(cls) else {
            return Vec::new();
        };
        let Some(tag_bucket) = self.by_tag.get(tag_lower) else {
            return Vec::new();
        };
        let cls_slice = self.slice_in_range(cls_bucket, lo, hi);
        let tag_slice = self.slice_in_range(tag_bucket, lo, hi);
        if cls_slice.is_empty() || tag_slice.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        if cls_slice.len() <= tag_slice.len() {
            for &nid in cls_slice {
                if dom
                    .get(nid)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| e.name.local.eq_ignore_ascii_case(tag_lower))
                {
                    out.push(nid.to_raw());
                    if first_only {
                        break;
                    }
                }
            }
        } else {
            for &nid in tag_slice {
                if dom
                    .get(nid)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| elem_has_class_ascii(e, cls))
                {
                    out.push(nid.to_raw());
                    if first_only {
                        break;
                    }
                }
            }
        }
        out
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

#[inline]
fn extract_id_attr(el: &ElementData) -> Option<&str> {
    el.attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case("id"))
        .map(|a| a.value.as_str())
        .filter(|v| !v.is_empty())
}

fn extract_class_tokens(el: &ElementData) -> Vec<&str> {
    let Some(raw) = el
        .attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case("class"))
        .map(|a| a.value.as_str())
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for tok in split_ascii_whitespace(raw) {
        if !out.contains(&tok) {
            out.push(tok);
        }
    }
    out
}

#[inline]
pub(super) fn elem_has_class_ascii(el: &ElementData, target: &str) -> bool {
    el.attrs
        .iter()
        .find(|a| a.name.local.eq_ignore_ascii_case("class"))
        .is_some_and(|a| split_ascii_whitespace(&a.value).any(|t| t == target))
}

fn extract_elem_slot(el: &ElementData) -> IndexedElemSlot {
    IndexedElemSlot {
        id_val: extract_id_attr(el).map(Box::from),
        tag_lower: el.name.local.to_ascii_lowercase().into_boxed_str(),
        classes: extract_class_tokens(el)
            .into_iter()
            .map(Box::from)
            .collect(),
    }
}

fn insert_sorted(
    map: &mut FastMap<Box<str>, Vec<NodeId>>,
    key: &str,
    nid: NodeId,
    rank: u64,
    ranks: &[u64],
) {
    let vec = if let Some(v) = map.get_mut(key) {
        v
    } else {
        map.entry(Box::from(key)).or_default()
    };
    let pos = vec.partition_point(|&n| ranks.get(n.0).copied().unwrap_or(0) < rank);
    if vec.get(pos).copied() != Some(nid) {
        vec.insert(pos, nid);
    }
}

fn remove_sorted(map: &mut FastMap<Box<str>, Vec<NodeId>>, key: &str, nid: NodeId, ranks: &[u64]) {
    let Some(vec) = map.get_mut(key) else {
        return;
    };
    let rank = ranks.get(nid.0).copied().unwrap_or(0);
    let pos = vec.partition_point(|&n| ranks.get(n.0).copied().unwrap_or(0) < rank);
    if vec.get(pos).copied() == Some(nid) {
        vec.remove(pos);
    } else if let Some(idx) = vec.iter().position(|&n| n == nid) {
        vec.remove(idx);
    }
    if vec.is_empty() {
        map.remove(key);
    }
}
