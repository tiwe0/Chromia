//! Native V8 `HTMLMeterElement` (`334`), `HTMLProgressElement` (`335`), and
//! `HTMLOutputElement` (`336`).

use super::state::FormControlStore;
use super::validity::{
    ctrl_check_validity, ctrl_get_form, ctrl_get_labels, ctrl_get_validation_message,
    ctrl_get_validity, ctrl_get_will_validate, ctrl_set_custom_validity,
};
use crate::dom::NodeId;
use crate::js_runtime::webidl::builder::reflect::parse_html_f64;
use crate::js_runtime::webidl::builder::{
    throw_type_error, to_rust_string, v8_str, InterfaceBuilder, ReflectAttr,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom, with_dom_mut};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::wrapper::try_node_id;
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

fn meter_bounds(scope: &v8::PinScope, id: u32) -> (f64, f64) {
    with_dom(scope, |dom| {
        let min: f64 = get_attr(dom, id, "min")
            .as_deref()
            .and_then(parse_html_f64)
            .unwrap_or(0.0);
        let max_raw: f64 = get_attr(dom, id, "max")
            .as_deref()
            .and_then(parse_html_f64)
            .unwrap_or(1.0);
        (min, max_raw.max(min))
    })
    .unwrap_or((0.0, 1.0))
}

fn meter_set_f64(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    attr: &str,
    val: v8::Local<v8::Value>,
) {
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(n) = val.number_value(scope) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(scope, "The provided double value is non-finite.");
        return;
    }
    set_attribute_internal(scope, this, id, attr, n.to_string());
}

fn meter_get_min<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        rv.set_double(meter_bounds(s, id).0);
    }
}

fn meter_set_min<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    meter_set_f64(s, a.this(), "min", a.get(0));
}

fn meter_get_max<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        rv.set_double(meter_bounds(s, id).1);
    }
}

fn meter_set_max<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    meter_set_f64(s, a.this(), "max", a.get(0));
}

fn meter_get_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let (min, max) = meter_bounds(s, id);
    let raw = with_dom(s, |dom| get_attr(dom, id, "value"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .unwrap_or(0.0);
    rv.set_double(raw.clamp(min, max));
}

fn meter_set_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    meter_set_f64(s, a.this(), "value", a.get(0));
}

fn meter_get_low<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let (min, max) = meter_bounds(s, id);
    let raw = with_dom(s, |dom| get_attr(dom, id, "low"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .unwrap_or(min);
    rv.set_double(raw.clamp(min, max));
}

fn meter_set_low<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    meter_set_f64(s, a.this(), "low", a.get(0));
}

fn meter_get_high<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let (min, max) = meter_bounds(s, id);
    let low = with_dom(s, |dom| get_attr(dom, id, "low"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .unwrap_or(min)
        .clamp(min, max);
    let raw = with_dom(s, |dom| get_attr(dom, id, "high"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .unwrap_or(max);
    rv.set_double(raw.clamp(low, max));
}

fn meter_set_high<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    meter_set_f64(s, a.this(), "high", a.get(0));
}

fn meter_get_optimum<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let (min, max) = meter_bounds(s, id);
    let raw = with_dom(s, |dom| get_attr(dom, id, "optimum"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .unwrap_or((min + max) * 0.5);
    rv.set_double(raw.clamp(min, max));
}

fn meter_set_optimum<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    meter_set_f64(s, a.this(), "optimum", a.get(0));
}

fn progress_max(scope: &v8::PinScope, id: u32) -> f64 {
    with_dom(scope, |dom| get_attr(dom, id, "max"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .filter(|&v| v > 0.0)
        .unwrap_or(1.0)
}

fn progress_get_max<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        rv.set_double(progress_max(s, id));
    }
}

fn progress_set_max<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let this = a.this();
    let Some(id) = try_node_id(s, this.into()) else {
        return;
    };
    let Some(n) = a.get(0).number_value(s) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(s, "The provided double value is non-finite.");
        return;
    }
    if n > 0.0 {
        set_attribute_internal(s, this, id, "max", n.to_string());
    }
}

fn progress_get_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let max = progress_max(s, id);
    let val = with_dom(s, |dom| get_attr(dom, id, "value"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .filter(|&v| v >= 0.0)
        .map(|v| v.min(max))
        .unwrap_or(0.0);
    rv.set_double(val);
}

fn progress_set_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    let this = a.this();
    let Some(id) = try_node_id(s, this.into()) else {
        return;
    };
    let Some(n) = a.get(0).number_value(s) else {
        return;
    };
    if !n.is_finite() {
        throw_type_error(s, "The provided double value is non-finite.");
        return;
    }
    set_attribute_internal(s, this, id, "value", n.max(0.0).to_string());
}

fn progress_get_position<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let raw = with_dom(s, |dom| get_attr(dom, id, "value"))
        .flatten()
        .as_deref()
        .and_then(parse_html_f64)
        .filter(|&v| v >= 0.0);
    match raw {
        Some(v) => rv.set_double((v / progress_max(s, id)).clamp(0.0, 1.0)),
        None => rv.set_double(-1.0),
    }
}

fn output_get_type<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(s, a.this().into()).is_some() {
        if let Some(st) = v8_str(s, "output") {
            rv.set(st.into());
        }
    }
}

fn output_get_value<'s>(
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

fn output_set_value<'s>(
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
    let already_dirty = s
        .get_slot::<FormControlStore>()
        .is_some_and(|st| st.dirty_values.contains_key(&id));
    if !already_dirty {
        let orig = with_dom(s, |dom| dom.text_content(NodeId::from_raw(id))).unwrap_or_default();
        if let Some(st) = s.get_slot_mut::<FormControlStore>() {
            st.dirty_values.insert(id, orig);
        }
    }
    let _ = with_dom_mut(s, |dom| dom.set_text_content(NodeId::from_raw(id), &val));
}

fn output_get_default_value<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(s, a.this().into()) else {
        return;
    };
    let val = s
        .get_slot::<FormControlStore>()
        .and_then(|st| st.dirty_values.get(&id).cloned())
        .unwrap_or_else(|| {
            with_dom(s, |dom| dom.text_content(NodeId::from_raw(id))).unwrap_or_default()
        });
    if let Some(st) = v8_str(s, &val) {
        rv.set(st.into());
    }
}

fn output_set_default_value<'s>(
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
    if s.get_slot::<FormControlStore>()
        .is_some_and(|st| st.dirty_values.contains_key(&id))
    {
        if let Some(st) = s.get_slot_mut::<FormControlStore>() {
            st.dirty_values.insert(id, val);
        }
    } else {
        let _ = with_dom_mut(s, |dom| dom.set_text_content(NodeId::from_raw(id), &val));
    }
}

pub(super) fn install_meter_progress_output(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlMeterElement)
        .inherit(InterfaceId::HtmlElement)
        .getter_setter("value", meter_get_value, meter_set_value)
        .getter_setter("min", meter_get_min, meter_set_min)
        .getter_setter("max", meter_get_max, meter_set_max)
        .getter_setter("low", meter_get_low, meter_set_low)
        .getter_setter("high", meter_get_high, meter_set_high)
        .getter_setter("optimum", meter_get_optimum, meter_set_optimum)
        .getter("labels", ctrl_get_labels)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlProgressElement)
        .inherit(InterfaceId::HtmlElement)
        .getter_setter("value", progress_get_value, progress_set_value)
        .getter_setter("max", progress_get_max, progress_set_max)
        .getter("position", progress_get_position)
        .getter("labels", ctrl_get_labels)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlOutputElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::token_list("htmlFor", "for"),
            ReflectAttr::str("name"),
        ])
        .getter("form", ctrl_get_form)
        .getter("type", output_get_type)
        .getter_setter(
            "defaultValue",
            output_get_default_value,
            output_set_default_value,
        )
        .getter_setter("value", output_get_value, output_set_value)
        .getter("willValidate", ctrl_get_will_validate)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", ctrl_get_validation_message)
        .getter("labels", ctrl_get_labels)
        .method("checkValidity", ctrl_check_validity, 0)
        .method("reportValidity", ctrl_check_validity, 0)
        .method("setCustomValidity", ctrl_set_custom_validity, 1)
        .finish();
}
