//! HTML serialization, as the standard defines it for `outerHTML` and
//! `innerHTML`:
//! <https://html.spec.whatwg.org/multipage/parsing.html#serialising-html-fragments>

use std::collections::HashMap;

use super::arena::Dom;
use super::node::{ElementData, NodeData, NodeId};
use super::walk::Edge;

/// The shadow roots to write, each with the start tag of the `<template>` that
/// holds it in markup.
pub type ShadowTemplates = HashMap<NodeId, String>;

impl Dom {
    /// Serialize a node with its children (`outerHTML`).
    pub fn serialize_html(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write_html(id, true, &ShadowTemplates::new(), &mut out);
        out
    }

    /// Serialize the children of a node (`innerHTML`).
    pub fn serialize_inner_html(&self, id: NodeId) -> String {
        self.serialize_with_shadow_roots(id, &ShadowTemplates::new())
    }

    /// Serialize the children of a node and some of its shadow roots (`getHTML()`).
    pub fn serialize_with_shadow_roots(&self, id: NodeId, shadows: &ShadowTemplates) -> String {
        let mut out = String::new();
        self.write_shadow_root(id, shadows, &mut out);
        self.write_html(id, false, shadows, &mut out);
        out
    }

    fn write_shadow_root(&self, host: NodeId, shadows: &ShadowTemplates, out: &mut String) {
        let shadow = self.get(host).and_then(|n| n.as_element()?.shadow_root);
        if let Some(shadow) = shadow
            && let Some(start_tag) = shadows.get(&shadow)
        {
            out.push_str(start_tag);
            self.write_html(shadow, false, shadows, out);
            out.push_str("</template>");
        }
    }

    fn write_html(
        &self,
        root: NodeId,
        with_root: bool,
        shadows: &ShadowTemplates,
        out: &mut String,
    ) {
        let mut edges = self.edges_in_markup(root);
        while let Some(edge) = edges.next() {
            match edge {
                Edge::Open(node) if with_root || node.id != root => match &node.data {
                    NodeData::Element(el) => {
                        write_start_tag(el, out);
                        if is_void(el) {
                            edges.skip_children();
                        } else {
                            self.write_shadow_root(node.id, shadows, out);
                        }
                    }
                    NodeData::Text(text) => {
                        let parent = edges.parent().and_then(|p| p.as_element());
                        if parent.is_some_and(holds_raw_text) {
                            out.push_str(text);
                        } else {
                            write_escaped(text, false, out);
                        }
                    }
                    NodeData::Comment(text) => {
                        out.push_str("<!--");
                        out.push_str(text);
                        out.push_str("-->");
                    }
                    NodeData::DocumentType { name, .. } => {
                        out.push_str("<!DOCTYPE ");
                        out.push_str(name);
                        out.push('>');
                    }
                    NodeData::ProcessingInstruction { target, data } => {
                        out.push_str("<?");
                        out.push_str(target);
                        out.push(' ');
                        out.push_str(data);
                        out.push('>');
                    }
                    NodeData::Document
                    | NodeData::DocumentFragment
                    | NodeData::ShadowRoot { .. } => {}
                },
                Edge::Close(node) if with_root || node.id != root => {
                    if let Some(el) = node.as_element()
                        && !is_void(el)
                    {
                        out.push_str("</");
                        out.push_str(&el.name.local);
                        out.push('>');
                    }
                }
                Edge::Open(_) | Edge::Close(_) => {}
            }
        }
    }
}

/// Elements that have neither children nor an end tag.
pub(super) fn is_void(el: &ElementData) -> bool {
    el.name.is_html()
        && matches!(
            el.name.local.as_str(),
            "area"
                | "base"
                | "basefont"
                | "bgsound"
                | "br"
                | "col"
                | "embed"
                | "frame"
                | "hr"
                | "img"
                | "input"
                | "keygen"
                | "link"
                | "meta"
                | "param"
                | "source"
                | "track"
                | "wbr"
        )
}

/// Elements whose text the parser takes literally, so that escaping it would
/// change it. `<noscript>` is one of them because scripting is enabled.
fn holds_raw_text(el: &ElementData) -> bool {
    el.name.is_html()
        && matches!(
            el.name.local.as_str(),
            "style"
                | "script"
                | "xmp"
                | "iframe"
                | "noembed"
                | "noframes"
                | "plaintext"
                | "noscript"
        )
}

fn write_start_tag(el: &ElementData, out: &mut String) {
    out.push('<');
    out.push_str(&el.name.local);
    for attr in &el.attrs {
        out.push(' ');
        out.push_str(&attr.written_name());
        out.push_str("=\"");
        write_escaped(&attr.value, true, out);
        out.push('"');
    }
    out.push('>');
}

fn write_escaped(text: &str, in_attribute: bool, out: &mut String) {
    let bytes = text.as_bytes();
    let mut written = 0;
    for (i, &byte) in bytes.iter().enumerate() {
        let (start, entity) = match byte {
            b'&' => (i, "&amp;"),
            b'<' => (i, "&lt;"),
            b'>' => (i, "&gt;"),
            b'"' if in_attribute => (i, "&quot;"),
            // U+00A0, the no-break space, is C2 A0 in UTF-8.
            0xA0 if i > 0 && bytes[i - 1] == 0xC2 => (i - 1, "&nbsp;"),
            _ => continue,
        };
        out.push_str(&text[written..start]);
        out.push_str(entity);
        written = i + 1;
    }
    out.push_str(&text[written..]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html_parser::parse_html;

    /// The body of a document survives a round trip through the parser.
    fn body(html: &str) -> String {
        let dom = parse_html(&format!("<body>{html}</body>"));
        let body = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "body")[0];
        dom.serialize_inner_html(body)
    }

    fn inner(html: &str, tag: &str) -> String {
        let dom = parse_html(html);
        let id = dom.get_elements_by_tag_name(NodeId::DOCUMENT, tag)[0];
        dom.serialize_inner_html(id)
    }

    #[test]
    fn text_and_attributes_are_escaped() {
        assert_eq!(
            body("<p title='\"a\" &amp; <b>'>1 &lt; 2 &amp;&amp; 3 > 2 \"q\"</p>"),
            "<p title=\"&quot;a&quot; &amp; &lt;b&gt;\">1 &lt; 2 &amp;&amp; 3 &gt; 2 \"q\"</p>"
        );
    }

    #[test]
    fn no_break_spaces_are_written_as_entities() {
        assert_eq!(
            body("<p title='a\u{a0}b'>à\u{a0}\u{a0}é 日本\u{a0}</p>"),
            "<p title=\"a&nbsp;b\">à&nbsp;&nbsp;é 日本&nbsp;</p>"
        );
    }

    /// Pages keep templates and code in these elements and read them back.
    #[test]
    fn raw_text_elements_are_not_escaped() {
        for html in [
            "<script type=\"text/template\"><b>{{x && y}}</b></script>",
            "<style>a > b::after { content: \"&\" }</style>",
            "<noscript><img src=\"x\"></noscript>",
        ] {
            assert_eq!(body(html), html);
        }
        assert_eq!(
            inner("<script>if (a && b < c) {}</script>", "script"),
            "if (a && b < c) {}"
        );
    }

    #[test]
    fn void_elements_have_no_end_tag() {
        assert_eq!(body("<br><img src=\"a\"><hr>"), "<br><img src=\"a\"><hr>");
    }

    #[test]
    fn foreign_attributes_keep_their_prefix() {
        let svg = "<svg xmlns:xlink=\"http://www.w3.org/1999/xlink\">\
                   <use xlink:href=\"#a\" xml:space=\"preserve\"></use></svg>";
        assert_eq!(body(svg), svg);
    }

    #[test]
    fn the_whole_document_includes_its_doctype() {
        let html = "<!DOCTYPE html><html><head></head><body><!-- a --></body></html>";
        assert_eq!(parse_html(html).serialize_html(NodeId::DOCUMENT), html);
    }
}
