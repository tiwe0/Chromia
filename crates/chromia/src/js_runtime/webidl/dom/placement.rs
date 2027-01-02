//! Where nodes may go
//! (<https://dom.spec.whatwg.org/#concept-node-ensure-pre-insertion-validity>).

use deno_core::v8;

use super::arena_ops::with_dom;
use super::names::{interface_of, node_name};
use super::wrapper::try_node_id;
use crate::dom::node::{Node, NodeData};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::{throw_dom_exception, throw_type_error};

/// What a script did, for the messages of exceptions.
#[derive(Clone, Copy)]
pub(crate) struct Call {
    action: Action,
    target: Target,
}

#[derive(Clone, Copy)]
enum Action {
    Method(&'static str),
    Setter(&'static str),
    /// `object[index] = value`.
    Item(u32),
}

/// The interface that has the method or the property.
#[derive(Clone, Copy)]
enum Target {
    Interface(&'static str),
    /// The one of this node.
    Node(u32),
}

/// A place among the children of a node.
#[derive(Clone, Copy)]
pub(crate) enum Spot {
    /// Before this child, or after the last one.
    Before(Option<u32>),
    InsteadOf(u32),
}

/// Why a node may not go to a place.
enum Refusal {
    NoParent,
    Cycle,
    NotAChild,
    /// This node, which may be in the fragment that was to go there.
    Kind(NodeId),
    /// What a document can hold only once, or only in this order.
    Document(&'static str),
}

impl Call {
    /// A method of `Node`.
    pub(crate) fn node(name: &'static str) -> Self {
        Self::method("Node", name)
    }

    /// A method that the node `id` has because of its own interface.
    pub(crate) fn on(id: u32, name: &'static str) -> Self {
        Self {
            action: Action::Method(name),
            target: Target::Node(id),
        }
    }

    pub(crate) fn method(interface: &'static str, name: &'static str) -> Self {
        Self {
            action: Action::Method(name),
            target: Target::Interface(interface),
        }
    }

    pub(crate) fn setter(interface: &'static str, property: &'static str) -> Self {
        Self {
            action: Action::Setter(property),
            target: Target::Interface(interface),
        }
    }

    /// `object[index] = value`.
    pub(crate) fn item(interface: &'static str, index: u32) -> Self {
        Self {
            action: Action::Item(index),
            target: Target::Interface(interface),
        }
    }

    fn message(self, scope: &v8::PinScope, reason: &str) -> String {
        let interface = match self.target {
            Target::Interface(name) => name,
            Target::Node(id) => interface_of(scope, id),
        };
        match self.action {
            Action::Method(name) => {
                format!("Failed to execute '{name}' on '{interface}': {reason}")
            }
            Action::Setter(name) => {
                format!("Failed to set the '{name}' property on '{interface}': {reason}")
            }
            Action::Item(index) => {
                format!("Failed to set an indexed property [{index}] on '{interface}': {reason}")
            }
        }
    }

    /// Throw a `DOMException` of the type `name`.
    pub(crate) fn throw(self, scope: &mut v8::PinScope, name: &str, reason: &str) {
        let message = self.message(scope, reason);
        throw_dom_exception(scope, &message, name);
    }

    pub(crate) fn throw_type_error(self, scope: &mut v8::PinScope, reason: &str) {
        let message = self.message(scope, reason);
        throw_type_error(scope, &message);
    }

    /// Whether a script passed `count` arguments. Throws if not.
    pub(crate) fn has_args(
        self,
        scope: &mut v8::PinScope,
        args: &v8::FunctionCallbackArguments,
        count: i32,
    ) -> bool {
        let given = args.length();
        if given < count {
            let plural = if count == 1 { "" } else { "s" };
            let reason = format!("{count} argument{plural} required, but only {given} present.");
            self.throw_type_error(scope, &reason);
        }
        given >= count
    }

    /// The node that is the argument `index`. Throws if it is none.
    pub(crate) fn node_arg(
        self,
        scope: &mut v8::PinScope,
        args: &v8::FunctionCallbackArguments,
        index: i32,
    ) -> Option<u32> {
        let id = try_node_id(scope, args.get(index));
        if id.is_none() {
            let reason = format!("parameter {} is not of type 'Node'.", index + 1);
            self.throw_type_error(scope, &reason);
        }
        id
    }

    /// The child that is the argument `index`, if it is not null. `Err` if it
    /// is no node, which throws.
    pub(crate) fn child_arg(
        self,
        scope: &mut v8::PinScope,
        args: &v8::FunctionCallbackArguments,
        index: i32,
    ) -> Result<Option<u32>, ()> {
        if args.get(index).is_null_or_undefined() {
            return Ok(None);
        }
        self.node_arg(scope, args, index).map(Some).ok_or(())
    }

    /// Whether `node`, or what is in it if it is a fragment, may go to `spot`
    /// in `parent`. Throws if not.
    pub(crate) fn allows(
        self,
        scope: &mut v8::PinScope,
        parent: u32,
        node: u32,
        spot: Spot,
    ) -> bool {
        let refusal = with_dom(scope, |dom| refusal(dom, parent, node, spot));
        let Some(refusal) = refusal.flatten() else {
            return true;
        };
        let (name, reason) = match refusal {
            Refusal::NotAChild => {
                let what = match spot {
                    Spot::Before(_) => "before which the new node is to be inserted",
                    Spot::InsteadOf(_) => "to be replaced",
                };
                let reason = format!("The node {what} is not a child of this node.");
                ("NotFoundError", reason)
            }
            Refusal::NoParent => ("HierarchyRequestError", NO_PARENT.to_string()),
            Refusal::Cycle => (
                "HierarchyRequestError",
                "The new child element contains the parent.".to_string(),
            ),
            Refusal::Document(reason) => ("HierarchyRequestError", reason.to_string()),
            Refusal::Kind(node) => {
                let [node, parent] =
                    [node.to_raw(), parent].map(|id| node_name(scope, id).unwrap_or_default());
                let reason = format!(
                    "Nodes of type '{node}' may not be inserted inside nodes of type '{parent}'."
                );
                ("HierarchyRequestError", reason)
            }
        };
        self.throw(scope, name, &reason);
        false
    }
}

/// What is wrong with methods of `Node` such as `appendChild()` on a text.
pub(super) const NO_PARENT: &str = "This node type does not support this method.";

fn refusal(dom: &Dom, parent: u32, node: u32, spot: Spot) -> Option<Refusal> {
    let parent = dom.get(NodeId::from_raw(parent))?;
    let node = dom.get(NodeId::from_raw(node))?;
    if !parent.can_have_children() {
        return Some(Refusal::NoParent);
    }
    let is_document = matches!(parent.data, NodeData::Document);
    if !is_document && dom.encloses(node.id, parent.id) {
        return Some(Refusal::Cycle);
    }
    if let Spot::Before(Some(child)) | Spot::InsteadOf(child) = spot {
        let child = dom.get(NodeId::from_raw(child));
        if child.and_then(|child| child.parent) != Some(parent.id) {
            return Some(Refusal::NotAChild);
        }
    }
    let fits = |node: &Node| match node.data {
        NodeData::DocumentType { .. } => is_document,
        NodeData::Text(_) => !is_document,
        NodeData::Document => false,
        _ => true,
    };
    if !is_document {
        return (!fits(node)).then_some(Refusal::Kind(node.id));
    }
    let new = match node.data {
        NodeData::DocumentFragment | NodeData::ShadowRoot { .. } => dom.children(node.id),
        _ => vec![node.id],
    };
    let new: Vec<_> = new.into_iter().filter_map(|id| dom.get(id)).collect();
    match new.iter().find(|node| !fits(node)) {
        Some(node) => Some(Refusal::Kind(node.id)),
        None => document_refusal(dom, parent.id, &new, spot).map(Refusal::Document),
    }
}

/// A document holds at most one doctype and one element, in this order.
fn document_refusal(
    dom: &Dom,
    document: NodeId,
    new: &[&Node],
    spot: Spot,
) -> Option<&'static str> {
    let is_doctype = |node: &Node| matches!(node.data, NodeData::DocumentType { .. });
    let new_elements = new.iter().filter(|node| node.is_element()).count();
    let new_doctypes = new.iter().filter(|node| is_doctype(node)).count();
    let (at, goes) = match spot {
        Spot::Before(next) => (next, None),
        Spot::InsteadOf(old) => (Some(old), Some(NodeId::from_raw(old))),
    };
    let children = dom.children(document);
    let at = at.map(NodeId::from_raw);
    let spot = children.iter().position(|id| Some(*id) == at);
    let (before, after) = children.split_at(spot.unwrap_or(children.len()));
    let count = |ids: &[NodeId], is_it: &dyn Fn(&Node) -> bool| {
        let ids = ids.iter().filter(|id| Some(**id) != goes);
        ids.filter(|id| dom.get(**id).is_some_and(is_it)).count()
    };
    let doctypes = [before, after].map(|ids| count(ids, &is_doctype));
    let elements = [before, after].map(|ids| count(ids, &Node::is_element));
    if new_elements > 0 && doctypes[1] > 0 {
        Some("Can't insert an element before a doctype.")
    } else if new_doctypes > 0 && elements[0] > 0 {
        Some("Can't insert a doctype after the root element.")
    } else if new_elements > 0 && new_elements + elements[0] + elements[1] > 1 {
        Some("Only one element on document allowed.")
    } else if new_doctypes > 0 && new_doctypes + doctypes[0] + doctypes[1] > 1 {
        Some("Only one doctype on document allowed.")
    } else {
        None
    }
}
