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

use super::arena_ops::{HTML_NS, SVG_NS, child_element_ids, is_svg_tag, with_dom, with_dom_mut};
use super::document::iframe_doc::in_xml_document;
use super::document::timeline_html::{PRIV_SR_SERIALIZABLE, el_get_html, el_set_html_unsafe};
use super::element_manip::wrap_ids_values;
use super::fragment_shadow::{PRIV_SR_DELEGATES_FOCUS, PRIV_SR_SLOT_ASSIGNMENT};
use super::node_mutations::{
    child_node_after, child_node_before, child_node_remove, child_node_replace_with,
    parent_node_append, parent_node_prepend, parent_node_replace_children,
};
use super::wrapper::{try_node_id, wrap_node};
use super::{element_attrs, element_layout, element_manip};
use crate::dom::NodeId;
use crate::dom::node::{NodeData, ShadowRootMode};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, set_private, throw_dom_exception, throw_type_error, try_get_opt_bool,
    try_get_opt_string, v8_str,
};
use crate::js_runtime::webidl::collections::new_html_collection;
use crate::js_runtime::webidl::store::InterfaceId;

fn element_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    throw_type_error(scope, "Failed to construct 'Element': Illegal constructor");
}

fn el_get_tag_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let tag = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            let is_xml = in_xml_document(scope, nid);
            with_dom(scope, |dom| {
                let el = dom.get(NodeId::from_raw(nid))?.as_element()?;
                let is_svg = el.name.ns.as_deref() == Some(SVG_NS)
                    || (el.name.ns.is_none() && is_svg_tag(&el.name.local.to_ascii_lowercase()));
                if is_xml || is_svg || !el.name.is_html() {
                    Some(el.name.local.clone())
                } else {
                    Some(el.name.local.to_ascii_uppercase())
                }
            })
        })
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &tag) {
        rv.set(s.into());
    }
}

fn el_get_local_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let local = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let el = dom.get(NodeId::from_raw(nid))?.as_element()?;
                Some(el.name.local.clone())
            })
        })
        .flatten()
        .unwrap_or_default();
    if let Some(s) = v8_str(scope, &local) {
        rv.set(s.into());
    }
}

fn el_get_namespace_uri<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let ns = try_node_id(scope, args.this().into())
        .and_then(|nid| {
            with_dom(scope, |dom| {
                let el = dom.get(NodeId::from_raw(nid))?.as_element()?;
                match el.name.ns.as_deref() {
                    Some("") => None,
                    Some(uri) => Some(uri.to_string()),
                    None if is_svg_tag(&el.name.local.to_ascii_lowercase()) => {
                        Some(SVG_NS.to_string())
                    }
                    None => Some(HTML_NS.to_string()),
                }
            })
        })
        .flatten();
    match ns {
        Some(uri) => {
            if let Some(s) = v8_str(scope, &uri) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn el_get_prefix<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set_null();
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

fn el_prepend<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        parent_node_prepend(scope, nid, &args);
    }
}

fn el_append<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        parent_node_append(scope, nid, &args);
    }
}

fn el_replace_children<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        parent_node_replace_children(scope, nid, &args);
    }
}

fn el_before<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        child_node_before(scope, this, nid, &args);
    }
}

fn el_after<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(nid) = try_node_id(scope, args.this().into()) {
        child_node_after(scope, nid, &args);
    }
}

fn el_replace_with<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        child_node_replace_with(scope, this, nid, &args);
    }
}

fn el_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let Some(nid) = try_node_id(scope, this.into()) {
        child_node_remove(scope, this, nid);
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
    let Ok(delegates_focus_opt) = try_get_opt_bool(scope, init, "delegatesFocus") else {
        return;
    };
    let delegates_focus = delegates_focus_opt.unwrap_or(false);

    let Ok(serializable_opt) = try_get_opt_bool(scope, init, "serializable") else {
        return;
    };
    let serializable = serializable_opt.unwrap_or(false);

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
    let mode = match mode_str.as_str() {
        "open" => ShadowRootMode::Open,
        "closed" => ShadowRootMode::Closed,
        _ => {
            throw_type_error(
                scope,
                &format!(
                    "Failed to execute 'attachShadow' on 'Element': Failed to read the 'mode' property from 'ShadowRootInit': The provided value '{mode_str}' is not a valid enum value of type ShadowRootMode."
                ),
            );
            return;
        }
    };

    let Ok(slot_opt) = try_get_opt_string(scope, init, "slotAssignment") else {
        return;
    };
    let slot_assignment = match slot_opt.as_deref() {
        None | Some("named") => "named",
        Some("manual") => "manual",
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

    let Some(nid) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let already = with_dom(scope, |dom| {
        dom.get(NodeId::from_raw(nid))
            .and_then(|n| n.as_element())
            .is_some_and(|e| e.shadow_root.is_some())
    })
    .unwrap_or(false);
    if already {
        throw_dom_exception(
            scope,
            "Failed to execute 'attachShadow' on 'Element': Shadow root cannot be created on a host which already hosts a shadow tree.",
            "NotSupportedError",
        );
        return;
    }
    let Some(sr_id) = with_dom_mut(scope, |dom| {
        dom.create_shadow_root(NodeId::from_raw(nid), mode).to_raw()
    }) else {
        return;
    };
    if let Some(sr_obj) = wrap_node(scope, sr_id) {
        let df_v = v8::Boolean::new(scope, delegates_focus);
        set_private(scope, sr_obj, PRIV_SR_DELEGATES_FOCUS, df_v.into());
        if serializable {
            let ser_v = v8::Boolean::new(scope, true);
            set_private(scope, sr_obj, PRIV_SR_SERIALIZABLE, ser_v.into());
        }
        if let Some(sa_v) = v8_str(scope, slot_assignment) {
            set_private(scope, sr_obj, PRIV_SR_SLOT_ASSIGNMENT, sa_v.into());
        }
        rv.set(sr_obj.into());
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
    InterfaceBuilder::new(scope, InterfaceId::Element, element_ctor, 0)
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
        .getter_setter(
            "innerHTML",
            element_manip::el_get_inner_html,
            element_manip::el_set_inner_html,
        )
        .getter_setter(
            "outerHTML",
            element_manip::el_get_outer_html,
            element_manip::el_set_outer_html,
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
        .method("setHTMLUnsafe", el_set_html_unsafe, 1)
        .method("getHTML", el_get_html, 0)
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
        .method(
            "insertAdjacentHTML",
            element_manip::el_insert_adjacent_html,
            2,
        )
        // ParentNode / ChildNode methods
        .method("prepend", el_prepend, 0)
        .method("append", el_append, 0)
        .method("replaceChildren", el_replace_children, 0)
        .method("before", el_before, 0)
        .method("after", el_after, 0)
        .method("replaceWith", el_replace_with, 0)
        .method("remove", el_remove, 0)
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
