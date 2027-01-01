//! Native V8 Wave 8 form collection interfaces (`[Exposed=Window]` only):
//! - `HTMLFormControlsCollection` (`345`, inherits `HTMLCollection`)
//! - `HTMLOptionsCollection` (`346`, inherits `HTMLCollection`)
//! - `RadioNodeList` (`347`, inherits `NodeList`)
//!
//! All three store zero `v8::Global` roots: `HTMLFormControlsCollection` and
//! `HTMLOptionsCollection` are backed live by POD owner `NodeId`s in
//! `WebIdlStore`, while `RadioNodeList` shares `NodeList`'s `PRIV_NL_ITEMS`
//! `v8::Private` `v8::Array` slot.

use super::html_collection::{
    indexed_enumerator as hc_indexed_enumerator, indexed_getter as hc_indexed_getter,
    indexed_query as hc_indexed_query, named_enumerator as hc_named_enumerator,
    named_getter as hc_named_getter, named_query as hc_named_query, read_elem_attr,
};
use super::is_v8_array_index;
use super::node_list::{
    PRIV_NL_ITEMS, indexed_enumerator as nl_indexed_enumerator,
    indexed_getter as nl_indexed_getter, indexed_query as nl_indexed_query,
    items_of as nl_items_of,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, set_private, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::dom::arena_ops::{get_attr, with_dom};
use crate::js_runtime::webidl::dom::forms::{
    collect_form_listed_ids, collect_select_option_ids, is_input_checked, select_add_option,
    select_remove_option, select_selected_index, select_set_index_item, select_set_length,
    select_set_selected_index, set_input_checked,
};
use crate::js_runtime::webidl::dom::placement::Call;
use crate::js_runtime::webidl::dom::wrapper::{try_node_id, wrap_node};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;

/// Pure-POD state for a live `HTMLFormControlsCollection` backed by a `<form>`.
#[derive(Debug, Clone, Copy)]
struct FormControlsState {
    form_node_id: u32,
}

/// Pure-POD state for a live `HTMLOptionsCollection` backed by a `<select>`.
#[derive(Debug, Clone, Copy)]
struct OptionsCollectionState {
    select_node_id: u32,
}

/// Unit marker for `RadioNodeList` instances (items live in `PRIV_NL_ITEMS`).
struct RadioNodeListMarker;

/// Construct a live `HTMLFormControlsCollection` for `<form>` `form_node_id`.
pub fn new_form_controls_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    form_node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::HtmlFormControlsCollection,
        FormControlsState { form_node_id },
    )
}

/// Construct a live `HTMLOptionsCollection` for `<select>` `select_node_id`.
pub fn new_options_collection<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    select_node_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::HtmlOptionsCollection,
        OptionsCollectionState { select_node_id },
    )
}

/// Construct a native `RadioNodeList` wrapping `items` in the current realm.
pub fn new_radio_node_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let arr = v8::Array::new_with_elements(scope, items);
    let obj = WebIdlStore::new_instance(scope, InterfaceId::RadioNodeList, RadioNodeListMarker)?;
    set_private(scope, obj, PRIV_NL_ITEMS, arr.into());
    Some(obj)
}

/// If `obj` is a live `HTMLFormControlsCollection` or `HTMLOptionsCollection`,
/// materialize its current live element list as a `v8::Array`.
pub(super) fn live_collection_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
) -> Option<v8::Local<'s, v8::Array>> {
    if let Some(form_id) = WebIdlStore::with_state::<FormControlsState, _>(
        scope,
        obj.into(),
        InterfaceId::HtmlFormControlsCollection,
        |s| s.form_node_id,
    ) {
        let ids = collect_form_listed_ids(scope, form_id);
        let elems: Vec<v8::Local<v8::Value>> = ids
            .into_iter()
            .filter_map(|id| wrap_node(scope, id).map(Into::into))
            .collect();
        return Some(v8::Array::new_with_elements(scope, &elems));
    }
    if let Some(sel_id) = WebIdlStore::with_state::<OptionsCollectionState, _>(
        scope,
        obj.into(),
        InterfaceId::HtmlOptionsCollection,
        |s| s.select_node_id,
    ) {
        let ids = collect_select_option_ids(scope, sel_id);
        let elems: Vec<v8::Local<v8::Value>> = ids
            .into_iter()
            .filter_map(|id| wrap_node(scope, id).map(Into::into))
            .collect();
        return Some(v8::Array::new_with_elements(scope, &elems));
    }
    None
}

// ---------------------------------------------------------------------------
// HTMLFormControlsCollection (`345`)
// ---------------------------------------------------------------------------

fn fcc_find_matches<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    obj: v8::Local<v8::Object>,
    name: &str,
) -> Vec<v8::Local<'s, v8::Value>> {
    if name.is_empty() {
        return Vec::new();
    }
    let Some(arr) = live_collection_items(scope, obj) else {
        return Vec::new();
    };
    let len = arr.length();
    let mut matches = Vec::new();
    for i in 0..len {
        let Some(val) = arr.get_index(scope, i) else {
            continue;
        };
        let Ok(elem) = v8::Local::<v8::Object>::try_from(val) else {
            continue;
        };
        if read_elem_attr(scope, elem, "id").as_deref() == Some(name)
            || read_elem_attr(scope, elem, "name").as_deref() == Some(name)
        {
            matches.push(elem.into());
        }
    }
    matches
}

fn fcc_named_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'namedItem' on 'HTMLFormControlsCollection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(name) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let matches = fcc_find_matches(scope, args.this(), &name);
    match matches.len() {
        0 => rv.set_null(),
        1 => rv.set(matches[0]),
        _ => {
            if let Some(rnl) = new_radio_node_list(scope, &matches) {
                rv.set(rnl.into());
            }
        }
    }
}

fn fcc_named_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    if key.is_empty() || is_v8_array_index(&key) {
        return v8::Intercepted::kNo;
    }
    let matches = fcc_find_matches(scope, args.holder(), &key);
    match matches.len() {
        0 => v8::Intercepted::kNo,
        1 => {
            rv.set(matches[0]);
            v8::Intercepted::kYes
        }
        _ => {
            if let Some(rnl) = new_radio_node_list(scope, &matches) {
                rv.set(rnl.into());
            }
            v8::Intercepted::kYes
        }
    }
}

// ---------------------------------------------------------------------------
// HTMLOptionsCollection (`346`)
// ---------------------------------------------------------------------------

fn opts_select_id(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<u32> {
    WebIdlStore::with_state::<OptionsCollectionState, _>(
        scope,
        obj.into(),
        InterfaceId::HtmlOptionsCollection,
        |s| s.select_node_id,
    )
}

fn opts_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sel_id) = opts_select_id(scope, args.this()) else {
        return;
    };
    rv.set_uint32(collect_select_option_ids(scope, sel_id).len() as u32);
}

fn opts_set_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(sel_id) = opts_select_id(scope, args.this()) else {
        return;
    };
    let Some(n) = args.get(0).uint32_value(scope) else {
        return;
    };
    select_set_length(scope, sel_id, n);
}

fn opts_get_selected_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(sel_id) = opts_select_id(scope, args.this()) else {
        return;
    };
    rv.set_int32(select_selected_index(scope, sel_id));
}

fn opts_set_selected_index<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(sel_id) = opts_select_id(scope, args.this()) else {
        return;
    };
    let Some(idx) = args.get(0).int32_value(scope) else {
        return;
    };
    select_set_selected_index(scope, sel_id, idx);
}

fn opts_add<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let call = Call::method("HTMLOptionsCollection", "add");
    if call.has_args(scope, &args, 1)
        && let Some(sel_id) = opts_select_id(scope, args.this())
    {
        let before = (args.length() >= 2).then(|| args.get(1));
        select_add_option(scope, sel_id, args.get(0), before, call);
    }
}

fn opts_remove<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'remove' on 'HTMLOptionsCollection': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(sel_id) = opts_select_id(scope, args.this()) else {
        return;
    };
    let Some(idx) = args.get(0).int32_value(scope) else {
        return;
    };
    select_remove_option(scope, sel_id, idx);
}

fn opts_indexed_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    _rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Some(sel_id) = opts_select_id(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let call = Call::item("HTMLOptionsCollection", index);
    select_set_index_item(scope, sel_id, index, value, call);
    v8::Intercepted::kYes
}

// ---------------------------------------------------------------------------
// RadioNodeList (`347`)
// ---------------------------------------------------------------------------

fn is_radio_input_id(scope: &v8::PinScope, id: u32) -> bool {
    with_dom(scope, |dom| {
        let el = dom.get(crate::dom::NodeId::from_raw(id))?.as_element()?;
        Some(
            el.name.local.eq_ignore_ascii_case("input")
                && get_attr(dom, id, "type").is_some_and(|t| t.eq_ignore_ascii_case("radio")),
        )
    })
    .flatten()
    .unwrap_or(false)
}

fn rnl_get_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(arr) = nl_items_of(scope, args.this()) else {
        return;
    };
    let len = arr.length();
    for i in 0..len {
        let Some(val) = arr.get_index(scope, i) else {
            continue;
        };
        let Some(id) = try_node_id(scope, val) else {
            continue;
        };
        if is_radio_input_id(scope, id) && is_input_checked(scope, id) {
            let v = with_dom(scope, |dom| get_attr(dom, id, "value"))
                .flatten()
                .unwrap_or_else(|| "on".to_string());
            if let Some(s) = v8_str(scope, &v) {
                rv.set(s.into());
            }
            return;
        }
    }
    if let Some(s) = v8_str(scope, "") {
        rv.set(s.into());
    }
}

fn rnl_set_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(arr) = nl_items_of(scope, args.this()) else {
        return;
    };
    let Some(target) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let len = arr.length();
    for i in 0..len {
        let Some(val) = arr.get_index(scope, i) else {
            continue;
        };
        let Some(id) = try_node_id(scope, val) else {
            continue;
        };
        if !is_radio_input_id(scope, id) {
            continue;
        }
        let attr_val = with_dom(scope, |dom| get_attr(dom, id, "value")).flatten();
        let matches = if target == "on" {
            attr_val.is_none() || attr_val.as_deref() == Some("on")
        } else {
            attr_val.as_deref() == Some(target.as_str())
        };
        if matches {
            set_input_checked(scope, id, true);
            return;
        }
    }
}

/// Register `HTMLFormControlsCollection`, `HTMLOptionsCollection`, and
/// `RadioNodeList` on the isolate and current Window context.
pub(super) fn install(scope: &mut v8::PinScope) {
    let fcc_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(hc_indexed_getter)
        .query(hc_indexed_query)
        .enumerator(hc_indexed_enumerator);
    let fcc_named = v8::NamedPropertyHandlerConfiguration::new()
        .getter(fcc_named_getter)
        .query(hc_named_query)
        .enumerator(hc_named_enumerator)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlFormControlsCollection)
        .inherit(InterfaceId::HtmlCollection)
        .method("namedItem", fcc_named_item, 1)
        .indexed_property_handler(fcc_idx)
        .named_property_handler(fcc_named)
        .finish();

    let opts_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(hc_indexed_getter)
        .setter(opts_indexed_setter)
        .query(hc_indexed_query)
        .enumerator(hc_indexed_enumerator);
    let opts_named = v8::NamedPropertyHandlerConfiguration::new()
        .getter(hc_named_getter)
        .query(hc_named_query)
        .enumerator(hc_named_enumerator)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::HtmlOptionsCollection)
        .inherit(InterfaceId::HtmlCollection)
        .getter_setter("length", opts_get_length, opts_set_length)
        .getter_setter(
            "selectedIndex",
            opts_get_selected_index,
            opts_set_selected_index,
        )
        .method("add", opts_add, 1)
        .method("remove", opts_remove, 1)
        .indexed_property_handler(opts_idx)
        .named_property_handler(opts_named)
        .finish();

    let rnl_idx = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(nl_indexed_getter)
        .query(nl_indexed_query)
        .enumerator(nl_indexed_enumerator);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::RadioNodeList)
        .inherit(InterfaceId::NodeList)
        .getter_setter("value", rnl_get_value, rnl_set_value)
        .indexed_property_handler(rnl_idx)
        .finish();
}
