//! html5ever integration producing a chromia DOM.
//!
//! MIT/Apache-2.0 licensed. Part of the chromia project.

mod tree_sink;

use crate::dom::{Dom, NodeId, QualName};
use html5ever::driver::parse_fragment_for_element;
use html5ever::tendril::TendrilSink;
use html5ever::{ParseOpts, parse_document};
pub use markup5ever;
use tree_sink::DomTreeSink;

/// What the place of some markup lets it do.
#[derive(Clone, Copy, Default)]
pub(crate) struct Allowed {
    /// Whether scripts run in the document. Where they do not, `<noscript>`
    /// holds elements instead of text.
    pub scripting: bool,
    /// Which scripts in this markup run as soon as they are in a page.
    pub new_scripts: NewScripts,
    /// Whether `<template shadowrootmode>` makes a shadow root.
    pub shadow_roots: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum NewScripts {
    #[default]
    None,
    /// Those of HTML, but not those of an `<svg>`, as in a fragment.
    Html,
    All,
}

impl Allowed {
    fn options(self) -> ParseOpts {
        let mut options = ParseOpts::default();
        options.tree_builder.scripting_enabled = self.scripting;
        options
    }
}

/// Parse the HTML document of a page into a DOM tree.
pub fn parse_html(html: &str) -> Dom {
    let page = Allowed {
        scripting: true,
        new_scripts: NewScripts::All,
        shadow_roots: true,
    };
    let mut dom = Dom::new();
    parse_html_into(&mut dom, NodeId::DOCUMENT, html, page);
    dom
}

/// Parse an HTML document into the empty document node `root`.
pub(crate) fn parse_html_into(dom: &mut Dom, root: NodeId, html: &str, allowed: Allowed) {
    let sink = DomTreeSink::new(dom, root, allowed);
    parse_document(sink, allowed.options())
        .from_utf8()
        .one(html.as_bytes());
}

/// Parse `html` as the content of the element `context`, which decides what
/// may be in it: rows in a table, shapes in an `<svg>`. Without one, it is the
/// content of a `<body>`. Returns the new nodes, which have no parent yet.
pub(crate) fn parse_fragment(
    dom: &mut Dom,
    context: Option<NodeId>,
    html: &str,
    allowed: Allowed,
) -> Vec<NodeId> {
    // The standard has the nodes below an `<html>` element, which gets lost.
    let root = dom.create_document_fragment();
    let body = match context {
        Some(_) => None,
        None => Some(dom.create_element(QualName::new("body"), Vec::new())),
    };
    let context = context.or(body).unwrap_or(root);
    let is_form = |id: &NodeId| {
        let element = dom.get(*id).and_then(|n| n.as_element());
        element.is_some_and(|el| el.name.is_html() && el.name.local == "form")
    };
    let up = |id: &NodeId| dom.get(*id)?.parent;
    let form = std::iter::successors(Some(context), up).find(is_form);
    let sink = DomTreeSink::new(dom, root, allowed);
    parse_fragment_for_element(sink, allowed.options(), context, allowed.scripting, form)
        .from_utf8()
        .one(html.as_bytes());

    let html = dom.get(root).and_then(|n| n.first_child);
    let nodes = html.map(|html| dom.children(html)).unwrap_or_default();
    for &node in &nodes {
        dom.detach(node);
    }
    for id in html.into_iter().chain(body).chain([root]) {
        dom.remove(id);
    }
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css_selectors::Element as _;
    use crate::dom::DomElement;
    use crate::dom::node::NodeId;

    #[test]
    fn parse_basic_html() {
        let dom = parse_html("<html><body><h1>Hello</h1></body></html>");
        let children = dom.children(NodeId::DOCUMENT);
        assert!(!children.is_empty(), "Document should have children");
    }

    #[test]
    fn parse_has_html_element() {
        let dom = parse_html("<html><head></head><body><p>Test</p></body></html>");
        let doc_children = dom.child_elements(NodeId::DOCUMENT);
        assert!(!doc_children.is_empty());

        let html_el = DomElement::new(&dom, doc_children[0]).unwrap();
        assert_eq!(html_el.local_name(), "html");
    }

    #[test]
    fn parse_text_content() {
        let dom = parse_html("<html><body><p>Hello world</p></body></html>");
        // Navigate: doc → html → body → p
        let html = dom.child_elements(NodeId::DOCUMENT)[0];
        let body_candidates = dom.child_elements(html);
        // html has head and body
        let body = body_candidates
            .iter()
            .find(|&&id| {
                dom.get(id)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| e.name.local == "body")
            })
            .copied()
            .unwrap();
        let p = dom.child_elements(body)[0];
        assert_eq!(dom.text_content(p), "Hello world");
    }

    #[test]
    fn parse_attributes() {
        let dom = parse_html("<div id=\"main\" class=\"container\">test</div>");
        // Find the div
        let html = dom.child_elements(NodeId::DOCUMENT)[0];
        let body = dom
            .child_elements(html)
            .into_iter()
            .find(|&id| {
                dom.get(id)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| e.name.local == "body")
            })
            .unwrap();
        let div = dom.child_elements(body)[0];
        let el = DomElement::new(&dom, div).unwrap();

        assert_eq!(el.id(), Some("main"));
        assert!(el.has_class("container"));
    }

    #[test]
    fn parse_nested_structure() {
        let dom = parse_html("<html><body><div><span>a</span><span>b</span></div></body></html>");
        let html = dom.child_elements(NodeId::DOCUMENT)[0];
        let body = dom
            .child_elements(html)
            .into_iter()
            .find(|&id| {
                dom.get(id)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| e.name.local == "body")
            })
            .unwrap();

        let body_children = dom.child_elements(body);
        assert!(!body_children.is_empty());

        let div = body_children
            .iter()
            .find(|&&id| {
                dom.get(id)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| e.name.local == "div")
            })
            .copied()
            .unwrap();

        // List all children of div (including text nodes)
        let all_children = dom.children(div);
        let spans = dom.child_elements(div);
        // html5ever may have different parsing; just verify we got spans
        assert!(
            !spans.is_empty(),
            "expected at least 1 span, got {}. All children: {}",
            spans.len(),
            all_children.len()
        );
        // Verify text content of the div
        assert_eq!(dom.text_content(div), "ab");
    }

    #[test]
    fn parse_doctype_html() {
        let html = "<!DOCTYPE html>\n<html>\n  <head>\n  </head>\n  <body>\n      <h1>Herman Melville</h1>\n      <div>\n        <p>Some text here.</p>\n      </div>\n  </body>\n</html>";
        let dom = parse_html(html);
        let children = dom.children(NodeId::DOCUMENT);
        assert!(
            !children.is_empty(),
            "Document should have children after doctype parse"
        );
    }

    #[test]
    fn selector_matching_on_parsed_html() {
        let dom = parse_html(
            "<html><body><div id=\"main\" class=\"content\"><p>Hello</p></div></body></html>",
        );
        let html = dom.child_elements(NodeId::DOCUMENT)[0];
        let body = dom
            .child_elements(html)
            .into_iter()
            .find(|&id| {
                dom.get(id)
                    .and_then(|n| n.as_element())
                    .is_some_and(|e| e.name.local == "body")
            })
            .unwrap();
        let div = dom.child_elements(body)[0];
        let div_el = DomElement::new(&dom, div).unwrap();

        let sel = crate::css_selectors::parse_selector_list("div#main.content").unwrap();
        assert!(crate::css_selectors::matches_selector(&div_el, &sel[0]));

        let sel2 = crate::css_selectors::parse_selector_list("body > div").unwrap();
        assert!(crate::css_selectors::matches_selector(&div_el, &sel2[0]));
    }
}
