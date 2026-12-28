//! Native V8 W3C CSSOM `StyleSheetList` interface and per-context
//! `[SameObject]` `document.styleSheets` cache.

use super::stylesheets::new_doc_stylesheet;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_array_iterator, set_private, throw_type_error,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};

const PRIV_SSL_SHEETS: &str = "__bo_ssl_sheets__";
const PRIV_DOC_STYLESHEETS: &str = "__bo_doc_stylesheets__";

struct StyleSheetListState;

fn dom_stylesheet_count(scope: &mut v8::PinScope) -> usize {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    op_state
        .try_borrow::<DomState>()
        .map(|ds| ds.stylesheets.len())
        .unwrap_or(0)
}

fn get_or_create_doc_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ssl: v8::Local<'s, v8::Object>,
    idx: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    if idx >= dom_stylesheet_count(scope) {
        return None;
    }
    let cache = if let Some(existing) = get_private(scope, ssl, PRIV_SSL_SHEETS) {
        if let Ok(arr) = v8::Local::<v8::Array>::try_from(existing) {
            arr
        } else {
            let fresh = v8::Array::new(scope, 0);
            set_private(scope, ssl, PRIV_SSL_SHEETS, fresh.into());
            fresh
        }
    } else {
        let fresh = v8::Array::new(scope, 0);
        set_private(scope, ssl, PRIV_SSL_SHEETS, fresh.into());
        fresh
    };

    if let Some(existing) = cache.get_index(scope, idx as u32) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            if WebIdlStore::is_instance(scope, obj.into(), InterfaceId::CssStyleSheet) {
                return Some(obj);
            }
        }
    }
    let sheet_obj = new_doc_stylesheet(scope, idx)?;
    let _ = cache.set_index(scope, idx as u32, sheet_obj.into());
    Some(sheet_obj)
}

/// Return the per-context `[SameObject]` native `StyleSheetList` for
/// `document.styleSheets`.
pub(super) fn get_or_create_document_stylesheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    if let Some(existing) = get_private(scope, global, PRIV_DOC_STYLESHEETS) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let list = WebIdlStore::new_instance(scope, InterfaceId::StyleSheetList, StyleSheetListState)?;
    set_private(scope, global, PRIV_DOC_STYLESHEETS, list.into());
    Some(list)
}

/// Clear the cached per-context `document.styleSheets` on warm reuse.
pub(super) fn reset_document_stylesheets(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    delete_private(scope, global, PRIV_DOC_STYLESHEETS);
}

fn ssl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if !WebIdlStore::is_instance(scope, args.this().into(), InterfaceId::StyleSheetList) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    rv.set_uint32(dom_stylesheet_count(scope) as u32);
}

fn ssl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::StyleSheetList) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'StyleSheetList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    match get_or_create_doc_sheet(scope, this, idx as usize) {
        Some(sheet) => rv.set(sheet.into()),
        None => rv.set_null(),
    }
}

fn ssl_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::StyleSheetList) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let len = dom_stylesheet_count(scope);
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(len);
    for i in 0..len {
        if let Some(sheet) = get_or_create_doc_sheet(scope, this, i) {
            vals.push(sheet.into());
        }
    }
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

fn ssl_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let holder = args.holder();
    if !WebIdlStore::is_instance(scope, holder.into(), InterfaceId::StyleSheetList) {
        return v8::Intercepted::kNo;
    }
    if let Some(sheet) = get_or_create_doc_sheet(scope, holder, index as usize) {
        rv.set(sheet.into());
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn ssl_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let holder = args.holder();
    if !WebIdlStore::is_instance(scope, holder.into(), InterfaceId::StyleSheetList) {
        return v8::Intercepted::kNo;
    }
    if (index as usize) < dom_stylesheet_count(scope) {
        rv.set_int32(0);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn ssl_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let holder = args.holder();
    if !WebIdlStore::is_instance(scope, holder.into(), InterfaceId::StyleSheetList) {
        return;
    }
    let len = dom_stylesheet_count(scope);
    let arr = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let idx = v8::Integer::new_from_unsigned(scope, i as u32);
        arr.set_index(scope, i as u32, idx.into());
    }
    rv.set(arr);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(ssl_indexed_getter)
        .query(ssl_indexed_query)
        .enumerator(ssl_indexed_enumerator);

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::StyleSheetList)
        .getter("length", ssl_get_length)
        .method("item", ssl_item, 1)
        .symbol_method(sym_iter, "values", ssl_iterator, 0)
        .indexed_property_handler(indexed_cfg)
        .finish();
}
