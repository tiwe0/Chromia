//! The methods of the mixins `ParentNode` and `ChildNode` that change a tree:
//! `append()`, `before()`, `replaceWith()` and the like. Elements, documents,
//! fragments, texts, comments and doctypes share them.

use std::collections::HashSet;

use deno_core::v8;

use super::arena_ops::{with_dom, with_dom_mut};
use super::custom_elements::lifecycle::notify_moved;
use super::node_mutations::{
    self, Moving, Place, insert, next_of, parent_of, replace, replace_all,
};
use super::placement::{Call, Spot};
use super::wrapper::try_node_id;
use crate::dom::NodeId;
use crate::dom::node::NodeData;
use crate::js_runtime::webidl::builder::to_rust_string;

/// The nodes and strings that a script passed, as one node: a fragment unless
/// it is exactly one (<https://dom.spec.whatwg.org/#converting-nodes-into-a-node>).
fn node_of_args(
    scope: &mut v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    call: Call,
) -> Option<u32> {
    let mut nodes = Vec::with_capacity(args.length() as usize);
    for index in 0..args.length() {
        let value = args.get(index);
        nodes.push(match try_node_id(scope, value) {
            Some(id) => id,
            None => {
                let text = to_rust_string(scope, value)?;
                with_dom_mut(scope, |dom| dom.create_text(text).to_raw())?
            }
        });
    }
    if let [node] = nodes[..] {
        return Some(node);
    }
    let fragment = with_dom_mut(scope, |dom| dom.create_document_fragment().to_raw())?;
    for node in nodes {
        if !insert(scope, fragment, node, None, call) {
            return None;
        }
    }
    Some(fragment)
}

/// The next sibling of `id` in one direction that the script did not pass too.
fn sibling_that_stays(
    scope: &v8::PinScope,
    args: &v8::FunctionCallbackArguments,
    id: u32,
    step: impl Fn(Place) -> Option<u32>,
) -> Option<u32> {
    let passed = (0..args.length()).filter_map(|index| try_node_id(scope, args.get(index)));
    let passed: HashSet<u32> = passed.collect();
    with_dom(scope, |dom| {
        let sibling = |id: &u32| step(Place::of(dom, *id)?);
        std::iter::successors(sibling(&id), sibling).find(|id| !passed.contains(id))
    })?
}

fn first_child(scope: &v8::PinScope, parent: u32) -> Option<u32> {
    let first = with_dom(scope, |dom| dom.get(NodeId::from_raw(parent))?.first_child);
    first.flatten().map(NodeId::to_raw)
}

// ---------------------------------------------------------------------------
// ParentNode
// ---------------------------------------------------------------------------

pub(super) fn append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::on(this, "append");
    if let Some(node) = node_of_args(scope, &args, call) {
        insert(scope, this, node, None, call);
    }
}

pub(super) fn prepend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::on(this, "prepend");
    if let Some(node) = node_of_args(scope, &args, call) {
        let first = first_child(scope, this);
        insert(scope, this, node, first, call);
    }
}

pub(super) fn replace_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::on(this, "replaceChildren");
    if let Some(node) = node_of_args(scope, &args, call) {
        replace_all(scope, this, node, call);
    }
}

/// Move a node inside its tree without taking it out: frames keep their
/// document (<https://dom.spec.whatwg.org/#dom-parentnode-movebefore>).
pub(super) fn move_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let call = Call::on(this, "moveBefore");
    if !call.has_args(scope, &args, 2) {
        return;
    }
    let Some(node) = call.node_arg(scope, &args, 0) else {
        return;
    };
    let Ok(next) = call.child_arg(scope, &args, 1) else {
        return;
    };
    let can_move = with_dom(scope, |dom| {
        let can_move = |data: &NodeData| {
            !matches!(
                data,
                NodeData::Document
                    | NodeData::DocumentType { .. }
                    | NodeData::DocumentFragment
                    | NodeData::ShadowRoot { .. }
            )
        };
        let root = |id| dom.shadow_including_root(NodeId::from_raw(id));
        let data = dom.get(NodeId::from_raw(node)).map(|node| &node.data);
        data.is_some_and(can_move) && root(node) == root(this)
    });
    if can_move != Some(true) {
        let reason = "State-preserving atomic move cannot be performed on nodes participating in an invalid hierarchy.";
        call.throw(scope, "HierarchyRequestError", reason);
        return;
    }
    if !call.allows(scope, this, node, Spot::Before(next)) || next == Some(node) {
        return;
    }
    let moving = Moving::start(scope, node);
    if let Some(place) = with_dom(scope, |dom| Place::before(dom, this, next))
        && moving.arrive(scope, place, &[])
    {
        notify_moved(scope, node);
    }
}

// ---------------------------------------------------------------------------
// ChildNode
// ---------------------------------------------------------------------------

pub(super) fn before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(parent) = parent_of(scope, this) else {
        return;
    };
    let previous = sibling_that_stays(scope, &args, this, |place| place.previous);
    let call = Call::on(this, "before");
    if let Some(node) = node_of_args(scope, &args, call) {
        let next = match previous {
            Some(previous) => next_of(scope, previous),
            None => first_child(scope, parent),
        };
        insert(scope, parent, node, next, call);
    }
}

pub(super) fn after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(parent) = parent_of(scope, this) else {
        return;
    };
    let next = sibling_that_stays(scope, &args, this, |place| place.next);
    let call = Call::on(this, "after");
    if let Some(node) = node_of_args(scope, &args, call) {
        insert(scope, parent, node, next, call);
    }
}

pub(super) fn replace_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(this) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(parent) = parent_of(scope, this) else {
        return;
    };
    let next = sibling_that_stays(scope, &args, this, |place| place.next);
    let call = Call::on(this, "replaceWith");
    let Some(node) = node_of_args(scope, &args, call) else {
        return;
    };
    if parent_of(scope, this) == Some(parent) {
        replace(scope, parent, this, node, call);
    } else {
        insert(scope, parent, node, next, call);
    }
}

pub(super) fn remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(this) = try_node_id(scope, args.this().into()) {
        node_mutations::remove(scope, this);
    }
}
