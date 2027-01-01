use super::{Allowed, NewScripts};
use crate::dom::node::*;
use crate::dom::{Dom, Name};
use html5ever::Attribute as H5Attribute;
use html5ever::QualName as H5QualName;
use html5ever::tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{LocalName, Namespace, local_name, ns};
use std::borrow::Cow;
use std::cell::{RefCell, UnsafeCell};

/// TreeSink implementation that builds a tree in a chromia DOM.
///
/// Uses `UnsafeCell` because html5ever's `TreeSink` trait takes `&self`
/// but tree building inherently requires mutation.
///
/// # Safety invariant
///
/// `DomTreeSink` is **not `Sync`**. It is owned by a single parsing
/// thread for the lifetime of the parse. html5ever calls `TreeSink`
/// methods serially from that thread — never concurrently, never
/// reentrantly — and the references handed out by `dom()` / `dom_mut()`
/// are never aliased across an html5ever callback boundary (each callback
/// grabs a fresh borrow, uses it, drops it before returning). So even
/// though we hand out `&mut` from `&self`, no two live references to the
/// inner data ever overlap.
///
/// `UnsafeCell` is *not* `Sync`, so the type system already prevents
/// cross-thread use. The remaining obligation is single-threaded
/// non-aliasing, which the parser driver guarantees.
pub struct DomTreeSink<'d> {
    dom: UnsafeCell<&'d mut Dom>,
    /// The node that the document goes below.
    root: NodeId,
    allowed: Allowed,
    /// The templates that became shadow roots, which are in no tree.
    used_templates: RefCell<Vec<NodeId>>,
}

impl<'d> DomTreeSink<'d> {
    pub fn new(dom: &'d mut Dom, root: NodeId, allowed: Allowed) -> Self {
        Self {
            dom: UnsafeCell::new(dom),
            root,
            allowed,
            used_templates: RefCell::default(),
        }
    }

    fn dom(&self) -> &Dom {
        // SAFETY: see `DomTreeSink` doc comment. Single-threaded
        // parser, no concurrent or reentrant access; the returned
        // reference is dropped before the next callback runs.
        unsafe { &*self.dom.get() }
    }

    // `mut_from_ref`: intentional. html5ever's `TreeSink` trait takes
    // `&self` on every callback, but tree construction must mutate the
    // DOM. We use `UnsafeCell` interior mutability; the parser is
    // single-threaded and non-reentrant (see the `DomTreeSink` doc
    // comment / SAFETY notes), so handing out a `&mut` from `&self`
    // here is sound by construction.
    #[allow(
        clippy::mut_from_ref,
        reason = "single-threaded non-reentrant parser; &mut-from-&self is sound (see DomTreeSink SAFETY)"
    )]
    fn dom_mut(&self) -> &mut Dom {
        // SAFETY: see `DomTreeSink` doc comment.
        unsafe { &mut *self.dom.get() }
    }
}

fn convert_qualname(name: H5QualName) -> QualName {
    let is_named = |text: &&str| !text.is_empty();
    QualName {
        ns: Some(&*name.ns)
            .filter(|ns| is_named(ns) && name.ns != ns!(html))
            .map(Name::from),
        prefix: name.prefix.as_deref().filter(is_named).map(Name::from),
        local: name.local.into(),
    }
}

/// The name that the parser knows an element by.
#[derive(Debug)]
pub struct ParserName {
    ns: Namespace,
    local: LocalName,
}

impl From<&QualName> for ParserName {
    fn from(name: &QualName) -> Self {
        Self {
            ns: name.ns.as_deref().map_or(ns!(html), Namespace::from),
            local: name.local.0.clone(),
        }
    }
}

impl ElemName for ParserName {
    fn ns(&self) -> &Namespace {
        &self.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.local
    }
}

fn convert_attrs(attrs: Vec<H5Attribute>) -> Vec<Attribute> {
    attrs
        .into_iter()
        .map(|a| Attribute {
            name: convert_qualname(a.name),
            value: a.value.to_string(),
        })
        .collect()
}

/// Add `text` to the node `id` if that holds text.
fn append_to_text(dom: &mut Dom, id: Option<NodeId>, text: &str) -> bool {
    match id.and_then(|id| dom.get_mut(id)).map(|n| &mut n.data) {
        Some(NodeData::Text(existing)) => {
            existing.push_str(text);
            true
        }
        _ => false,
    }
}

impl TreeSink for DomTreeSink<'_> {
    type Handle = NodeId;
    type Output = ();
    type ElemName<'a>
        = ParserName
    where
        Self: 'a;

    fn finish(self) {
        for &template in self.used_templates.borrow().iter() {
            self.dom_mut().remove(template);
        }
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> NodeId {
        self.root
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> ParserName {
        let element = self.dom().get(*target).and_then(|node| node.as_element());
        match element {
            Some(element) => ParserName::from(&element.name),
            // Such as the document.
            None => ParserName {
                ns: ns!(html),
                local: local_name!(""),
            },
        }
    }

    fn create_element(
        &self,
        name: H5QualName,
        attrs: Vec<H5Attribute>,
        flags: ElementFlags,
    ) -> NodeId {
        let dom = self.dom_mut();
        let id = dom.create_element(convert_qualname(name), convert_attrs(attrs));
        if flags.template {
            let content = dom.create_document_fragment();
            dom.set_template_content(id, content);
        }
        if let Some(el) = dom.get_mut(id).and_then(|n| n.as_element_mut()) {
            let may_run = match self.allowed.new_scripts {
                NewScripts::None => false,
                NewScripts::Html => el.name.is_html(),
                NewScripts::All => true,
            };
            el.script_started = el.is_script() && !may_run;
        }
        id
    }

    fn create_comment(&self, text: html5ever::tendril::StrTendril) -> NodeId {
        self.dom_mut().create_comment(text.to_string())
    }

    fn create_pi(
        &self,
        target: html5ever::tendril::StrTendril,
        data: html5ever::tendril::StrTendril,
    ) -> NodeId {
        self.dom_mut()
            .allocate_pi(target.to_string(), data.to_string())
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let dom = self.dom_mut();
        match child {
            NodeOrText::AppendNode(node_id) => {
                dom.append_child(*parent, node_id);
            }
            NodeOrText::AppendText(text) => {
                let last = dom.get(*parent).and_then(|n| n.last_child);
                if !append_to_text(dom, last, &text) {
                    let text_id = dom.create_text(text.to_string());
                    dom.append_child(*parent, text_id);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        let has_parent = self.dom().get(*element).and_then(|n| n.parent).is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        name: html5ever::tendril::StrTendril,
        public_id: html5ever::tendril::StrTendril,
        system_id: html5ever::tendril::StrTendril,
    ) {
        let dom = self.dom_mut();
        let doctype = dom.create_doctype(
            name.to_string(),
            public_id.to_string(),
            system_id.to_string(),
        );
        dom.append_child(self.root, doctype);
    }

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        let dom = self.dom();
        dom.template_content(*target).unwrap_or(*target)
    }

    fn allow_declarative_shadow_roots(&self, _intended_parent: &NodeId) -> bool {
        self.allowed.shadow_roots
    }

    /// Make the content of `template`, which is in no tree, the shadow tree of
    /// `host`. Returns whether the host can have one.
    fn attach_declarative_shadow(
        &self,
        host: &NodeId,
        template: &NodeId,
        attrs: &[H5Attribute],
    ) -> bool {
        let value = |name: &str| {
            let attr = attrs.iter().find(|a| &*a.name.local == name)?;
            Some(attr.value.to_ascii_lowercase())
        };
        let dom = self.dom_mut();
        let Some(mode) = value("shadowrootmode").and_then(|v| ShadowRootMode::parse(&v)) else {
            return false;
        };
        if !dom.can_be_host(*host) || dom.shadow_root_of(*host).is_some() {
            return false;
        }
        let options = ShadowOptions {
            delegates_focus: value("shadowrootdelegatesfocus").is_some(),
            manual_slots: value("shadowrootslotassignment").as_deref() == Some("manual"),
            clonable: value("shadowrootclonable").is_some(),
            serializable: value("shadowrootserializable").is_some(),
            declared: true,
        };
        let shadow = dom.create_shadow_root(*host, mode, options);
        dom.set_template_content(*template, shadow);
        self.used_templates.borrow_mut().push(*template);
        true
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn is_mathml_annotation_xml_integration_point(&self, target: &NodeId) -> bool {
        let element = self.dom().get(*target).and_then(|node| node.as_element());
        let encoding = element.and_then(|el| el.attribute("encoding"));
        encoding.is_some_and(|encoding| {
            ["text/html", "application/xhtml+xml"]
                .iter()
                .any(|html| html.eq_ignore_ascii_case(encoding))
        })
    }

    fn append_before_sibling(&self, sibling: &NodeId, child: NodeOrText<NodeId>) {
        let dom = self.dom_mut();
        let parent = match dom.get(*sibling).and_then(|n| n.parent) {
            Some(p) => p,
            None => return,
        };
        match child {
            NodeOrText::AppendNode(node_id) => {
                dom.insert_before(parent, node_id, *sibling);
            }
            NodeOrText::AppendText(text) => {
                let before = dom.get(*sibling).and_then(|n| n.prev_sibling);
                if !append_to_text(dom, before, &text) {
                    let text_id = dom.create_text(text.to_string());
                    dom.insert_before(parent, text_id, *sibling);
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<H5Attribute>) {
        let dom = self.dom_mut();
        if let Some(node) = dom.get_mut(*target)
            && let Some(elem) = node.as_element_mut()
        {
            for attr in convert_attrs(attrs) {
                if !elem.attrs.iter().any(|a| a.name == attr.name) {
                    elem.attrs.push(attr);
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        self.dom_mut().detach(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.dom_mut().reparent_children(*node, *new_parent);
    }
}
