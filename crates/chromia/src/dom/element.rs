use crate::css_selectors::Element;
use crate::dom::arena::Dom;
use crate::dom::node::{Attribute, NodeData, NodeId, Upgrade};
use crate::dom::places::{Among, is_same_type};

/// Reset `popover_open = false` and `hovered = false` on `root` and every
/// descendant (including attached shadow-DOM subtrees) whenever a node is
/// detached from its parent. If any detached node was hovered, also clear
/// `hovered = false` up `old_parent`'s flat-tree ancestor chain so removed
/// hovered elements never leave ancestors permanently stuck in `:hover`.
pub fn clear_subtree_transient_state(dom: &mut Dom, root: NodeId, old_parent: Option<NodeId>) {
    let mut stack = vec![root];
    let mut had_hovered = false;
    while let Some(nid) = stack.pop() {
        let (first_child, shadow_root) = {
            let Some(node) = dom.get_mut(nid) else {
                continue;
            };
            let sr = if let Some(el) = node.as_element_mut() {
                el.popover_open = false;
                if el.hovered {
                    had_hovered = true;
                    el.hovered = false;
                }
                el.shadow_root
            } else {
                None
            };
            (node.first_child, sr)
        };
        if let Some(sr_id) = shadow_root {
            stack.push(sr_id);
        }
        let mut cur = first_child;
        while let Some(cid) = cur {
            stack.push(cid);
            cur = dom.get(cid).and_then(|n| n.next_sibling);
        }
    }
    if had_hovered {
        clear_ancestor_hover_chain(dom, old_parent);
    }
}

/// Backward-compatible alias for [`clear_subtree_transient_state`].
pub fn clear_subtree_popover_open(dom: &mut Dom, root: NodeId) {
    clear_subtree_transient_state(dom, root, None);
}

fn clear_ancestor_hover_chain(dom: &mut Dom, start: Option<NodeId>) {
    let mut cur = start;
    let mut steps = 0usize;
    while let Some(nid) = cur {
        let parent = {
            let Some(node) = dom.get_mut(nid) else {
                break;
            };
            if let Some(el) = node.as_element_mut() {
                el.hovered = false;
            }
            match &node.data {
                NodeData::ShadowRoot { host, .. } => Some(*host),
                _ => node.parent,
            }
        };
        cur = parent;
        steps += 1;
        if steps > 10_000 {
            break;
        }
    }
}

/// Update `:hover` pseudo-class state across the DOM/shadow-host ancestor chain
/// (per CSS Selectors Level 4 §8.2, hovering an element also matches its
/// flat-tree ancestors). Clears all previously recorded `prev_chain` IDs in
/// addition to `prev`'s live chain so detaches/reparenting never leave stale `:hover`.
pub fn set_hovered_element(
    dom: &mut Dom,
    prev_chain: &[NodeId],
    prev: Option<NodeId>,
    next: Option<NodeId>,
) {
    for &old_id in prev_chain {
        if let Some(el) = dom.get_mut(old_id).and_then(|n| n.as_element_mut()) {
            el.hovered = false;
        }
    }
    clear_ancestor_hover_chain(dom, prev);
    let mut cur = next;
    let mut steps = 0usize;
    while let Some(nid) = cur {
        let parent = {
            let Some(node) = dom.get_mut(nid) else {
                break;
            };
            if let Some(el) = node.as_element_mut() {
                el.hovered = true;
            }
            match &node.data {
                NodeData::ShadowRoot { host, .. } => Some(*host),
                _ => node.parent,
            }
        };
        cur = parent;
        steps += 1;
        if steps > 10_000 {
            break;
        }
    }
}

/// Controls how the CSS Selectors Level 4 `:scope` pseudo-class matches for a
/// [`DomElement`] traversal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeMode {
    /// Document / stylesheet matching: `:scope` matches the document root element.
    DocumentRoot,
    /// Element-scoped DOM query (`Element.querySelector*`, `Element.matches`,
    /// `Element.closest`): `:scope` matches only the specified element `NodeId`.
    Element(NodeId),
    /// Non-element non-document root (`DocumentFragment` / `ShadowRoot`):
    /// `:scope` matches nothing.
    None,
}

/// A DOM element wrapper that implements `crate::css_selectors::Element`.
///
/// This is a lightweight handle: it borrows the `Dom` and holds a `NodeId`.
/// Created on-the-fly for selector matching.
#[derive(Clone, Copy)]
pub struct DomElement<'a> {
    pub dom: &'a Dom,
    pub id: NodeId,
    scope_mode: ScopeMode,
    /// Whether it is in an XML document, where the case of names matters.
    in_xml: bool,
}

impl<'a> DomElement<'a> {
    pub fn new(dom: &'a Dom, id: NodeId) -> Option<Self> {
        Self::with_scope_mode(dom, id, ScopeMode::DocumentRoot)
    }

    /// Create a [`DomElement`] with an explicit `:scope` matching mode.
    pub fn with_scope_mode(dom: &'a Dom, id: NodeId, scope_mode: ScopeMode) -> Option<Self> {
        let node = dom.get(id)?;
        if node.is_element() {
            Some(Self {
                dom,
                id,
                scope_mode,
                in_xml: false,
            })
        } else {
            None
        }
    }

    /// The same element of an XML document if `in_xml`, or of an HTML document.
    pub(crate) fn in_xml(self, in_xml: bool) -> Self {
        Self { in_xml, ..self }
    }

    /// Another element of the same tree.
    fn relative(&self, id: NodeId) -> Self {
        Self { id, ..*self }
    }

    pub fn node_id(&self) -> NodeId {
        self.id
    }

    fn node(&self) -> &crate::dom::node::Node {
        self.dom.get(self.id).unwrap()
    }

    fn element_data(&self) -> &crate::dom::node::ElementData {
        self.node().as_element().unwrap()
    }

    fn place(&self, its_type: bool, from_end: bool) -> i32 {
        self.dom.place_of(self.id, Among { its_type, from_end })
    }

    /// Whether `name` in a selector means `own`, the name of this element or of
    /// one of its attributes.
    fn is_meant(&self, own: &str, name: &str) -> bool {
        if self.in_xml {
            return own == name;
        }
        // HTML has small letters in all names. Those of other elements are in
        // selectors as the parser wants them, such as `foreignobject`.
        let is_never_meant =
            || self.element_data().name.is_html() && own.contains(|c: char| c.is_ascii_uppercase());
        own.eq_ignore_ascii_case(name) && !is_never_meant()
    }
}

impl<'a> std::fmt::Debug for DomElement<'a> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let data = self.element_data();
        write!(f, "<{}", data.name.local)?;
        for attr in &data.attrs {
            write!(f, " {}=\"{}\"", attr.name.local, attr.value)?;
        }
        write!(f, ">")
    }
}

impl<'a> Element for DomElement<'a> {
    fn local_name(&self) -> &str {
        &self.element_data().name.local
    }

    fn is_named(&self, name: &str) -> bool {
        self.is_meant(&self.element_data().name.local, name)
    }

    fn namespace(&self) -> Option<&str> {
        self.element_data().name.ns.as_deref()
    }

    fn is_in_html(&self) -> bool {
        !self.in_xml
    }

    fn is_same_type(&self, other: &Self) -> bool {
        is_same_type(&self.element_data().name, &other.element_data().name)
    }

    fn id(&self) -> Option<&str> {
        self.element_data().attribute("id")
    }

    fn has_class(&self, name: &str) -> bool {
        super::index::has_class(self.element_data(), name)
    }

    fn has_attribute(&self, name: &str) -> bool {
        self.attribute_value(name).is_some()
    }

    fn attribute_value(&self, name: &str) -> Option<&str> {
        let mut attrs = self.element_data().attrs.iter();
        let is_wanted =
            |attr: &&Attribute| attr.name.ns.is_none() && self.is_meant(&attr.name.local, name);
        attrs.find(is_wanted).map(|attr| attr.value.as_str())
    }

    fn has_attribute_with(&self, name: &str, fits: impl Fn(&str) -> bool) -> bool {
        let mut attrs = self.element_data().attrs.iter();
        attrs.any(|attr| self.is_meant(&attr.name.local, name) && fits(&attr.value))
    }

    fn parent_element(&self) -> Option<Self> {
        let mut parent_id = self.node().parent?;
        loop {
            let parent = self.dom.get(parent_id)?;
            if parent.is_element() {
                return Some(self.relative(parent_id));
            }
            parent_id = parent.parent?;
        }
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        let mut sib_id = self.node().prev_sibling?;
        loop {
            let sib = self.dom.get(sib_id)?;
            if sib.is_element() {
                return Some(self.relative(sib_id));
            }
            sib_id = sib.prev_sibling?;
        }
    }

    fn next_sibling_element(&self) -> Option<Self> {
        let mut sib_id = self.node().next_sibling?;
        loop {
            let sib = self.dom.get(sib_id)?;
            if sib.is_element() {
                return Some(self.relative(sib_id));
            }
            sib_id = sib.next_sibling?;
        }
    }

    fn first_child_element(&self) -> Option<Self> {
        let mut child_id = self.node().first_child?;
        loop {
            let child = self.dom.get(child_id)?;
            if child.is_element() {
                return Some(self.relative(child_id));
            }
            child_id = child.next_sibling?;
        }
    }

    fn last_child_element(&self) -> Option<Self> {
        let mut child_id = self.node().last_child?;
        loop {
            let child = self.dom.get(child_id)?;
            if child.is_element() {
                return Some(self.relative(child_id));
            }
            child_id = child.prev_sibling?;
        }
    }

    fn sibling_index(&self) -> i32 {
        self.place(false, false)
    }

    fn sibling_index_from_end(&self) -> i32 {
        self.place(false, true)
    }

    fn sibling_type_index(&self) -> i32 {
        self.place(true, false)
    }

    fn sibling_type_index_from_end(&self) -> i32 {
        self.place(true, true)
    }

    #[inline]
    fn number(&self) -> Option<u32> {
        Some(self.node_id().to_raw())
    }

    fn same_element(&self, other: &Self) -> bool {
        self.id == other.id && std::ptr::eq(self.dom, other.dom)
    }

    fn is_root(&self) -> bool {
        // Root element is an element whose parent is the Document node
        match self.node().parent {
            Some(parent_id) => self
                .dom
                .get(parent_id)
                .is_some_and(|n| matches!(n.data, NodeData::Document)),
            None => false,
        }
    }

    fn is_scope(&self) -> bool {
        match self.scope_mode {
            ScopeMode::DocumentRoot => self.is_root(),
            ScopeMode::Element(nid) => self.id == nid,
            ScopeMode::None => false,
        }
    }

    fn with_self_as_scope(&self) -> Self {
        Self {
            scope_mode: ScopeMode::Element(self.id),
            ..*self
        }
    }

    fn is_empty(&self) -> bool {
        // Empty = no child elements and no non-empty text nodes
        let mut child_id = self.node().first_child;
        while let Some(id) = child_id {
            if let Some(child) = self.dom.get(id) {
                match &child.data {
                    NodeData::Element(_) => return false,
                    NodeData::Text(t) if !t.is_empty() => return false,
                    _ => {}
                }
                child_id = child.next_sibling;
            } else {
                break;
            }
        }
        true
    }

    fn is_link(&self) -> bool {
        let el = self.element_data();
        let links = |a: &Attribute| a.name.local == "href" && (a.name.ns.is_none() || a.is_xlink());
        matches!(el.name.local.as_str(), "a" | "area") && el.attrs.iter().any(links)
    }

    fn is_hover(&self) -> bool {
        if !self.element_data().hovered {
            return false;
        }
        let mut cur = Some(self.id);
        let mut steps = 0usize;
        while let Some(nid) = cur {
            let Some(node) = self.dom.get(nid) else {
                return false;
            };
            if matches!(node.data, NodeData::Document) {
                return true;
            }
            cur = match &node.data {
                NodeData::ShadowRoot { host, .. } => Some(*host),
                _ => node.parent,
            };
            steps += 1;
            if steps > 10_000 {
                return false;
            }
        }
        false
    }

    fn is_popover_open(&self) -> bool {
        if !self.element_data().popover_open || !self.has_attribute("popover") {
            return false;
        }
        // Connected check walking up through ShadowRoot hosts to any Document root.
        let mut cur = Some(self.id);
        let mut steps = 0usize;
        while let Some(nid) = cur {
            let Some(node) = self.dom.get(nid) else {
                return false;
            };
            if matches!(node.data, NodeData::Document) {
                return true;
            }
            cur = match &node.data {
                NodeData::ShadowRoot { host, .. } => Some(*host),
                _ => node.parent,
            };
            steps += 1;
            if steps > 10_000 {
                return false;
            }
        }
        false
    }

    fn lang(&self) -> Option<&str> {
        self.dom.language_of(self.id)
    }

    fn is_rtl(&self) -> bool {
        self.dom.is_rtl(self.id)
    }

    fn is_defined(&self) -> bool {
        let element = self.element_data();
        !element.can_be_custom() || element.upgrade == Upgrade::Done
    }

    fn is_open(&self) -> bool {
        let name = self.local_name();
        ((name.eq_ignore_ascii_case("details") || name.eq_ignore_ascii_case("dialog"))
            && self.has_attribute("open"))
            || self.is_popover_open()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::arena::Dom;
    use crate::dom::node::QualName;

    fn build_test_dom() -> Dom {
        let mut dom = Dom::new();
        let html = dom.create_element(QualName::new("html"), vec![]);
        dom.append_child(NodeId::DOCUMENT, html);

        let body = dom.create_element(QualName::new("body"), vec![]);
        dom.append_child(html, body);

        let div = dom.create_element(
            QualName::new("div"),
            vec![
                Attribute {
                    name: QualName::new("id"),
                    value: "main".to_string(),
                },
                Attribute {
                    name: QualName::new("class"),
                    value: "container active".to_string(),
                },
            ],
        );
        dom.append_child(body, div);

        let p = dom.create_element(QualName::new("p"), vec![]);
        dom.append_child(div, p);

        let text = dom.create_text("Hello world".to_string());
        dom.append_child(p, text);

        dom
    }

    #[test]
    fn element_local_name() {
        let dom = build_test_dom();
        let _div_id = dom.child_elements(dom.children(NodeId::DOCUMENT)[0])[0]; // body's first child
        let _body_id = dom.child_elements(NodeId::DOCUMENT)[0]; // html
        let html_el = DomElement::new(&dom, dom.children(NodeId::DOCUMENT)[0]).unwrap();
        assert_eq!(html_el.local_name(), "html");
    }

    #[test]
    fn element_id_and_class() {
        let dom = build_test_dom();
        let html = dom.children(NodeId::DOCUMENT)[0];
        let body = dom.children(html)[0];
        let div = dom.children(body)[0];
        let el = DomElement::new(&dom, div).unwrap();

        assert_eq!(el.id(), Some("main"));
        assert!(el.has_class("container"));
        assert!(el.has_class("active"));
        assert!(!el.has_class("inactive"));
    }

    #[test]
    fn parent_and_children() {
        let dom = build_test_dom();
        let html = dom.children(NodeId::DOCUMENT)[0];
        let body = dom.children(html)[0];
        let div = dom.children(body)[0];
        let p = dom.children(div)[0];

        let p_el = DomElement::new(&dom, p).unwrap();
        let parent = p_el.parent_element().unwrap();
        assert_eq!(parent.local_name(), "div");

        let div_el = DomElement::new(&dom, div).unwrap();
        let first_child = div_el.first_child_element().unwrap();
        assert_eq!(first_child.local_name(), "p");
    }

    #[test]
    fn is_root() {
        let dom = build_test_dom();
        let html = dom.children(NodeId::DOCUMENT)[0];
        let body = dom.children(html)[0];

        let html_el = DomElement::new(&dom, html).unwrap();
        assert!(html_el.is_root());

        let body_el = DomElement::new(&dom, body).unwrap();
        assert!(!body_el.is_root());
    }

    #[test]
    fn is_empty() {
        let dom = build_test_dom();
        let html = dom.children(NodeId::DOCUMENT)[0];
        let body = dom.children(html)[0];
        let div = dom.children(body)[0];
        let p = dom.children(div)[0];

        let div_el = DomElement::new(&dom, div).unwrap();
        assert!(!div_el.is_empty()); // has child <p>

        // p has text "Hello world" → not empty
        let p_el = DomElement::new(&dom, p).unwrap();
        assert!(!p_el.is_empty());
    }

    #[test]
    fn selector_matching_integration() {
        let dom = build_test_dom();
        let html = dom.children(NodeId::DOCUMENT)[0];
        let body = dom.children(html)[0];
        let div = dom.children(body)[0];

        let div_el = DomElement::new(&dom, div).unwrap();

        let selectors = crate::css_selectors::parse_selector_list("div#main.container").unwrap();
        assert!(crate::css_selectors::matches_selector(
            &div_el,
            &selectors[0]
        ));

        let selectors2 = crate::css_selectors::parse_selector_list("body > div").unwrap();
        assert!(crate::css_selectors::matches_selector(
            &div_el,
            &selectors2[0]
        ));

        let selectors3 = crate::css_selectors::parse_selector_list(".nonexistent").unwrap();
        assert!(!crate::css_selectors::matches_selector(
            &div_el,
            &selectors3[0]
        ));
    }

    #[test]
    fn scope_query_selector_respects_root_element() {
        let mut dom = build_test_dom();
        let html = dom.children(NodeId::DOCUMENT)[0];
        let body = dom.children(html)[0];
        let div = dom.children(body)[0];
        let direct_span = dom.create_element(QualName::new("span"), vec![]);
        dom.append_child(body, direct_span);
        let nested_span = dom.create_element(QualName::new("span"), vec![]);
        dom.append_child(div, nested_span);

        let body_el = DomElement::new(&dom, body).unwrap();
        let direct = crate::css_selectors::query_selector_all(&body_el, ":scope > span").unwrap();
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].node_id(), direct_span);

        let all = crate::css_selectors::query_selector_all(&body_el, ":scope span").unwrap();
        assert_eq!(all.len(), 2);
    }
}
