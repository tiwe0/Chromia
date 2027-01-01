//! Trees that hang on an element of another tree: the shadow tree of a host and
//! the content of a `<template>`.

use std::collections::HashMap;

use super::arena::Dom;
use super::node::{ElementData, Node, NodeData, NodeId, ShadowRootMode, Upgrade};

/// Which fragment is the content of which `<template>`.
#[derive(Default)]
pub(super) struct Templates {
    contents: HashMap<NodeId, NodeId>,
    /// The same the other way round.
    templates: HashMap<NodeId, NodeId>,
}

impl Templates {
    fn set(&mut self, template: NodeId, content: NodeId) {
        if let Some(old) = self.contents.insert(template, content) {
            self.templates.remove(&old);
        }
        self.templates.insert(content, template);
    }

    /// Forget the node `id`, a `<template>` or the content of one.
    pub(super) fn forget(&mut self, id: NodeId) {
        if let Some(content) = self.contents.remove(&id) {
            self.templates.remove(&content);
        }
        if let Some(template) = self.templates.remove(&id) {
            self.contents.remove(&template);
        }
    }
}

/// Whether a tag can be that of a custom element
/// (<https://html.spec.whatwg.org/#valid-custom-element-name>).
pub fn is_custom_element_name(tag: &str) -> bool {
    let is_reserved = matches!(
        tag,
        "annotation-xml"
            | "color-profile"
            | "font-face"
            | "font-face-src"
            | "font-face-uri"
            | "font-face-format"
            | "font-face-name"
            | "missing-glyph"
    );
    let fits = |c: char| {
        c.is_ascii_lowercase()
            || c.is_ascii_digit()
            || matches!(c, '-' | '.' | '_')
            || c >= '\u{00B7}'
    };
    tag.starts_with(|c: char| c.is_ascii_lowercase())
        && tag.contains('-')
        && tag.chars().all(fits)
        && !is_reserved
}

impl ElementData {
    /// Whether a page can define what this element is.
    pub(crate) fn can_be_custom(&self) -> bool {
        self.name.is_html() && is_custom_element_name(&self.name.local)
    }

    /// Whether it is waiting for that. No constructor has run for it yet.
    pub(crate) fn can_be_upgraded(&self) -> bool {
        self.upgrade == Upgrade::NotYet && self.can_be_custom()
    }

    pub(crate) fn is_template(&self) -> bool {
        self.name.is_html() && self.name.local == "template"
    }
}

impl Dom {
    /// Whether the element `id` can have a shadow tree.
    pub(crate) fn can_be_host(&self, id: NodeId) -> bool {
        let Some(el) = self.get(id).and_then(|n| n.as_element()) else {
            return false;
        };
        let tag = el.name.local.as_str();
        let is_builtin_host = matches!(
            tag,
            "article"
                | "aside"
                | "blockquote"
                | "body"
                | "div"
                | "footer"
                | "h1"
                | "h2"
                | "h3"
                | "h4"
                | "h5"
                | "h6"
                | "header"
                | "main"
                | "nav"
                | "p"
                | "section"
                | "span"
        );
        el.name.is_html() && (is_builtin_host || is_custom_element_name(tag))
    }

    /// The root of the shadow tree that hangs on the element `host`.
    pub(crate) fn shadow_root_of(&self, host: NodeId) -> Option<NodeId> {
        self.get(host)?.as_element()?.shadow_root
    }

    /// The shadow root of `host` for a script that calls `attachShadow()`, if
    /// there is one: a script can take over the one of the markup, once.
    pub(crate) fn take_declared_shadow_root(
        &mut self,
        host: NodeId,
        wanted: ShadowRootMode,
    ) -> Option<Result<NodeId, &'static str>> {
        let root = self.shadow_root_of(host)?;
        let NodeData::ShadowRoot { mode, options, .. } = &mut self.get_mut(root)?.data else {
            return None;
        };
        Some(if !options.declared {
            Err("Shadow root cannot be created on a host which already hosts a shadow tree.")
        } else if *mode != wanted {
            Err("The requested mode does not match the existing declarative shadow root's mode")
        } else {
            options.declared = false;
            Ok(root)
        })
    }

    /// Whether the node `id` is in the shadow tree of an element.
    pub(crate) fn in_shadow_tree(&self, id: NodeId) -> bool {
        let up = |id: &NodeId| self.get(*id)?.parent;
        let root = std::iter::successors(Some(id), up).last();
        root.is_some_and(|root| self.host_of(root).is_some())
    }

    /// The root of the tree of `id`, or of the tree of its host if it is in a
    /// shadow tree, and so on.
    pub(crate) fn shadow_including_root(&self, id: NodeId) -> NodeId {
        let above = |id: &NodeId| self.get(*id)?.parent.or_else(|| self.host_of(*id));
        std::iter::successors(Some(id), above).last().unwrap_or(id)
    }

    /// The element that the shadow root `id` belongs to.
    pub(crate) fn host_of(&self, id: NodeId) -> Option<NodeId> {
        match self.get(id)?.data {
            NodeData::ShadowRoot { host, .. } => Some(host),
            _ => None,
        }
    }

    /// The fragment with the content of a `<template>`. One that a script made
    /// has none until something asks for it.
    pub fn template_content(&self, template: NodeId) -> Option<NodeId> {
        self.templates.contents.get(&template).copied()
    }

    /// Make `fragment` the content of a `<template>`.
    pub fn set_template_content(&mut self, template: NodeId, fragment: NodeId) {
        self.version += 1;
        self.templates.set(template, fragment);
    }

    /// The `<template>` whose content is the fragment `id`.
    pub(crate) fn template_of(&self, id: NodeId) -> Option<NodeId> {
        if !matches!(self.get(id)?.data, NodeData::DocumentFragment) {
            return None; // such as a shadow root that was declared by one
        }
        self.templates.templates.get(&id).copied()
    }

    /// The first child of `node` in its markup. That of a `<template>` is in
    /// its content, even if scripts put other children into the element.
    pub(super) fn first_child_in_markup(&self, node: &Node) -> Option<NodeId> {
        match node.as_element().is_some_and(ElementData::is_template) {
            true => self.get(self.template_content(node.id)?)?.first_child,
            false => node.first_child,
        }
    }

    /// Whether `outer` is `inner` or above it. A host is above its shadow tree
    /// and a `<template>` above its content. Putting `outer` into `inner` would
    /// make a cycle.
    pub(crate) fn encloses(&self, outer: NodeId, inner: NodeId) -> bool {
        if outer == inner {
            return true;
        }
        let holds_something = |node: &Node| {
            node.first_child.is_some()
                || node.as_element().is_some_and(|el| el.shadow_root.is_some())
                || self.template_content(outer).is_some()
        };
        if !self.get(outer).is_some_and(holds_something) {
            return false; // such as every new node
        }
        let above = |id: &NodeId| {
            let parent = self.get(*id)?.parent;
            parent
                .or_else(|| self.host_of(*id))
                .or_else(|| self.template_of(*id))
        };
        // The limit only matters if a tree has a cycle already.
        std::iter::successors(above(&inner), above)
            .take(super::walk::WALK_LIMIT)
            .any(|id| id == outer)
    }
}

#[cfg(test)]
mod tests {
    use crate::dom::{Dom, NodeId, QualName, ShadowRootMode};

    fn element(dom: &mut Dom, parent: NodeId, tag: &str) -> NodeId {
        let id = dom.create_element(QualName::new(tag), vec![]);
        dom.append_child(parent, id);
        id
    }

    #[test]
    fn a_host_cannot_go_into_its_own_shadow_tree() {
        let mut dom = Dom::new();
        let host = element(&mut dom, NodeId::DOCUMENT, "div");
        let shadow = dom.create_shadow_root(host, ShadowRootMode::Open, Default::default());
        let inside = element(&mut dom, shadow, "p");
        assert!(dom.encloses(host, inside));
        assert!(!dom.encloses(inside, host));

        dom.append_child(shadow, host);
        dom.append_child(inside, host);
        dom.insert_before(shadow, host, inside);
        assert_eq!(dom.children(NodeId::DOCUMENT), [host]);
        assert_eq!(dom.children(shadow), [inside]);
        assert!(dom.children(inside).is_empty());
    }

    #[test]
    fn a_template_cannot_go_into_its_own_content() {
        let mut dom = Dom::new();
        let outer = element(&mut dom, NodeId::DOCUMENT, "div");
        let template = element(&mut dom, outer, "template");
        let content = dom.create_document_fragment();
        dom.set_template_content(template, content);
        let inside = element(&mut dom, content, "p");

        dom.append_child(content, template);
        dom.append_child(inside, outer);
        assert_eq!(dom.children(outer), [template]);
        assert_eq!(dom.children(content), [inside]);
        assert!(dom.children(inside).is_empty());
    }

    #[test]
    fn a_template_and_its_content_know_each_other() {
        let mut dom = Dom::new();
        let template = element(&mut dom, NodeId::DOCUMENT, "template");
        let [old, new, other] = [0; 3].map(|_| dom.create_document_fragment());
        dom.set_template_content(template, old);
        dom.set_template_content(template, new);
        assert_eq!(dom.template_content(template), Some(new));
        assert_eq!(dom.template_of(new), Some(template));
        assert_eq!(dom.template_of(old), None);
        assert_eq!(dom.template_of(other), None);

        dom.remove(template);
        assert_eq!(dom.template_of(new), None);
        let template = element(&mut dom, NodeId::DOCUMENT, "template");
        assert_eq!(dom.template_content(template), None);
        dom.set_template_content(template, other);
        dom.remove(other);
        assert_eq!(dom.template_content(template), None);
    }
}
