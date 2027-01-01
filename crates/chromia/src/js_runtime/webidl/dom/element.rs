//! Native V8 implementation of WHATWG DOM §4.9 `Element` (`[Exposed=Window]`).
//!
//! Inherits `Node` (`Object.getPrototypeOf(Element) === Node`) and exposes the
//! Chrome-148-accurate `Element.prototype` surface:
//! - Tag/namespace identity (`tagName`, `localName`, `namespaceURI`, `prefix`)
//! - `ParentNode` / `ChildNode` / `NonDocumentTypeChildNode` mixins & Shadow DOM
//! - Attribute & `Attr`-node APIs ([`super::element_attrs`])
//! - HTML serialization & selector/tree queries ([`super::element_manip`])
//! - Taffy layout geometry, scroll offsets, and visual helpers ([`super::element_layout`])

use deno_core::v8;

use super::arena_ops::{child_element_ids, with_dom, with_dom_mut};
use super::element_manip::wrap_ids_values;
use super::names::node_name;
use super::wrapper::{try_node_id, wrap_node};
use super::{element_attrs, element_layout, element_manip, markup, parent_child};
use crate::dom::NodeId;
use crate::dom::node::{NodeData, QualName, ShadowOptions, ShadowRootMode};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, throw_dom_exception, throw_type_error, try_get_opt_bool, try_get_opt_string,
    v8_str,
};
use crate::js_runtime::webidl::collections::new_html_collection;
use crate::js_runtime::webidl::store::InterfaceId;

fn el_get_tag_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let tag = try_node_id(scope, args.this().into()).and_then(|id| node_name(scope, id));
    if let Some(s) = tag.and_then(|tag| v8_str(scope, &tag)) {
        rv.set(s.into());
    }
}

/// Set `rv` to a part of the name of `this`, or to null if it has none.
fn get_name_part(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    mut rv: v8::ReturnValue,
    part: impl FnOnce(&QualName) -> Option<&str>,
) {
    let name = try_node_id(scope, this.into()).and_then(|id| {
        with_dom(scope, |dom| {
            let element = dom.get(NodeId::from_raw(id))?.as_element()?;
            part(&element.name).map(str::to_string)
        })?
    });
    match name.and_then(|name| v8_str(scope, &name)) {
        Some(name) => rv.set(name.into()),
        None => rv.set_null(),
    }
}

fn el_get_local_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_name_part(scope, args.this(), rv, |name| Some(&name.local));
}

fn el_get_namespace_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_name_part(scope, args.this(), rv, QualName::namespace);
}

fn el_get_prefix<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_name_part(scope, args.this(), rv, |name| name.prefix.as_deref());
}

// ============================================================================
// ParentNode / ChildNode / NonDocumentTypeChildNode mixins
// ============================================================================

fn el_get_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ids = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| child_element_ids(dom, nid)))
        .unwrap_or_default();
    let items = wrap_ids_values(scope, &ids);
    if let Some(col) = new_html_collection(scope, &items) {
        rv.set(col.into());
    }
}

fn el_get_first_element_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| child_element_ids(dom, nid).first().copied()))
        .flatten();
    match id.and_then(|cid| wrap_node(scope, cid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn el_get_last_element_child<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| child_element_ids(dom, nid).last().copied()))
        .flatten();
    match id.and_then(|cid| wrap_node(scope, cid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn el_get_child_element_count<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let count = try_node_id(scope, args.this().into())
        .and_then(|nid| with_dom(scope, |dom| child_element_ids(dom, nid).len() as u32))
        .unwrap_or(0);
    rv.set_uint32(count);
}

fn el_get_previous_element_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let mut cur = dom.get(NodeId::from_raw(nid)).and_then(|n| n.prev_sibling);
                while let Some(sib) = cur {
                    if dom.get(sib).is_some_and(|n| n.is_element()) {
                        return Some(sib.to_raw());
                    }
                    cur = dom.get(sib).and_then(|n| n.prev_sibling);
                }
                None
            })
        })
        .flatten();
    match id.and_then(|sid| wrap_node(scope, sid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn el_get_next_element_sibling<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let id = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let mut cur = dom.get(NodeId::from_raw(nid)).and_then(|n| n.next_sibling);
                while let Some(sib) = cur {
                    if dom.get(sib).is_some_and(|n| n.is_element()) {
                        return Some(sib.to_raw());
                    }
                    cur = dom.get(sib).and_then(|n| n.next_sibling);
                }
                None
            })
        })
        .flatten();
    match id.and_then(|sid| wrap_node(scope, sid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

// ============================================================================
// Shadow DOM (`attachShadow` / `shadowRoot`)
// ============================================================================

fn el_attach_shadow<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'attachShadow' on 'Element': 1 argument required.",
        );
        return;
    }
    let Ok(init) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        throw_type_error(
            scope,
            "Failed to execute 'attachShadow' on 'Element': The provided value is not of type 'ShadowRootInit'.",
        );
        return;
    };
    let Ok(delegates_focus) = try_get_opt_bool(scope, init, "delegatesFocus") else {
        return;
    };
    let Ok(clonable) = try_get_opt_bool(scope, init, "clonable") else {
        return;
    };
    let Ok(serializable) = try_get_opt_bool(scope, init, "serializable") else {
        return;
    };

    let Ok(mode_opt) = try_get_opt_string(scope, init, "mode") else {
        return;
    };
    let Some(mode_str) = mode_opt else {
        throw_type_error(
            scope,
            "Failed to execute 'attachShadow' on 'Element': Failed to read the 'mode' property from 'ShadowRootInit': Required member is undefined.",
        );
        return;
    };
    let Some(mode) = ShadowRootMode::parse(&mode_str) else {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'attachShadow' on 'Element': Failed to read the 'mode' property from 'ShadowRootInit': The provided value '{mode_str}' is not a valid enum value of type ShadowRootMode."
            ),
        );
        return;
    };

    let Ok(slot_opt) = try_get_opt_string(scope, init, "slotAssignment") else {
        return;
    };
    let manual_slots = match slot_opt.as_deref() {
        None | Some("named") => false,
        Some("manual") => true,
        Some(bad) => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'attachShadow' on 'Element': Failed to read the 'slotAssignment' property from 'ShadowRootInit': The provided value '{bad}' is not a valid enum value of type SlotAssignmentMode."
                ),
            );
            return;
        }
    };

    let options = ShadowOptions {
        delegates_focus: delegates_focus.unwrap_or_default(),
        manual_slots,
        clonable: clonable.unwrap_or_default(),
        serializable: serializable.unwrap_or_default(),
        declared: false,
    };
    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let host = NodeId::from_raw(nid);
    let root = with_dom_mut(scope, |dom| {
        if !dom.can_be_host(host) {
            return Err("This element does not support attachShadow");
        }
        match dom.take_declared_shadow_root(host, mode) {
            None => Ok((dom.create_shadow_root(host, mode, options), false)),
            Some(Ok(root)) => Ok((root, true)),
            Some(Err(reason)) => Err(reason),
        }
    });
    match root {
        Some(Ok((root, was_declared))) => {
            if was_declared {
                super::node_mutations::fill(scope, root.to_raw(), &[]);
            }
            if let Some(root) = wrap_node(scope, root.to_raw()) {
                rv.set(root.into());
            }
        }
        Some(Err(reason)) => throw_dom_exception(
            scope,
            &format!("Failed to execute 'attachShadow' on 'Element': {reason}"),
            "NotSupportedError",
        ),
        None => {}
    }
}

fn el_get_shadow_root<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let open_id = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let sr_id = dom.get(NodeId::from_raw(nid))?.as_element()?.shadow_root?;
                match dom.get(sr_id)?.data {
                    NodeData::ShadowRoot {
                        mode: ShadowRootMode::Open,
                        ..
                    } => Some(sr_id.to_raw()),
                    _ => None,
                }
            })
        })
        .flatten();
    match open_id.and_then(|sid| wrap_node(scope, sid)) {
        Some(sr) => rv.set(sr.into()),
        None => rv.set_null(),
    }
}

/// Install native `Element` (`Node` subclass) into the current Window context.
pub(super) fn install_element(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::Element)
        .inherit(InterfaceId::Node)
        // Identity & namespace
        .getter("namespaceURI", el_get_namespace_uri)
        .getter("prefix", el_get_prefix)
        .getter("localName", el_get_local_name)
        .getter("tagName", el_get_tag_name)
        // Reflected attributes & collections
        .getter_setter("id", element_attrs::el_get_id, element_attrs::el_set_id)
        .getter_setter(
            "className",
            element_attrs::el_get_class_name,
            element_attrs::el_set_class_name,
        )
        .getter_setter(
            "classList",
            element_attrs::el_get_class_list,
            element_attrs::el_set_class_list,
        )
        .getter_setter(
            "slot",
            element_attrs::el_get_slot,
            element_attrs::el_set_slot,
        )
        .getter("attributes", element_attrs::el_get_attributes)
        .getter("shadowRoot", el_get_shadow_root)
        // HTML serialization
        .getter_setter("innerHTML", markup::get_inner_html, markup::set_inner_html)
        .getter_setter(
            "outerHTML",
            markup::el_get_outer_html,
            markup::el_set_outer_html,
        )
        // ParentNode / NonDocumentTypeChildNode getters
        .getter("children", el_get_children)
        .getter("firstElementChild", el_get_first_element_child)
        .getter("lastElementChild", el_get_last_element_child)
        .getter("childElementCount", el_get_child_element_count)
        .getter("previousElementSibling", el_get_previous_element_sibling)
        .getter("nextElementSibling", el_get_next_element_sibling)
        // CSSOM View layout & scroll getters/setters
        .getter("clientWidth", element_layout::el_get_client_width)
        .getter("clientHeight", element_layout::el_get_client_height)
        .getter("clientTop", element_layout::el_get_zero_i32)
        .getter("clientLeft", element_layout::el_get_zero_i32)
        .getter("scrollWidth", element_layout::el_get_scroll_width)
        .getter("scrollHeight", element_layout::el_get_scroll_height)
        .getter_setter(
            "scrollTop",
            element_layout::el_get_scroll_top,
            element_layout::el_set_scroll_top,
        )
        .getter_setter(
            "scrollLeft",
            element_layout::el_get_scroll_left,
            element_layout::el_set_scroll_left,
        )
        // Attribute methods (incl. React 19 Attr-node suite)
        .method("hasAttributes", element_attrs::el_has_attributes, 0)
        .method(
            "getAttributeNames",
            element_attrs::el_get_attribute_names,
            0,
        )
        .method("getAttribute", element_attrs::el_get_attribute, 1)
        .method("getAttributeNS", element_attrs::el_get_attribute_ns, 2)
        .method("setAttribute", element_attrs::el_set_attribute, 2)
        .method("setAttributeNS", element_attrs::el_set_attribute_ns, 3)
        .method("removeAttribute", element_attrs::el_remove_attribute, 1)
        .method(
            "removeAttributeNS",
            element_attrs::el_remove_attribute_ns,
            2,
        )
        .method("toggleAttribute", element_attrs::el_toggle_attribute, 1)
        .method("hasAttribute", element_attrs::el_has_attribute, 1)
        .method("hasAttributeNS", element_attrs::el_has_attribute_ns, 2)
        .method("getAttributeNode", element_attrs::el_get_attribute_node, 1)
        .method(
            "getAttributeNodeNS",
            element_attrs::el_get_attribute_node_ns,
            2,
        )
        .method("setAttributeNode", element_attrs::el_set_attribute_node, 1)
        .method(
            "setAttributeNodeNS",
            element_attrs::el_set_attribute_node,
            1,
        )
        .method(
            "removeAttributeNode",
            element_attrs::el_remove_attribute_node,
            1,
        )
        // Shadow DOM
        .method("attachShadow", el_attach_shadow, 1)
        // Selectors & element queries
        .method("closest", element_manip::el_closest, 1)
        .method("matches", element_manip::el_matches, 1)
        .method("webkitMatchesSelector", element_manip::el_matches, 1)
        .method(
            "getElementsByTagName",
            element_manip::el_get_elements_by_tag_name,
            1,
        )
        .method(
            "getElementsByTagNameNS",
            element_manip::el_get_elements_by_tag_name_ns,
            2,
        )
        .method(
            "getElementsByClassName",
            element_manip::el_get_elements_by_class_name,
            1,
        )
        .method("querySelector", element_manip::el_query_selector, 1)
        .method("querySelectorAll", element_manip::el_query_selector_all, 1)
        // Adjacent & safe/unsafe HTML methods
        .method("setHTMLUnsafe", markup::set_html_unsafe, 1)
        .method("getHTML", markup::get_html, 0)
        .method(
            "insertAdjacentElement",
            element_manip::el_insert_adjacent_element,
            2,
        )
        .method(
            "insertAdjacentText",
            element_manip::el_insert_adjacent_text,
            2,
        )
        .method("insertAdjacentHTML", markup::el_insert_adjacent_html, 2)
        // ParentNode / ChildNode methods
        .method("prepend", parent_child::prepend, 0)
        .method("append", parent_child::append, 0)
        .method("replaceChildren", parent_child::replace_children, 0)
        .method("moveBefore", parent_child::move_before, 2)
        .method("before", parent_child::before, 0)
        .method("after", parent_child::after, 0)
        .method("replaceWith", parent_child::replace_with, 0)
        .method("remove", parent_child::remove, 0)
        // CSSOM View geometry, scrolling & animation
        .method("getClientRects", element_layout::el_get_client_rects, 0)
        .method(
            "getBoundingClientRect",
            element_layout::el_get_bounding_client_rect,
            0,
        )
        .method("checkVisibility", element_layout::el_check_visibility, 0)
        .method("scrollIntoView", element_layout::el_scroll_into_view, 0)
        .method("scroll", element_layout::el_scroll_to, 0)
        .method("scrollTo", element_layout::el_scroll_to, 0)
        .method("scrollBy", element_layout::el_scroll_by, 0)
        .method("animate", element_layout::el_animate, 1)
        .method("getAnimations", element_layout::el_get_animations, 0)
        .finish();
}
