//! Native V8 implementation of WHATWG DOM §4.9 `NamedNodeMap`
//! (`element.attributes`, `[Exposed=Window]`).
//!
//! Architecture & React 19 guarantees:
//! - Indexed properties (`0..len`, `READ_ONLY` enumerable) + named properties
//!   (`NON_MASKING | ONLY_INTERCEPT_STRINGS`, `READ_ONLY | DONT_ENUM`).
//! - Looks up attributes by existence (`Option<String>`), NEVER truthiness:
//!   empty-string attributes (`disabled=""`, `data-x=""`) ALWAYS return a live
//!   native `Attr` instance with `.value === ""` (fixing React 19's
//!   `for (var i = t.attributes; i.length;) t.removeAttributeNode(i[0])`).
//! - `[SameObject]` `Attr` wrappers are cached per `(element, attr_key)` in a
//!   `v8::Private` `v8::Map` on the `NamedNodeMap` (zero `v8::Global` cycles).
//! - `NamedNodeMap.prototype[Symbol.iterator]` aliases the realm's
//!   `Array.prototype[Symbol.iterator]`, matching Chrome 148 identity.

use deno_core::v8;

use super::arena_ops::{attrs_of, has_attr, list_attr_names, with_dom, with_dom_mut};
use super::attr::{
    AttrState, attach_attr, clone_attr_state, detach_attr, new_owned_attr, read_attr_value,
};
use super::element_attrs::{change_attribute, parse_nullable_ns};
use super::names::attribute_meant;
use crate::dom::{Attribute, ElementData, NodeId, QualName};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, get_prop, set_private, throw_dom_exception, throw_type_error,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};

const PRIV_EL_ATTRIBUTES: &str = "__bo_el_attributes__";
const PRIV_NNM_OWNER: &str = "__bo_nnm_owner__";
const PRIV_NNM_ATTR_CACHE: &str = "__bo_nnm_attr_cache__";

#[derive(Debug, Clone, Copy)]
struct NamedNodeMapState {
    node_id: u32,
}

fn attr_cache_key(name: &QualName) -> String {
    match &name.ns {
        Some(uri) => format!("{uri}\0{}", name.local),
        None => name.local.to_string(),
    }
}

fn is_v8_array_index(key: &str) -> bool {
    let Ok(idx) = key.parse::<u32>() else {
        return false;
    };
    idx != u32::MAX && idx.to_string() == key
}

fn nnm_node_id(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<u32> {
    WebIdlStore::with_state::<NamedNodeMapState, _>(
        scope,
        obj.into(),
        InterfaceId::NamedNodeMap,
        |s| s.node_id,
    )
}

fn nnm_owner_el<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nnm: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    let v = get_private(scope, nnm, PRIV_NNM_OWNER)?;
    v8::Local::<v8::Object>::try_from(v).ok()
}

fn nnm_attr_cache<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nnm: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Map> {
    if let Some(v) = get_private(scope, nnm, PRIV_NNM_ATTR_CACHE)
        && let Ok(m) = v8::Local::<v8::Map>::try_from(v)
    {
        return m;
    }
    let m = v8::Map::new(scope);
    set_private(scope, nnm, PRIV_NNM_ATTR_CACHE, m.into());
    m
}

/// Return (or lazily create and cache `[SameObject]` on `el`) the native
/// `NamedNodeMap` backing `el.attributes`.
pub(crate) fn get_or_create_named_node_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, el, PRIV_EL_ATTRIBUTES)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let nnm = WebIdlStore::new_instance(
        scope,
        InterfaceId::NamedNodeMap,
        NamedNodeMapState { node_id },
    )?;
    set_private(scope, nnm, PRIV_NNM_OWNER, el.into());
    set_private(scope, el, PRIV_EL_ATTRIBUTES, nnm.into());
    Some(nnm)
}

/// Resolve or create the `[SameObject]` `Attr` wrapper for the attribute of
/// `el` (`node_id`) that `find` picks.
pub(crate) fn find_attr_object<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    node_id: u32,
    find: impl FnOnce(&ElementData) -> Option<&Attribute>,
) -> Option<v8::Local<'s, v8::Object>> {
    let Attribute { name, value } = with_dom(scope, |dom| {
        find(dom.get(NodeId::from_raw(node_id))?.as_element()?).cloned()
    })
    .flatten()?;
    let nnm = get_or_create_named_node_map(scope, el, node_id)?;
    let cache = nnm_attr_cache(scope, nnm);
    let k = v8_str(scope, &attr_cache_key(&name))?;
    if let Some(cached) = cache.get(scope, k.into())
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(cached)
    {
        return Some(obj);
    }
    let attr = new_owned_attr(scope, el, node_id, name, value)?;
    let _ = cache.set(scope, k.into(), attr.into());
    Some(attr)
}

/// Detach and evict any cached `Attr` wrapper on `el` for the attribute `name`.
pub(crate) fn evict_cached_attr(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    name: &QualName,
    old_value: &str,
) {
    let Some(nnm_val) = get_private(scope, el, PRIV_EL_ATTRIBUTES) else {
        return;
    };
    let Ok(nnm) = v8::Local::<v8::Object>::try_from(nnm_val) else {
        return;
    };
    let cache = nnm_attr_cache(scope, nnm);
    let Some(k) = v8_str(scope, &attr_cache_key(name)) else {
        return;
    };
    if let Some(cached) = cache.get(scope, k.into()) {
        if let Ok(attr_obj) = v8::Local::<v8::Object>::try_from(cached) {
            detach_attr(scope, attr_obj, old_value.to_string());
        }
        let _ = cache.delete(scope, k.into());
    }
}

/// Shared implementation for `Element.setAttributeNode[NS]` and
/// `NamedNodeMap.setNamedItem[NS]`.
pub(crate) fn set_attr_node_on_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    node_id: u32,
    attr_val: v8::Local<'s, v8::Value>,
    caller: &str,
) -> Option<v8::Local<'s, v8::Value>> {
    let Some(rc) = clone_attr_state(scope, attr_val) else {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 1 is not of type 'Attr'."),
        );
        return None;
    };
    let Ok(attr_obj) = v8::Local::<v8::Object>::try_from(attr_val) else {
        return None;
    };
    let AttrState {
        owner_node_id,
        name,
        detached_value,
    } = rc.borrow().clone();
    if let Some(existing_owner) = owner_node_id {
        if existing_owner == node_id {
            return Some(attr_obj.into());
        }
        throw_dom_exception(
            scope,
            &format!("{caller}: The attribute provided is already in use by another element."),
            "InUseAttributeError",
        );
        return None;
    }

    // Snapshot & detach any existing Attr being replaced on `el`.
    let same = |attr: &&Attribute| attr.name.is(name.ns.as_deref(), &name.local);
    let replaced = find_attr_object(scope, el, node_id, |el| el.attrs.iter().find(same));
    if let Some(replaced) = replaced {
        let value = read_attr_value(scope, replaced.into()).unwrap_or_default();
        detach_attr(scope, replaced, value);
        // The new one may have another prefix, and takes the place of the old.
        with_dom_mut(scope, |dom| {
            let node = dom.get_mut(NodeId::from_raw(node_id))?;
            let attrs = &mut node.as_element_mut()?.attrs;
            attrs.iter_mut().find(|a| same(&&**a))?.name = name.clone();
            Some(())
        });
    }

    attach_attr(scope, attr_obj, el, node_id);
    if let Some(nnm) = get_or_create_named_node_map(scope, el, node_id) {
        let cache = nnm_attr_cache(scope, nnm);
        if let Some(k) = v8_str(scope, &attr_cache_key(&name)) {
            let _ = cache.set(scope, k.into(), attr_obj.into());
        }
    }
    change_attribute(scope, el, node_id, &name, Some(detached_value));

    match replaced {
        Some(rep) => Some(rep.into()),
        None => Some(v8::null(scope).into()),
    }
}

/// Shared implementation for `Element.removeAttributeNode(attr)`.
pub(crate) fn remove_attr_node_from_element<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    node_id: u32,
    attr_val: v8::Local<'s, v8::Value>,
    caller: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let Some(rc) = clone_attr_state(scope, attr_val) else {
        throw_type_error(
            scope,
            &format!("{caller}: parameter 1 is not of type 'Attr'."),
        );
        return None;
    };
    let Ok(attr_obj) = v8::Local::<v8::Object>::try_from(attr_val) else {
        return None;
    };
    let (owner_id, name) = {
        let st = rc.borrow();
        (st.owner_node_id, st.name.clone())
    };
    if owner_id != Some(node_id) {
        throw_dom_exception(
            scope,
            &format!("{caller}: The node provided is owned by another element."),
            "NotFoundError",
        );
        return None;
    }

    let removed_val = change_attribute(scope, el, node_id, &name, None);
    detach_attr(scope, attr_obj, removed_val.unwrap_or_default());
    Some(attr_obj)
}

// ============================================================================
// NamedNodeMap WebIDL callbacks & V8 158 interceptors
// ============================================================================

fn nnm_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let len = nnm_node_id(scope, args.this())
        .and_then(|nid| with_dom(scope, |dom| attrs_of(dom, nid).len() as u32))
        .unwrap_or(0);
    rv.set_uint32(len);
}

fn nnm_item_at<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    nnm: v8::Local<v8::Object>,
    index: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    let nid = nnm_node_id(scope, nnm)?;
    let el = nnm_owner_el(scope, nnm)?;
    find_attr_object(scope, el, nid, |el| el.attrs.get(index as usize))
}

fn nnm_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'NamedNodeMap': 1 argument required.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    match nnm_item_at(scope, args.this(), idx) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

fn nnm_get_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getNamedItem' on 'NamedNodeMap': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    let Some(nid) = nnm_node_id(scope, this) else {
        rv.set_null();
        return;
    };
    let Some(el) = nnm_owner_el(scope, this) else {
        rv.set_null();
        return;
    };
    let name = attribute_meant(scope, nid, name);
    match find_attr_object(scope, el, nid, |el| el.attribute_written(&name)) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

fn nnm_get_named_item_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'getNamedItemNS' on 'NamedNodeMap': 2 arguments required.",
        );
        return;
    }
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let this = args.this();
    let (Some(nid), Some(el)) = (nnm_node_id(scope, this), nnm_owner_el(scope, this)) else {
        rv.set_null();
        return;
    };
    let is_it = |attr: &&Attribute| attr.name.is(ns.as_deref(), &local);
    match find_attr_object(scope, el, nid, |el| el.attrs.iter().find(is_it)) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

fn nnm_set_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setNamedItem' on 'NamedNodeMap'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let this = args.this();
    let (Some(nid), Some(el)) = (nnm_node_id(scope, this), nnm_owner_el(scope, this)) else {
        return;
    };
    if let Some(res) = set_attr_node_on_element(scope, el, nid, args.get(0), caller) {
        rv.set(res);
    }
}

/// Remove the attribute that `find` picks, and throw if there is none.
fn remove_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<'s, v8::Object>,
    node_id: u32,
    find: impl FnOnce(&ElementData) -> Option<&Attribute>,
    name: &str,
    caller: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let Some(attr) = find_attr_object(scope, el, node_id, find) else {
        throw_dom_exception(
            scope,
            &format!("{caller}: No item with name '{name}' was found."),
            "NotFoundError",
        );
        return None;
    };
    remove_attr_node_from_element(scope, el, node_id, attr.into(), caller)
}

fn nnm_remove_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'removeNamedItem' on 'NamedNodeMap'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    let (Some(nid), Some(el)) = (nnm_node_id(scope, this), nnm_owner_el(scope, this)) else {
        return;
    };
    let meant = attribute_meant(scope, nid, name.clone());
    let attr = remove_item(
        scope,
        el,
        nid,
        |el| el.attribute_written(&meant),
        &name,
        caller,
    );
    if let Some(attr) = attr {
        rv.set(attr.into());
    }
}

fn nnm_remove_named_item_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'removeNamedItemNS' on 'NamedNodeMap'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let this = args.this();
    let (Some(nid), Some(el)) = (nnm_node_id(scope, this), nnm_owner_el(scope, this)) else {
        return;
    };
    let attr = remove_item(
        scope,
        el,
        nid,
        |el| {
            let mut attrs = el.attrs.iter();
            attrs.find(|attr| attr.name.is(ns.as_deref(), &local))
        },
        &local,
        caller,
    );
    if let Some(attr) = attr {
        rv.set(attr.into());
    }
}

fn nnm_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    if let Some(attr) = nnm_item_at(scope, args.holder(), index) {
        rv.set(attr.into());
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn nnm_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let len = nnm_node_id(scope, args.holder())
        .and_then(|nid| with_dom(scope, |dom| attrs_of(dom, nid).len() as u32))
        .unwrap_or(0);
    if index < len {
        rv.set_int32(1); // PropertyAttribute::READ_ONLY
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn nnm_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let len = nnm_node_id(scope, args.holder())
        .and_then(|nid| with_dom(scope, |dom| attrs_of(dom, nid).len() as u32))
        .unwrap_or(0);
    let out = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let v = v8::Integer::new_from_unsigned(scope, i);
        out.set_index(scope, i, v.into());
    }
    rv.set(out);
}

fn nnm_named_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let name = prop_str.to_rust_string_lossy(scope);
    if name.is_empty() || is_v8_array_index(&name) {
        return v8::Intercepted::kNo;
    }
    let holder = args.holder();
    let (Some(nid), Some(el)) = (nnm_node_id(scope, holder), nnm_owner_el(scope, holder)) else {
        return v8::Intercepted::kNo;
    };
    let name = attribute_meant(scope, nid, name);
    if let Some(attr) = find_attr_object(scope, el, nid, |el| el.attribute_written(&name)) {
        rv.set(attr.into());
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn nnm_named_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let name = prop_str.to_rust_string_lossy(scope);
    if name.is_empty() || is_v8_array_index(&name) {
        return v8::Intercepted::kNo;
    }
    let exists = nnm_node_id(scope, args.holder())
        .and_then(|nid| {
            let name = attribute_meant(scope, nid, name);
            with_dom(scope, |dom| has_attr(dom, nid, &name))
        })
        .unwrap_or(false);
    if exists {
        // READ_ONLY (1) | DONT_ENUM (2) = 3: visible to getOwnPropertyNames, not Object.keys.
        rv.set_int32(3);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn nnm_named_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let names: Vec<String> = nnm_node_id(scope, args.holder())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let mut names = list_attr_names(dom, nid);
                names.retain(|n| !is_v8_array_index(n));
                names
            })
        })
        .unwrap_or_default();
    let arr = v8::Array::new(scope, names.len() as i32);
    for (i, n) in names.iter().enumerate() {
        if let Some(s) = v8_str(scope, n) {
            arr.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(arr);
}

fn bind_nnm_iterator_in_context(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    let Some(arr_ctor) =
        get_prop(scope, global, "Array").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let Some(arr_proto) = get_prop(scope, arr_ctor, "prototype")
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let Some(iter_fn) = arr_proto.get(scope, sym_iter.into()) else {
        return;
    };
    let Some(proto) = WebIdlStore::get_prototype(scope, InterfaceId::NamedNodeMap) else {
        return;
    };
    let _ = proto.define_own_property(
        scope,
        sym_iter.into(),
        iter_fn,
        v8::PropertyAttribute::DONT_ENUM,
    );
}

/// Install `NamedNodeMap` into the current Window context.
pub(super) fn install_named_node_map(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(nnm_indexed_getter)
        .query(nnm_indexed_query)
        .enumerator(nnm_indexed_enumerator);

    let named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(nnm_named_getter)
        .query(nnm_named_query)
        .enumerator(nnm_named_enumerator)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::NamedNodeMap)
        .indexed_property_handler(indexed_cfg)
        .named_property_handler(named_cfg)
        .getter("length", nnm_get_length)
        .method("item", nnm_item, 1)
        .method("getNamedItem", nnm_get_named_item, 1)
        .method("getNamedItemNS", nnm_get_named_item_ns, 2)
        .method("setNamedItem", nnm_set_named_item, 1)
        .method("setNamedItemNS", nnm_set_named_item, 1)
        .method("removeNamedItem", nnm_remove_named_item, 1)
        .method("removeNamedItemNS", nnm_remove_named_item_ns, 2)
        .finish();

    bind_nnm_iterator_in_context(scope);
    WebIdlStore::register_context_hook(scope, bind_nnm_iterator_in_context);
}
