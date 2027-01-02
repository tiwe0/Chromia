//! Names that scripts give to elements and attributes
//! (<https://dom.spec.whatwg.org/#namespaces>).

use deno_core::v8;

use super::arena_ops::with_dom;
use super::document::iframe_doc::in_xml_document;
use crate::dom::NodeId;
use crate::dom::node::{NodeData, QualName};
use crate::js_runtime::webidl::builder::throw_dom_exception;

/// The `nodeName` of the node `id`, which is the `tagName` of an element.
pub(crate) fn node_name(scope: &v8::PinScope, id: u32) -> Option<String> {
    let is_xml = in_xml_document(scope, id);
    with_dom(scope, |dom| {
        Some(match &dom.get(NodeId::from_raw(id))?.data {
            NodeData::Element(el) if el.name.is_html() && !is_xml => {
                el.name.qualified().to_ascii_uppercase()
            }
            NodeData::Element(el) => el.name.qualified().into_owned(),
            NodeData::Text(_) => "#text".to_string(),
            NodeData::Comment(_) => "#comment".to_string(),
            NodeData::Document => "#document".to_string(),
            NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => {
                "#document-fragment".to_string()
            }
            NodeData::DocumentType { name, .. } => name.to_string(),
            NodeData::ProcessingInstruction { target, .. } => target.clone(),
        })
    })?
}

/// What messages of `append()`, `before()` and the like call the node `id`.
pub(super) fn interface_of(scope: &v8::PinScope, id: u32) -> &'static str {
    let interface = with_dom(scope, |dom| {
        Some(match dom.get(NodeId::from_raw(id))?.data {
            NodeData::Element(_) => "Element",
            NodeData::Document => "Document",
            NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => "DocumentFragment",
            NodeData::DocumentType { .. } => "DocumentType",
            _ => "CharacterData",
        })
    });
    interface.flatten().unwrap_or("Node")
}

/// The first character that may not be in a name of this kind.
type Forbidden = fn(&str) -> Option<char>;

/// The first character that would end the name of an attribute in markup.
pub(super) fn forbidden_in_attribute(name: &str) -> Option<char> {
    name.chars().find(|&c| ends_tag_name(c) || c == '=')
}

/// The first character that cannot be in the name of an element.
pub(super) fn forbidden_in_element(name: &str) -> Option<char> {
    let first = name.chars().next()?;
    let is_plain =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '_') || !c.is_ascii();
    if first.is_ascii_alphabetic() {
        name.chars().find(|&c| ends_tag_name(c))
    } else if matches!(first, ':' | '_') || !first.is_ascii() {
        name.chars().find(|&c| !is_plain(c))
    } else {
        Some(first)
    }
}

fn ends_tag_name(c: char) -> bool {
    matches!(c, '\0' | '\t' | '\n' | '\x0C' | '\r' | ' ' | '/' | '>')
}

/// Check a name that may have a prefix, and throw if it is not one.
/// `caller` begins the message.
fn is_qualified_name(
    scope: &mut v8::PinScope,
    name: &str,
    forbidden: Forbidden,
    caller: &str,
) -> bool {
    let (prefix, local) = match name.split_once(':') {
        Some((prefix, local)) => (Some(prefix), local),
        None => (None, name),
    };
    let wrong = if name.is_empty() {
        "is empty".to_string()
    } else if prefix == Some("") {
        format!("('{name}') has an empty namespace prefix")
    } else if local.is_empty() {
        format!("('{name}') has an empty local name")
    } else if let Some(c) = prefix.and_then(forbidden).or_else(|| forbidden(local)) {
        format!("('{name}') contains the invalid character '{c}'")
    } else {
        return true;
    };
    let message = format!("{caller}: The qualified name provided {wrong}.");
    throw_dom_exception(scope, &message, "InvalidCharacterError");
    false
}

/// The attribute that scripts mean by `name`. On HTML elements of HTML
/// documents they may write it in capitals.
pub(crate) fn attribute_meant(scope: &v8::PinScope, element: u32, name: String) -> String {
    if !name.bytes().any(|b| b.is_ascii_uppercase()) {
        return name;
    }
    let is_html = with_dom(scope, |dom| {
        let element = dom.get(NodeId::from_raw(element))?.as_element()?;
        Some(element.name.is_html())
    });
    match is_html.flatten() == Some(true) && !in_xml_document(scope, element) {
        true => name.to_ascii_lowercase(),
        false => name, // such as `viewBox`
    }
}

/// The name that a script writes as `name` and puts into the namespace `ns`,
/// for an attribute. Throws and returns `None` if that is no name.
pub(super) fn name_in_namespace(
    scope: &mut v8::PinScope,
    ns: Option<&str>,
    name: &str,
    forbidden: Forbidden,
    caller: &str,
) -> Option<QualName> {
    if !is_qualified_name(scope, name, forbidden, caller) {
        return None;
    }
    let found = QualName::in_namespace(ns, name);
    if found.is_none() {
        let ns = ns.unwrap_or_default();
        let message = if caller.contains("setAttributeNS") {
            format!("{caller}: '{ns}' is an invalid namespace for attributes.")
        } else {
            format!(
                "{caller}: The namespace URI provided ('{ns}') is not valid for the qualified name provided ('{name}')."
            )
        };
        throw_dom_exception(scope, &message, "NamespaceError");
    }
    found
}

/// Like [`name_in_namespace`], for an element.
pub(super) fn element_name(
    scope: &mut v8::PinScope,
    ns: Option<&str>,
    name: &str,
    caller: &str,
) -> Option<QualName> {
    let found = name_in_namespace(scope, ns, name, forbidden_in_element, caller)?;
    Some(found.for_element())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_elements() {
        for name in ["div", "a<b", "é", "_a", ":a", "x-😍", "a=b"] {
            assert_eq!(forbidden_in_element(name), None, "{name}");
        }
        for (name, c) in [
            ("1a", '1'),
            ("a b", ' '),
            ("-a", '-'),
            ("_a=b", '='),
            ("@x", '@'),
        ] {
            assert_eq!(forbidden_in_element(name), Some(c), "{name}");
        }
    }

    #[test]
    fn names_of_attributes() {
        for name in ["@click", "1a", "[x]", "é", "a<b"] {
            assert_eq!(forbidden_in_attribute(name), None, "{name}");
        }
        for (name, c) in [("a=b", '='), ("a b", ' '), ("a>", '>')] {
            assert_eq!(forbidden_in_attribute(name), Some(c), "{name}");
        }
    }
}
