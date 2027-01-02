//! How long the JavaScript object of a node lives.
//!
//! Scripts hang things on elements: properties, the fields of a custom
//! element, entries in a `WeakMap`. All of that belongs to the node, so its
//! object has to stay for as long as anybody can get at the node: through the
//! document it is in, or through any other node of its tree.
//!
//! V8 knows nothing about the tree. So new objects are held, and
//! [`before_full_gc`] sorts them right before every collection that could free
//! them:
//!
//! - Nodes of the document of the page stay held.
//! - All others are let go. The objects of one tree refer to each other
//!   through [`PRIV_TREE`], so that V8 keeps all of them or none.
//!
//! Nothing has to be done when a script moves nodes around.

use super::wrapper::DomWrapperCache;
use crate::dom::Dom;
use crate::dom::node::NodeId;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{delete_private, set_private};
use crate::layout::fast_hash::FastMap;
use deno_core::{JsRuntime, v8};
use std::collections::HashMap;

/// Holds the list of all objects in the same tree, for trees that are not part
/// of the page.
const PRIV_TREE: &str = "__bo_tree__";

/// The object of a node.
pub(super) enum NodeObject {
    /// Stays, whether or not a script refers to it.
    Held(v8::Global<v8::Object>),
    /// Stays while a script refers to it, or to another node of its tree.
    Loose(v8::Weak<v8::Object>),
}

impl NodeObject {
    pub(super) fn local<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
    ) -> Option<v8::Local<'s, v8::Object>> {
        match self {
            Self::Held(object) => Some(v8::Local::new(scope, object)),
            Self::Loose(object) => object.to_local(scope),
        }
    }

    fn hold(&mut self, isolate: &mut v8::Isolate) {
        if let Self::Loose(object) = self
            && let Some(object) = object.to_global(isolate)
        {
            *self = Self::Held(object);
        }
    }

    fn let_go(&mut self, isolate: &mut v8::Isolate) {
        if let Self::Held(object) = self {
            *self = Self::Loose(v8::Weak::new(isolate, &*object));
        }
    }
}

/// Trees outside of the page with more than one object, by the node at the
/// top, as the last collection found them.
pub(super) type Trees = HashMap<u32, Vec<u32>>;

/// Have `isolate` call [`before_full_gc`].
pub(super) fn watch(isolate: &mut v8::Isolate) {
    let full = v8::GCType::kGCTypeMarkSweepCompact;
    isolate.add_gc_prologue_callback(before_full_gc, std::ptr::null_mut(), full);
}

unsafe extern "C" fn before_full_gc(
    isolate: v8::UnsafeRawIsolatePtr,
    _: v8::GCType,
    _: v8::GCCallbackFlags,
    _: *mut std::ffi::c_void,
) {
    // SAFETY: V8 calls this on the thread of the isolate, with a pointer that
    // is valid for the whole call.
    let mut isolate = unsafe { v8::Isolate::from_raw_isolate_ptr(isolate) };
    let Some(cache) = isolate.get_slot_mut::<DomWrapperCache>() else {
        return;
    };
    let mut cache = std::mem::take(cache);
    if let Some(realm) = cache.realm.clone() {
        v8::scope_with_context!(let scope, &mut isolate, &realm);
        renew(&mut cache, scope);
    }
    if let Some(slot) = isolate.get_slot_mut::<DomWrapperCache>() {
        *slot = cache;
    }
}

fn renew(cache: &mut DomWrapperCache, scope: &mut v8::PinScope) {
    let op_state = JsRuntime::op_state_from(scope);
    let op_state = op_state.try_borrow().ok();
    let dom = op_state
        .as_ref()
        .and_then(|state| state.try_borrow::<DomState>())
        .map(|state| &state.dom);
    let trees = match dom {
        Some(dom) => sort(cache, dom, scope),
        // Rust code is changing the page at this moment. Lose nothing now, and
        // let go of the rest next time.
        None => {
            cache.objects.values_mut().for_each(|o| o.hold(scope));
            Trees::new()
        }
    };
    tie(cache, trees, scope);
}

/// Hold the objects of the page and let go of all others. Returns the trees of
/// those.
fn sort(cache: &mut DomWrapperCache, dom: &Dom, isolate: &mut v8::Isolate) -> Trees {
    let mut tops = Tops::new(dom);
    let mut trees = Trees::new();
    cache.objects.retain(|&node, object| {
        if matches!(object, NodeObject::Loose(object) if object.is_empty()) {
            return false;
        }
        let top = tops.of(NodeId::from_raw(node));
        if top == NodeId::DOCUMENT {
            object.hold(isolate);
        } else {
            object.let_go(isolate);
            trees.entry(top.to_raw()).or_default().push(node);
        }
        true
    });
    trees.retain(|_, nodes| nodes.len() > 1);
    trees.values_mut().for_each(|nodes| nodes.sort_unstable());
    trees
}

/// Make the objects of each tree refer to each other, and to no others.
fn tie(cache: &mut DomWrapperCache, trees: Trees, scope: &mut v8::PinScope) {
    let old = std::mem::replace(&mut cache.trees, trees);
    let changed = |now: &Trees, top: &u32, nodes: &Vec<u32>| now.get(top) != Some(nodes);
    for (_, nodes) in old
        .iter()
        .filter(|(top, nodes)| changed(&cache.trees, top, nodes))
    {
        for node in nodes {
            if let Some(object) = cache.objects.get(node).and_then(|o| o.local(scope)) {
                delete_private(scope, object, PRIV_TREE);
            }
        }
    }
    for (_, nodes) in cache
        .trees
        .iter()
        .filter(|(top, nodes)| changed(&old, top, nodes))
    {
        let objects = nodes
            .iter()
            .filter_map(|node| cache.objects.get(node)?.local(scope));
        let objects: Vec<v8::Local<v8::Object>> = objects.collect();
        let members: Vec<v8::Local<v8::Value>> = objects.iter().map(|&o| o.into()).collect();
        let list = v8::Array::new_with_elements(scope, &members);
        for object in objects {
            set_private(scope, object, PRIV_TREE, list.into());
        }
    }
}

/// Finds the topmost node above a node, through the hosts of shadow roots and
/// the `<template>`s around their contents.
struct Tops<'a> {
    dom: &'a Dom,
    known: FastMap<NodeId, NodeId>,
}

impl<'a> Tops<'a> {
    fn new(dom: &'a Dom) -> Self {
        Self {
            dom,
            known: FastMap::default(),
        }
    }

    fn above(&self, id: NodeId) -> Option<NodeId> {
        let parent = self.dom.get(id)?.parent;
        parent
            .or_else(|| self.dom.host_of(id))
            .or_else(|| self.dom.template_of(id))
    }

    fn of(&mut self, node: NodeId) -> NodeId {
        let mut path = vec![node];
        let top = loop {
            let last = path[path.len() - 1];
            if let Some(&top) = self.known.get(&last) {
                break top;
            }
            match self.above(last) {
                Some(above) => path.push(above),
                None => break last,
            }
        };
        self.known.extend(path.into_iter().map(|id| (id, top)));
        top
    }
}
