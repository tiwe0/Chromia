//! XML serialization, as `XMLSerializer` does it and as an XML document does for
//! `outerHTML` and `innerHTML`:
//! <https://w3c.github.io/DOM-Parsing/#xml-serialization>

use std::rc::Rc;

use super::arena::Dom;
use super::node::{Attribute, ElementData, HTML_NS, NodeData, NodeId, XML_NS, XMLNS_NS};
use super::serialize::is_void;
use super::walk::Edge;

impl Dom {
    /// Serialize a node with its children.
    pub fn serialize_xml(&self, id: NodeId) -> String {
        self.write_xml(id, true)
    }

    /// Serialize the children of a node.
    pub fn serialize_inner_xml(&self, id: NodeId) -> String {
        self.write_xml(id, false)
    }

    fn write_xml(&self, root: NodeId, with_root: bool) -> String {
        let mut writer = Writer::default();
        // Of every open element, its name in the markup and the namespaces
        // that are declared around it.
        let mut open: Vec<(String, Scope)> = Vec::new();
        for edge in self.edges_in_markup(root) {
            let (Edge::Open(node) | Edge::Close(node)) = edge;
            if !with_root && node.id == root {
                continue;
            }
            let is_empty = || self.first_child_in_markup(node).is_none();
            match (edge, &node.data) {
                (Edge::Open(_), NodeData::Element(el)) => {
                    let around = writer.scope.clone();
                    open.push((writer.start_tag(el), around));
                    writer.out.push_str(match is_empty() {
                        true if is_void(el) => " />",
                        true if !el.name.is_html() => "/>",
                        // HTML parsers would take `<b/>` for a tag that is
                        // never closed.
                        _ => ">",
                    });
                }
                (Edge::Close(_), NodeData::Element(el)) => {
                    let Some((name, around)) = open.pop() else {
                        continue;
                    };
                    if !is_empty() || (el.name.is_html() && !is_void(el)) {
                        writer.out.push_str("</");
                        writer.out.push_str(&name);
                        writer.out.push('>');
                    }
                    writer.scope = around;
                }
                (Edge::Open(_), data) => write_leaf(data, &mut writer.out),
                (Edge::Close(_), _) => {}
            }
        }
        writer.out
    }
}

/// The namespaces that are declared where the writer is.
#[derive(Clone, Default)]
struct Scope {
    /// The namespace of elements without a prefix.
    default: String,
    /// Prefixes in the order of their declaration, with their namespaces.
    prefixes: Rc<Vec<(String, String)>>,
}

impl Scope {
    fn namespace_of(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some(XML_NS);
        }
        let mut declared = self.prefixes.iter().rev();
        declared.find(|(p, _)| p == prefix).map(|(_, ns)| &**ns)
    }

    fn declare(&mut self, prefix: &str, ns: &str) {
        Rc::make_mut(&mut self.prefixes).push((prefix.to_string(), ns.to_string()));
    }

    /// A prefix for `ns`: `preferred` if it is declared as such or still free,
    /// otherwise the last one that is declared.
    fn prefix_for(&self, ns: &str, preferred: Option<&str>) -> Option<String> {
        let meaning = preferred.map(|prefix| (prefix, self.namespace_of(prefix)));
        if let Some((prefix, Some(declared))) = meaning
            && declared == ns
        {
            return Some(prefix.to_string());
        }
        if ns == XML_NS {
            return Some("xml".to_string());
        }
        let is_valid = |(prefix, declared): &&(String, String)| {
            declared == ns && self.namespace_of(prefix) == Some(ns)
        };
        let last = self.prefixes.iter().rev().find(is_valid);
        last.map(|(prefix, _)| prefix.clone())
            .or_else(|| match meaning {
                Some((prefix, None)) => Some(prefix.to_string()),
                _ => None,
            })
    }
}

#[derive(Default)]
struct Writer {
    out: String,
    scope: Scope,
    /// How many prefixes were made up.
    generated: usize,
}

impl Writer {
    /// Write the start tag of `el` up to its closing bracket, and return its
    /// name.
    fn start_tag(&mut self, el: &ElementData) -> String {
        let ns = el.name.ns.as_deref().unwrap_or(HTML_NS);
        let local = &el.name.local;
        let own_prefix = el.name.prefix.as_deref().filter(|p| !p.is_empty());
        let inherited = self.scope.default.clone();
        let declared = self.declarations_of(el);

        // Whether `xmlns` is an attribute to leave out.
        let mut drops_default = false;
        let mut added = None;
        let prefix = if inherited == ns {
            drops_default = declared.is_some();
            (ns == XML_NS).then(|| "xml".to_string())
        } else {
            let wants_prefix = !ns.is_empty() && (own_prefix.is_some() || declared != Some(ns));
            let known = wants_prefix
                .then(|| self.scope.prefix_for(ns, own_prefix))
                .flatten()
                .filter(|prefix| self.scope.namespace_of(prefix) == Some(ns));
            if known.is_some() || own_prefix.is_some() {
                if let Some(default) = declared.filter(|default| *default != XML_NS) {
                    self.scope.default = default.to_string();
                }
            } else {
                self.scope.default = ns.to_string();
            }
            match (known, own_prefix) {
                (Some(known), _) => Some(known),
                (None, Some(own)) => {
                    let declares_it = |attr: &Attribute| {
                        attr.name.ns.as_deref() == Some(XMLNS_NS)
                            && attr.name.prefix.is_some()
                            && attr.name.local == own
                    };
                    let prefix = if el.attrs.iter().any(declares_it) {
                        self.generate_prefix()
                    } else {
                        own.to_string()
                    };
                    self.scope.declare(&prefix, ns);
                    added = Some(format!("xmlns:{prefix}"));
                    Some(prefix)
                }
                (None, None) => {
                    if declared != Some(ns) {
                        drops_default = true;
                        added = Some("xmlns".to_string());
                    }
                    None
                }
            }
        };

        let name = match prefix {
            Some(prefix) => format!("{prefix}:{local}"),
            None => local.to_string(),
        };
        self.out.push('<');
        self.out.push_str(&name);
        if let Some(added) = added {
            self.attribute(&added, ns);
        }
        for attr in &el.attrs {
            let is_default = is_declaration(attr) && attr.name.prefix.is_none();
            if !(is_default && drops_default && attr.value != ns) {
                self.write_attribute(attr);
            }
        }
        name
    }

    /// Take over the prefixes that `el` declares, and return the namespace that
    /// it declares for names without one.
    fn declarations_of<'a>(&mut self, el: &'a ElementData) -> Option<&'a str> {
        let mut default = None;
        for attr in el.attrs.iter().filter(|attr| is_declaration(attr)) {
            if attr.name.prefix.is_none() {
                default = Some(attr.value.as_str());
            } else {
                self.scope.declare(&attr.name.local, &attr.value);
            }
        }
        default
    }

    fn write_attribute(&mut self, attr: &Attribute) {
        let local = &attr.name.local;
        let Some(ns) = attr.name.ns.as_deref().filter(|ns| !ns.is_empty()) else {
            return self.attribute(local, &attr.value);
        };
        if ns == XMLNS_NS {
            let name = match local.as_str() {
                "xmlns" => "xmlns".to_string(),
                _ => format!("xmlns:{local}"),
            };
            return self.attribute(&name, &attr.value);
        }
        let prefix = match self.scope.prefix_for(ns, attr.name.prefix.as_deref()) {
            Some(prefix) if self.scope.namespace_of(&prefix) == Some(ns) => prefix,
            free => {
                let prefix = free.unwrap_or_else(|| self.generate_prefix());
                self.scope.declare(&prefix, ns);
                self.attribute(&format!("xmlns:{prefix}"), ns);
                prefix
            }
        };
        self.attribute(&format!("{prefix}:{local}"), &attr.value);
    }

    /// A prefix that has no meaning yet.
    fn generate_prefix(&mut self) -> String {
        loop {
            self.generated += 1;
            let prefix = format!("ns{}", self.generated);
            if self.scope.namespace_of(&prefix).is_none() {
                return prefix;
            }
        }
    }

    fn attribute(&mut self, name: &str, value: &str) {
        self.out.push(' ');
        self.out.push_str(name);
        self.out.push_str("=\"");
        write_escaped(value, true, &mut self.out);
        self.out.push('"');
    }
}

/// Whether the attribute is `xmlns` or `xmlns:…`. HTML documents have them
/// without a namespace, but Chrome takes `xmlns` for what it says there too.
fn is_declaration(attr: &Attribute) -> bool {
    attr.name.ns.as_deref() == Some(XMLNS_NS)
        || (attr.name.ns.is_none() && attr.name.local == "xmlns")
}

/// Write a node that is no element.
fn write_leaf(data: &NodeData, out: &mut String) {
    match data {
        NodeData::Text(text) => write_escaped(text, false, out),
        NodeData::Comment(text) => {
            out.push_str("<!--");
            out.push_str(text);
            out.push_str("-->");
        }
        NodeData::DocumentType {
            name,
            public_id,
            system_id,
        } => write_doctype(name, public_id, system_id, out),
        NodeData::ProcessingInstruction { target, data } => {
            out.push_str("<?");
            out.push_str(target);
            out.push(' ');
            out.push_str(data);
            out.push_str("?>");
        }
        NodeData::Element(_)
        | NodeData::Document
        | NodeData::DocumentFragment
        | NodeData::ShadowRoot { .. } => {}
    }
}

fn write_doctype(name: &str, public_id: &str, system_id: &str, out: &mut String) {
    out.push_str("<!DOCTYPE ");
    out.push_str(name);
    match (public_id, system_id) {
        ("", "") => {}
        ("", system) => out.push_str(&format!(" SYSTEM \"{system}\"")),
        (public, "") => out.push_str(&format!(" PUBLIC \"{public}\"")),
        (public, system) => out.push_str(&format!(" PUBLIC \"{public}\" \"{system}\"")),
    }
    out.push('>');
}

fn write_escaped(text: &str, in_attribute: bool, out: &mut String) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attribute => out.push_str("&quot;"),
            // A parser would turn them into spaces.
            '\t' if in_attribute => out.push_str("&#9;"),
            '\n' if in_attribute => out.push_str("&#10;"),
            '\r' if in_attribute => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}
