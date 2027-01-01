//! Depth-first traversal of a subtree, without recursion and without
//! allocating per node.

use super::arena::Dom;
use super::node::{Node, NodeId};

/// Upper bound on the nodes one walk opens. `Dom::append_child` and
/// `Dom::insert_before` refuse to create a cycle, even through a shadow root or
/// the content of a `<template>`, so only a document of millions of nodes gets
/// here. The walk then ends early: a panic would cross V8's C++ frames and
/// abort the process.
pub(crate) const WALK_LIMIT: usize = 2_000_000;

/// One side of a node, in the order in which HTML writes its tags.
#[derive(Clone, Copy)]
pub enum Edge<'a> {
    /// Before the children of the node.
    Open(&'a Node),
    /// After the children of the node.
    Close(&'a Node),
}

/// Iterator returned by [`Dom::edges`].
pub struct Edges<'a> {
    dom: &'a Dom,
    /// Nodes that are open, the root first.
    open: Vec<&'a Node>,
    /// The node to open next. `None` closes the innermost open node.
    next: Option<NodeId>,
    /// Whether to walk the content of `<template>` elements.
    in_markup: bool,
    budget: usize,
}

/// Iterator returned by [`Dom::shadow_including`].
pub(crate) struct ShadowIncluding<'a> {
    dom: &'a Dom,
    /// The nodes to visit, the next one last.
    open: Vec<NodeId>,
    budget: usize,
}

impl<'a> Iterator for ShadowIncluding<'a> {
    type Item = &'a Node;

    fn next(&mut self) -> Option<&'a Node> {
        self.budget = self.budget.checked_sub(1)?;
        let node = self.dom.get(self.open.pop()?)?;
        let mut child = node.last_child.and_then(|id| self.dom.get(id));
        while let Some(node) = child {
            self.open.push(node.id);
            child = node.prev_sibling.and_then(|id| self.dom.get(id));
        }
        self.open
            .extend(node.as_element().and_then(|el| el.shadow_root));
        Some(node)
    }
}

impl<'a> Edges<'a> {
    /// Leave out the children of the node that was just opened.
    pub fn skip_children(&mut self) {
        self.next = None;
    }

    /// The parent, within the subtree, of the node that was just opened.
    pub fn parent(&self) -> Option<&'a Node> {
        self.open.iter().rev().nth(1).copied()
    }
}

impl<'a> Iterator for Edges<'a> {
    type Item = Edge<'a>;

    fn next(&mut self) -> Option<Edge<'a>> {
        if self.budget > 0
            && let Some(node) = self.next.take().and_then(|id| self.dom.get(id))
        {
            self.budget -= 1;
            self.open.push(node);
            self.next = if self.in_markup {
                self.dom.first_child_in_markup(node)
            } else {
                node.first_child
            };
            return Some(Edge::Open(node));
        }
        let node = self.open.pop()?;
        // Siblings of the root lie outside of the subtree.
        self.next = node.next_sibling.filter(|_| !self.open.is_empty());
        Some(Edge::Close(node))
    }
}

impl Dom {
    /// Both sides of every node in the subtree of `root`, in document order.
    pub fn edges(&self, root: NodeId) -> Edges<'_> {
        Edges {
            dom: self,
            open: Vec::new(),
            next: Some(root),
            in_markup: false,
            budget: WALK_LIMIT,
        }
    }

    /// Like [`Dom::edges`], with the content of a `<template>` as its children.
    pub(super) fn edges_in_markup(&self, root: NodeId) -> Edges<'_> {
        Edges {
            in_markup: true,
            ..self.edges(root)
        }
    }

    /// Every node in the subtree of `root`, itself first, and in the shadow
    /// trees of its elements, each before the children of the element.
    pub(crate) fn shadow_including(&self, root: NodeId) -> ShadowIncluding<'_> {
        ShadowIncluding {
            dom: self,
            open: vec![root],
            budget: WALK_LIMIT,
        }
    }

    /// Every node in the subtree of `root`, itself first, in document order.
    pub fn preorder(&self, root: NodeId) -> impl Iterator<Item = &Node> {
        self.edges(root).filter_map(|edge| match edge {
            Edge::Open(node) => Some(node),
            Edge::Close(_) => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    /// Tags and text in the order of the walk.
    fn trace(dom: &Dom, root: NodeId, skip: &str) -> String {
        let mut out = Vec::new();
        let mut edges = dom.edges(root);
        while let Some(edge) = edges.next() {
            match edge {
                Edge::Open(node) => match (node.as_element(), node.as_text()) {
                    (Some(el), _) => {
                        out.push(format!("<{}", el.name.local));
                        if el.name.local == skip {
                            edges.skip_children();
                        }
                    }
                    (_, Some(text)) => out.push(text.to_string()),
                    _ => {}
                },
                Edge::Close(node) => {
                    if let Some(el) = node.as_element() {
                        out.push(format!("{}>", el.name.local));
                    }
                }
            }
        }
        out.join(" ")
    }

    fn first(dom: &Dom, tag: &str) -> NodeId {
        dom.get_elements_by_tag_name(NodeId::DOCUMENT, tag)[0]
    }

    #[test]
    fn opens_and_closes_in_document_order() {
        let dom = parse_html("<ul><li>a<b>b</b></li><li>c</li></ul><p>outside</p>");
        assert_eq!(
            trace(&dom, first(&dom, "ul"), ""),
            "<ul <li a <b b b> li> <li c li> ul>"
        );
    }

    #[test]
    fn stays_inside_the_subtree() {
        let dom = parse_html("<ul><li>a</li><li>b</li></ul>");
        assert_eq!(trace(&dom, first(&dom, "li"), ""), "<li a li>");
    }

    #[test]
    fn can_skip_the_children_of_a_node() {
        let dom = parse_html("<div><p>a<i>b</i></p><u>c</u></div>");
        assert_eq!(
            trace(&dom, first(&dom, "div"), "p"),
            "<div <p p> <u c u> div>"
        );
    }

    #[test]
    fn knows_the_parent_inside_the_subtree() {
        let dom = parse_html("<div><p>a</p></div>");
        let mut edges = dom.edges(first(&dom, "p"));
        edges.next();
        assert!(edges.parent().is_none());
        edges.next();
        assert_eq!(edges.parent().map(|n| n.id), Some(first(&dom, "p")));
    }

    #[test]
    fn deep_trees_do_not_overflow_the_stack() {
        let mut dom = Dom::new();
        let mut parent = NodeId::DOCUMENT;
        for _ in 0..9_000 {
            let child = dom.create_element(crate::dom::QualName::new("i"), vec![]);
            dom.append_child(parent, child);
            parent = child;
        }
        assert_eq!(dom.preorder(NodeId::DOCUMENT).count(), 9_001);
    }

    #[test]
    fn goes_into_shadow_trees() {
        let shadow = "<template shadowrootmode=open><b></b><i></i></template>";
        let dom = parse_html(&format!(
            "<div><u></u><p>{shadow}<s></s></p></div><h1></h1>"
        ));
        let nodes = dom.shadow_including(first(&dom, "div"));
        let tags: Vec<_> = nodes
            .filter_map(|n| Some(n.as_element()?.name.local.as_str()))
            .collect();
        assert_eq!(tags, ["div", "u", "p", "b", "i", "s"]);
    }

    #[test]
    fn a_missing_root_is_empty() {
        assert_eq!(Dom::new().preorder(NodeId::from_raw(99)).count(), 0);
    }
}
