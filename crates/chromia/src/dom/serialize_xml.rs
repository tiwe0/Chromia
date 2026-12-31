//! XML serialization, as `XMLSerializer` does it and as an XML document does for
//! `outerHTML` and `innerHTML`:
//! <https://w3c.github.io/DOM-Parsing/#xml-serialization>

use super::arena::Dom;
use super::node::{Attribute, ElementData, HTML_NS, NodeData, NodeId};
use super::serialize::is_void;
use super::walk::Edge;

/// Namespaces that the start tags around a node declare.
#[derive(Clone, Copy, Default)]
struct Declared<'a> {
    /// The namespace of elements without a prefix.
    default: &'a str,
    xlink: bool,
}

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
        let mut out = String::new();
        // Of every open element.
        let mut declared = Vec::new();
        for edge in self.edges_in_markup(root) {
            match edge {
                Edge::Open(node) if with_root || node.id != root => match &node.data {
                    NodeData::Element(el) => {
                        let around = declared.last().copied().unwrap_or_default();
                        declared.push(write_start_tag(el, around, &mut out));
                        if self.first_child_in_markup(node).is_none() && has_no_end_tag(el) {
                            out.push_str(if el.name.is_html() { " />" } else { "/>" });
                        } else {
                            out.push('>');
                        }
                    }
                    NodeData::Text(text) => write_escaped(text, false, &mut out),
                    NodeData::Comment(text) => {
                        out.push_str("<!--");
                        out.push_str(text);
                        out.push_str("-->");
                    }
                    NodeData::DocumentType {
                        name,
                        public_id,
                        system_id,
                    } => write_doctype(name, public_id, system_id, &mut out),
                    NodeData::ProcessingInstruction { target, data } => {
                        out.push_str("<?");
                        out.push_str(target);
                        out.push(' ');
                        out.push_str(data);
                        out.push_str("?>");
                    }
                    NodeData::Document
                    | NodeData::DocumentFragment
                    | NodeData::ShadowRoot { .. } => {}
                },
                Edge::Close(node) if with_root || node.id != root => {
                    if let Some(el) = node.as_element() {
                        declared.pop();
                        if self.first_child_in_markup(node).is_some() || !has_no_end_tag(el) {
                            out.push_str("</");
                            out.push_str(&el.name.local);
                            out.push('>');
                        }
                    }
                }
                Edge::Open(_) | Edge::Close(_) => {}
            }
        }
        out
    }
}

/// Whether the start tag of `el` also ends it when it has no children. HTML
/// parsers would take `<b/>` for a tag that is never closed.
fn has_no_end_tag(el: &ElementData) -> bool {
    !el.name.is_html() || is_void(el)
}

/// Write the start tag up to its closing bracket.
fn write_start_tag<'a>(
    el: &'a ElementData,
    around: Declared<'a>,
    out: &mut String,
) -> Declared<'a> {
    let mut declared = around;
    out.push('<');
    out.push_str(&el.name.local);
    let namespace = el.name.ns.as_deref().unwrap_or(HTML_NS);
    let has_prefix = el.name.local.contains(':');
    if !has_prefix && !el.attrs.iter().any(|a| a.name.local == "xmlns") {
        if namespace != around.default {
            write_attribute("xmlns", namespace, out);
        }
        declared.default = namespace;
    }
    let declares_xlink = |a: &Attribute| a.is_called("xmlns:xlink");
    declared.xlink |= el.attrs.iter().any(declares_xlink);
    for attr in &el.attrs {
        if attr.name.local == "xmlns" {
            declared.default = &attr.value;
        }
        if attr.is_xlink() && !declared.xlink {
            write_attribute(
                "xmlns:xlink",
                attr.name.ns.as_deref().unwrap_or_default(),
                out,
            );
            declared.xlink = true;
        }
        write_attribute(&attr.written_name(), &attr.value, out);
    }
    declared
}

fn write_attribute(name: &str, value: &str, out: &mut String) {
    out.push(' ');
    out.push_str(name);
    out.push_str("=\"");
    write_escaped(value, true, out);
    out.push('"');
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
