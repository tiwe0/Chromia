use std::borrow::Cow;
use std::num::NonZeroU32;

use super::name::Name;

/// Opaque, lightweight handle to a node in the DOM arena.
/// Copy + Eq + Hash so it can be used as a key/value everywhere.
///
/// Holds the number of the node plus one, so that an `Option<NodeId>` is no
/// larger. Every node has five of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(NonZeroU32);

impl NodeId {
    /// The document node is always at index 0.
    pub const DOCUMENT: NodeId = NodeId(NonZeroU32::MIN);

    /// Create a NodeId from a raw u32 (for JS interop).
    pub const fn from_raw(v: u32) -> Self {
        Self(NonZeroU32::MIN.saturating_add(v))
    }

    /// Get the raw u32 value (for JS interop).
    pub const fn to_raw(self) -> u32 {
        self.0.get() - 1
    }

    /// The place of the node in the arena.
    pub(super) const fn index(self) -> usize {
        self.to_raw() as usize
    }
}

pub(super) const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
pub(super) const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
/// The namespace of `xmlns` and `xmlns:…`.
pub(super) const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// The name of an element or attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualName {
    /// `None` for HTML elements and for attributes without a namespace. An
    /// element of an XML document that is in no namespace has an empty one.
    pub ns: Option<Name>,
    /// Such as `xlink` in `xlink:href`.
    pub prefix: Option<Name>,
    pub local: Name,
}

impl QualName {
    /// The name of an HTML element or of an attribute without a namespace.
    pub fn new(local: impl Into<Name>) -> Self {
        Self {
            ns: None,
            prefix: None,
            local: local.into(),
        }
    }

    /// The name of an element in the namespace `ns`, which is empty for none.
    pub fn with_ns(ns: impl Into<Name>, local: impl Into<Name>) -> Self {
        Self {
            ns: Some(ns.into()).filter(|ns| *ns != HTML_NS),
            ..Self::new(local)
        }
    }

    /// The same name for an element instead of an attribute.
    pub fn for_element(self) -> Self {
        Self {
            prefix: self.prefix,
            ..Self::with_ns(self.ns.unwrap_or_else(|| "".into()), self.local)
        }
    }

    /// The name that scripts write as `name` and put into the namespace `ns`,
    /// for an attribute. `None` if the prefix belongs to another namespace.
    pub fn in_namespace(ns: Option<&str>, name: &str) -> Option<Self> {
        let (prefix, local) = match name.split_once(':') {
            Some((prefix, local)) => (Some(prefix), local),
            None => (None, name),
        };
        let is_declaration = name == "xmlns" || prefix == Some("xmlns");
        let fits = (prefix.is_none() || ns.is_some())
            && (prefix != Some("xml") || ns == Some(XML_NS))
            && is_declaration == (ns == Some(XMLNS_NS));
        fits.then(|| Self {
            ns: ns.map(Name::from),
            prefix: prefix.map(Name::from),
            local: local.into(),
        })
    }

    /// The namespace of an element as scripts see it.
    pub fn namespace(&self) -> Option<&str> {
        match self.ns.as_deref() {
            None => Some(HTML_NS),
            ns => ns.filter(|ns| !ns.is_empty()),
        }
    }

    /// Whether this is the name of an HTML element.
    pub fn is_html(&self) -> bool {
        self.ns.is_none()
    }

    /// The name with its prefix, such as `xlink:href`.
    pub fn qualified(&self) -> Cow<'_, str> {
        match &self.prefix {
            Some(prefix) => Cow::Owned(format!("{prefix}:{}", self.local)),
            None => Cow::Borrowed(&self.local),
        }
    }

    /// Whether [`Self::qualified`] is `name`.
    pub fn is_written(&self, name: &str) -> bool {
        match &self.prefix {
            Some(prefix) => name.split_once(':') == Some((prefix, &self.local)),
            None => self.local == name,
        }
    }

    /// Whether the name is `local` in the namespace `ns`, with any prefix.
    pub fn is(&self, ns: Option<&str>, local: &str) -> bool {
        self.local == local && self.ns.as_deref() == ns
    }
}

/// An HTML/XML attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub name: QualName,
    pub value: String,
}

impl Attribute {
    /// The name in markup. The namespaces that HTML knows have a fixed prefix
    /// there (<https://html.spec.whatwg.org/#attribute's-serialised-name>).
    pub fn name_in_markup(&self) -> Cow<'_, str> {
        let local = &self.name.local;
        match self.name.ns.as_deref() {
            Some(XLINK_NS) => Cow::Owned(format!("xlink:{local}")),
            Some(XML_NS) => Cow::Owned(format!("xml:{local}")),
            Some(XMLNS_NS) if local != "xmlns" => Cow::Owned(format!("xmlns:{local}")),
            Some(XMLNS_NS) => Cow::Borrowed(local),
            _ => self.name.qualified(),
        }
    }

    /// Whether the attribute links to something with `xlink:`, as SVG does.
    pub(crate) fn is_xlink(&self) -> bool {
        self.name.ns.as_deref() == Some(XLINK_NS)
    }
}

/// Node data — the payload for each node in the arena.
#[derive(Debug, Clone)]
pub enum NodeData {
    Document,
    DocumentType {
        name: Box<str>,
        public_id: Box<str>,
        system_id: Box<str>,
    },
    Element(ElementData),
    Text(String),
    Comment(String),
    ProcessingInstruction {
        target: String,
        data: String,
    },
    DocumentFragment,
    ShadowRoot {
        mode: ShadowRootMode,
        host: NodeId,
        options: ShadowOptions,
    },
}

#[derive(Debug, Clone)]
pub struct ElementData {
    pub name: QualName,
    pub attrs: Vec<Attribute>,
    pub shadow_root: Option<NodeId>,
    pub popover_open: bool,
    pub hovered: bool,
    /// Whether this is a script that has run or must not run.
    pub(crate) script_started: bool,
    pub(crate) upgrade: Upgrade,
}

/// What has become of an element that the page can define.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Upgrade {
    /// No constructor has run for it.
    #[default]
    NotYet,
    /// Its constructor runs right now, or has failed. There is no second try.
    Tried,
    /// It is what the page has defined.
    Done,
}

impl ElementData {
    /// Construct a new element payload with no shadow root, popover closed, and not hovered.
    pub fn new(name: QualName, attrs: Vec<Attribute>) -> Self {
        Self {
            name,
            attrs,
            shadow_root: None,
            popover_open: false,
            hovered: false,
            script_started: false,
            upgrade: Upgrade::NotYet,
        }
    }

    /// The attribute that is called `name`, with its prefix.
    pub fn attribute_written(&self, name: &str) -> Option<&Attribute> {
        self.attrs.iter().find(|attr| attr.name.is_written(name))
    }

    /// Value of the attribute `name`, which has no namespace.
    pub fn attribute(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|attr| attr.name.ns.is_none() && attr.name.local.eq_ignore_ascii_case(name))
            .map(|attr| attr.value.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowRootMode {
    Open,
    Closed,
}

impl ShadowRootMode {
    /// The mode that scripts and markup call `name`.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "open" => Some(Self::Open),
            "closed" => Some(Self::Closed),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }
}

/// What `attachShadow()` or a `<template>` asked for, besides the mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShadowOptions {
    pub delegates_focus: bool,
    /// `slotAssignment: "manual"` instead of `"named"`.
    pub manual_slots: bool,
    pub clonable: bool,
    pub serializable: bool,
    /// It comes from the markup, and no script has taken it over yet.
    pub declared: bool,
}

/// A node in the arena.
#[derive(Debug, Clone)]
pub struct Node {
    pub id: NodeId,
    pub data: NodeData,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}

impl Node {
    pub fn new(id: NodeId, data: NodeData) -> Self {
        Self {
            id,
            data,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
        }
    }

    /// Returns true if this is an element node.
    pub fn is_element(&self) -> bool {
        matches!(self.data, NodeData::Element(_))
    }

    /// Whether nodes of this kind have children at all.
    pub fn can_have_children(&self) -> bool {
        matches!(
            self.data,
            NodeData::Element(_)
                | NodeData::Document
                | NodeData::DocumentFragment
                | NodeData::ShadowRoot { .. }
        )
    }

    /// Returns the element data, if this is an element.
    pub fn as_element(&self) -> Option<&ElementData> {
        match &self.data {
            NodeData::Element(data) => Some(data),
            _ => None,
        }
    }

    /// Returns mutable element data.
    pub fn as_element_mut(&mut self) -> Option<&mut ElementData> {
        match &mut self.data {
            NodeData::Element(data) => Some(data),
            _ => None,
        }
    }

    /// Returns the text content if this is a text node.
    pub fn as_text(&self) -> Option<&str> {
        match &self.data {
            NodeData::Text(t) => Some(t),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A page can have thousands of them.
    #[test]
    fn nodes_are_small() {
        assert_eq!(size_of::<Option<NodeId>>(), 4);
        assert_eq!(size_of::<Attribute>(), 48);
        assert_eq!(size_of::<Option<Node>>(), 80);
    }
}
