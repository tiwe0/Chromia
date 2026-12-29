//! Wave 8 Slice C: Native V8 Window-only `MathMLElement` (`343`), `DOMParser`
//! (`349`), `XMLSerializer` (`350`), `XMLDocument` (`351`), `CDATASection`
//! (`352`), and `ProcessingInstruction` (`353`).
//!
//! - `DOMParser.parseFromString(str, type)` validates Chrome 148's 5 supported
//!   MIME types, parses HTML via `crate::html_parser::parse_html` into a genuine
//!   arena-backed detached `Document`, and parses XML/XHTML/SVG via a bounded
//!   recursive-descent XML parser into a genuine arena-backed `XMLDocument`.
//! - `XMLSerializer.serializeToString(root)` serializes any native `Node`
//!   subtree with proper XML escaping and bounded traversal.

use deno_core::v8;

use super::arena_ops::{child_element_ids, get_attr, with_dom, with_dom_mut, HTML_NS, SVG_NS};
use super::html_element::{
    blur_element_common, focus_element_common, get_or_create_inline_style, set_inline_style_val,
    set_reflected_attr,
};
use super::wrapper::{cache_wrapper, try_node_id, DomNodeState};
use crate::dom::node::{Attribute, NodeData, QualName};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{
    require_construct_call, set_private, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder, ReflectAttr,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const MAX_XML_BYTES: usize = 16 * 1024 * 1024;
const MAX_XML_NODES: usize = 50_000;
const MAX_XML_DEPTH: usize = 256;

/// `v8::Private` key storing the parsed MIME type (e.g. `"image/svg+xml"`,
/// `"application/xml"`, `"text/html"`) on `DOMParser`-produced documents so
/// `Document.prototype.contentType` reflects it accurately.
pub(crate) const PRIV_DOC_CONTENT_TYPE: &str = "__bo_doc_content_type__";

struct DomParserState;
struct XmlSerializerState;

// ---------------------------------------------------------------------------
// `MathMLElement` (`343`, parent `Element`, illegal ctor)
// ---------------------------------------------------------------------------

fn require_mathml_id(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<u32> {
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::MathMlElement) {
        throw_type_error(scope, "Illegal invocation");
        return None;
    }
    try_node_id(scope, this.into())
}

fn mathml_get_dataset<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_mathml_id(scope, this).is_none() {
        return;
    }
    if let Some(ds) = super::dataset::get_or_create_dataset(scope, this) {
        rv.set(ds.into());
    }
}

fn mathml_get_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    if let Some(st) = get_or_create_inline_style(scope, this, id) {
        rv.set(st.into());
    }
}

fn mathml_set_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    set_inline_style_val(scope, this, id, args.get(0));
}

fn mathml_get_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = require_mathml_id(scope, args.this()) else {
        return;
    };
    let n = with_dom(scope, |dom| {
        get_attr(dom, id, "tabindex")
            .and_then(|raw| raw.trim().parse::<i32>().ok())
            .unwrap_or(-1)
    })
    .unwrap_or(-1);
    rv.set_int32(n);
}

fn mathml_set_tab_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    set_reflected_attr(scope, this, id, "tabindex", n.to_string());
}

fn mathml_focus<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    focus_element_common(scope, this, id);
}

fn mathml_blur<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = require_mathml_id(scope, this) else {
        return;
    };
    blur_element_common(scope, this, id);
}

// ---------------------------------------------------------------------------
// `ProcessingInstruction` (`353`, parent `CharacterData`)
// ---------------------------------------------------------------------------

fn pi_get_target<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let target = with_dom(scope, |dom| match dom.get(NodeId::from_raw(id)) {
        Some(n) => match &n.data {
            NodeData::ProcessingInstruction { target, .. } => target.clone(),
            _ => String::new(),
        },
        None => String::new(),
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &target) {
        rv.set(s.into());
    }
}

fn pi_get_sheet<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
}

// ---------------------------------------------------------------------------
// Bounded XML Parser (for `DOMParser.parseFromString` XML/XHTML/SVG MIME types)
// ---------------------------------------------------------------------------

fn decode_xml_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp + 1..];
        let Some(semi) = rest.find(';') else {
            out.push('&');
            break;
        };
        let ent = &rest[..semi];
        let decoded = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
        } else {
            out.push('&');
            out.push_str(ent);
            out.push(';');
        }
        rest = &rest[semi + 1..];
    }
    out.push_str(rest);
    out
}

fn alloc_detached_doc(dom: &mut Dom) -> NodeId {
    let id = dom.create_document_fragment();
    if let Some(node) = dom.get_mut(id) {
        node.data = NodeData::Document;
    }
    id
}

fn append_pi_node(dom: &mut Dom, parent: NodeId, target: String, data: String) {
    let id = dom.create_comment(String::new());
    if let Some(node) = dom.get_mut(id) {
        node.data = NodeData::ProcessingInstruction { target, data };
    }
    dom.append_child(parent, id);
}

fn populate_html_doc(dom: &mut Dom, doc_id: NodeId, html: &str) {
    let parsed = crate::html_parser::parse_html(html);
    for child in parsed.children(NodeId::DOCUMENT) {
        let merged = dom.merge_subtree(&parsed, child);
        dom.append_child(doc_id, merged);
    }
    let html_id = if let Some(h) = child_element_ids(dom, doc_id.to_raw()).first().copied() {
        NodeId::from_raw(h)
    } else {
        let h = dom.create_element(QualName::new("html"), Vec::new());
        dom.append_child(doc_id, h);
        h
    };
    let kids = child_element_ids(dom, html_id.to_raw());
    let has_head = kids.iter().any(|&k| {
        dom.get(NodeId::from_raw(k))
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.name.local.eq_ignore_ascii_case("head"))
    });
    let has_body = kids.iter().any(|&k| {
        dom.get(NodeId::from_raw(k))
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.name.local.eq_ignore_ascii_case("body"))
    });
    if !has_head {
        let head = dom.create_element(QualName::new("head"), Vec::new());
        if let Some(first) = dom.get(html_id).and_then(|n| n.first_child) {
            dom.insert_before(html_id, head, first);
        } else {
            dom.append_child(html_id, head);
        }
    }
    if !has_body {
        let body = dom.create_element(QualName::new("body"), Vec::new());
        dom.append_child(html_id, body);
    }
}

fn parse_xml_into_doc(dom: &mut Dom, doc_id: NodeId, src: &str, default_ns: Option<&str>) {
    let mut stack: Vec<(NodeId, String, Option<String>)> = Vec::new();
    let mut pos = 0usize;
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut nodes = 0usize;
    let mut has_error = false;
    let mut has_root_el = false;

    while pos < len && nodes < MAX_XML_NODES {
        let cur_parent = stack.last().map_or(doc_id, |s| s.0);
        if bytes[pos] != b'<' {
            let next_lt = src[pos..].find('<').map_or(len, |d| pos + d);
            let raw_text = &src[pos..next_lt];
            pos = next_lt;
            if !stack.is_empty() && !raw_text.is_empty() {
                let decoded = decode_xml_entities(raw_text);
                let tid = dom.create_text(decoded);
                dom.append_child(cur_parent, tid);
                nodes += 1;
            } else if !raw_text.trim().is_empty() {
                has_error = true;
                break;
            }
            continue;
        }
        let rest = &src[pos..];
        if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                has_error = true;
                break;
            };
            let cid = dom.create_comment(after[..end].to_string());
            dom.append_child(cur_parent, cid);
            pos += 4 + end + 3;
            nodes += 1;
        } else if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let Some(end) = after.find("]]>") else {
                has_error = true;
                break;
            };
            if stack.is_empty() {
                has_error = true;
                break;
            }
            let tid = dom.create_text(after[..end].to_string());
            dom.append_child(cur_parent, tid);
            nodes += 1;
            pos += 9 + end + 3;
        } else if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                has_error = true;
                break;
            };
            let body = &after[..end];
            let (target, data) = body
                .find(char::is_whitespace)
                .map_or((body, ""), |i| (&body[..i], body[i..].trim_start()));
            if !target.eq_ignore_ascii_case("xml") {
                append_pi_node(dom, cur_parent, target.to_string(), data.to_string());
                nodes += 1;
            }
            pos += 2 + end + 2;
        } else if rest.starts_with("<!DOCTYPE") || rest.starts_with("<!doctype") {
            let Some(end) = rest.find('>') else {
                has_error = true;
                break;
            };
            let inner = rest[9..end].trim();
            let name = inner.split_whitespace().next().unwrap_or("");
            let dt = dom.create_doctype(name.to_string(), String::new(), String::new());
            dom.append_child(cur_parent, dt);
            pos += end + 1;
            nodes += 1;
        } else if let Some(after) = rest.strip_prefix("</") {
            let Some(end) = after.find('>') else {
                has_error = true;
                break;
            };
            let close_name = after[..end].trim();
            match stack.pop() {
                Some((_, open_name, _)) if open_name == close_name => {}
                _ => {
                    has_error = true;
                    break;
                }
            }
            pos += 2 + end + 1;
        } else {
            // Opening / self-closing element tag.
            let mut i = pos + 1;
            let name_start = i;
            while i < len && !matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>' | b'=')
            {
                i += 1;
            }
            let tag_name = &src[name_start..i];
            if tag_name.is_empty() || stack.len() >= MAX_XML_DEPTH {
                has_error = true;
                break;
            }
            let mut attrs: Vec<Attribute> = Vec::new();
            let mut self_close = false;
            let mut ns = stack
                .last()
                .and_then(|s| s.2.clone())
                .or_else(|| default_ns.map(ToString::to_string));

            loop {
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= len {
                    has_error = true;
                    break;
                }
                if bytes[i] == b'>' {
                    i += 1;
                    break;
                }
                if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'>' {
                    self_close = true;
                    i += 2;
                    break;
                }
                let a_start = i;
                while i < len
                    && !matches!(bytes[i], b'=' | b' ' | b'\t' | b'\r' | b'\n' | b'/' | b'>')
                {
                    i += 1;
                }
                let a_name = &src[a_start..i];
                if a_name.is_empty() {
                    has_error = true;
                    break;
                }
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= len || bytes[i] != b'=' {
                    has_error = true;
                    break;
                }
                i += 1;
                while i < len && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if i >= len || !matches!(bytes[i], b'"' | b'\'') {
                    has_error = true;
                    break;
                }
                let quote = bytes[i];
                i += 1;
                let v_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                if i >= len {
                    has_error = true;
                    break;
                }
                let a_val = decode_xml_entities(&src[v_start..i]);
                i += 1;
                if a_name == "xmlns" {
                    ns = if a_val.is_empty() {
                        None
                    } else {
                        Some(a_val.clone())
                    };
                }
                attrs.push(Attribute {
                    name: QualName::new(a_name),
                    value: a_val,
                });
            }
            if has_error {
                break;
            }
            if stack.is_empty() {
                if has_root_el {
                    has_error = true;
                    break;
                }
                has_root_el = true;
            }
            let qname = match &ns {
                Some(uri) => QualName::with_ns(uri.as_str(), tag_name),
                None => QualName::new(tag_name),
            };
            let el_id = dom.create_element(qname, attrs);
            dom.append_child(cur_parent, el_id);
            nodes += 1;
            pos = i;
            if !self_close {
                stack.push((el_id, tag_name.to_string(), ns));
            }
        }
    }

    if has_error || !stack.is_empty() || !has_root_el {
        for old in dom.children(doc_id) {
            dom.detach(old);
        }
        let err_el = dom.create_element(
            QualName::with_ns(
                "http://www.mozilla.org/newlayout/xml/parsererror.xml",
                "parsererror",
            ),
            Vec::new(),
        );
        let msg = dom.create_text("XML Parsing Error: malformed document".to_string());
        dom.append_child(err_el, msg);
        dom.append_child(doc_id, err_el);
    }
}

// ---------------------------------------------------------------------------
// `DOMParser` (`349`, ctor len 0) & `XMLSerializer` (`350`, ctor len 0)
// ---------------------------------------------------------------------------

fn dom_parser_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "DOMParser") {
        return;
    }
    WebIdlStore::wrap(scope, args.this(), InterfaceId::DomParser, DomParserState);
}

fn dom_parser_parse<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'parseFromString' on 'DOMParser': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(input) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(mime) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if input.len() > MAX_XML_BYTES {
        throw_type_error(
            scope,
            "Failed to execute 'parseFromString' on 'DOMParser': input exceeds size limit.",
        );
        return;
    }
    let is_html = match mime.as_str() {
        "text/html" => true,
        "text/xml" | "application/xml" | "application/xhtml+xml" | "image/svg+xml" => false,
        other => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'parseFromString' on 'DOMParser': The provided value '{other}' is not a valid enum value of type SupportedType."
                ),
            );
            return;
        }
    };
    let default_ns = match mime.as_str() {
        "image/svg+xml" => Some(SVG_NS),
        "application/xhtml+xml" => Some(HTML_NS),
        _ => None,
    };
    let Some(doc_id) = with_dom_mut(scope, |dom| {
        let id = alloc_detached_doc(dom);
        if is_html {
            populate_html_doc(dom, id, &input);
        } else {
            parse_xml_into_doc(dom, id, &input, default_ns);
        }
        id.to_raw()
    }) else {
        return;
    };
    let iface = if is_html {
        InterfaceId::Document
    } else {
        InterfaceId::XmlDocument
    };
    if let Some(doc_obj) = WebIdlStore::new_instance(scope, iface, DomNodeState { node_id: doc_id })
    {
        if let Some(mime_v8) = v8_str(scope, &mime) {
            set_private(scope, doc_obj, PRIV_DOC_CONTENT_TYPE, mime_v8.into());
        }
        cache_wrapper(scope, doc_id, doc_obj);
        rv.set(doc_obj.into());
    }
}

fn push_escaped(out: &mut String, s: &str, is_attr: bool) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if is_attr => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

fn serialize_node_xml(dom: &Dom, id: NodeId, out: &mut String, depth: usize) {
    if depth > MAX_XML_DEPTH || out.len() >= MAX_XML_BYTES {
        return;
    }
    let Some(node) = dom.get(id) else { return };
    match &node.data {
        NodeData::Document | NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => {
            for child in dom.children(id) {
                serialize_node_xml(dom, child, out, depth + 1);
            }
        }
        NodeData::Element(el) => {
            out.push('<');
            out.push_str(&el.name.local);
            let mut has_xmlns = false;
            for attr in &el.attrs {
                if attr.name.local == "xmlns" {
                    has_xmlns = true;
                }
                out.push(' ');
                out.push_str(&attr.name.local);
                out.push_str("=\"");
                push_escaped(out, &attr.value, true);
                out.push('"');
            }
            if !has_xmlns {
                if let Some(ns) = &el.name.ns {
                    let parent_ns = node
                        .parent
                        .and_then(|p| dom.get(p))
                        .and_then(|p| p.as_element())
                        .and_then(|pe| pe.name.ns.as_deref());
                    if parent_ns != Some(ns.as_str()) {
                        out.push_str(" xmlns=\"");
                        push_escaped(out, ns, true);
                        out.push('"');
                    }
                }
            }
            let children = dom.children(id);
            if children.is_empty() {
                out.push_str("/>");
            } else {
                out.push('>');
                for child in children {
                    serialize_node_xml(dom, child, out, depth + 1);
                }
                out.push_str("</");
                out.push_str(&el.name.local);
                out.push('>');
            }
        }
        NodeData::Text(t) => push_escaped(out, t, false),
        NodeData::Comment(c) => {
            out.push_str("<!--");
            out.push_str(c);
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
            if !data.is_empty() {
                out.push(' ');
                out.push_str(data);
            }
            out.push_str("?>");
        }
    }
}

fn xml_serializer_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "XMLSerializer") {
        return;
    }
    WebIdlStore::wrap(
        scope,
        args.this(),
        InterfaceId::XmlSerializer,
        XmlSerializerState,
    );
}

fn xml_serializer_serialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'serializeToString' on 'XMLSerializer': 1 argument required, but only 0 present.",
        );
        return;
    }
    let arg = args.get(0);
    if !WebIdlStore::is_instance(scope, arg, InterfaceId::Node) {
        throw_type_error(
            scope,
            "Failed to execute 'serializeToString' on 'XMLSerializer': parameter 1 is not of type 'Node'.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, arg) else {
        return;
    };
    let serialized = with_dom(scope, |dom| {
        let mut out = String::new();
        serialize_node_xml(dom, NodeId::from_raw(id), &mut out, 0);
        out
    })
    .unwrap_or_default();
    if let Some(s) = v8_str(scope, &serialized) {
        rv.set(s.into());
    }
}

const MATHML_REFLECTS: &[ReflectAttr] =
    &[ReflectAttr::str("nonce"), ReflectAttr::bool("autofocus")];

/// Install native `MathMLElement` (`343`), `DOMParser` (`349`), `XMLSerializer`
/// (`350`), `XMLDocument` (`351`), `CDATASection` (`352`), and
/// `ProcessingInstruction` (`353`).
pub(crate) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::MathMlElement)
        .inherit(InterfaceId::Element)
        .getter("dataset", mathml_get_dataset)
        .getter_setter("style", mathml_get_style, mathml_set_style)
        .getter_setter("tabIndex", mathml_get_tab_index, mathml_set_tab_index)
        .reflect_attrs(MATHML_REFLECTS)
        .method("focus", mathml_focus, 0)
        .method("blur", mathml_blur, 0)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::DomParser, dom_parser_ctor, 0)
        .method("parseFromString", dom_parser_parse, 2)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::XmlSerializer, xml_serializer_ctor, 0)
        .method("serializeToString", xml_serializer_serialize, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::XmlDocument)
        .inherit(InterfaceId::Document)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CdataSection)
        .inherit(InterfaceId::Text)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ProcessingInstruction)
        .inherit(InterfaceId::CharacterData)
        .getter("target", pi_get_target)
        .getter("sheet", pi_get_sheet)
        .finish();
}
