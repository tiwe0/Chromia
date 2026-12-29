//! Native V8 form controls: `HTMLButtonElement` (`325`), `HTMLTextAreaElement`
//! (`329`), `HTMLLabelElement` (`330`), `HTMLFieldSetElement` (`331`),
//! `HTMLLegendElement` (`332`), and `HTMLDataListElement` (`333`).

use super::input_el::{get_popover_target_el, set_popover_target_el};
use super::selection::{
    limit_get_max_length, limit_get_min_length, limit_set_max_length, limit_set_min_length,
    sel_get_direction, sel_get_end, sel_get_start, sel_select, sel_set_direction, sel_set_end,
    sel_set_range_text, sel_set_selection_range, sel_set_start,
};
use super::state::{
    find_first_element_by_id, find_form_owner_in_dom, first_labelable_descendant,
    get_textarea_value, is_labelable_tag, is_listed_form_tag, tag_lower_of, tree_root_of,
    FormControlStore,
};
use super::validity::{
    ctrl_check_validity, ctrl_get_form, ctrl_get_labels, ctrl_get_validation_message,
    ctrl_get_validity, ctrl_get_will_validate, ctrl_set_custom_validity, get_element_ref_private,
    set_element_ref_private,
};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::{to_rust_string, v8_str, InterfaceBuilder, ReflectAttr};
use crate::js_runtime::webidl::collections::new_html_collection;
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom, with_dom_mut};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

const PRIV_COMMAND_FOR: &str = "__bo_command_for__";
const PRIV_INTEREST_FOR: &str = "__bo_interest_for__";

fn btn_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let ty = match with_dom(scope, |dom| get_attr(dom, id, "type"))
        .flatten()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "reset" => "reset",
        "button" => "button",
        _ => "submit",
    };
    if let Some(s) = v8_str(scope, ty) {
        rv.set(s.into());
    }
}

fn btn_set_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if let (Some(id), Some(val)) = (
        try_node_id(scope, this.into()),
        to_rust_string(scope, args.get(0)),
    ) {
        set_attribute_internal(scope, this, id, "type", val);
    }
}

fn btn_get_command_for<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_element_ref_private(s, a.this(), PRIV_COMMAND_FOR, rv);
}

fn btn_set_command_for<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    set_element_ref_private(s, a.this(), PRIV_COMMAND_FOR, a.get(0), "commandForElement");
}

fn btn_get_interest_for<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_element_ref_private(s, a.this(), PRIV_INTEREST_FOR, rv);
}

fn btn_set_interest_for<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    set_element_ref_private(
        s,
        a.this(),
        PRIV_INTEREST_FOR,
        a.get(0),
        "interestForElement",
    );
}

fn ta_get_type<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(s, a.this().into()).is_some() {
        if let Some(st) = v8_str(s, "textarea") {
            rv.set(st.into());
        }
    }
}

fn ta_get_default_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        let val = with_dom(s, |dom| dom.text_content(NodeId::from_raw(id))).unwrap_or_default();
        if let Some(st) = v8_str(s, &val) {
            rv.set(st.into());
        }
    }
}

fn ta_set_default_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let (Some(id), Some(val)) = (try_node_id(s, a.this().into()), to_rust_string(s, a.get(0))) {
        let _ = with_dom_mut(s, |dom| dom.set_text_content(NodeId::from_raw(id), &val));
    }
}

fn ta_get_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        let val = get_textarea_value(s, id);
        if let Some(st) = v8_str(s, &val) {
            rv.set(st.into());
        }
    }
}

fn ta_set_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let Some(val) = to_rust_string(s, a.get(0)) else {
        return;
    };
    FormControlStore::ensure(s);
    let len = val.encode_utf16().count() as u32;
    if let Some(st) = s.get_slot_mut::<FormControlStore>() {
        st.dirty_values.insert(id, val);
        st.selection.insert(id, (len, len, "none"));
    }
}

fn ta_get_text_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        rv.set_uint32(get_textarea_value(s, id).encode_utf16().count() as u32);
    }
}

fn label_find_control(scope: &v8::PinScope, label_id: u32) -> Option<u32> {
    with_dom(scope, |dom| {
        if let Some(for_id) = get_attr(dom, label_id, "for") {
            if !for_id.is_empty() {
                let target = find_first_element_by_id(dom, tree_root_of(dom, label_id), &for_id)?;
                return is_labelable_tag(dom, target).then_some(target);
            }
            return None;
        }
        first_labelable_descendant(dom, NodeId::from_raw(label_id))
    })
    .flatten()
}

fn label_get_control<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    match label_find_control(s, id).and_then(|cid| wrap_node(s, cid)) {
        Some(el) => rv.set(el.into()),
        None => rv.set_null(),
    }
}

fn label_get_form<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let form = label_find_control(s, id)
        .and_then(|cid| with_dom(s, |dom| find_form_owner_in_dom(dom, cid)).flatten());
    match form.and_then(|fid| wrap_node(s, fid)) {
        Some(f) => rv.set(f.into()),
        None => rv.set_null(),
    }
}

fn fieldset_get_type<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(s, a.this().into()).is_some() {
        if let Some(st) = v8_str(s, "fieldset") {
            rv.set(st.into());
        }
    }
}

fn fieldset_get_elements<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let ids = with_dom(s, |dom| {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = dom
            .children(NodeId::from_raw(id))
            .into_iter()
            .rev()
            .collect();
        let mut visited = 0usize;
        while let Some(nid) = stack.pop() {
            visited += 1;
            if visited > 100_000 {
                break;
            }
            let raw = nid.to_raw();
            if tag_lower_of(dom, raw).is_some_and(|t| is_listed_form_tag(&t)) {
                out.push(raw);
            }
            for kid in dom.children(nid).into_iter().rev() {
                stack.push(kid);
            }
        }
        out
    })
    .unwrap_or_default();
    let items: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|cid| wrap_node(s, cid).map(Into::into))
        .collect();
    if let Some(hc) = new_html_collection(s, &items) {
        rv.set(hc.into());
    }
}

fn legend_get_form<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let owner = with_dom(s, |dom| {
        let parent = dom.get(NodeId::from_raw(id))?.parent?;
        (tag_lower_of(dom, parent.to_raw()).as_deref() == Some("fieldset"))
            .then(|| find_form_owner_in_dom(dom, parent.to_raw()))
            .flatten()
    })
    .flatten();
    match owner.and_then(|fid| wrap_node(s, fid)) {
        Some(f) => rv.set(f.into()),
        None => rv.set_null(),
    }
}

fn datalist_get_options<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let ids = with_dom(s, |dom| {
        dom.get_elements_by_tag_name(NodeId::from_raw(id), "option")
            .into_iter()
            .map(NodeId::to_raw)
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    let items: Vec<v8::Local<v8::Value>> = ids
        .into_iter()
        .filter_map(|oid| wrap_node(s, oid).map(Into::into))
        .collect();
    if let Some(hc) = new_html_collection(s, &items) {
        rv.set(hc.into());
    }
}

pub(super) fn install_other_controls(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlButtonElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::bool("disabled"),
            ReflectAttr::url_attr("formAction", "formaction"),
            ReflectAttr::str_attr("formEnctype", "formenctype"),
            ReflectAttr::str_attr("formMethod", "formmethod"),
            ReflectAttr::bool_attr("formNoValidate", "formnovalidate"),
            ReflectAttr::str_attr("formTarget", "formtarget"),
            ReflectAttr::str("name"),
            ReflectAttr::str("value"),
            ReflectAttr::str_default("popoverTargetAction", "popovertargetaction", "toggle"),
            ReflectAttr::str("command"),
        ])
        .getter("form", ctrl_get_form)
        .getter_setter("type", btn_get_type, btn_set_type)
        .getter("willValidate", ctrl_get_will_validate)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", ctrl_get_validation_message)
        .getter("labels", ctrl_get_labels)
        .getter_setter(
            "popoverTargetElement",
            get_popover_target_el,
            set_popover_target_el,
        )
        .getter_setter(
            "commandForElement",
            btn_get_command_for,
            btn_set_command_for,
        )
        .getter_setter(
            "interestForElement",
            btn_get_interest_for,
            btn_set_interest_for,
        )
        .method("checkValidity", ctrl_check_validity, 0)
        .method("reportValidity", ctrl_check_validity, 0)
        .method("setCustomValidity", ctrl_set_custom_validity, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlTextAreaElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str("autocomplete"),
            ReflectAttr::pos_ulong("cols", "cols", 20),
            ReflectAttr::str_attr("dirName", "dirname"),
            ReflectAttr::bool("disabled"),
            ReflectAttr::str("name"),
            ReflectAttr::str("placeholder"),
            ReflectAttr::bool_attr("readOnly", "readonly"),
            ReflectAttr::bool("required"),
            ReflectAttr::pos_ulong("rows", "rows", 2),
            ReflectAttr::str("wrap"),
        ])
        .getter("form", ctrl_get_form)
        .getter_setter("maxLength", limit_get_max_length, limit_set_max_length)
        .getter_setter("minLength", limit_get_min_length, limit_set_min_length)
        .getter("type", ta_get_type)
        .getter_setter("defaultValue", ta_get_default_value, ta_set_default_value)
        .getter_setter("value", ta_get_value, ta_set_value)
        .getter("textLength", ta_get_text_length)
        .getter("willValidate", ctrl_get_will_validate)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", ctrl_get_validation_message)
        .getter("labels", ctrl_get_labels)
        .getter_setter("selectionStart", sel_get_start, sel_set_start)
        .getter_setter("selectionEnd", sel_get_end, sel_set_end)
        .getter_setter("selectionDirection", sel_get_direction, sel_set_direction)
        .method("checkValidity", ctrl_check_validity, 0)
        .method("reportValidity", ctrl_check_validity, 0)
        .method("select", sel_select, 0)
        .method("setCustomValidity", ctrl_set_custom_validity, 1)
        .method("setRangeText", sel_set_range_text, 1)
        .method("setSelectionRange", sel_set_selection_range, 2)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlLabelElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::str_attr("htmlFor", "for")])
        .getter("form", label_get_form)
        .getter("control", label_get_control)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlFieldSetElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::bool("disabled"), ReflectAttr::str("name")])
        .getter("form", ctrl_get_form)
        .getter("type", fieldset_get_type)
        .getter("elements", fieldset_get_elements)
        .getter("willValidate", ctrl_get_will_validate)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", ctrl_get_validation_message)
        .method("checkValidity", ctrl_check_validity, 0)
        .method("reportValidity", ctrl_check_validity, 0)
        .method("setCustomValidity", ctrl_set_custom_validity, 1)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlLegendElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::str("align")])
        .getter("form", legend_get_form)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlDataListElement)
        .inherit(InterfaceId::HtmlElement)
        .getter("options", datalist_get_options)
        .finish();
}
