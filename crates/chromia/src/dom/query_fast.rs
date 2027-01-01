//! Indexed DOM query methods (`getElementById`, `getElementsByTagName`,
//! `getElementsByClassName`, `querySelector`, `querySelectorAll`) and strict
//! ASCII simple-selector fast-path classification backed by [`DomQueryIndex`].

use super::{DomQueryIndex, has_class, id_of, tag_of};
use crate::css_selectors::ast::{Component, SimpleSelector};
use crate::css_selectors::{Selector, SelectorList, matches_any, parse_selector_list};
use crate::dom::arena::Dom;
use crate::dom::element::{DomElement, ScopeMode};
use crate::dom::node::{ElementData, NodeData, NodeId};
use crate::layout::fast_hash::split_ascii_whitespace;
use std::borrow::Cow;
use std::cell::RefMut;

/// Below a node with fewer nodes than this, a walk is faster than building the
/// index.
const WORTH_AN_INDEX: usize = 256;

/// What an element must have: the parts of a selector like `a.b.c#d`.
#[derive(Default)]
struct Wanted<'a> {
    /// In small letters.
    tag: Option<Cow<'a, str>>,
    id: Option<&'a str>,
    classes: Vec<&'a str>,
}

impl<'a> Wanted<'a> {
    fn tag(name: &'a str) -> Self {
        let tag = match name.bytes().any(|b| b.is_ascii_uppercase()) {
            true => Cow::Owned(name.to_ascii_lowercase()),
            false => Cow::Borrowed(name),
        };
        Self {
            tag: Some(tag),
            ..Self::default()
        }
    }

    /// The parts of `selector` if it is as simple as `a`, `#b`, `.c` or `a.b.c`.
    fn parse(selector: &'a str) -> Option<Self> {
        let selector = selector.trim_matches([' ', '\t', '\n', '\x0c', '\r']);
        let end = selector.find(['#', '.']).unwrap_or(selector.len());
        let (tag, mut rest) = selector.split_at(end);
        let mut wanted = match tag {
            "" if !rest.is_empty() => Self::default(),
            _ => Self::tag(is_simple_css_ident(tag).then_some(tag)?),
        };
        while !rest.is_empty() {
            let end = rest[1..].find(['#', '.']).map_or(rest.len(), |i| i + 1);
            let name = is_simple_css_ident(&rest[1..end]).then_some(&rest[1..end])?;
            match (rest.as_bytes()[0], wanted.id) {
                (b'.', _) => wanted.classes.push(name),
                (_, None) => wanted.id = Some(name),
                (_, Some(_)) => return None,
            }
            rest = &rest[end..];
        }
        Some(wanted)
    }

    /// The parts of the last compound of `selector`, where nothing else may
    /// stand for it.
    fn subject(selector: &'a Selector) -> Self {
        let mut wanted = Self::default();
        for component in selector.components() {
            match component {
                Component::Simple(SimpleSelector::Type(tag)) => {
                    wanted.tag = Self::tag(tag).tag;
                }
                Component::Simple(SimpleSelector::Id(id)) => wanted.id = Some(id),
                Component::Simple(SimpleSelector::Class(class)) => wanted.classes.push(class),
                Component::Simple(_) => {}
                Component::Combinator(_) => break,
            }
        }
        wanted
    }

    fn is(&self, el: &ElementData) -> bool {
        self.id.is_none_or(|id| id_of(el) == Some(id))
            && (self.tag.is_none() || self.tag == tag_of(el))
            && self.classes.iter().all(|class| has_class(el, class))
    }
}

/// What the index knows about the elements below a node of the page.
struct Below<'a> {
    index: RefMut<'a, DomQueryIndex>,
    /// The ranks between which their ranks are.
    lo: u64,
    hi: u64,
}

impl Below<'_> {
    /// The fewest elements, in tree order, among which are all `wanted` ones.
    /// `None` if nothing that the index knows is wanted.
    fn candidates(&self, wanted: &Wanted) -> Option<&[NodeId]> {
        let index = &*self.index;
        let by_id = wanted.id.map(|id| index.by_id.get(id));
        let by_tag = wanted.tag.as_deref().map(|tag| index.by_tag.get(tag));
        let by_class = wanted
            .classes
            .iter()
            .map(|class| index.by_class.get(*class));
        by_id
            .into_iter()
            .chain(by_tag)
            .chain(by_class)
            .map(|bucket| {
                bucket.map_or(&[][..], |bucket| {
                    index.slice_in_range(bucket, self.lo, self.hi)
                })
            })
            .min_by_key(|bucket| bucket.len())
    }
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

    /// What the index knows about the elements below `root`. `None` if `root` is
    /// not in the page (a fragment, a shadow tree, another document), and for
    /// so few nodes that a walk is faster.
    fn below(&self, root: NodeId) -> Option<Below<'_>> {
        let mut index = self.index.try_borrow_mut().ok()?;
        if !index.is_built() {
            let parents = std::iter::successors(Some(root), |id| self.get(*id)?.parent);
            if parents.last() != Some(NodeId::DOCUMENT)
                || self.preorder(root).nth(WORTH_AN_INDEX).is_none()
            {
                return None;
            }
        }
        index.ensure_ready(self);
        let (lo, hi) = index.subtree_rank_range(self, root)?;
        Some(Below { index, lo, hi })
    }

    /// The elements below `root` that are as `wanted`, in tree order.
    fn select_simple(&self, root: NodeId, wanted: &Wanted, first_only: bool) -> Vec<NodeId> {
        let is_wanted = |id: NodeId| {
            let el = self.get(id).and_then(|node| node.as_element());
            el.is_some_and(|el| wanted.is(el))
        };
        let most = if first_only { 1 } else { usize::MAX };
        let below = self.below(root);
        match below.as_ref().and_then(|below| below.candidates(wanted)) {
            Some(ids) => ids
                .iter()
                .copied()
                .filter(|id| is_wanted(*id))
                .take(most)
                .collect(),
            None => self
                .preorder(root)
                .skip(1)
                .map(|node| node.id)
                .filter(|id| is_wanted(*id))
                .take(most)
                .collect(),
        }
    }

    /// Find the first element in `NodeId::DOCUMENT` with matching `id` in
    /// document tree order (O(1) / O(log k) via `DomQueryIndex`).
    pub fn get_element_by_id(&self, id_value: &str) -> Option<NodeId> {
        self.find_element_by_id_in_root(NodeId::DOCUMENT, id_value)
    }

    /// Find the first descendant element of `root` with `id == target` in
    /// document tree order.
    pub fn find_element_by_id_in_root(&self, root: NodeId, target: &str) -> Option<NodeId> {
        if target.is_empty() {
            return None;
        }
        let wanted = Wanted {
            id: Some(target),
            ..Wanted::default()
        };
        self.select_simple(root, &wanted, true).pop()
    }

    /// Find descendant elements of `root` matching tag name (ASCII case-insensitive;
    /// `"*"` matches all elements).
    pub fn get_elements_by_tag_name(&self, root: NodeId, tag: &str) -> Vec<NodeId> {
        let wanted = match tag {
            "*" => Wanted::default(),
            _ => Wanted::tag(tag),
        };
        self.select_simple(root, &wanted, false)
    }

    /// Find descendant elements of `root` matching all space-separated class tokens.
    pub fn get_elements_by_class_names(&self, root: NodeId, classes: &[&str]) -> Vec<NodeId> {
        if classes.is_empty() {
            return Vec::new();
        }
        let wanted = Wanted {
            classes: classes.to_vec(),
            ..Wanted::default()
        };
        self.select_simple(root, &wanted, false)
    }

    /// Find elements by space-separated class names (preserving existing public API).
    pub fn get_elements_by_class_name(&self, root: NodeId, class: &str) -> Vec<NodeId> {
        let tokens: Vec<&str> = split_ascii_whitespace(class).collect();
        self.get_elements_by_class_names(root, &tokens)
    }

    /// Indexed `querySelector` (`first_only = true`) / `querySelectorAll`
    /// (`first_only = false`) under any root (`Document`, `Element`,
    /// `DocumentFragment`, `ShadowRoot`) of an HTML document.
    pub fn query_selector_in_root_indexed(
        &self,
        root: NodeId,
        selector_str: &str,
        first_only: bool,
    ) -> Result<Vec<u32>, String> {
        // Simple selectors (`#id`, `.cls`, `tag`, `tag.cls`, `tag#id`, `.c1.c2`)
        // need no parser.
        if let Some(wanted) = Wanted::parse(selector_str) {
            let ids = self.select_simple(root, &wanted, first_only);
            return Ok(ids.into_iter().map(NodeId::to_raw).collect());
        }
        let selectors = parse_selector_list(selector_str).map_err(|e| format!("{e:?}"))?;
        // What the last compound asks for without condition leaves few elements
        // to look at.
        if let [selector] = &selectors[..]
            && let Some(below) = self.below(root)
            && let Some(ids) = below.candidates(&Wanted::subject(selector))
        {
            return Ok(self.select(root, ids.iter().copied(), &selectors, first_only, false));
        }
        Ok(self.select_by_walk(root, &selectors, first_only, false))
    }

    /// The same by looking at every element below `root`, which is in an XML
    /// document if `in_xml`.
    pub(crate) fn select_by_walk(
        &self,
        root: NodeId,
        selectors: &SelectorList,
        first_only: bool,
        in_xml: bool,
    ) -> Vec<u32> {
        let ids = self.preorder(root).skip(1).map(|node| node.id);
        self.select(root, ids, selectors, first_only, in_xml)
    }

    fn select(
        &self,
        root: NodeId,
        ids: impl Iterator<Item = NodeId>,
        selectors: &SelectorList,
        first_only: bool,
        in_xml: bool,
    ) -> Vec<u32> {
        let scope_mode = match self.get(root).map(|n| &n.data) {
            Some(NodeData::Element(_)) => ScopeMode::Element(root),
            Some(NodeData::Document) => ScopeMode::DocumentRoot,
            _ => ScopeMode::None,
        };
        let is_wanted = |id: &NodeId| {
            DomElement::with_scope_mode(self, *id, scope_mode)
                .is_some_and(|el| matches_any(&el.in_xml(in_xml), selectors))
        };
        ids.filter(is_wanted)
            .map(NodeId::to_raw)
            .take(if first_only { 1 } else { usize::MAX })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tag, id and classes that `selector` stands for.
    fn parts(selector: &str) -> Option<(Option<String>, Option<&str>, Vec<&str>)> {
        let wanted = Wanted::parse(selector)?;
        Some((wanted.tag.map(Cow::into_owned), wanted.id, wanted.classes))
    }

    #[test]
    fn simple_selectors_need_no_parser() {
        let tag = |name: &str| Some(name.to_string());
        assert_eq!(parts(" DIV\n"), Some((tag("div"), None, vec![])));
        assert_eq!(parts("#a"), Some((None, Some("a"), vec![])));
        assert_eq!(parts(".b.c"), Some((None, None, vec!["b", "c"])));
        assert_eq!(
            parts("p.b#a.c"),
            Some((tag("p"), Some("a"), vec!["b", "c"]))
        );
        for other in [
            "", " ", "*", "a b", "a,b", "#", ".", "a.", "a..b", ".1", "#a#b", "a:hover", "[a]",
            "a\u{a0}", "-", "a\\.b",
        ] {
            assert_eq!(parts(other), None, "{other:?}");
        }
    }
}
