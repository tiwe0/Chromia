//! Which namespace a prefix stands for at a node, and the other way round
//! (<https://dom.spec.whatwg.org/#locate-a-namespace>).

use super::arena::Dom;
use super::node::{Attribute, ElementData, Node, NodeData, NodeId, XML_NS, XMLNS_NS};

impl Dom {
    /// The elements whose names and attributes count at the node `id`, from the
    /// inside out.
    fn elements_around(&self, id: NodeId) -> impl Iterator<Item = &ElementData> {
        let node = self.get(id);
        let first = match node.map(|node| &node.data) {
            Some(NodeData::Element(_)) => node,
            Some(NodeData::Document) => {
                let children = self.children(id).into_iter();
                let mut children = children.filter_map(|id| self.get(id));
                children.find(|node| node.is_element())
            }
            Some(
                NodeData::Text(_) | NodeData::Comment(_) | NodeData::ProcessingInstruction { .. },
            ) => node.and_then(|node| self.get(node.parent?)),
            _ => None,
        };
        let above = |node: &&Node| self.get(node.parent?);
        std::iter::successors(first, above).map_while(Node::as_element)
    }

    /// The namespace of names with this prefix, or of names without one.
    pub(crate) fn namespace_of_prefix(&self, id: NodeId, prefix: Option<&str>) -> Option<&str> {
        let mut elements = self.elements_around(id).peekable();
        elements.peek()?;
        match prefix {
            Some("xml") => return Some(XML_NS),
            Some("xmlns") => return Some(XMLNS_NS),
            _ => {}
        }
        let declares = |attr: &&Attribute| match prefix {
            Some(prefix) => is_declaration(attr) && attr.name.local == prefix,
            None => attr.name.is(Some(XMLNS_NS), "xmlns"),
        };
        let found = elements.find_map(|element| {
            let own = element.name.namespace();
            let own = own.filter(|_| element.name.prefix.as_deref() == prefix);
            own.or_else(|| Some(&element.attrs.iter().find(declares)?.value))
        });
        found.filter(|ns| !ns.is_empty())
    }

    /// A prefix that stands for the namespace `ns`.
    pub(crate) fn prefix_of_namespace(&self, id: NodeId, ns: &str) -> Option<&str> {
        self.elements_around(id).find_map(|element| {
            let own = element.name.prefix.as_deref();
            let own = own.filter(|_| element.name.namespace() == Some(ns));
            own.or_else(|| {
                let mut attrs = element.attrs.iter();
                let attr = attrs.find(|attr| is_declaration(attr) && attr.value == ns)?;
                Some(&attr.name.local)
            })
        })
    }
}

/// Whether `attr` gives a prefix a meaning, like `xmlns:svg`.
fn is_declaration(attr: &Attribute) -> bool {
    attr.name.ns.as_deref() == Some(XMLNS_NS) && attr.name.prefix.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes_and_namespaces() {
        let mut dom = Dom::new();
        let source =
            r#"<r xmlns="urn:r" xmlns:a="urn:a"><b xmlns=""><a:c xmlns:d="urn:d">x</a:c></b></r>"#;
        dom.parse_xml_into(NodeId::DOCUMENT, source);
        let text = {
            let c = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "c")[0];
            dom.children(c)[0]
        };
        for (prefix, ns) in [
            (Some("a"), Some("urn:a")),
            (Some("d"), Some("urn:d")),
            (Some("e"), None),
            (Some("xml"), Some(XML_NS)),
            (None, None),
        ] {
            assert_eq!(dom.namespace_of_prefix(text, prefix), ns, "{prefix:?}");
        }
        assert_eq!(
            dom.namespace_of_prefix(NodeId::DOCUMENT, None),
            Some("urn:r")
        );
        assert_eq!(dom.prefix_of_namespace(text, "urn:a"), Some("a"));
        assert_eq!(dom.prefix_of_namespace(text, "urn:d"), Some("d"));
        assert_eq!(dom.prefix_of_namespace(NodeId::DOCUMENT, "urn:d"), None);
    }
}
