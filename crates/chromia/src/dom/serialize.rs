//! HTML serialization, as the standard defines it for `outerHTML` and
//! `innerHTML`:
//! <https://html.spec.whatwg.org/multipage/parsing.html#serialising-html-fragments>

use std::collections::HashSet;
use std::ops::Range;

use super::arena::Dom;
use super::node::{ElementData, NodeData, NodeId, ShadowOptions, ShadowRootMode};
use super::walk::Edge;

/// What the writer has to know besides the tree.
pub(crate) struct HtmlWriter<'a> {
    pub dom: &'a Dom,
    /// Whether scripts run in the document of the nodes. There the parser takes
    /// what is in a `<noscript>` for text, and never in a `<template>`.
    pub scripting: bool,
    /// Whether to write the shadow roots that are `serializable`.
    pub serializable_roots: bool,
    /// Other shadow roots to write.
    pub shadow_roots: HashSet<NodeId>,
}

impl Dom {
    /// Serialize a node with its children (`outerHTML`).
    pub fn serialize_html(&self, id: NodeId) -> String {
        HtmlWriter::new(self).outer(id)
    }

    /// Serialize the children of a node (`innerHTML`).
    pub fn serialize_inner_html(&self, id: NodeId) -> String {
        HtmlWriter::new(self).inner(id)
    }

    /// Serialize a node with its children, and tell which part of that is the
    /// node `inner`. The part is empty if `inner` is not there.
    pub(crate) fn serialize_around(
        &self,
        id: NodeId,
        inner: Option<NodeId>,
    ) -> (String, Range<usize>) {
        let mut out = String::new();
        let part = HtmlWriter::new(self).write(id, true, inner, &mut out);
        (out, part)
    }
}

impl<'a> HtmlWriter<'a> {
    /// A writer for nodes of the page, without their shadow trees.
    pub fn new(dom: &'a Dom) -> Self {
        Self {
            dom,
            scripting: true,
            serializable_roots: false,
            shadow_roots: HashSet::new(),
        }
    }

    /// The markup of a node with its children.
    pub fn outer(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write(id, true, None, &mut out);
        out
    }

    /// The markup of the children of a node.
    pub fn inner(&self, id: NodeId) -> String {
        let mut out = String::new();
        self.write(id, false, None, &mut out);
        out
    }

    /// Write `root` with its children, or only these. Returns where in `out` the
    /// element `watched` is.
    fn write(
        &self,
        root: NodeId,
        with_root: bool,
        watched: Option<NodeId>,
        out: &mut String,
    ) -> Range<usize> {
        let mut part = 0..0;
        // The tree of `root` and the shadow trees that are open in it.
        let mut trees = vec![self.dom.edges_in_markup(root)];
        // How many templates are open.
        let mut templates = 0;
        while let Some(edges) = trees.last_mut() {
            let Some(edge) = edges.next() else {
                trees.pop();
                if !trees.is_empty() {
                    out.push_str("</template>");
                }
                continue;
            };
            let (Edge::Open(node) | Edge::Close(node)) = edge;
            let is_written = with_root || node.id != root;
            if watched == Some(node.id) && matches!(edge, Edge::Open(_)) {
                part = out.len()..out.len();
            }
            match (edge, &node.data) {
                (Edge::Open(_), NodeData::Element(el)) => {
                    templates += usize::from(el.is_template());
                    if is_written {
                        write_start_tag(el, out);
                    }
                    if is_void(el) {
                        edges.skip_children();
                    } else if let Some(shadow) = self.open_shadow_tree(el, out) {
                        trees.push(self.dom.edges_in_markup(shadow));
                    }
                }
                (Edge::Close(_), NodeData::Element(el)) => {
                    templates -= usize::from(el.is_template());
                    if is_written && !is_void(el) {
                        out.push_str("</");
                        out.push_str(&el.name.qualified());
                        out.push('>');
                    }
                }
                (Edge::Open(_), data) if is_written => {
                    let parent = edges.parent().and_then(|p| p.as_element());
                    let scripting = self.scripting && templates == 0;
                    let is_raw = parent.is_some_and(|el| holds_raw_text(el, scripting));
                    write_leaf(data, is_raw, out);
                }
                _ => {}
            }
            if watched == Some(node.id) && matches!(edge, Edge::Close(_)) {
                part.end = out.len();
            }
        }
        part
    }

    /// Write the start tag of the shadow tree of `host` if it is wanted.
    fn open_shadow_tree(&self, host: &ElementData, out: &mut String) -> Option<NodeId> {
        let shadow = self.dom.get(host.shadow_root?)?;
        let NodeData::ShadowRoot { mode, options, .. } = shadow.data else {
            return None;
        };
        let is_wanted = (self.serializable_roots && options.serializable)
            || self.shadow_roots.contains(&shadow.id);
        is_wanted.then(|| {
            write_shadow_start_tag(mode, options, out);
            shadow.id
        })
    }
}

/// Write a node that is no element.
fn write_leaf(data: &NodeData, is_raw: bool, out: &mut String) {
    match data {
        NodeData::Text(text) if is_raw => out.push_str(text),
        NodeData::Text(text) => write_escaped(text, false, out),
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
            out.push_str("?>"); // like Chrome, where the standard has only `>`
        }
        NodeData::Element(_)
        | NodeData::Document
        | NodeData::DocumentFragment
        | NodeData::ShadowRoot { .. } => {}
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
/// change it.
fn holds_raw_text(el: &ElementData, scripting: bool) -> bool {
    el.name.is_html()
        && match el.name.local.as_str() {
            "style" | "script" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" => true,
            "noscript" => scripting,
            _ => false,
        }
}

fn write_start_tag(el: &ElementData, out: &mut String) {
    out.push('<');
    out.push_str(&el.name.qualified());
    for attr in &el.attrs {
        out.push(' ');
        out.push_str(&attr.name_in_markup());
        out.push_str("=\"");
        write_escaped(&attr.value, true, out);
        out.push('"');
    }
    out.push('>');
}

fn write_shadow_start_tag(mode: ShadowRootMode, options: ShadowOptions, out: &mut String) {
    out.push_str("<template shadowrootmode=\"");
    out.push_str(mode.as_str());
    out.push('"');
    for (is_set, name, value) in [
        (options.delegates_focus, "delegatesfocus", ""),
        (options.serializable, "serializable", ""),
        (options.manual_slots, "slotassignment", "manual"),
        (options.clonable, "clonable", ""),
    ] {
        if is_set {
            out.push_str(&format!(" shadowroot{name}=\"{value}\""));
        }
    }
    out.push('>');
}

fn write_escaped(text: &str, in_attribute: bool, out: &mut String) {
    /// How many bytes are looked at together, as most text needs no escape.
    const STEP: usize = 16;
    let bytes = text.as_bytes();
    let mut written = 0;
    for (chunk, start) in bytes.chunks(STEP).zip((0..).step_by(STEP)) {
        if !chunk.iter().fold(false, |any, b| any | may_need_escape(*b)) {
            continue;
        }
        for (&byte, i) in chunk.iter().zip(start..) {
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
    }
    out.push_str(&text[written..]);
}

/// Without branches, so that the compiler can test many bytes at once.
fn may_need_escape(byte: u8) -> bool {
    (byte == b'&') | (byte == b'<') | (byte == b'>') | (byte == b'"') | (byte == 0xA0)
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

    #[test]
    fn shadow_trees_are_written_on_request() {
        let html = "<div><template shadowrootmode=\"open\" shadowrootdelegatesfocus=\"\">\
                    <b>s</b></template>x</div>";
        let dom = parse_html(html);
        let host = dom.get_elements_by_tag_name(NodeId::DOCUMENT, "div")[0];
        assert_eq!(dom.serialize_html(host), "<div>x</div>");
        let writer = HtmlWriter {
            shadow_roots: dom.shadow_root_of(host).into_iter().collect(),
            ..HtmlWriter::new(&dom)
        };
        assert_eq!(writer.outer(host), html);
    }
}
