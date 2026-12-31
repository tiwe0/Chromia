use std::borrow::Cow;

/// Opaque, lightweight handle to a node in the DOM arena.
/// Copy + Eq + Hash so it can be used as a key/value everywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub(crate) usize);

impl NodeId {
    /// The document node is always at index 0.
    pub const DOCUMENT: NodeId = NodeId(0);

    /// Create a NodeId from a raw u32 (for JS interop).
    pub fn from_raw(v: u32) -> Self {
        Self(v as usize)
    }

    /// Get the raw u32 value (for JS interop).
    pub fn to_raw(self) -> u32 {
        self.0 as u32
    }
}

pub(super) const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";

/// A qualified name (namespace + local name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualName {
    /// `None` for HTML elements and for attributes without a namespace. An
    /// element of an XML document that is in no namespace has an empty one.
    pub ns: Option<String>,
    pub local: String,
}

impl QualName {
    /// The name of an attribute in XML. `xlink:href` and the like get the
    /// namespace that belongs to their prefix.
    pub fn of_xml_attribute(written: &str) -> Self {
        match written.split_once(':') {
            Some(("xlink", local)) => Self::with_ns(XLINK_NS, local),
            Some(("xml", local)) => Self::with_ns(XML_NS, local),
            Some(("xmlns", local)) => Self::with_ns(XMLNS_NS, local),
            _ => Self::new(written),
        }
    }

    /// Whether this is the name of an HTML element.
    pub fn is_html(&self) -> bool {
        self.ns.as_deref().is_none_or(|ns| ns == HTML_NS)
    }

    pub fn new(local: impl Into<String>) -> Self {
        Self {
            ns: None,
            local: local.into(),
        }
    }

    pub fn with_ns(ns: impl Into<String>, local: impl Into<String>) -> Self {
        Self {
            ns: Some(ns.into()),
            local: local.into(),
        }
    }
}

/// An HTML/XML attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub name: QualName,
    pub value: String,
}

impl Attribute {
    /// The prefix that the namespace of the attribute has in HTML
    /// (<https://html.spec.whatwg.org/#attribute's-serialised-name>).
    pub fn prefix(&self) -> Option<&'static str> {
        match self.name.ns.as_deref()? {
            XLINK_NS => Some("xlink"),
            XML_NS => Some("xml"),
            XMLNS_NS if self.name.local != "xmlns" => Some("xmlns"),
            _ => None,
        }
    }

    /// The name with its prefix, such as `xlink:href`.
    pub fn written_name(&self) -> Cow<'_, str> {
        match self.prefix() {
            Some(prefix) => Cow::Owned(format!("{prefix}:{}", self.name.local)),
            None => Cow::Borrowed(&self.name.local),
        }
    }

    /// Whether [`Self::written_name`] is `name`, in any ASCII case.
    pub fn is_called(&self, name: &str) -> bool {
        self.written_name().eq_ignore_ascii_case(name)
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
        name: String,
        public_id: String,
        system_id: String,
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
    },
}

#[derive(Debug, Clone)]
pub struct ElementData {
    pub name: QualName,
    pub attrs: Vec<Attribute>,
    pub shadow_root: Option<NodeId>,
    pub popover_open: bool,
    pub hovered: bool,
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
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowRootMode {
    Open,
    Closed,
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
