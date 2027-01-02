//! Native V8 attribute reflection, mutation, and `Attr`-node operations for
//! `Element` (`id`, `className`, `classList`, `slot`, `attributes`,
//! `getAttribute*`, `setAttribute*`, `removeAttribute*`, `hasAttribute*`,
//! `toggleAttribute`, `getAttributeNode*`, `setAttributeNode*`,
//! `removeAttributeNode`).
//!
//! All attribute mutations drop `DomState` borrows BEFORE notifying
//! `MutationObserver` (`notify_mutation_direct`) or custom-element callbacks
//! (`ceAttrChanged`).

use deno_core::v8;

use super::arena_ops::{
    attr_name, attrs_of, get_attr, get_attr_ns, has_attr, list_attr_names, remove_attr, set_attr,
    with_dom, with_dom_mut,
};
use super::custom_elements;
use super::named_node_map::{
    evict_cached_attr, find_attr_object, get_or_create_named_node_map,
    remove_attr_node_from_element, set_attr_node_on_element,
};
use super::names::{attribute_meant, forbidden_in_attribute, name_in_namespace};
use super::wrapper::try_node_id;
use crate::dom::{Attribute, Name, NodeId, QualName};
use crate::js_runtime::webidl::builder::{
    get_private, set_private, throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::collections::new_dom_token_list;
use crate::js_runtime::webidl::cssom::layout_invalidation::maybe_mark_layout_dirty_for_attr;
use crate::js_runtime::webidl::observers::{
    DirectMutation, has_active_mutation_observers, notify_mutation_direct,
};

const PRIV_EL_CLASS_LIST: &str = "__bo_el_class_list__";

/// Validate an HTML/XML attribute name per WHATWG DOM relaxed attribute names.
fn validate_attr_name(scope: &mut v8::PinScope, name: &str, caller: &str) -> bool {
    if name.is_empty() || forbidden_in_attribute(name).is_some() {
        throw_dom_exception(
            scope,
            &format!("{caller}: '{name}' is not a valid attribute name."),
            "InvalidCharacterError",
        );
        return false;
    }
    true
}

/// A namespace given by a script: `null` and the empty string mean none.
pub(super) fn parse_nullable_ns(
    scope: &mut v8::PinScope,
    val: v8::Local<v8::Value>,
) -> Option<Option<String>> {
    if val.is_null_or_undefined() {
        return Some(None);
    }
    let ns = to_rust_string(scope, val)?;
    Some(Some(ns).filter(|ns| !ns.is_empty()))
}

/// Set the attribute that is called `name`.
pub(crate) fn set_attribute_internal(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    name: &str,
    value: String,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::DomSetAttr);
    if let Some(name) = with_dom(scope, |dom| attr_name(dom, node_id, name)).flatten() {
        change_attribute(scope, el, node_id, &name, Some(value));
    }
}

/// Remove the attribute that is called `name`. Returns its value, `None` if
/// there is no such attribute.
pub(crate) fn remove_attribute_internal(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    name: &str,
) -> Option<String> {
    let name = with_dom(scope, |dom| attr_name(dom, node_id, name)).flatten()?;
    change_attribute(scope, el, node_id, &name, None)
}

/// Set an attribute, or remove it if there is no `value`: writes `DomState`,
/// marks layout dirty when style-affecting, detaches the `Attr` wrapper of a
/// removed attribute, and reports the change. Returns the old value.
pub(crate) fn change_attribute(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    name: &QualName,
    value: Option<String>,
) -> Option<String> {
    // Only attributes without a namespace mean something to HTML.
    let is_html = |local: &str| name.is(None, local);
    let old = with_dom_mut(scope, |dom| match value.clone() {
        Some(value) => set_attr(dom, node_id, name.clone(), value),
        None => {
            let old = remove_attr(dom, node_id, name)?;
            if is_html("popover")
                && let Some(node) = dom.get_mut(NodeId::from_raw(node_id))
                && let Some(el) = node.as_element_mut()
            {
                el.popover_open = false;
            }
            Some(Some(old))
        }
    })
    .flatten()?;
    if is_html("async") && value.is_some() {
        super::html_elements::clear_script_force_async(scope, node_id);
    }
    maybe_mark_layout_dirty_for_attr(
        scope,
        node_id,
        &name.local.to_ascii_lowercase(),
        old.as_deref(),
        value.as_deref(),
    );
    if value.is_none() {
        evict_cached_attr(scope, el, name, old.as_deref().unwrap_or_default());
    }
    report_attribute_change(scope, el, node_id, name, old.as_deref(), value.as_deref());
    if is_html("src") {
        super::html_elements::notify_media_src_changed(scope, el, node_id);
        if value.as_deref().is_some_and(|src| !src.is_empty()) {
            super::spa_loader::script_changed(scope, node_id);
        }
    }
    let mut of_link = ["rel", "href", "type", "disabled"].into_iter();
    if let Some(name) = of_link.find(|name| is_html(name)) {
        super::spa_loader::link_changed(scope, node_id, name, old.as_deref());
    }
    old
}

/// Tell mutation observers and the custom element `el` that one of its
/// attributes was written.
pub(crate) fn report_attribute_change(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    name: &QualName,
    old: Option<&str>,
    new: Option<&str>,
) {
    if has_active_mutation_observers(scope) {
        notify_mutation_direct(
            scope,
            DirectMutation {
                record_type: "attributes",
                target_node_id: node_id as i32,
                target: el.into(),
                added_nodes: Vec::new(),
                removed_nodes: Vec::new(),
                previous_sibling: None,
                next_sibling: None,
                attribute_name: Some(name.local.to_string()),
                attribute_namespace: name.ns.as_deref().map(String::from),
                old_value: old.map(str::to_string),
            },
        );
    }
    custom_elements::lifecycle::attribute_changed(scope, el, name, old, new);
}

// ============================================================================
// Reflected Element string properties (`id`, `className`, `slot`, `classList`, `attributes`)
// ============================================================================

fn el_get_reflected_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    attr: &str,
) {
    let val = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| get_attr(dom, nid, attr)).flatten())
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn el_set_reflected_str<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    attr: &str,
) {
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        set_attribute_internal(scope, this, nid, attr, val);
    }
}

pub(super) fn el_get_id<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    el_get_reflected_str(s, a, rv, "id");
}

pub(super) fn el_set_id<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    el_set_reflected_str(s, a, "id");
}

pub(super) fn el_get_class_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    el_get_reflected_str(s, a, rv, "class");
}

pub(super) fn el_set_class_name<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    el_set_reflected_str(s, a, "class");
}

pub(super) fn el_get_slot<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    el_get_reflected_str(s, a, rv, "slot");
}

pub(super) fn el_set_slot<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    el_set_reflected_str(s, a, "slot");
}

pub(super) fn el_get_class_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(existing) = get_private(scope, this, PRIV_EL_CLASS_LIST)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    let Some(nid) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(list) = new_dom_token_list(scope, nid, "class") {
        set_private(scope, this, PRIV_EL_CLASS_LIST, list.into());
        rv.set(list.into());
    }
}

/// `[PutForwards=value]` setter for `Element.prototype.classList`.
pub(super) fn el_set_class_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        set_attribute_internal(scope, this, nid, "class", val);
    }
}

pub(super) fn el_get_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(nnm) = get_or_create_named_node_map(scope, this, nid) {
        rv.set(nnm.into());
    }
}

// ============================================================================
// Element attribute methods
// ============================================================================

pub(super) fn el_has_attributes<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let has = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| !attrs_of(dom, nid).is_empty()))
        .unwrap_or(false);
    rv.set_bool(has);
}

pub(super) fn el_get_attribute_names<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let names: Vec<String> = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| list_attr_names(dom, nid)))
        .unwrap_or_default();
    let arr = v8::Array::new(scope, names.len() as i32);
    for (i, n) in names.iter().enumerate() {
        if let Some(s) = v8_str(scope, n) {
            arr.set_index(scope, i as u32, s.into());
        }
    }
    rv.set(arr.into());
}

pub(super) fn el_get_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getAttribute' on 'Element': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let val = try_node_id(scope, args.this().into()).and_then(|nid| {
        let name = attribute_meant(scope, nid, name);
        with_dom(scope, |dom| get_attr(dom, nid, &name)).flatten()
    });
    match val {
        Some(v) => {
            if let Some(s) = v8_str(scope, &v) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

pub(super) fn el_get_attribute_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'getAttributeNS' on 'Element': 2 arguments required.",
        );
        return;
    }
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let val = try_node_id(scope, args.this().into()).and_then(|nid| {
        with_dom(scope, |dom| get_attr_ns(dom, nid, ns.as_deref(), &local)).flatten()
    });
    match val {
        Some(v) => {
            if let Some(s) = v8_str(scope, &v) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

pub(super) fn el_set_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setAttribute' on 'Element'";
    if args.length() < 2 {
        throw_type_error(scope, &format!("{caller}: 2 arguments required."));
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    if !validate_attr_name(scope, &name, caller) {
        return;
    }
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        let name = attribute_meant(scope, nid, name);
        set_attribute_internal(scope, this, nid, &name, value);
    }
}

pub(super) fn el_set_attribute_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setAttributeNS' on 'Element'";
    if args.length() < 3 {
        throw_type_error(scope, &format!("{caller}: 3 arguments required."));
        return;
    }
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(qname) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let Some(value) = to_rust_string(scope, args.get(2)) else {
        return;
    };
    let forbidden = forbidden_in_attribute;
    let Some(name) = name_in_namespace(scope, ns.as_deref(), &qname, forbidden, caller) else {
        return;
    };
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        change_attribute(scope, this, nid, &name, Some(value));
    }
}

pub(super) fn el_remove_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeAttribute' on 'Element': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        let name = attribute_meant(scope, nid, name);
        let _ = remove_attribute_internal(scope, this, nid, &name);
    }
}

pub(super) fn el_remove_attribute_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'removeAttributeNS' on 'Element': 2 arguments required.",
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
    if let Some(nid) = try_node_id(scope, this.into()) {
        let name = QualName {
            ns: ns.map(Name::from),
            ..QualName::new(local)
        };
        change_attribute(scope, this, nid, &name, None);
    }
}

pub(super) fn el_has_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'hasAttribute' on 'Element': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let has = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            let name = attribute_meant(scope, nid, name);
            with_dom(scope, |dom| has_attr(dom, nid, &name))
        })
        .unwrap_or(false);
    rv.set_bool(has);
}

pub(super) fn el_has_attribute_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'hasAttributeNS' on 'Element': 2 arguments required.",
        );
        return;
    }
    let Some(ns) = parse_nullable_ns(scope, args.get(0)) else {
        return;
    };
    let Some(local) = to_rust_string(scope, args.get(1)) else {
        return;
    };
    let has = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| get_attr_ns(dom, nid, ns.as_deref(), &local)))
        .flatten()
        .is_some();
    rv.set_bool(has);
}

pub(super) fn el_toggle_attribute<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'toggleAttribute' on 'Element'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    if !validate_attr_name(scope, &name, caller) {
        return;
    }
    let force = if args.length() >= 2 && !args.get(1).is_undefined() {
        Some(args.get(1).boolean_value(scope))
    } else {
        None
    };
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        rv.set_bool(false);
        return;
    };
    let name = attribute_meant(scope, nid, name);
    let exists = with_dom(scope, |dom| has_attr(dom, nid, &name)).unwrap_or(false);
    match force {
        Some(true) => {
            if !exists {
                set_attribute_internal(scope, this, nid, &name, String::new());
            }
            rv.set_bool(true);
        }
        Some(false) => {
            if exists {
                let _ = remove_attribute_internal(scope, this, nid, &name);
            }
            rv.set_bool(false);
        }
        None => {
            if exists {
                let _ = remove_attribute_internal(scope, this, nid, &name);
                rv.set_bool(false);
            } else {
                set_attribute_internal(scope, this, nid, &name, String::new());
                rv.set_bool(true);
            }
        }
    }
}

pub(super) fn el_get_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getAttributeNode' on 'Element': 1 argument required.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        rv.set_null();
        return;
    };
    let name = attribute_meant(scope, nid, name);
    match find_attr_object(scope, this, nid, |el| el.attribute_written(&name)) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

pub(super) fn el_get_attribute_node_ns<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'getAttributeNodeNS' on 'Element': 2 arguments required.",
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
    let Some(nid) = try_node_id(scope, this.into()) else {
        rv.set_null();
        return;
    };
    let is_it = |attr: &&Attribute| attr.name.is(ns.as_deref(), &local);
    match find_attr_object(scope, this, nid, |el| el.attrs.iter().find(is_it)) {
        Some(attr) => rv.set(attr.into()),
        None => rv.set_null(),
    }
}

pub(super) fn el_set_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'setAttributeNode' on 'Element'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(res) = set_attr_node_on_element(scope, this, nid, args.get(0), caller) {
        rv.set(res);
    }
}

pub(super) fn el_remove_attribute_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let caller = "Failed to execute 'removeAttributeNode' on 'Element'";
    if args.length() < 1 {
        throw_type_error(scope, &format!("{caller}: 1 argument required."));
        return;
    }
    let this = args.this();
    let Some(nid) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(removed) = remove_attr_node_from_element(scope, this, nid, args.get(0), caller) {
        rv.set(removed.into());
    }
}
