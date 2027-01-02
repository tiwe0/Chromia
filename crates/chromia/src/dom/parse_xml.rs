//! XML parser for `DOMParser`, for `XMLHttpRequest.responseXML` and for markup
//! that scripts write into XML documents. It knows namespaces, and reports an
//! error the way Chrome does. It does not read document type definitions.

use std::collections::HashMap;

use markup5ever::data::NAMED_ENTITIES;

use super::arena::Dom;
use super::name::Name;
use super::node::{Attribute, HTML_NS, NodeId, QualName, XML_NS, XMLNS_NS};

/// Elements may be this deep in each other, as in Chrome.
const MAX_DEPTH: usize = 5_000;

const PAGE_ERROR_STYLE: &str = "display: block; white-space: pre; border: 2px solid #c77; \
    padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black";

impl Dom {
    /// Parse an XML document into the empty document node `root`.
    pub(crate) fn parse_xml_into(&mut self, root: NodeId, source: &str) {
        let source = with_plain_newlines(source);
        let mut parser = Parser::new(self, root, &source);
        let stopped = parser.document().err();
        let Some(error) = parser.first_error.take().or(stopped) else {
            return;
        };
        let (line, column) = parser.position(error.at);
        let message = format!("error on line {line} at column {column}: {}\n", error.what);
        self.report_xml_error(root, message);
    }

    /// Parse `source` as the content of the element `context` of an XML
    /// document, or of a `<body>` without one. Returns the new nodes, which
    /// have no parent yet, or `None` if they are not well-formed.
    pub(crate) fn parse_xml_fragment(
        &mut self,
        context: Option<NodeId>,
        source: &str,
    ) -> Option<Vec<NodeId>> {
        let element = context.and_then(|id| self.get(id)?.as_element());
        if element.is_some_and(|el| matches!(el.name.local.as_str(), "script" | "style")) {
            // Chrome takes it as it is, so that nothing has to be escaped.
            let text = Some(source).filter(|text| !text.is_empty());
            let text = text.map(|text| self.create_text(text.to_string()));
            return Some(text.into_iter().collect());
        }
        let source = with_plain_newlines(source);
        let namespaces = self.namespaces_in_scope(context);
        let root = self.create_document_fragment();
        let mut parser = Parser::new(self, root, &source);
        parser.namespaces = namespaces;
        let is_right =
            parser.content().is_ok() && parser.rest().is_empty() && parser.open.len() == 1; // only `root`
        let nodes = self.children(root);
        for &node in &nodes {
            self.detach(node);
        }
        self.remove(root);
        is_right.then_some(nodes)
    }

    /// The namespaces that prefixes stand for inside the element `id`, or in a
    /// `<body>` without one.
    fn namespaces_in_scope(&self, id: Option<NodeId>) -> Namespaces {
        let mut namespaces = Namespaces::default();
        if id.is_none() {
            namespaces.declare("", HTML_NS);
        }
        let mut above = id;
        while let Some(node) = above.and_then(|id| self.get(id)) {
            if let Some(el) = node.as_element() {
                let own = el.name.ns.as_deref().unwrap_or(HTML_NS);
                let prefix = el.name.prefix.as_deref().unwrap_or_default();
                let declared = el.attrs.iter().filter_map(|attr| match &attr.name.prefix {
                    _ if attr.name.ns.as_deref() != Some(XMLNS_NS) => None,
                    Some(_) => Some((attr.name.local.as_str(), attr.value.as_str())),
                    None => Some(("", attr.value.as_str())),
                });
                for (prefix, ns) in declared.chain([(prefix, own)]) {
                    if namespaces.of(prefix).is_none() {
                        namespaces.declare(prefix, ns);
                    }
                }
            }
            above = node.parent;
        }
        namespaces
    }

    /// Put a description of the error where Chrome does: first into the root
    /// element, or into an HTML page of its own if there is none.
    fn report_xml_error(&mut self, root: NodeId, message: String) {
        let html = |dom: &mut Self, tag: &str, style: Option<&str>| {
            let style = style.map(|style| Attribute {
                name: QualName::new("style"),
                value: style.to_string(),
            });
            dom.create_element(QualName::new(tag), style.into_iter().collect())
        };
        let report = html(self, "parsererror", Some(PAGE_ERROR_STYLE));
        for (tag, style, text) in [
            ("h3", None, "This page contains the following errors:"),
            (
                "div",
                Some("font-family:monospace;font-size:12px"),
                &*message,
            ),
            (
                "h3",
                None,
                "Below is a rendering of the page up to the first error.",
            ),
        ] {
            let part = html(self, tag, style);
            let text = self.create_text(text.to_string());
            self.append_child(part, text);
            self.append_child(report, part);
        }
        let Some(&top) = self.child_elements(root).first() else {
            let page = html(self, "html", None);
            let body = html(self, "body", None);
            self.append_child(body, report);
            self.append_child(page, body);
            self.append_child(root, page);
            return;
        };
        match self.get(top).and_then(|n| n.first_child) {
            Some(first) => self.insert_before(top, report, first),
            None => self.append_child(top, report),
        }
    }
}

/// The namespaces that prefixes stand for. The empty prefix stands for elements
/// without one.
#[derive(Default)]
struct Namespaces {
    /// What each prefix means, and before that, what it means further outside.
    by_prefix: HashMap<Name, Vec<Name>>,
    /// The prefixes in the order of their declarations.
    declared: Vec<Name>,
}

impl Namespaces {
    fn of(&self, prefix: &str) -> Option<&Name> {
        self.by_prefix.get(&Name::from(prefix))?.last()
    }

    fn declare(&mut self, prefix: &str, ns: &str) {
        let prefix = Name::from(prefix);
        let meanings = self.by_prefix.entry(prefix.clone()).or_default();
        meanings.push(ns.into());
        self.declared.push(prefix);
    }

    /// Forget all declarations but the first `count`.
    fn keep(&mut self, count: usize) {
        for prefix in self.declared.drain(count..) {
            if let Some(meanings) = self.by_prefix.get_mut(&prefix) {
                meanings.pop();
            }
        }
    }
}

struct XmlError {
    at: usize,
    what: String,
}

type Parsed<T> = Result<T, XmlError>;

struct Parser<'a> {
    dom: &'a mut Dom,
    source: &'a str,
    at: usize,
    /// The root and the elements that are open in it, with their names in the
    /// source and the number of namespaces that are declared outside of them.
    open: Vec<(NodeId, &'a str, usize)>,
    namespaces: Namespaces,
    /// An error in the use of namespaces does not stop the parser.
    first_error: Option<XmlError>,
    /// Entities that the document type defines are those of HTML.
    is_xhtml: bool,
}

impl<'a> Parser<'a> {
    fn new(dom: &'a mut Dom, root: NodeId, source: &'a str) -> Self {
        Self {
            dom,
            source,
            at: 0,
            open: vec![(root, "", 0)],
            namespaces: Namespaces::default(),
            first_error: None,
            is_xhtml: false,
        }
    }

    /// What is not read yet.
    fn rest(&self) -> &'a str {
        &self.source[self.at..]
    }

    fn position(&self, at: usize) -> (usize, usize) {
        let before = &self.source[..at];
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        (line, before[start..].chars().count() + 1)
    }

    fn error<T>(&self, what: impl Into<String>) -> Parsed<T> {
        Err(XmlError {
            at: self.at,
            what: what.into(),
        })
    }

    fn note_error(&mut self, what: String) {
        let at = self.at;
        self.first_error.get_or_insert(XmlError { at, what });
    }

    /// Go past `text` if it comes next.
    fn take(&mut self, text: &str) -> bool {
        let found = self.rest().starts_with(text);
        self.at += if found { text.len() } else { 0 };
        found
    }

    /// The text up to `end`, and go past both.
    fn take_until(&mut self, end: &str, or: &str) -> Parsed<&'a str> {
        let Some(length) = self.rest().find(end) else {
            self.at = self.source.len();
            return self.error(or);
        };
        let text = &self.rest()[..length];
        self.at += length + end.len();
        Ok(text)
    }

    fn take_while(&mut self, fits: impl Fn(char) -> bool) -> &'a str {
        let rest = self.rest();
        let text = &rest[..rest.find(|c| !fits(c)).unwrap_or(rest.len())];
        self.at += text.len();
        text
    }

    fn skip_space(&mut self) -> bool {
        !self.take_while(is_space).is_empty()
    }

    /// The name that comes next, empty if none does.
    fn name(&mut self) -> &'a str {
        if self.rest().starts_with(starts_name) {
            self.take_while(|c| starts_name(c) || is_inside_name(c))
        } else {
            ""
        }
    }

    /// Where the children of the element `id` go: those of a `<template>` into
    /// its content.
    fn place_for_children(&mut self, id: NodeId) -> NodeId {
        let element = self.dom.get(id).and_then(|node| node.as_element());
        if !element.is_some_and(|el| el.name.is(None, "template")) {
            return id;
        }
        let content = self.dom.create_document_fragment();
        self.dom.set_template_content(id, content);
        content
    }

    fn append(&mut self, node: NodeId) {
        if let Some((parent, ..)) = self.open.last() {
            self.dom.append_child(*parent, node);
        }
    }

    fn document(&mut self) -> Parsed<()> {
        if self.source.is_empty() {
            return self.error("Document is empty");
        }
        if self.rest().starts_with("<?xml") && self.rest()[5..].starts_with(is_space) {
            self.take_until("?>", "parsing XML declaration: '?>' expected")?;
        }
        self.misc(true)?;
        if !self.rest().starts_with('<') {
            return self.error("Start tag expected, '<' not found");
        }
        self.start_tag()?;
        if self.open.len() > 1 {
            self.content()?;
        }
        if let [_, .., (_, name, _)] = self.open[..] {
            let line = self.line_of(name);
            return self.error(format!("Premature end of data in tag {name} line {line}"));
        }
        self.misc(false)?;
        if !self.rest().is_empty() {
            return self.error("Extra content at the end of the document");
        }
        Ok(())
    }

    /// The line of a piece of the source.
    fn line_of(&self, piece: &str) -> usize {
        let at = piece.as_ptr() as usize - self.source.as_ptr() as usize;
        self.position(at).0
    }

    /// What may be around the root element.
    fn misc(&mut self, before_root: bool) -> Parsed<()> {
        loop {
            self.skip_space();
            if self.rest().starts_with("<!--") {
                self.comment()?;
            } else if self.rest().starts_with("<?") {
                self.processing_instruction()?;
            } else if before_root && self.take("<!DOCTYPE") {
                self.doctype()?;
            } else {
                return Ok(());
            }
        }
    }

    fn comment(&mut self) -> Parsed<()> {
        self.take("<!--");
        let start = self.at;
        let text = self.take_until("--", "Comment not terminated")?;
        if !self.take(">") {
            self.at = start + text.len();
            return self.error(format!("Double hyphen within comment: <!--{text}"));
        }
        let node = self.dom.create_comment(text.to_string());
        self.append(node);
        Ok(())
    }

    fn processing_instruction(&mut self) -> Parsed<()> {
        self.take("<?");
        let target = self.name();
        if target.is_empty() {
            return self.error("xmlParsePI : no target name");
        }
        if target.eq_ignore_ascii_case("xml") {
            return self.error("XML declaration allowed only at the start of the document");
        }
        self.skip_space();
        let data = self.take_until("?>", "ParsePI: PI never end ...")?;
        let node = self.dom.allocate_pi(target.to_string(), data.to_string());
        self.append(node);
        Ok(())
    }

    fn doctype(&mut self) -> Parsed<()> {
        self.skip_space();
        let name = self.name();
        if name.is_empty() {
            return self.error("xmlParseDocTypeDecl : no DOCTYPE name !");
        }
        self.skip_space();
        let mut ids = [""; 2];
        let given = match () {
            () if self.take("PUBLIC") => 0..2,
            () if self.take("SYSTEM") => 1..2,
            () => 0..0,
        };
        for id in &mut ids[given] {
            self.skip_space();
            let quote = self
                .rest()
                .chars()
                .next()
                .filter(|c| matches!(c, '"' | '\''));
            let Some(quote) = quote else {
                return self.error("SystemLiteral \" or ' expected");
            };
            self.at += 1;
            *id = self.take_until(
                quote.encode_utf8(&mut [0]),
                "Unfinished System or Public ID",
            )?;
        }
        self.skip_space();
        if self.take("[") {
            self.take_until("]", "internal error: detected an error in element content")?;
            self.skip_space();
        }
        if !self.take(">") {
            return self.error("DOCTYPE improperly terminated");
        }
        let [public_id, system_id] = ids;
        self.is_xhtml = public_id.starts_with("-//W3C//DTD XHTML")
            || public_id.starts_with("-//WAPFORUM//DTD XHTML");
        let node = self.dom.create_doctype(
            name.to_string(),
            public_id.to_string(),
            system_id.to_string(),
        );
        self.append(node);
        Ok(())
    }

    /// What is in the innermost open element, up to its end tag or to the end
    /// of the source.
    fn content(&mut self) -> Parsed<()> {
        let depth = self.open.len();
        while !self.rest().is_empty() {
            if self.rest().starts_with("</") {
                self.end_tag()?;
                if self.open.len() < depth {
                    return Ok(());
                }
            } else if self.rest().starts_with("<!--") {
                self.comment()?;
            } else if self.take("<![CDATA[") {
                let text = self.take_until("]]>", "CData section not finished")?;
                let node = self.dom.create_text(text.to_string());
                self.append(node);
            } else if self.rest().starts_with("<?") {
                self.processing_instruction()?;
            } else if self.rest().starts_with('<') {
                self.start_tag()?;
            } else {
                self.text()?;
            }
        }
        Ok(())
    }

    fn text(&mut self) -> Parsed<()> {
        let mut text = String::new();
        while let Some(next) = self.rest().chars().next().filter(|c| *c != '<') {
            if next == '&' {
                text.push_str(&self.reference()?);
                continue;
            }
            let run = self.take_while(|c| !matches!(c, '<' | '&') && is_allowed(c));
            if let Some(end) = run.find("]]>") {
                self.at -= run.len() - end;
                return self.error("Sequence ']]>' not allowed in content");
            }
            if run.is_empty() {
                return self.error(format!("PCDATA invalid Char value {}", next as u32));
            }
            text.push_str(run);
        }
        let node = self.dom.create_text(text);
        self.append(node);
        Ok(())
    }

    /// A reference such as `&amp;` or `&#38;`.
    fn reference(&mut self) -> Parsed<String> {
        self.take("&");
        if self.take("#") {
            let radix = if self.take("x") { 16 } else { 10 };
            let digits = self.take_while(|c| c.is_digit(radix));
            if !self.take(";") {
                return self.error("xmlParseCharRef: invalid decimal value");
            }
            let c = u32::from_str_radix(digits, radix)
                .ok()
                .and_then(char::from_u32);
            return match c.filter(|c| is_allowed(*c)) {
                Some(c) => Ok(c.to_string()),
                None => self.error("xmlParseCharRef: invalid xmlChar value 0"),
            };
        }
        let name = self.name();
        if name.is_empty() {
            return self.error("xmlParseEntityRef: no name");
        }
        if !self.take(";") {
            return self.error("EntityRef: expecting ';'");
        }
        let text = match name {
            "lt" => "<",
            "gt" => ">",
            "amp" => "&",
            "quot" => "\"",
            "apos" => "'",
            _ => {
                let found = NAMED_ENTITIES
                    .get(&format!("{name};"))
                    .filter(|_| self.is_xhtml);
                let Some(&(first, second)) = found else {
                    return self.error(format!("Entity '{name}' not defined"));
                };
                let chars = [first, second].into_iter().filter(|c| *c != 0);
                return Ok(chars.filter_map(char::from_u32).collect());
            }
        };
        Ok(text.to_string())
    }

    fn end_tag(&mut self) -> Parsed<()> {
        if self.open.len() == 1 {
            return self.error("Extra content at the end of the document");
        }
        self.take("</");
        let name = self.name();
        self.skip_space();
        if !self.take(">") {
            return self.error("expected '>'");
        }
        let Some((_, opened, outer)) = self.open.pop() else {
            return Ok(());
        };
        if opened != name {
            let line = self.line_of(opened);
            return self.error(format!(
                "Opening and ending tag mismatch: {opened} line {line} and {name}"
            ));
        }
        self.namespaces.keep(outer);
        Ok(())
    }

    fn start_tag(&mut self) -> Parsed<()> {
        self.take("<");
        let tag = self.name();
        if tag.is_empty() {
            return self.error("StartTag: invalid element name");
        }
        if self.open.len() > MAX_DEPTH {
            return self.error("Excessive node nesting.");
        }
        let attrs = self.attributes()?;
        let outer = self.namespaces.declared.len();
        self.declare(&attrs);
        let name = self.element_name(tag);
        let attrs = self.named_attributes(tag, attrs)?;
        let has_end_tag = !self.take("/");
        if !self.take(">") {
            return self.error(format!(
                "Couldn't find end of Start Tag {tag} line {}",
                self.line_of(tag)
            ));
        }
        let node = self.dom.create_element(name, attrs);
        if let Some(element) = self.dom.get_mut(node).and_then(|n| n.as_element_mut()) {
            element.script_started = element.is_script();
        }
        self.append(node);
        if has_end_tag {
            let place = self.place_for_children(node);
            self.open.push((place, tag, outer));
        } else {
            self.namespaces.keep(outer);
        }
        Ok(())
    }

    fn attributes(&mut self) -> Parsed<Vec<(&'a str, String)>> {
        let mut attrs: Vec<(&str, String)> = Vec::new();
        loop {
            let has_space = self.skip_space();
            if self.rest().is_empty() || self.rest().starts_with(['/', '>']) {
                return Ok(attrs);
            }
            if !has_space {
                return self.error("attributes construct error");
            }
            let name = self.name();
            if name.is_empty() {
                return self.error("xmlParseAttribute: no name");
            }
            self.skip_space();
            if !self.take("=") {
                let what = format!("Specification mandates value for attribute {name}");
                return self.error(what);
            }
            self.skip_space();
            let value = self.attribute_value()?;
            if attrs.iter().any(|(other, _)| *other == name) {
                return self.error(format!("Attribute {name} redefined"));
            }
            attrs.push((name, value));
        }
    }

    fn attribute_value(&mut self) -> Parsed<String> {
        let Some(quote) = self
            .rest()
            .chars()
            .next()
            .filter(|c| matches!(c, '"' | '\''))
        else {
            return self.error("AttValue: \" or ' expected");
        };
        self.at += 1;
        let mut value = String::new();
        loop {
            let run = self.take_while(|c| c != quote && !matches!(c, '<' | '&') && is_allowed(c));
            value.extend(run.chars().map(|c| if is_space(c) { ' ' } else { c }));
            match self.rest().chars().next() {
                Some('&') => value.push_str(&self.reference()?),
                Some('<') => {
                    return self.error("Unescaped '<' not allowed in attributes values");
                }
                Some(c) if c == quote => {
                    self.at += 1;
                    return Ok(value);
                }
                _ => return self.error("AttValue: ' expected"),
            }
        }
    }

    /// Take over the namespaces that the attributes of an element declare.
    fn declare(&mut self, attrs: &[(&'a str, String)]) {
        for (name, ns) in attrs {
            let prefix = match name.strip_prefix("xmlns") {
                Some("") => "",
                Some(rest) if rest.starts_with(':') => &rest[1..],
                _ => continue,
            };
            if prefix == "xmlns" {
                self.note_error("redefinition of the xmlns prefix is forbidden".to_string());
                continue;
            }
            if ns.is_empty() && !prefix.is_empty() {
                self.note_error(format!("{name}: Empty XML namespace is not allowed"));
                continue;
            }
            self.namespaces.declare(prefix, ns);
        }
    }

    /// The prefix and the rest of a name, if it is one that namespaces allow.
    fn split(&mut self, name: &'a str) -> (Option<&'a str>, &'a str) {
        match name.split_once(':') {
            Some((prefix, local))
                if !prefix.is_empty() && !local.is_empty() && !local.contains(':') =>
            {
                (Some(prefix), local)
            }
            Some(_) => {
                self.note_error(format!("Failed to parse QName '{name}'"));
                (None, name)
            }
            None => (None, name),
        }
    }

    fn namespace(&self, prefix: &str) -> Option<&str> {
        match prefix {
            "xml" => Some(XML_NS),
            "xmlns" => Some(XMLNS_NS),
            _ => self.namespaces.of(prefix).map(Name::as_str),
        }
    }

    fn element_name(&mut self, tag: &'a str) -> QualName {
        let (prefix, local) = self.split(tag);
        match self.namespace(prefix.unwrap_or_default()) {
            Some(ns) => QualName {
                prefix: prefix.map(Name::from),
                ..QualName::with_ns(ns, local)
            },
            None => {
                if let Some(prefix) = prefix {
                    let what = format!("Namespace prefix {prefix} on {local} is not defined");
                    self.note_error(what);
                }
                QualName::with_ns("", tag)
            }
        }
    }

    fn named_attributes(
        &mut self,
        tag: &'a str,
        attrs: Vec<(&'a str, String)>,
    ) -> Parsed<Vec<Attribute>> {
        // Chrome has the declarations first.
        let (mut declarations, mut others) = (Vec::new(), Vec::new());
        for (name, value) in attrs {
            if name == "xmlns" {
                let name = QualName::with_ns(XMLNS_NS, name);
                declarations.push(Attribute { name, value });
                continue;
            }
            let (prefix, local) = self.split(name);
            let Some(prefix) = prefix else {
                let name = QualName::new(name);
                others.push(Attribute { name, value });
                continue;
            };
            let Some(ns) = self.namespace(prefix) else {
                let element = self.split(tag).1;
                return self.error(format!(
                    "Namespace prefix {prefix} for {local} on {element} is not defined"
                ));
            };
            let name = QualName {
                ns: Some(ns.into()),
                prefix: Some(prefix.into()),
                local: local.into(),
            };
            if prefix == "xmlns" {
                if local != "xmlns" && !value.is_empty() {
                    declarations.push(Attribute { name, value });
                }
            } else {
                others.push(Attribute { name, value });
            }
        }
        declarations.append(&mut others);
        Ok(declarations)
    }
}

/// XML has one kind of line ends.
fn with_plain_newlines(source: &str) -> String {
    let source = source.strip_prefix('\u{FEFF}').unwrap_or(source);
    source.replace("\r\n", "\n").replace('\r', "\n")
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// Whether a document may contain `c`.
fn is_allowed(c: char) -> bool {
    is_space(c) || (c >= ' ' && !matches!(c, '\u{FFFE}' | '\u{FFFF}'))
}

/// Whether scripts may use `name` in XML. Chrome knows no names with characters
/// beyond the basic plane.
pub(crate) fn is_xml_name(name: &str) -> bool {
    name.starts_with(starts_name)
        && name
            .chars()
            .all(|c| c < '\u{10000}' && (starts_name(c) || is_inside_name(c)))
}

fn starts_name(c: char) -> bool {
    matches!(c, ':' | '_' | 'A'..='Z' | 'a'..='z')
        || matches!(c as u32,
            0xC0..=0xD6 | 0xD8..=0xF6 | 0xF8..=0x2FF | 0x370..=0x37D | 0x37F..=0x1FFF
            | 0x200C..=0x200D | 0x2070..=0x218F | 0x2C00..=0x2FEF | 0x3001..=0xD7FF
            | 0xF900..=0xFDCF | 0xFDF0..=0xFFFD | 0x10000..=0xEFFFF)
}

fn is_inside_name(c: char) -> bool {
    matches!(c, '-' | '.' | '0'..='9' | '\u{B7}')
        || matches!(c as u32, 0x300..=0x36F | 0x203F..=0x2040)
}

#[cfg(test)]
#[path = "parse_xml_tests.rs"]
mod tests;
