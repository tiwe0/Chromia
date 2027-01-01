//! Native V8 `HTMLInputElement` (`324`, inherits `HTMLElement`).

use super::selection::{
    limit_get_max_length, limit_get_min_length, limit_set_max_length, limit_set_min_length,
    sel_get_direction, sel_get_end, sel_get_start, sel_select, sel_set_direction, sel_set_end,
    sel_set_range_text, sel_set_selection_range, sel_set_start,
};
use super::state::{
    FormControlStore, find_first_element_by_id, get_input_value, input_type_of, is_input_checked,
    set_input_checked, tag_lower_of, tree_root_of,
};
use super::validity::{
    ctrl_check_validity, ctrl_get_form, ctrl_get_labels, ctrl_get_validation_message,
    ctrl_get_validity, ctrl_get_will_validate, ctrl_set_custom_validity, get_element_ref_private,
    set_element_ref_private,
};
use crate::js_runtime::webidl::blob::new_file_list;
use crate::js_runtime::webidl::builder::reflect::parse_html_f64;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, ReflectAttr, get_private, get_prop, set_private, throw_dom_exception,
    to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::wrapper::{get_cached_wrapper, try_node_id, wrap_node};
use crate::js_runtime::webidl::store::InterfaceId;
use deno_core::v8;

const PRIV_INPUT_FILES: &str = "__bo_input_files__";
const PRIV_POPOVER_TARGET: &str = "__bo_popover_target__";

fn input_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if let Some(s) = v8_str(scope, input_type_of(scope, id)) {
        rv.set(s.into());
    }
}

fn input_set_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    set_attribute_internal(scope, this, id, "type", val);
}

fn input_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let val = get_input_value(scope, id);
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn input_set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(val) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let ty = input_type_of(scope, id);
    if ty == "file" {
        if !val.is_empty() {
            throw_dom_exception(
                scope,
                "Failed to set the 'value' property on 'HTMLInputElement': This input element accepts a filename, which may only be programmatically set to the empty string.",
                "InvalidStateError",
            );
            return;
        }
        if let Some(empty_list) = new_file_list(scope, &[]) {
            set_private(scope, this, PRIV_INPUT_FILES, empty_list.into());
        }
        FormControlStore::ensure(scope);
        if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
            s.dirty_values.insert(id, String::new());
        }
        return;
    }
    if ty == "checkbox" || ty == "radio" {
        set_attribute_internal(scope, this, id, "value", val);
        return;
    }
    FormControlStore::ensure(scope);
    let len = val.encode_utf16().count() as u32;
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        s.dirty_values.insert(id, val);
        s.selection.insert(id, (len, len, "none"));
    }
}

fn input_get_checked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        rv.set_bool(is_input_checked(scope, id));
    }
}

fn input_set_checked<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(scope, args.this().into()) {
        let b = args.get(0).boolean_value(scope);
        set_input_checked(scope, id, b);
    }
}

fn input_get_indeterminate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let b = scope
        .get_slot::<FormControlStore>()
        .and_then(|s| s.indeterminate.get(&id).copied())
        .unwrap_or(false);
    rv.set_bool(b);
}

fn input_set_indeterminate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let b = args.get(0).boolean_value(scope);
    FormControlStore::ensure(scope);
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        s.indeterminate.insert(id, b);
    }
}

fn input_get_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let dl = with_dom(scope, |dom| {
        let list_id = get_attr(dom, id, "list").filter(|s| !s.is_empty())?;
        let target = find_first_element_by_id(dom, tree_root_of(dom, id), &list_id)?;
        (tag_lower_of(dom, target).as_deref() == Some("datalist")).then_some(target)
    })
    .flatten();
    match dl.and_then(|tid| wrap_node(scope, tid)) {
        Some(obj) => rv.set(obj.into()),
        None => rv.set_null(),
    }
}

fn input_get_files<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    if input_type_of(scope, id) != "file" {
        rv.set_null();
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_INPUT_FILES)
        && !existing.is_undefined()
    {
        rv.set(existing);
        return;
    }
    if let Some(list) = new_file_list(scope, &[]) {
        set_private(scope, this, PRIV_INPUT_FILES, list.into());
        rv.set(list.into());
    }
}

/// Assign a native `FileList` and `C:\fakepath\<basename>` (or `""`) value
/// onto an `<input type="file">` element from trusted Rust browser automation
/// without weakening JS-facing `HTMLInputElement.prototype.value` restrictions.
pub(crate) fn set_input_files_native(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    node_id: u32,
    file_list: v8::Local<v8::Object>,
    fakepath_value: String,
) {
    set_private(scope, el, PRIV_INPUT_FILES, file_list.into());
    FormControlStore::ensure(scope);
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        s.dirty_values.insert(node_id, fakepath_value);
    }
}

/// Reset the cached `FileList` slot on an `<input type="file">` wrapper if one
/// exists in the weak wrapper cache (used by `HTMLFormElement.prototype.reset`).
pub(crate) fn clear_input_files_if_wrapped(scope: &mut v8::PinScope, node_id: u32) {
    if let Some(el) = get_cached_wrapper(scope, node_id)
        && let Some(empty_list) = new_file_list(scope, &[])
    {
        set_private(scope, el, PRIV_INPUT_FILES, empty_list.into());
    }
}

fn extract_first_file_fakepath(scope: &mut v8::PinScope, obj: v8::Local<v8::Object>) -> String {
    let Some(first) = obj
        .get_index(scope, 0)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    else {
        return String::new();
    };
    let Some(raw_name) = get_prop(scope, first, "name").and_then(|v| to_rust_string(scope, v))
    else {
        return String::new();
    };
    let trimmed = raw_name.rsplit(['/', '\\']).next().unwrap_or(&raw_name);
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("C:\\fakepath\\{trimmed}")
    }
}

fn input_set_files<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    if input_type_of(scope, id) == "file" {
        let val = args.get(0);
        if val.is_null() {
            set_private(scope, this, PRIV_INPUT_FILES, val);
            FormControlStore::ensure(scope);
            if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
                s.dirty_values.insert(id, String::new());
            }
        } else if let Ok(obj) = v8::Local::<v8::Object>::try_from(val) {
            set_private(scope, this, PRIV_INPUT_FILES, obj.into());
            let fakepath = extract_first_file_fakepath(scope, obj);
            FormControlStore::ensure(scope);
            if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
                s.dirty_values.insert(id, fakepath);
            }
        }
    }
}

fn input_get_value_as_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if matches!(input_type_of(scope, id), "number" | "range") {
        let n = parse_html_f64(&get_input_value(scope, id)).unwrap_or(f64::NAN);
        rv.set_double(n);
    } else {
        rv.set_double(f64::NAN);
    }
}

fn input_set_value_as_number<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !matches!(input_type_of(scope, id), "number" | "range") {
        throw_dom_exception(
            scope,
            "Failed to set the 'valueAsNumber' property on 'HTMLInputElement': This input element does not support Number values.",
            "InvalidStateError",
        );
        return;
    }
    let Some(n) = args.get(0).number_value(scope) else {
        return;
    };
    FormControlStore::ensure(scope);
    let next = if n.is_finite() {
        n.to_string()
    } else {
        String::new()
    };
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        s.dirty_values.insert(id, next);
    }
}

fn input_get_value_as_date<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_some() {
        rv.set_null();
    }
}

fn input_set_value_as_date<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !matches!(input_type_of(scope, id), "date" | "month" | "week" | "time") {
        throw_dom_exception(
            scope,
            "Failed to set the 'valueAsDate' property on 'HTMLInputElement': This input element does not support Date values.",
            "InvalidStateError",
        );
    }
}

fn input_get_webkit_entries<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if try_node_id(scope, args.this().into()).is_some() {
        rv.set(v8::Array::new(scope, 0).into());
    }
}

fn input_step_delta(
    scope: &mut v8::PinScope,
    id: u32,
    args: v8::FunctionCallbackArguments,
    sign: f64,
) {
    if !matches!(input_type_of(scope, id), "number" | "range") {
        throw_dom_exception(
            scope,
            "Element does not support stepping.",
            "InvalidStateError",
        );
        return;
    }
    let n = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(v) = args.get(0).int32_value(scope) else {
            return;
        };
        v as f64
    } else {
        1.0
    };
    let step_attr = with_dom(scope, |dom| get_attr(dom, id, "step")).flatten();
    if step_attr
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("any"))
    {
        throw_dom_exception(
            scope,
            "Failed to step input: This form element does not have an allowed value step.",
            "InvalidStateError",
        );
        return;
    }
    let step = step_attr
        .as_deref()
        .and_then(parse_html_f64)
        .filter(|&v| v > 0.0)
        .unwrap_or(1.0);
    let cur = parse_html_f64(&get_input_value(scope, id)).unwrap_or(0.0);
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.dirty_values
            .insert(id, (cur + sign * n * step).to_string());
    }
}

fn input_step_up<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        input_step_delta(s, id, a, 1.0);
    }
}

fn input_step_down<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    if let Some(id) = try_node_id(s, a.this().into()) {
        input_step_delta(s, id, a, -1.0);
    }
}

fn noop_show_picker<'s>(
    _: &mut v8::PinScope<'s, '_>,
    _: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
}

pub(crate) fn get_popover_target_el<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    get_element_ref_private(s, a.this(), PRIV_POPOVER_TARGET, rv);
}

pub(crate) fn set_popover_target_el<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    set_element_ref_private(
        s,
        a.this(),
        PRIV_POPOVER_TARGET,
        a.get(0),
        "popoverTargetElement",
    );
}

pub(super) fn install_input(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlInputElement)
        .inherit(InterfaceId::HtmlElement)
        .reflect_attrs(&[
            ReflectAttr::str("accept"),
            ReflectAttr::str("alt"),
            ReflectAttr::str("autocomplete"),
            ReflectAttr::bool_attr("defaultChecked", "checked"),
            ReflectAttr::str_attr("dirName", "dirname"),
            ReflectAttr::bool("disabled"),
            ReflectAttr::action_url("formAction", "formaction"),
            ReflectAttr::str_attr("formEnctype", "formenctype"),
            ReflectAttr::str_attr("formMethod", "formmethod"),
            ReflectAttr::bool_attr("formNoValidate", "formnovalidate"),
            ReflectAttr::str_attr("formTarget", "formtarget"),
            ReflectAttr::ulong("height", "height", 0),
            ReflectAttr::str("max"),
            ReflectAttr::str("min"),
            ReflectAttr::bool("multiple"),
            ReflectAttr::str("name"),
            ReflectAttr::str("pattern"),
            ReflectAttr::str("placeholder"),
            ReflectAttr::bool_attr("readOnly", "readonly"),
            ReflectAttr::bool("required"),
            ReflectAttr::pos_ulong("size", "size", 20),
            ReflectAttr::url("src"),
            ReflectAttr::str("step"),
            ReflectAttr::str_attr("defaultValue", "value"),
            ReflectAttr::ulong("width", "width", 0),
            ReflectAttr::str("align"),
            ReflectAttr::str_attr("useMap", "usemap"),
            ReflectAttr::bool("webkitdirectory"),
            ReflectAttr::bool("incremental"),
            ReflectAttr::str_default("popoverTargetAction", "popovertargetaction", "toggle"),
        ])
        .getter_setter("checked", input_get_checked, input_set_checked)
        .getter("form", ctrl_get_form)
        .getter_setter("files", input_get_files, input_set_files)
        .getter_setter(
            "indeterminate",
            input_get_indeterminate,
            input_set_indeterminate,
        )
        .getter("list", input_get_list)
        .getter_setter("maxLength", limit_get_max_length, limit_set_max_length)
        .getter_setter("minLength", limit_get_min_length, limit_set_min_length)
        .getter_setter("type", input_get_type, input_set_type)
        .getter_setter("value", input_get_value, input_set_value)
        .getter_setter(
            "valueAsDate",
            input_get_value_as_date,
            input_set_value_as_date,
        )
        .getter_setter(
            "valueAsNumber",
            input_get_value_as_number,
            input_set_value_as_number,
        )
        .getter("willValidate", ctrl_get_will_validate)
        .getter("validity", ctrl_get_validity)
        .getter("validationMessage", ctrl_get_validation_message)
        .getter("labels", ctrl_get_labels)
        .getter_setter("selectionStart", sel_get_start, sel_set_start)
        .getter_setter("selectionEnd", sel_get_end, sel_set_end)
        .getter_setter("selectionDirection", sel_get_direction, sel_set_direction)
        .getter_setter(
            "popoverTargetElement",
            get_popover_target_el,
            set_popover_target_el,
        )
        .getter("webkitEntries", input_get_webkit_entries)
        .method("checkValidity", ctrl_check_validity, 0)
        .method("reportValidity", ctrl_check_validity, 0)
        .method("select", sel_select, 0)
        .method("setCustomValidity", ctrl_set_custom_validity, 1)
        .method("setRangeText", sel_set_range_text, 1)
        .method("setSelectionRange", sel_set_selection_range, 2)
        .method("showPicker", noop_show_picker, 0)
        .method("stepDown", input_step_down, 0)
        .method("stepUp", input_step_up, 0)
        .finish();
}
