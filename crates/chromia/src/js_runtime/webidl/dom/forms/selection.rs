//! Shared text selection (`selectionStart`, `selectionEnd`,
//! `selectionDirection`, `select`, `setSelectionRange`, `setRangeText`) and
//! `maxLength`/`minLength` helpers reused by `HTMLInputElement` and
//! `HTMLTextAreaElement`.

use super::state::{
    get_input_value, get_textarea_value, input_type_of, tag_lower_of, FormControlStore,
};
use crate::js_runtime::webidl::builder::reflect::parse_html_i32;
use crate::js_runtime::webidl::builder::{
    throw_dom_exception, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::element_attrs::set_attribute_internal;
use crate::js_runtime::webidl::dom::wrapper::try_node_id;
use deno_core::v8;

fn input_get_non_neg_limit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
    attr: &str,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let val = with_dom(scope, |dom| get_attr(dom, id, attr))
        .flatten()
        .as_deref()
        .and_then(parse_html_i32)
        .filter(|&n| n >= 0)
        .unwrap_or(-1);
    rv.set_int32(val);
}

fn input_set_non_neg_limit<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    attr: &str,
    prop: &str,
) {
    let this = args.this();
    let Some(id) = try_node_id(scope, this.into()) else {
        return;
    };
    let Some(n) = args.get(0).int32_value(scope) else {
        return;
    };
    if n < 0 {
        throw_dom_exception(
            scope,
            &format!("Failed to set the '{prop}' property: The value provided ({n}) is negative."),
            "IndexSizeError",
        );
        return;
    }
    set_attribute_internal(scope, this, id, attr, n.to_string());
}

pub(crate) fn limit_get_max_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    input_get_non_neg_limit(s, a, rv, "maxlength");
}

pub(crate) fn limit_set_max_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    input_set_non_neg_limit(s, a, "maxlength", "maxLength");
}

pub(crate) fn limit_get_min_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    input_get_non_neg_limit(s, a, rv, "minlength");
}

pub(crate) fn limit_set_min_length<'s>(
    s: &mut v8::PinScope<'s, '_>,
    a: v8::FunctionCallbackArguments<'s>,
    _: v8::ReturnValue,
) {
    input_set_non_neg_limit(s, a, "minlength", "minLength");
}

fn supports_selection(scope: &v8::PinScope, id: u32) -> bool {
    match with_dom(scope, |dom| tag_lower_of(dom, id))
        .flatten()
        .as_deref()
    {
        Some("textarea") => true,
        Some("input") => matches!(
            input_type_of(scope, id),
            "text" | "search" | "url" | "tel" | "password"
        ),
        _ => false,
    }
}

fn text_value_of(scope: &v8::PinScope, id: u32) -> String {
    if with_dom(scope, |dom| tag_lower_of(dom, id))
        .flatten()
        .as_deref()
        == Some("textarea")
    {
        get_textarea_value(scope, id)
    } else {
        get_input_value(scope, id)
    }
}

fn read_selection(scope: &v8::PinScope, id: u32) -> (u32, u32, &'static str) {
    let len = text_value_of(scope, id).encode_utf16().count() as u32;
    let (s, e, d) = scope
        .get_slot::<FormControlStore>()
        .and_then(|st| st.selection.get(&id).copied())
        .unwrap_or((0, 0, "forward"));
    (s.min(len), e.min(len), d)
}

pub(crate) fn sel_get_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        rv.set_null();
        return;
    }
    rv.set_uint32(read_selection(scope, id).0);
}

pub(crate) fn sel_set_start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        throw_dom_exception(scope, "Selection not supported.", "InvalidStateError");
        return;
    }
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    let (_, end, dir) = read_selection(scope, id);
    let len = text_value_of(scope, id).encode_utf16().count() as u32;
    let start = n.min(len);
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.selection.insert(id, (start, end.max(start), dir));
    }
}

pub(crate) fn sel_get_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        rv.set_null();
        return;
    }
    rv.set_uint32(read_selection(scope, id).1);
}

pub(crate) fn sel_set_end<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        throw_dom_exception(scope, "Selection not supported.", "InvalidStateError");
        return;
    }
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    let (start, _, dir) = read_selection(scope, id);
    let len = text_value_of(scope, id).encode_utf16().count() as u32;
    let end = n.min(len);
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.selection.insert(id, (start.min(end), end, dir));
    }
}

pub(crate) fn sel_get_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        rv.set_null();
        return;
    }
    if let Some(s) = v8_str(scope, read_selection(scope, id).2) {
        rv.set(s.into());
    }
}

pub(crate) fn sel_set_direction<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        throw_dom_exception(scope, "Selection not supported.", "InvalidStateError");
        return;
    }
    let Some(raw) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let dir = match raw.as_str() {
        "backward" => "backward",
        "none" => "none",
        _ => "forward",
    };
    let (start, end, _) = read_selection(scope, id);
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.selection.insert(id, (start, end, dir));
    }
}

pub(crate) fn sel_select<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    let len = text_value_of(scope, id).encode_utf16().count() as u32;
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.selection.insert(id, (0, len, "none"));
    }
}

pub(crate) fn sel_set_selection_range<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 2 {
        throw_type_error(
            scope,
            "Failed to execute 'setSelectionRange': 2 arguments required.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        throw_dom_exception(scope, "Selection not supported.", "InvalidStateError");
        return;
    }
    let Some(s_raw) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(e_raw) = args.get(1).uint32_value(scope) else {
        return;
    };
    let dir = if args.length() >= 3 && !args.get(2).is_undefined() {
        let Some(d) = to_rust_string(scope, args.get(2)) else {
            return;
        };
        match d.as_str() {
            "backward" => "backward",
            "forward" => "forward",
            _ => "none",
        }
    } else {
        "none"
    };
    let len = text_value_of(scope, id).encode_utf16().count() as u32;
    let end = e_raw.min(len);
    let start = s_raw.min(end);
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.selection.insert(id, (start, end, dir));
    }
}

pub(crate) fn sel_set_range_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'setRangeText': 1 argument required.",
        );
        return;
    }
    let Some(id) = try_node_id(scope, args.this().into()) else {
        return;
    };
    if !supports_selection(scope, id) {
        throw_dom_exception(scope, "Selection not supported.", "InvalidStateError");
        return;
    }
    let Some(replacement) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let mut u16_units: Vec<u16> = text_value_of(scope, id).encode_utf16().collect();
    let cur_len = u16_units.len() as u32;
    let (sel_start, sel_end, dir) = read_selection(scope, id);
    let (start, end) = if args.length() >= 3 {
        let Some(s) = args.get(1).uint32_value(scope) else {
            return;
        };
        let Some(e) = args.get(2).uint32_value(scope) else {
            return;
        };
        if s > e {
            throw_dom_exception(
                scope,
                "Start value is larger than end value.",
                "IndexSizeError",
            );
            return;
        }
        (s.min(cur_len), e.min(cur_len))
    } else {
        (sel_start, sel_end)
    };
    let mode = if args.length() >= 4 && !args.get(3).is_undefined() {
        let Some(m) = to_rust_string(scope, args.get(3)) else {
            return;
        };
        match m.as_str() {
            "select" | "start" | "end" | "preserve" => m,
            _ => {
                throw_type_error(
                    scope,
                    &format!(
                        "Failed to execute 'setRangeText': The provided value '{m}' is not a valid enum value of type SelectionMode."
                    ),
                );
                return;
            }
        }
    } else {
        "preserve".to_string()
    };
    let rep_units: Vec<u16> = replacement.encode_utf16().collect();
    let rep_len = rep_units.len() as u32;
    u16_units.splice(start as usize..end as usize, rep_units);
    let next_val = String::from_utf16_lossy(&u16_units);
    let (ns, ne) = match mode.as_str() {
        "select" => (start, start + rep_len),
        "start" => (start, start),
        _ => (start + rep_len, start + rep_len),
    };
    FormControlStore::ensure(scope);
    if let Some(st) = scope.get_slot_mut::<FormControlStore>() {
        st.dirty_values.insert(id, next_val);
        st.selection.insert(id, (ns, ne, dir));
    }
}
