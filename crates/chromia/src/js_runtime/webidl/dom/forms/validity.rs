//! Native V8 `ValidityState` (`InterfaceId::ValidityState`, `344`), constraint
//! validation algorithms, and shared form control callbacks (`form`, `labels`,
//! `willValidate`, `validity`, `validationMessage`, `checkValidity`,
//! `setCustomValidity`, and private `Element` ref accessors).

use super::state::{
    FormControlStore, collect_form_listed_ids_in_dom, collect_select_option_ids,
    collect_select_option_ids_in_dom, find_form_owner_in_dom, get_input_value, get_textarea_value,
    input_type_of, is_input_checked, labels_node_list, normalize_input_type, option_value_in_dom,
    select_selected_index, tag_lower_of,
};
use crate::dom::{Dom, NodeId};
use crate::js_runtime::webidl::builder::reflect::{parse_html_f64, parse_html_i32};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, set_private, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, has_attr, with_dom, with_dom_mut};
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::events::{dispatch_event_on, new_event};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

const PRIV_EL_VALIDITY: &str = "__bo_el_validity__";

/// Pure-POD slab state for a `ValidityState` instance.
#[derive(Debug, Clone, Copy)]
struct ValidityStatePod {
    node_id: u32,
}

/// Computed snapshot of all 11 WHATWG HTML §4.10.20 validity flags.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ValidityFlags {
    pub value_missing: bool,
    pub type_mismatch: bool,
    pub pattern_mismatch: bool,
    pub too_long: bool,
    pub too_short: bool,
    pub range_underflow: bool,
    pub range_overflow: bool,
    pub step_mismatch: bool,
    pub bad_input: bool,
    pub custom_error: bool,
}

impl ValidityFlags {
    pub fn valid(self) -> bool {
        !(self.value_missing
            || self.type_mismatch
            || self.pattern_mismatch
            || self.too_long
            || self.too_short
            || self.range_underflow
            || self.range_overflow
            || self.step_mismatch
            || self.bad_input
            || self.custom_error)
    }
}

pub(crate) fn is_disabled_or_in_disabled_fieldset(dom: &Dom, id: u32) -> bool {
    if has_attr(dom, id, "disabled") {
        return true;
    }
    let mut cur = dom.get(NodeId::from_raw(id)).and_then(|n| n.parent);
    let mut prev = NodeId::from_raw(id);
    for _ in 0..256 {
        let Some(nid) = cur else { break };
        if tag_lower_of(dom, nid.to_raw()).as_deref() == Some("fieldset")
            && has_attr(dom, nid.to_raw(), "disabled")
        {
            let first_legend = dom
                .children(nid)
                .into_iter()
                .find(|&c| tag_lower_of(dom, c.to_raw()).as_deref() == Some("legend"));
            if first_legend != Some(prev) {
                return true;
            }
        }
        if tag_lower_of(dom, nid.to_raw()).as_deref() == Some("datalist") {
            return true;
        }
        prev = nid;
        cur = dom.get(nid).and_then(|n| n.parent);
    }
    false
}

pub(crate) fn compute_will_validate(scope: &v8::PinScope, id: u32) -> bool {
    with_dom(scope, |dom| {
        let Some(tag) = tag_lower_of(dom, id) else {
            return false;
        };
        if is_disabled_or_in_disabled_fieldset(dom, id) {
            return false;
        }
        match tag.as_str() {
            "fieldset" | "output" => false,
            "input" => {
                if has_attr(dom, id, "readonly") {
                    return false;
                }
                let ty = get_attr(dom, id, "type")
                    .as_deref()
                    .map(normalize_input_type)
                    .unwrap_or("text");
                !matches!(ty, "hidden" | "reset" | "button")
            }
            "button" => {
                let ty = get_attr(dom, id, "type")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                !matches!(ty.as_str(), "button" | "reset")
            }
            "textarea" => !has_attr(dom, id, "readonly"),
            "select" => true,
            _ => false,
        }
    })
    .unwrap_or(false)
}

fn check_pattern_mismatch(scope: &mut v8::PinScope, pattern: &str, value: &str) -> bool {
    if pattern.is_empty() || value.is_empty() {
        return false;
    }
    let anchored = format!("^(?:{pattern})$");
    v8::tc_scope!(let tc, scope);
    let Some(pat_s) = v8_str(tc, &anchored) else {
        return false;
    };
    let Some(val_s) = v8_str(tc, value) else {
        return false;
    };
    let Some(re) = v8::RegExp::new(tc, pat_s, v8::RegExpCreationFlags::UNICODE) else {
        return false;
    };
    let matched = re.exec(tc, val_s);
    !tc.has_caught() && matched.is_none()
}

fn is_valid_email(v: &str) -> bool {
    let Some((local, domain)) = v.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !v.chars().any(char::is_whitespace)
}

fn check_len_limits(scope: &v8::PinScope, id: u32, val: &str, flags: &mut ValidityFlags) {
    let u16_len = val.encode_utf16().count();
    if let Some(max_l) = with_dom(scope, |dom| get_attr(dom, id, "maxlength"))
        .flatten()
        .as_deref()
        .and_then(parse_html_i32)
        .filter(|&n| n >= 0)
        && u16_len > max_l as usize
    {
        flags.too_long = true;
    }
    if let Some(min_l) = with_dom(scope, |dom| get_attr(dom, id, "minlength"))
        .flatten()
        .as_deref()
        .and_then(parse_html_i32)
        .filter(|&n| n >= 0)
        && u16_len < min_l as usize
    {
        flags.too_short = true;
    }
}

pub(crate) fn compute_validity_flags(scope: &mut v8::PinScope, id: u32) -> ValidityFlags {
    let mut flags = ValidityFlags::default();
    let custom_msg = scope
        .get_slot::<FormControlStore>()
        .and_then(|s| s.custom_validity.get(&id).cloned())
        .unwrap_or_default();
    if !custom_msg.is_empty() {
        flags.custom_error = true;
    }

    let tag = with_dom(scope, |dom| tag_lower_of(dom, id))
        .flatten()
        .unwrap_or_default();
    let required = with_dom(scope, |dom| has_attr(dom, id, "required")).unwrap_or(false);

    match tag.as_str() {
        "input" => {
            let ty = input_type_of(scope, id);
            let val = get_input_value(scope, id);
            let dirty = scope
                .get_slot::<FormControlStore>()
                .is_some_and(|s| s.dirty_values.contains_key(&id));
            if required {
                if ty == "checkbox" || ty == "radio" {
                    if !is_input_checked(scope, id) {
                        flags.value_missing = true;
                    }
                } else if val.is_empty() {
                    flags.value_missing = true;
                }
            }
            if !val.is_empty() {
                if (ty == "email" && !is_valid_email(&val))
                    || (ty == "url" && url::Url::parse(&val).is_err())
                {
                    flags.type_mismatch = true;
                }
                if let Some(pat) = with_dom(scope, |dom| get_attr(dom, id, "pattern")).flatten()
                    && check_pattern_mismatch(scope, &pat, &val)
                {
                    flags.pattern_mismatch = true;
                }
                if dirty {
                    check_len_limits(scope, id, &val, &mut flags);
                }
                if ty == "number" || ty == "range" {
                    if let Some(num) = parse_html_f64(&val) {
                        if let Some(min_v) = with_dom(scope, |dom| get_attr(dom, id, "min"))
                            .flatten()
                            .as_deref()
                            .and_then(parse_html_f64)
                            && num < min_v
                        {
                            flags.range_underflow = true;
                        }
                        if let Some(max_v) = with_dom(scope, |dom| get_attr(dom, id, "max"))
                            .flatten()
                            .as_deref()
                            .and_then(parse_html_f64)
                            && num > max_v
                        {
                            flags.range_overflow = true;
                        }
                        if let Some(step_s) =
                            with_dom(scope, |dom| get_attr(dom, id, "step")).flatten()
                            && !step_s.eq_ignore_ascii_case("any")
                            && let Some(step) = parse_html_f64(&step_s).filter(|&s| s > 0.0)
                        {
                            let base: f64 = with_dom(scope, |dom| get_attr(dom, id, "min"))
                                .flatten()
                                .as_deref()
                                .and_then(parse_html_f64)
                                .unwrap_or(0.0);
                            let rem = ((num - base) / step).fract().abs();
                            if rem > 1e-9 && (1.0 - rem) > 1e-9 {
                                flags.step_mismatch = true;
                            }
                        }
                    } else if ty == "number" {
                        flags.bad_input = true;
                    }
                }
            }
        }
        "textarea" => {
            let val = get_textarea_value(scope, id);
            if required && val.is_empty() {
                flags.value_missing = true;
            }
            let dirty = scope
                .get_slot::<FormControlStore>()
                .is_some_and(|s| s.dirty_values.contains_key(&id));
            if dirty && !val.is_empty() {
                check_len_limits(scope, id, &val, &mut flags);
            }
        }
        "select" if required => {
            let idx = select_selected_index(scope, id);
            if idx < 0 {
                flags.value_missing = true;
            } else {
                let opts = collect_select_option_ids(scope, id);
                if let Some(&oid) = opts.get(idx as usize) {
                    let v =
                        with_dom(scope, |dom| option_value_in_dom(dom, oid)).unwrap_or_default();
                    if v.is_empty() {
                        flags.value_missing = true;
                    }
                }
            }
        }
        _ => {}
    }

    flags
}

pub(crate) fn compute_validation_message(scope: &mut v8::PinScope, id: u32) -> String {
    if !compute_will_validate(scope, id) {
        return String::new();
    }
    let flags = compute_validity_flags(scope, id);
    if flags.valid() {
        return String::new();
    }
    if flags.custom_error {
        return scope
            .get_slot::<FormControlStore>()
            .and_then(|s| s.custom_validity.get(&id).cloned())
            .unwrap_or_default();
    }
    if flags.value_missing {
        return "Please fill out this field.".to_string();
    }
    if flags.type_mismatch {
        return "Please enter a valid value.".to_string();
    }
    if flags.pattern_mismatch {
        return "Please match the requested format.".to_string();
    }
    if flags.too_long {
        return "Please shorten this text.".to_string();
    }
    if flags.too_short {
        return "Please lengthen this text.".to_string();
    }
    if flags.range_underflow {
        return "Value must be greater than or equal to the minimum.".to_string();
    }
    if flags.range_overflow {
        return "Value must be less than or equal to the maximum.".to_string();
    }
    if flags.step_mismatch || flags.bad_input {
        return "Please enter a valid value.".to_string();
    }
    String::new()
}

pub(crate) fn get_or_create_validity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    el: v8::Local<v8::Object>,
    node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, el, PRIV_EL_VALIDITY)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::ValidityState,
        ValidityStatePod { node_id },
    )?;
    set_private(scope, el, PRIV_EL_VALIDITY, obj.into());
    Some(obj)
}

pub(crate) fn check_validity_common(
    scope: &mut v8::PinScope,
    el: v8::Local<v8::Object>,
    id: u32,
) -> bool {
    if !compute_will_validate(scope, id) || compute_validity_flags(scope, id).valid() {
        return true;
    }
    if let Some(ev) = new_event(scope, "invalid", false, true) {
        let _ = dispatch_event_on(scope, el, ev);
    }
    false
}

pub(crate) fn ctrl_get_form<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let owner = with_dom(scope, |dom| find_form_owner_in_dom(dom, id)).flatten();
    match owner.and_then(|fid| wrap_node(scope, fid)) {
        Some(f) => rv.set(f.into()),
        None => rv.set_null(),
    }
}

pub(crate) fn ctrl_get_labels<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if let Some(nl) = labels_node_list(scope, id) {
        rv.set(nl.into());
    }
}

pub(crate) fn ctrl_get_will_validate<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    rv.set_bool(compute_will_validate(scope, id));
}

pub(crate) fn ctrl_get_validity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    if let Some(v) = get_or_create_validity(scope, this, id) {
        rv.set(v.into());
    }
}

pub(crate) fn ctrl_get_validation_message<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let msg = compute_validation_message(scope, id);
    if let Some(s) = v8_str(scope, &msg) {
        rv.set(s.into());
    }
}

pub(crate) fn ctrl_check_validity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    rv.set_bool(check_validity_common(scope, this, id));
}

pub(crate) fn ctrl_set_custom_validity<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setCustomValidity': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let Some(msg) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    FormControlStore::ensure(scope);
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        if msg.is_empty() {
            s.custom_validity.remove(&id);
        } else {
            s.custom_validity.insert(id, msg);
        }
    }
}

pub(crate) fn get_element_ref_private<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<v8::Object>,
    key: &str,
    mut rv: v8::ReturnValue,
) {
    if let Some(val) = get_private(scope, this, key)
        && val.is_object()
    {
        rv.set(val);
        return;
    }
    rv.set_null();
}

pub(crate) fn set_element_ref_private(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
    key: &str,
    val: v8::Local<v8::Value>,
    prop_name: &str,
) {
    if val.is_null_or_undefined() {
        set_private(scope, this, key, v8::null(scope).into());
        return;
    }
    if !WebIdlStore::is_instance(scope, val, InterfaceId::Element) {
        throw_type_error(
            scope,
            &format!("Failed to set the '{prop_name}' property: value is not of type 'Element'."),
        );
        return;
    }
    set_private(scope, this, key, val);
}

pub(crate) fn reset_descendant_controls(scope: &mut v8::PinScope, form_id: u32) {
    let (ids, output_ids, file_input_ids) = with_dom(scope, |dom| {
        let mut out = collect_form_listed_ids_in_dom(dom, form_id);
        let mut outputs = Vec::new();
        let mut file_inputs = Vec::new();
        let mut extra = Vec::new();
        for &cid in &out {
            match tag_lower_of(dom, cid).as_deref() {
                Some("select") => extra.extend(collect_select_option_ids_in_dom(dom, cid)),
                Some("output") => outputs.push(cid),
                Some("input")
                    if get_attr(dom, cid, "type")
                        .is_some_and(|t| t.eq_ignore_ascii_case("file")) =>
                {
                    file_inputs.push(cid);
                }
                _ => {}
            }
        }
        out.extend(extra);
        (out, outputs, file_inputs)
    })
    .unwrap_or_default();
    let mut outputs_to_restore: Vec<(u32, String)> = Vec::new();
    if let Some(s) = scope.get_slot_mut::<FormControlStore>() {
        for oid in output_ids {
            if let Some(orig) = s.dirty_values.remove(&oid) {
                outputs_to_restore.push((oid, orig));
            }
        }
        for id in ids {
            s.dirty_values.remove(&id);
            s.dirty_checked.remove(&id);
            s.indeterminate.remove(&id);
            s.option_selected.remove(&id);
        }
    }
    for fid in file_input_ids {
        super::input_el::clear_input_files_if_wrapped(scope, fid);
    }
    if !outputs_to_restore.is_empty() {
        let _ = with_dom_mut(scope, |dom| {
            for (oid, orig) in outputs_to_restore {
                dom.set_text_content(NodeId::from_raw(oid), &orig);
            }
        });
    }
}

fn vs_node_id(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<u32> {
    WebIdlStore::with_state::<ValidityStatePod, _>(
        scope,
        obj.into(),
        InterfaceId::ValidityState,
        |s| s.node_id,
    )
}

macro_rules! vs_getter {
    ($fn_name:ident, $field:ident) => {
        fn $fn_name<'s>(
            scope: &mut v8::PinScope<'s, '_>,
            args: v8::FunctionCallbackArguments<'s>,
            mut rv: v8::ReturnValue,
        ) {
            let Some(id) = vs_node_id(scope, args.this()) else {
                return;
            };
            rv.set_bool(compute_validity_flags(scope, id).$field);
        }
    };
}

vs_getter!(vs_value_missing, value_missing);
vs_getter!(vs_type_mismatch, type_mismatch);
vs_getter!(vs_pattern_mismatch, pattern_mismatch);
vs_getter!(vs_too_long, too_long);
vs_getter!(vs_too_short, too_short);
vs_getter!(vs_range_underflow, range_underflow);
vs_getter!(vs_range_overflow, range_overflow);
vs_getter!(vs_step_mismatch, step_mismatch);
vs_getter!(vs_bad_input, bad_input);
vs_getter!(vs_custom_error, custom_error);

fn vs_valid<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = vs_node_id(scope, args.this()) else {
        return;
    };
    rv.set_bool(compute_validity_flags(scope, id).valid());
}

pub(super) fn install_validity_state(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::ValidityState)
        .getter("valueMissing", vs_value_missing)
        .getter("typeMismatch", vs_type_mismatch)
        .getter("patternMismatch", vs_pattern_mismatch)
        .getter("tooLong", vs_too_long)
        .getter("tooShort", vs_too_short)
        .getter("rangeUnderflow", vs_range_underflow)
        .getter("rangeOverflow", vs_range_overflow)
        .getter("stepMismatch", vs_step_mismatch)
        .getter("badInput", vs_bad_input)
        .getter("customError", vs_custom_error)
        .getter("valid", vs_valid)
        .finish();
}
