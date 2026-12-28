//! Native V8 implementation of WHATWG DOM §4.9 `Attr` (`[Exposed=Window]`).
//!
//! `Attr` inherits `Node` (`Object.getPrototypeOf(Attr) === Node`).
//! Owned `Attr` objects live-sync `.value` with their owning `Element`'s
//! attribute in `DomState` (firing direct Rust `MutationObserver` `"attributes"`
//! records and custom-element `attributeChangedCallback`), while detached
//! `Attr`s (from `document.createAttribute` or after `removeAttributeNode`)
//! store their value locally in `AttrState`.
//!
//! **GC safety**: `ownerElement` lives in `v8::Private` (`PRIV_ATTR_OWNER_EL`)
//! on the `Attr` wrapper — zero `v8::Global` cycles.

use std::cell::RefCell;
use std::rc::Rc;

use deno_core::v8;

use super::arena_ops::{get_attr, get_attr_ns, with_dom};
use super::element_attrs::{set_attribute_internal, set_attribute_ns_internal};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, set_private, throw_type_error, to_rust_string, v8_str,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_ATTR_OWNER_EL: &str = "__bo_attr_owner_el__";

/// Backing state stored in `WebIdlStore` for `Attr` instances.
#[derive(Debug, Clone)]
pub(crate) struct AttrState {
    pub owner_node_id: Option<u32>,
    pub name: String,
    pub local_name: String,
    pub namespace: Option<String>,
    pub prefix: Option<String>,
    pub detached_value: String,
}

/// Clone the `Rc<RefCell<AttrState>>` if `val` is a native `Attr`.
pub(crate) fn clone_attr_state(
    scope: &v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Rc<RefCell<AttrState>>> {
    WebIdlStore::clone_rc::<AttrState>(scope, val, InterfaceId::Attr)
}

/// Returns `true` iff `val` is a native `Attr` instance.
pub(crate) fn is_attr(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> bool {
    WebIdlStore::is_instance(scope, val, InterfaceId::Attr)
}

/// Return `attr.name` (used by `Node.prototype.nodeName` on `Attr`).
pub(crate) fn attr_node_name(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    let rc = clone_attr_state(scope, val)?;
    let name = rc.borrow().name.clone();
    Some(name)
}

/// Read the current value of an `Attr` (live from `DomState` if owned, else
/// from `detached_value`). Used by `Attr.prototype.value` and
/// `Node.prototype.{nodeValue, textContent}`.
pub(crate) fn read_attr_value(scope: &v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    let rc = clone_attr_state(scope, val)?;
    let (owner_id, local_name, ns, fallback) = {
        let st = rc.borrow();
        (
            st.owner_node_id,
            st.local_name.clone(),
            st.namespace.clone(),
            st.detached_value.clone(),
        )
    };
    if let Some(nid) = owner_id {
        let live = with_dom(scope, |dom| match ns.as_deref() {
            Some(uri) => get_attr_ns(dom, nid, Some(uri), &local_name),
            None => get_attr(dom, nid, &local_name),
        })
        .flatten();
        if let Some(v) = live {
            return Some(v);
        }
    }
    Some(fallback)
}

/// Write a new string value to an `Attr` (live-syncing into `DomState` + MO +
/// custom elements when owned, or updating `detached_value` when detached).
pub(crate) fn write_attr_value(
    scope: &mut v8::PinScope,
    attr_obj: v8::Local<v8::Object>,
    new_value: String,
) {
    let Some(rc) = clone_attr_state(scope, attr_obj.into()) else {
        return;
    };
    let (owner_id, local_name, ns) = {
        let mut st = rc.borrow_mut();
        st.detached_value = new_value.clone();
        (
            st.owner_node_id,
            st.local_name.clone(),
            st.namespace.clone(),
        )
    };
    if let Some(nid) = owner_id {
        if let Some(owner_val) = get_private(scope, attr_obj, PRIV_ATTR_OWNER_EL) {
            if let Ok(owner_el) = v8::Local::<v8::Object>::try_from(owner_val) {
                match ns.as_deref() {
                    Some(uri) => {
                        set_attribute_ns_internal(
                            scope,
                            owner_el,
                            nid,
                            Some(uri),
                            &local_name,
                            new_value,
                        );
                    }
                    None => {
                        set_attribute_internal(scope, owner_el, nid, &local_name, new_value);
                    }
                }
            }
        }
    }
}

/// Construct a detached native `Attr` (used by `Document.createAttribute` /
/// `createAttributeNS`).
pub(crate) fn new_detached_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    local_name: String,
    namespace: Option<String>,
    prefix: Option<String>,
) -> Option<v8::Local<'s, v8::Object>> {
    let name = match &prefix {
        Some(p) if !p.is_empty() => format!("{p}:{local_name}"),
        _ => local_name.clone(),
    };
    let state = Rc::new(RefCell::new(AttrState {
        owner_node_id: None,
        name,
        local_name,
        namespace,
        prefix,
        detached_value: String::new(),
    }));
    WebIdlStore::new_instance(scope, InterfaceId::Attr, state)
}

/// Construct an `Attr` attached to `owner_el` (`owner_node_id`).
pub(crate) fn new_owned_attr<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    owner_el: v8::Local<'s, v8::Object>,
    owner_node_id: u32,
    local_name: String,
    namespace: Option<String>,
    prefix: Option<String>,
    value_snapshot: String,
) -> Option<v8::Local<'s, v8::Object>> {
    let name = match &prefix {
        Some(p) if !p.is_empty() => format!("{p}:{local_name}"),
        _ => local_name.clone(),
    };
    let state = Rc::new(RefCell::new(AttrState {
        owner_node_id: Some(owner_node_id),
        name,
        local_name,
        namespace,
        prefix,
        detached_value: value_snapshot,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::Attr, state)?;
    set_private(scope, obj, PRIV_ATTR_OWNER_EL, owner_el.into());
    Some(obj)
}

/// Detach an `Attr` from its owning `Element`, snapshotting `value_snapshot`.
pub(crate) fn detach_attr(
    scope: &mut v8::PinScope,
    attr_obj: v8::Local<v8::Object>,
    value_snapshot: String,
) {
    if let Some(rc) = clone_attr_state(scope, attr_obj.into()) {
        let mut st = rc.borrow_mut();
        st.owner_node_id = None;
        st.detached_value = value_snapshot;
    }
    delete_private(scope, attr_obj, PRIV_ATTR_OWNER_EL);
}

/// Attach a detached `Attr` to `owner_el` (`owner_node_id`).
pub(crate) fn attach_attr(
    scope: &mut v8::PinScope,
    attr_obj: v8::Local<v8::Object>,
    owner_el: v8::Local<v8::Object>,
    owner_node_id: u32,
) {
    if let Some(rc) = clone_attr_state(scope, attr_obj.into()) {
        rc.borrow_mut().owner_node_id = Some(owner_node_id);
    }
    set_private(scope, attr_obj, PRIV_ATTR_OWNER_EL, owner_el.into());
}

// ============================================================================
// Attr WebIDL callbacks
// ============================================================================

fn attr_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Failed to construct 'Attr': Illegal constructor");
}

fn attr_get_namespace_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_attr_state(scope, args.this().into()) else {
        return;
    };
    let ns = rc.borrow().namespace.clone();
    match ns {
        Some(uri) => {
            if let Some(s) = v8_str(scope, &uri) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn attr_get_prefix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_attr_state(scope, args.this().into()) else {
        return;
    };
    let prefix = rc.borrow().prefix.clone();
    match prefix {
        Some(p) => {
            if let Some(s) = v8_str(scope, &p) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn attr_get_local_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_attr_state(scope, args.this().into()) else {
        return;
    };
    let local = rc.borrow().local_name.clone();
    if let Some(s) = v8_str(scope, &local) {
        rv.set(s.into());
    }
}

fn attr_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = clone_attr_state(scope, args.this().into()) else {
        return;
    };
    let name = rc.borrow().name.clone();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn attr_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = read_attr_value(scope, args.this().into()) {
        if let Some(s) = v8_str(scope, &val) {
            rv.set(s.into());
        }
    }
}

fn attr_set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Coerce argument BEFORE touching any RefCell borrow.
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    write_attr_value(scope, args.this(), val);
}

fn attr_get_owner_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    match get_private(scope, args.this(), PRIV_ATTR_OWNER_EL) {
        Some(v) if v.is_object() => rv.set(v),
        _ => rv.set_null(),
    }
}

fn attr_get_specified<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_bool(true);
}

/// Install `Attr` (inherits `Node`) into the current Window context.
pub(super) fn install_attr(scope: &mut v8::PinScope) {
    InterfaceBuilder::new(scope, InterfaceId::Attr, attr_ctor, 0)
        .inherit(InterfaceId::Node)
        .getter("namespaceURI", attr_get_namespace_uri)
        .getter("prefix", attr_get_prefix)
        .getter("localName", attr_get_local_name)
        .getter("name", attr_get_name)
        .getter_setter("value", attr_get_value, attr_set_value)
        .getter("ownerElement", attr_get_owner_element)
        .getter("specified", attr_get_specified)
        .finish();
}
