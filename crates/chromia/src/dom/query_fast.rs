//! Indexed DOM query methods (`getElementById`, `getElementsByTagName`,
//! `getElementsByClassName`, `querySelector`, `querySelectorAll`) and strict
//! ASCII simple-selector fast-path classification backed by [`DomQueryIndex`].

use std::collections::HashSet;

use super::{DomQueryIndex, WALK_LIMIT, elem_has_class_ascii};
use crate::css_selectors::ast::{Component, SimpleSelector};
use crate::css_selectors::{matches_any, matches_selector, parse_selector_list};
use crate::dom::arena::Dom;
use crate::dom::element::{DomElement, ScopeMode};
use crate::dom::node::{Node, NodeData, NodeId};
use crate::layout::fast_hash::split_ascii_whitespace;

enum FastSelector<'a> {
    Id(&'a str),
    Class(&'a str),
    Tag(&'a str),
    TagClass(&'a str, &'a str),
    TagId(&'a str, &'a str),
    Classes(Vec<&'a str>),
}

#[inline]
fn is_simple_css_ident(s: &str) -> bool {
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    let valid_start = match first {
        b'a'..=b'z' | b'A'..=b'Z' | b'_' => true,
        b'-' => bytes
            .get(1)
            .is_some_and(|&b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'_' | b'-')),
        _ => false,
    };
    valid_start
        && bytes
            .iter()
            .all(|&b| matches!(b, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'))
}

fn classify_fast_selector(raw: &str) -> Option<FastSelector<'_>> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('#') {
        return is_simple_css_ident(rest).then_some(FastSelector::Id(rest));
    }
    if let Some(rest) = s.strip_prefix('.') {
        if !rest.contains('.') {
            return is_simple_css_ident(rest).then_some(FastSelector::Class(rest));
        }
        let mut parts = Vec::new();
        for p in rest.split('.') {
            if !is_simple_css_ident(p) {
                return None;
            }
            if !parts.contains(&p) {
                parts.push(p);
            }
        }
        return (!parts.is_empty()).then_some(FastSelector::Classes(parts));
    }
    if is_simple_css_ident(s) {
        return Some(FastSelector::Tag(s));
    }
    if let Some((tag, cls)) = s.split_once('.')
        && !cls.contains('.')
        && is_simple_css_ident(tag)
        && is_simple_css_ident(cls)
    {
        return Some(FastSelector::TagClass(tag, cls));
    }
    if let Some((tag, id)) = s.split_once('#')
        && !id.contains('#')
        && is_simple_css_ident(tag)
        && is_simple_css_ident(id)
    {
        return Some(FastSelector::TagId(tag, id));
    }
    None
}

fn walk_selector_matches(
    dom: &Dom,
    root: NodeId,
    scope_mode: ScopeMode,
    selectors: &crate::css_selectors::SelectorList,
    first_only: bool,
    out: &mut Vec<u32>,
    visited: &mut usize,
) {
    let mut cur = dom.get(root).and_then(|n| n.first_child);
    while let Some(cid) = cur {
        *visited += 1;
        if *visited > WALK_LIMIT {
            return;
        }
        if let Some(el) = DomElement::with_scope_mode(dom, cid, scope_mode) {
            if matches_any(&el, selectors) {
                out.push(cid.to_raw());
                if first_only {
                    return;
                }
            }
            walk_selector_matches(dom, cid, scope_mode, selectors, first_only, out, visited);
            if first_only && !out.is_empty() {
                return;
            }
        }
        cur = dom.get(cid).and_then(|n| n.next_sibling);
    }
}

impl Dom {
    pub(crate) fn on_index_attach(&mut self, parent: NodeId, child: NodeId) {
        if !self.index.get_mut().is_built() {
            return;
        }
        let mut idx = self.index.replace(DomQueryIndex::new());
        idx.on_attach(self, parent, child);
        self.index.replace(idx);
    }

    pub(crate) fn on_index_detach(&mut self, id: NodeId) {
        if !self.index.get_mut().is_built() {
            return;
        }
        let mut idx = self.index.replace(DomQueryIndex::new());
        idx.on_detach(self, id);
        self.index.replace(idx);
    }

    /// Find the first element in `NodeId::DOCUMENT` with matching `id` in
    /// document tree order (O(1) / O(log k) via `DomQueryIndex`).
    pub fn get_element_by_id(&self, id_value: &str) -> Option<NodeId> {
        self.find_element_by_id_in_root(NodeId::DOCUMENT, id_value)
    }

    /// Find the first descendant element of `root` with `id == target` in
    /// document tree order. Uses `DomQueryIndex` when `root` is inside
    /// `NodeId::DOCUMENT`, or falls back to direct tree walk for detached
    /// fragments, `ShadowRoot`s, and secondary/iframe `Document`s.
    pub fn find_element_by_id_in_root(&self, root: NodeId, target: &str) -> Option<NodeId> {
        if target.is_empty() {
            return None;
        }
        if let Ok(mut idx) = self.index.try_borrow_mut() {
            idx.ensure_ready(self);
            if let Some((lo, hi)) = idx.subtree_rank_range(self, root) {
                return idx.find_id_in_range(target, lo, hi);
            }
        }
        self.find_element(root, &|node| {
            node.as_element()
                .and_then(|e| {
                    e.attrs
                        .iter()
                        .find(|a| a.name.local.eq_ignore_ascii_case("id"))
                })
                .is_some_and(|a| a.value == target)
        })
    }

    /// Find descendant elements of `root` matching tag name (ASCII case-insensitive;
    /// `"*"` matches all elements).
    pub fn get_elements_by_tag_name(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        if tag != "*"
            && let Ok(mut idx) = self.index.try_borrow_mut()
        {
            idx.ensure_ready(self);
            if let Some((lo, hi)) = idx.subtree_rank_range(self, root) {
                let tag_lower = tag.to_ascii_lowercase();
                return idx
                    .by_tag
                    .get(tag_lower.as_str())
                    .map(|b| idx.slice_in_range(b, lo, hi).to_vec())
                    .unwrap_or_default();
            }
        }
        let mut results = Vec::new();
        let star = tag == "*";
        self.collect_elements(
            root,
            &|node| {
                node.as_element()
                    .is_some_and(|e| star || e.name.local.eq_ignore_ascii_case(tag))
            },
            &mut results,
        );
        results
    }

    /// Find descendant elements of `root` matching all space-separated class tokens.
    pub fn get_elements_by_class_names(&self, root: NodeId, classes: &[&str]) -> Vec<NodeId> {
        if classes.is_empty() {
            return Vec::new();
        }
        if let Ok(mut idx) = self.index.try_borrow_mut() {
            idx.ensure_ready(self);
            if let Some((lo, hi)) = idx.subtree_rank_range(self, root) {
                return idx
                    .query_classes_in_range(self, classes, lo, hi, false)
                    .into_iter()
                    .map(NodeId::from_raw)
                    .collect();
            }
        }
        let mut results = Vec::new();
        self.collect_elements(
            root,
            &|node| {
                node.as_element()
                    .is_some_and(|e| classes.iter().all(|&req| elem_has_class_ascii(e, req)))
            },
            &mut results,
        );
        results
    }

    /// Find elements by space-separated class names (preserving existing public API).
    pub fn get_elements_by_class_name(&self, root: NodeId, class: &str) -> Vec<NodeId> {
        let tokens: Vec<&str> = split_ascii_whitespace(class).collect();
        self.get_elements_by_class_names(root, &tokens)
    }

    /// Indexed `querySelector` (`first_only = true`) / `querySelectorAll`
    /// (`first_only = false`) under any root (`Document`, `Element`,
    /// `DocumentFragment`, `ShadowRoot`).
    pub fn query_selector_in_root_indexed(
        &self,
        root: NodeId,
        selector_str: &str,
        first_only: bool,
    ) -> Result<Vec<u32>, String> {
        // Fast path 1: strict simple ASCII selectors (`#id`, `.cls`, `tag`,
        // `tag.cls`, `tag#id`, `.c1.c2`) bypass CSS selector parsing completely
        // when `root` is inside `NodeId::DOCUMENT`.
        if let Some(fast) = classify_fast_selector(selector_str)
            && let Ok(mut idx) = self.index.try_borrow_mut()
        {
            idx.ensure_ready(self);
            if let Some((lo, hi)) = idx.subtree_rank_range(self, root) {
                return Ok(match fast {
                    FastSelector::Id(id) => idx.query_id_all_in_range(id, lo, hi, first_only),
                    FastSelector::Class(cls) => {
                        idx.query_classes_in_range(self, &[cls], lo, hi, first_only)
                    }
                    FastSelector::Tag(tag) => {
                        let lower = tag.to_ascii_lowercase();
                        idx.query_tag_in_range(&lower, lo, hi, first_only)
                    }
                    FastSelector::TagClass(tag, cls) => {
                        let lower = tag.to_ascii_lowercase();
                        idx.query_tag_class_in_range(self, &lower, cls, lo, hi, first_only)
                    }
                    FastSelector::TagId(tag, id) => {
                        let ids = idx.query_id_all_in_range(id, lo, hi, false);
                        let mut out = Vec::new();
                        for raw in ids {
                            if self
                                .get(NodeId::from_raw(raw))
                                .and_then(|n| n.as_element())
                                .is_some_and(|e| e.name.local.eq_ignore_ascii_case(tag))
                            {
                                out.push(raw);
                                if first_only {
                                    break;
                                }
                            }
                        }
                        out
                    }
                    FastSelector::Classes(ref list) => {
                        idx.query_classes_in_range(self, list, lo, hi, first_only)
                    }
                });
            }
        }

        let selectors = parse_selector_list(selector_str).map_err(|e| format!("{e:?}"))?;
        let scope_mode = match self.get(root).map(|n| &n.data) {
            Some(NodeData::Element(_)) => ScopeMode::Element(root),
            Some(NodeData::Document) => ScopeMode::DocumentRoot,
            _ => ScopeMode::None,
        };

        // Fast path 2: single complex selector with an unconditional subject
        // `#id`, `.class`, or `tag` narrows candidates to the smallest indexed
        // bucket in `(lo, hi)` instead of scanning the entire DOM.
        if selectors.len() == 1
            && let Ok(mut idx) = self.index.try_borrow_mut()
        {
            idx.ensure_ready(self);
            if let Some((lo, hi)) = idx.subtree_rank_range(self, root) {
                let sel = &selectors[0];
                let mut best: Option<&[NodeId]> = None;
                for comp in sel.components() {
                    let Component::Simple(simple) = comp else {
                        break;
                    };
                    let slice_opt: Option<&[NodeId]> = match simple {
                        SimpleSelector::Id(id) => Some(
                            idx.by_id
                                .get(id.as_str())
                                .map(|b| idx.slice_in_range(b, lo, hi))
                                .unwrap_or(&[]),
                        ),
                        SimpleSelector::Class(cls) => Some(
                            idx.by_class
                                .get(cls.as_str())
                                .map(|b| idx.slice_in_range(b, lo, hi))
                                .unwrap_or(&[]),
                        ),
                        SimpleSelector::Type(tag) => {
                            let lower = tag.to_ascii_lowercase();
                            Some(
                                idx.by_tag
                                    .get(lower.as_str())
                                    .map(|b| idx.slice_in_range(b, lo, hi))
                                    .unwrap_or(&[]),
                            )
                        }
                        _ => None,
                    };
                    if let Some(s) = slice_opt {
                        if s.is_empty() {
                            return Ok(Vec::new());
                        }
                        if best.is_none_or(|b| s.len() < b.len()) {
                            best = Some(s);
                        }
                    }
                }
                if let Some(candidates) = best {
                    let mut out = Vec::new();
                    for &cid in candidates {
                        if let Some(el) = DomElement::with_scope_mode(self, cid, scope_mode)
                            && matches_selector(&el, sel)
                        {
                            out.push(cid.to_raw());
                            if first_only {
                                break;
                            }
                        }
                    }
                    return Ok(out);
                }
            }
        }

        let mut out = Vec::new();
        let mut visited = 0usize;
        walk_selector_matches(
            self,
            root,
            scope_mode,
            &selectors,
            first_only,
            &mut out,
            &mut visited,
        );
        Ok(out)
    }

    /// Iterative pre-order DFS returning the first descendant of `root`
    /// (excluding `root`) matching `predicate`, in document order.
    pub(crate) fn find_element(
        &self,
        root: NodeId,
        predicate: &dyn Fn(&Node) -> bool,
    ) -> Option<NodeId> {
        let mut stack: Vec<NodeId> = Vec::new();
        let mut child = self.get(root).and_then(|n| n.last_child);
        while let Some(c) = child {
            stack.push(c);
            child = self.get(c).and_then(|n| n.prev_sibling);
        }

        let mut visited: HashSet<NodeId> = HashSet::with_capacity(64);
        let mut steps: usize = 0;
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            steps += 1;
            if steps > WALK_LIMIT {
                break;
            }
            let Some(node) = self.get(id) else {
                continue;
            };
            if predicate(node) {
                return Some(id);
            }
            let mut c = node.last_child;
            while let Some(cid) = c {
                stack.push(cid);
                c = self.get(cid).and_then(|n| n.prev_sibling);
            }
        }
        None
    }

    /// Iterative pre-order DFS collecting every descendant of `root` matching
    /// `predicate` into `results`, in document order.
    pub(crate) fn collect_elements(
        &self,
        root: NodeId,
        predicate: &dyn Fn(&Node) -> bool,
        results: &mut Vec<NodeId>,
    ) {
        let mut stack: Vec<NodeId> = Vec::new();
        let mut child = self.get(root).and_then(|n| n.last_child);
        while let Some(c) = child {
            stack.push(c);
            child = self.get(c).and_then(|n| n.prev_sibling);
        }

        let mut visited: HashSet<NodeId> = HashSet::with_capacity(64);
        let mut steps: usize = 0;
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            steps += 1;
            if steps > WALK_LIMIT {
                break;
            }
            let Some(node) = self.get(id) else {
                continue;
            };
            if predicate(node) {
                results.push(id);
            }
            let mut c = node.last_child;
            while let Some(cid) = c {
                stack.push(cid);
                c = self.get(cid).and_then(|n| n.prev_sibling);
            }
        }
    }
}
