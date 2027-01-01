//! Native V8 `HTMLOptionElement` (`327`), `HTMLOptGroupElement` (`328`), and
//! the named `Option(text, value, defaultSelected, selected)` constructor.

use super::state::{
    collect_select_option_ids, collect_select_option_ids_in_dom, find_form_owner_in_dom,
    is_option_selected, option_text_in_dom, option_value_in_dom, owning_select_of,
    select_selected_index, set_option_selected,
};
use crate::dom::NodeId;
use crate::dom::node::QualName;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{
    HTML_NS, get_attr, has_attr, set_attr, with_dom, with_dom_mut,
};
use crate::js_runtime::webidl::dom::element_attrs::{
    remove_attribute_internal, set_attribute_internal,
};
use crate::js_runtime::webidl::dom::wrapper::{
    DomNodeState, cache_wrapper, try_node_id, wrap_node,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

fn opt_get_form<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let owner = with_dom(s, |dom| {
        find_form_owner_in_dom(dom, owning_select_of(dom, id)?)
    })
    .flatten();
    match owner.and_then(|fid| wrap_node(s, fid)) {
        Some(f) => rv.set(f.into()),
        None => rv.set_null(),
    }
}

fn opt_get_label<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let val = with_dom(s, |dom| {
        get_attr(dom, id, "label")
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| option_text_in_dom(dom, id))
    })
    .unwrap_or_default();
    if let Some(st) = v8_str(s, &val) {
        rv.set(st.into());
    }
}

fn opt_set_label<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let this = a.this();
    if let (Some(id), Some(val)) = (try_node_id(s, this.into()), to_rust_string(s, a.get(0))) {
        set_attribute_internal(s, this, id, "label", val);
    }
}

fn opt_get_default_selected<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let b = try_node_id(s, a.this().into())
        .and_then(|id| with_dom(s, |dom| has_attr(dom, id, "selected")))
        .unwrap_or(false);
    rv.set_bool(b);
}

fn opt_set_default_selected<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let this = a.this();
    let Some(id) = try_node_id(s, this.into()) else {
        return;
    };
    if a.get(0).boolean_value(s) {
        set_attribute_internal(s, this, id, "selected", String::new());
    } else {
        let _ = remove_attribute_internal(s, this, id, "selected");
    }
}

fn opt_get_selected<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let selected = if is_option_selected(s, id) {
        true
    } else if let Some(sel_id) = with_dom(s, |dom| owning_select_of(dom, id)).flatten() {
        let idx = select_selected_index(s, sel_id);
        idx >= 0 && collect_select_option_ids(s, sel_id).get(idx as usize) == Some(&id)
    } else {
        false
    };
    rv.set_bool(selected);
}

fn opt_set_selected<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        let b = a.get(0).boolean_value(s);
        set_option_selected(s, id, b);
    }
}

fn opt_get_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let val = with_dom(s, |dom| option_value_in_dom(dom, id)).unwrap_or_default();
    if let Some(st) = v8_str(s, &val) {
        rv.set(st.into());
    }
}

fn opt_set_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let this = a.this();
    if let (Some(id), Some(val)) = (try_node_id(s, this.into()), to_rust_string(s, a.get(0))) {
        set_attribute_internal(s, this, id, "value", val);
    }
}

fn opt_get_text<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let val = with_dom(s, |dom| option_text_in_dom(dom, id)).unwrap_or_default();
    if let Some(st) = v8_str(s, &val) {
        rv.set(st.into());
    }
}

fn opt_set_text<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let (Some(id), Some(val)) = (try_node_id(s, a.this().into()), to_rust_string(s, a.get(0))) {
        let _ = with_dom_mut(s, |dom| dom.set_text_content(NodeId::from_raw(id), &val));
    }
}

fn opt_get_index<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let idx = with_dom(s, |dom| {
        let sel_id = owning_select_of(dom, id)?;
        collect_select_option_ids_in_dom(dom, sel_id)
            .iter()
            .position(|&oid| oid == id)
            .map(|i| i as i32)
    })
    .flatten()
    .unwrap_or(0);
    rv.set_int32(idx);
}

/// Named `Option(text, value, defaultSelected, selected)` constructor callback.
pub(super) fn option_named_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !args.is_construct_call() {
        throw_type_error(
            scope,
            "Failed to construct 'Option': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        );
        return;
    }
    let text = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let value_attr = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        Some(s)
    } else {
        None
    };
    let default_selected = args.length() >= 3 && args.get(2).boolean_value(scope);
    let selected = args.length() >= 4 && args.get(3).boolean_value(scope);

    let Some(node_id) = with_dom_mut(scope, |dom| {
        let opt = dom.create_element(QualName::with_ns(HTML_NS, "option"), Vec::new());
        let oid = opt.to_raw();
        if !text.is_empty() {
            let tn = dom.create_text(text);
            dom.append_child(opt, tn);
        }
        if let Some(v) = value_attr {
            set_attr(dom, oid, QualName::new("value"), v);
        }
        if default_selected {
            set_attr(dom, oid, QualName::new("selected"), String::new());
        }
        oid
    }) else {
        return;
    };

    if selected {
        set_option_selected(scope, node_id, true);
    }
    if let Some(obj) = WebIdlStore::new_instance(
        scope,
        InterfaceId::HtmlOptionElement,
        DomNodeState { node_id },
    ) {
        cache_wrapper(scope, node_id, obj);
        rv.set(obj.into());
    }
}

pub(super) fn install_option_and_optgroup(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlOptionElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::bool("disabled")])
        .getter("form", opt_get_form)
        .getter_setter("label", opt_get_label, opt_set_label)
        .getter_setter(
            "defaultSelected",
            opt_get_default_selected,
            opt_set_default_selected,
        )
        .getter_setter("selected", opt_get_selected, opt_set_selected)
        .getter_setter("value", opt_get_value, opt_set_value)
        .getter_setter("text", opt_get_text, opt_set_text)
        .getter("index", opt_get_index)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlOptGroupElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[ReflectAttr::bool("disabled"), ReflectAttr::str("label")])
        .finish();
}
