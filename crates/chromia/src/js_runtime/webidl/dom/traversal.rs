//! `TreeWalker` and `NodeIterator` (<https://dom.spec.whatwg.org/#traversal>).
//! They walk from the node that they have come to, and the filter of a script
//! may change the tree at each step.

use super::arena_ops::{node_type, with_dom, with_dom_mut};
use super::document::require_doc_id;
use super::wrapper::{try_node_id, wrap_node};
use crate::dom::NodeId;
use crate::dom::cursors::Cursor;
use crate::dom::node::Node;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, set_private, throw_dom_exception, throw_type_error, try_get_prop,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::Cell;
use std::rc::Rc;

/// The objects that the script gave, so that they live as long as the walk.
const PRIV_ROOT: &str = "__bo_walk_root__";
const PRIV_FILTER: &str = "__bo_walk_filter__";
const PRIV_CURRENT: &str = "__bo_walk_current__";

/// What a filter says of a node. It can also say any other number.
const ACCEPT: u16 = 1;
const REJECT: u16 = 2;
const SKIP: u16 = 3;

/// The state of both.
struct Walk {
    root: u32,
    /// The kinds of nodes that the script wants, one bit for each.
    shown: u32,
    /// Whether its filter runs.
    is_filtering: Cell<bool>,
    /// The place of a `NodeIterator`.
    cursor: Option<Rc<Cursor>>,
}

/// A script threw an exception, which goes to the caller of the method.
struct Thrown;

type Found = Result<Option<u32>, Thrown>;

/// A call of a method.
struct Call<'s> {
    walk: Rc<Walk>,
    filter: Option<v8::Local<'s, v8::Object>>,
    /// Begins the messages of exceptions.
    name: String,
}

impl<'s> Call<'s> {
    fn of(
        scope: &mut v8::PinScope<'s, '_>,
        this: v8::Local<'s, v8::Object>,
        interface: InterfaceId,
        method: &str,
    ) -> Option<Self> {
        let filter = get_private(scope, this, PRIV_FILTER);
        Some(Self {
            walk: WebIdlStore::with_state(scope, this.into(), interface, Rc::clone)?,
            filter: filter.and_then(|filter| v8::Local::<v8::Object>::try_from(filter).ok()),
            name: format!("Failed to execute '{method}' on '{}'", interface.name()),
        })
    }

    /// What the script thinks of `node`
    /// (<https://dom.spec.whatwg.org/#concept-node-filter>).
    fn filter(&self, scope: &mut v8::PinScope, node: u32) -> Result<u16, Thrown> {
        if self.walk.is_filtering.get() {
            let message = format!("{}: Filter function can't be recursive", self.name);
            throw_dom_exception(scope, &message, "InvalidStateError");
            return Err(Thrown);
        }
        let kind = with_dom(scope, |dom| node_type(dom, node)).unwrap_or(0);
        if kind == 0 || self.walk.shown & (1 << (kind - 1)) == 0 {
            return Ok(SKIP);
        }
        let Some(filter) = self.filter else {
            return Ok(ACCEPT);
        };
        self.walk.is_filtering.set(true);
        let answer = self.ask(scope, filter, node);
        self.walk.is_filtering.set(false);
        answer
    }

    fn ask(
        &self,
        scope: &mut v8::PinScope,
        filter: v8::Local<v8::Object>,
        node: u32,
    ) -> Result<u16, Thrown> {
        let node = wrap_node(scope, node).ok_or(Thrown)?;
        let answer = if let Ok(filter) = v8::Local::<v8::Function>::try_from(filter) {
            let this = v8::undefined(scope).into();
            filter.call(scope, this, &[node.into()])
        } else {
            let method = try_get_prop(scope, filter, "acceptNode").map_err(|()| Thrown)?;
            let Ok(method) = v8::Local::<v8::Function>::try_from(method) else {
                let message = format!(
                    "{}: Failed to execute 'acceptNode' on 'NodeFilter': The provided callback is not callable.",
                    self.name
                );
                throw_type_error(scope, &message);
                return Err(Thrown);
            };
            method.call(scope, filter.into(), &[node.into()])
        };
        let answer = answer.and_then(|answer| answer.uint32_value(scope));
        answer.map(|answer| answer as u16).ok_or(Thrown)
    }
}

// ---------------------------------------------------------------------------
// The steps of a `TreeWalker`
// ---------------------------------------------------------------------------

type Link = fn(&Node) -> Option<NodeId>;

/// One of the two directions in which the children of a node can be read.
#[derive(Clone, Copy)]
struct Order {
    first: Link,
    next: Link,
}

const FORWARD: Order = Order {
    first: |node| node.first_child,
    next: |node| node.next_sibling,
};
const BACKWARD: Order = Order {
    first: |node| node.last_child,
    next: |node| node.prev_sibling,
};
const PARENT: Link = |node| node.parent;

fn follow(scope: &v8::PinScope, node: u32, link: Link) -> Option<u32> {
    let to = with_dom(scope, |dom| link(dom.get(NodeId::from_raw(node))?));
    to.flatten().map(NodeId::to_raw)
}

/// `parentNode()`
fn parent(scope: &mut v8::PinScope, call: &Call, from: u32) -> Found {
    let mut node = from;
    while node != call.walk.root
        && let Some(parent) = follow(scope, node, PARENT)
    {
        node = parent;
        if call.filter(scope, node)? == ACCEPT {
            return Ok(Some(node));
        }
    }
    Ok(None)
}

/// `firstChild()` and `lastChild()`
fn child(scope: &mut v8::PinScope, call: &Call, from: u32, order: Order) -> Found {
    let mut next = follow(scope, from, order.first);
    while let Some(node) = next {
        let answer = call.filter(scope, node)?;
        if answer == ACCEPT {
            return Ok(Some(node));
        }
        next = follow(scope, node, order.first).filter(|_| answer == SKIP);
        let mut above = Some(node);
        while next.is_none()
            && let Some(node) = above
        {
            next = follow(scope, node, order.next);
            let is_end = |parent: &u32| *parent == call.walk.root || *parent == from;
            above = follow(scope, node, PARENT).filter(|parent| !is_end(parent));
        }
    }
    Ok(None)
}

/// `nextSibling()` and `previousSibling()`
fn sibling(scope: &mut v8::PinScope, call: &Call, from: u32, order: Order) -> Found {
    let mut node = from;
    while node != call.walk.root {
        let mut next = follow(scope, node, order.next);
        while let Some(sibling) = next {
            node = sibling;
            let answer = call.filter(scope, node)?;
            if answer == ACCEPT {
                return Ok(Some(node));
            }
            next = follow(scope, node, order.first)
                .filter(|_| answer != REJECT)
                .or_else(|| follow(scope, node, order.next));
        }
        match follow(scope, node, PARENT) {
            Some(parent) if parent != call.walk.root => node = parent,
            _ => break,
        }
        if call.filter(scope, node)? == ACCEPT {
            break;
        }
    }
    Ok(None)
}

/// `previousNode()`
fn previous(scope: &mut v8::PinScope, call: &Call, from: u32) -> Found {
    let mut node = from;
    while node != call.walk.root {
        while let Some(sibling) = follow(scope, node, BACKWARD.next) {
            node = sibling;
            let mut answer = call.filter(scope, node)?;
            while answer != REJECT
                && let Some(last) = follow(scope, node, BACKWARD.first)
            {
                node = last;
                answer = call.filter(scope, node)?;
            }
            if answer == ACCEPT {
                return Ok(Some(node));
            }
        }
        if node == call.walk.root {
            break;
        }
        let Some(parent) = follow(scope, node, PARENT) else {
            break;
        };
        node = parent;
        if call.filter(scope, node)? == ACCEPT {
            return Ok(Some(node));
        }
    }
    Ok(None)
}

/// `nextNode()`
fn next(scope: &mut v8::PinScope, call: &Call, from: u32) -> Found {
    let mut node = from;
    let mut answer = ACCEPT;
    loop {
        let child = follow(scope, node, FORWARD.first).filter(|_| answer != REJECT);
        let next = child.or_else(|| {
            let root = NodeId::from_raw(call.walk.root);
            let next = with_dom(scope, |dom| {
                dom.node_after_tree(NodeId::from_raw(node), root)
            });
            next.flatten().map(NodeId::to_raw)
        });
        let Some(next) = next else {
            return Ok(None);
        };
        node = next;
        answer = call.filter(scope, node)?;
        if answer == ACCEPT {
            return Ok(Some(node));
        }
    }
}

/// Call `step` from the current node of a `TreeWalker`, which goes to the node
/// that it finds.
fn walk<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    method: &str,
    step: impl FnOnce(&mut v8::PinScope, &Call, u32) -> Found,
) {
    let this = args.this();
    let Some(call) = Call::of(scope, this, InterfaceId::TreeWalker, method) else {
        return;
    };
    let current = get_private(scope, this, PRIV_CURRENT);
    let current = current.and_then(|node| try_node_id(scope, node));
    match step(scope, &call, current.unwrap_or(call.walk.root)) {
        Ok(Some(node)) => {
            if let Some(node) = wrap_node(scope, node) {
                set_private(scope, this, PRIV_CURRENT, node.into());
                rv.set(node.into());
            }
        }
        Ok(None) => rv.set_null(),
        Err(Thrown) => {}
    }
}

macro_rules! walker_methods {
    ($($callback:ident = $method:literal: $step:expr;)*) => {$(
        fn $callback<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            rv: v8::ReturnValue,
        ) {
            walk(scope, &args, rv, $method, $step);
        }
    )*};
}

walker_methods! {
    walker_parent_node = "parentNode": parent;
    walker_first_child = "firstChild": |scope, call, from| child(scope, call, from, FORWARD);
    walker_last_child = "lastChild": |scope, call, from| child(scope, call, from, BACKWARD);
    walker_next_sibling = "nextSibling": |scope, call, from| sibling(scope, call, from, FORWARD);
    walker_previous_sibling = "previousSibling": |scope, call, from| sibling(scope, call, from, BACKWARD);
    walker_previous_node = "previousNode": previous;
    walker_next_node = "nextNode": next;
}

fn walker_current_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(node) = get_private(scope, args.this(), PRIV_CURRENT) {
        rv.set(node);
    }
}

fn walker_set_current_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.get(0)).is_none() {
        throw_type_error(
            scope,
            "Failed to set the 'currentNode' property on 'TreeWalker': Failed to convert value to 'Node'.",
        );
        return;
    }
    set_private(scope, args.this(), PRIV_CURRENT, args.get(0));
}

// ---------------------------------------------------------------------------
// The steps of a `NodeIterator`
// ---------------------------------------------------------------------------

fn iterate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    method: &str,
    forward: bool,
) {
    let Some(call) = Call::of(scope, args.this(), InterfaceId::NodeIterator, method) else {
        return;
    };
    let Some(cursor) = &call.walk.cursor else {
        return;
    };
    rv.set_null();
    cursor.begin();
    while let Some(node) = with_dom(scope, |dom| cursor.step(dom, forward)).flatten() {
        match call.filter(scope, node.to_raw()) {
            Ok(ACCEPT) => {
                cursor.accept();
                if let Some(node) = wrap_node(scope, node.to_raw()) {
                    rv.set(node.into());
                }
                return;
            }
            Ok(_) => {}
            Err(Thrown) => return,
        }
    }
}

fn iterator_next_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iterate(scope, &args, rv, "nextNode", true);
}

fn iterator_previous_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    iterate(scope, &args, rv, "previousNode", false);
}

fn iterator_reference_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this().into();
    let node = with_walk(scope, this, |walk| {
        Some(walk.cursor.as_ref()?.reference().node.to_raw())
    });
    if let Some(node) = node.flatten().and_then(|node| wrap_node(scope, node)) {
        rv.set(node.into());
    }
}

fn iterator_pointer_before_reference_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let is_before = with_walk(scope, args.this().into(), |walk| {
        Some(walk.cursor.as_ref()?.reference().is_before)
    });
    rv.set_bool(is_before.flatten().unwrap_or(false));
}

/// Does nothing, for old pages (<https://dom.spec.whatwg.org/#dom-nodeiterator-detach>).
fn iterator_detach<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
}

// ---------------------------------------------------------------------------
// What both have
// ---------------------------------------------------------------------------

fn with_walk<R>(
    scope: &v8::PinScope,
    this: v8::Local<v8::Value>,
    read: impl FnOnce(&Walk) -> R,
) -> Option<R> {
    let (interface, _) = WebIdlStore::unwrap_handle(scope, this, InterfaceId::TreeWalker)
        .or_else(|| WebIdlStore::unwrap_handle(scope, this, InterfaceId::NodeIterator))?;
    WebIdlStore::with_state(scope, this, interface, |walk: &Rc<Walk>| read(walk))
}

fn root<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(root) = get_private(scope, args.this(), PRIV_ROOT) {
        rv.set(root);
    }
}

fn what_to_show<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let shown = with_walk(scope, args.this().into(), |walk| walk.shown);
    rv.set_uint32(shown.unwrap_or(0));
}

fn filter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_FILTER) {
        Some(filter) if filter.is_object() => rv.set(filter),
        _ => rv.set_null(),
    }
}

/// `document.createTreeWalker()` and `document.createNodeIterator()`
fn create<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    method: &str,
    interface: InterfaceId,
) {
    if require_doc_id(scope, args.this()).is_none() {
        return;
    }
    let refuse = |scope: &mut v8::PinScope, reason: &str| {
        let message = format!("Failed to execute '{method}' on 'Document': {reason}");
        throw_type_error(scope, &message);
    };
    if args.length() < 1 {
        refuse(scope, "1 argument required, but only 0 present.");
        return;
    }
    let Some(root) = try_node_id(scope, args.get(0)) else {
        refuse(scope, "parameter 1 is not of type 'Node'.");
        return;
    };
    let shown = match args.get(1) {
        shown if shown.is_undefined() => Some(u32::MAX),
        shown => shown.uint32_value(scope),
    };
    let Some(shown) = shown else {
        return;
    };
    let filter = args.get(2);
    if !filter.is_null_or_undefined() && !filter.is_object() {
        refuse(scope, "parameter 3 is not of type 'Object'.");
        return;
    }
    let cursor = (interface == InterfaceId::NodeIterator)
        .then(|| with_dom_mut(scope, |dom| dom.cursor(NodeId::from_raw(root))));
    let walk = Rc::new(Walk {
        root,
        shown,
        is_filtering: Cell::new(false),
        cursor: cursor.flatten(),
    });
    if let Some(made) = WebIdlStore::new_instance(scope, interface, walk) {
        set_private(scope, made, PRIV_ROOT, args.get(0));
        if filter.is_object() {
            set_private(scope, made, PRIV_FILTER, filter);
        }
        if interface == InterfaceId::TreeWalker {
            set_private(scope, made, PRIV_CURRENT, args.get(0));
        }
        rv.set(made.into());
    }
}

pub(super) fn create_tree_walker<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    create(
        scope,
        &args,
        rv,
        "createTreeWalker",
        InterfaceId::TreeWalker,
    );
}

pub(super) fn create_node_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    create(
        scope,
        &args,
        rv,
        "createNodeIterator",
        InterfaceId::NodeIterator,
    );
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::TreeWalker)
        .getter("root", root)
        .getter("whatToShow", what_to_show)
        .getter("filter", filter)
        .getter_setter("currentNode", walker_current_node, walker_set_current_node)
        .method("firstChild", walker_first_child, 0)
        .method("lastChild", walker_last_child, 0)
        .method("nextNode", walker_next_node, 0)
        .method("nextSibling", walker_next_sibling, 0)
        .method("parentNode", walker_parent_node, 0)
        .method("previousNode", walker_previous_node, 0)
        .method("previousSibling", walker_previous_sibling, 0)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NodeIterator)
        .getter("root", root)
        .getter("referenceNode", iterator_reference_node)
        .getter(
            "pointerBeforeReferenceNode",
            iterator_pointer_before_reference_node,
        )
        .getter("whatToShow", what_to_show)
        .getter("filter", filter)
        .method("detach", iterator_detach, 0)
        .method("nextNode", iterator_next_node, 0)
        .method("previousNode", iterator_previous_node, 0)
        .finish();
}
