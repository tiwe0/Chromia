//! Native V8 W3C CSSOM `StyleSheetList` interface and per-document
//! `[SameObject]` `document.styleSheets` cache.

use super::rules::{new_css_rule_list, parse_rules_from_css, set_rule_list_items};
use super::stylesheets::{new_doc_stylesheet, StyleSheetState};
use crate::dom::NodeId;
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, make_array_iterator, set_private, throw_type_error,
    InterfaceBuilder,
};
use crate::js_runtime::webidl::dom::wrap_node;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{v8, JsRuntime};
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_SSL_SHEETS: &str = "__bo_ssl_sheets__";
const PRIV_SSL_NODE_SHEETS: &str = "__bo_ssl_node_sheets__";
const PRIV_DOC_STYLESHEETS: &str = "__bo_doc_stylesheets__";
const PRIV_SHEET_OWNER_NODE: &str = "__bo_sheet_owner_node__";
const PRIV_SHEET_RULES: &str = "__bo_sheet_rules__";

#[derive(Clone, Copy)]
struct StyleSheetListState {
    /// `None` for the main document (`NodeId::DOCUMENT`), or `Some(doc_id)`
    /// for an iframe/detached document strictly scoped to its `<style>` nodes.
    doc_id: Option<u32>,
}

enum SheetEntry {
    MainIndex(usize),
    StyleNode {
        node_id: u32,
        media: String,
        css: String,
    },
}

fn list_doc_id(scope: &v8::PinScope, ssl: v8::Local<v8::Object>) -> Option<Option<u32>> {
    WebIdlStore::with_state::<StyleSheetListState, _>(
        scope,
        ssl.into(),
        InterfaceId::StyleSheetList,
        |s| s.doc_id,
    )
}

fn stylesheet_count_for(scope: &mut v8::PinScope, doc_id: Option<u32>) -> usize {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let Some(ds) = op_state.try_borrow::<DomState>() else {
        return 0;
    };
    match doc_id {
        None => ds.stylesheets.len() + ds.dynamic_doc_style_elements(NodeId::DOCUMENT).len(),
        Some(did) => ds.dynamic_doc_style_elements(NodeId::from_raw(did)).len(),
    }
}

fn sheet_entry_at(scope: &mut v8::PinScope, doc_id: Option<u32>, idx: usize) -> Option<SheetEntry> {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let ds = op_state.try_borrow::<DomState>()?;
    match doc_id {
        None => {
            if idx < ds.stylesheets.len() {
                return Some(SheetEntry::MainIndex(idx));
            }
            let dyn_idx = idx - ds.stylesheets.len();
            let dyn_nodes = ds.dynamic_doc_style_elements(NodeId::DOCUMENT);
            let (nid, media, css) = dyn_nodes.into_iter().nth(dyn_idx)?;
            Some(SheetEntry::StyleNode {
                node_id: nid.to_raw(),
                media: media.unwrap_or_default(),
                css,
            })
        }
        Some(did) => {
            let dyn_nodes = ds.dynamic_doc_style_elements(NodeId::from_raw(did));
            let (nid, media, css) = dyn_nodes.into_iter().nth(idx)?;
            Some(SheetEntry::StyleNode {
                node_id: nid.to_raw(),
                media: media.unwrap_or_default(),
                css,
            })
        }
    }
}

fn sync_style_node_sheet(
    scope: &mut v8::PinScope,
    sheet_obj: v8::Local<v8::Object>,
    node_id: u32,
    media: String,
    css: String,
) {
    let Some(rc) = WebIdlStore::clone_rc::<StyleSheetState>(
        scope,
        sheet_obj.into(),
        InterfaceId::CssStyleSheet,
    ) else {
        return;
    };
    let needs_sync = {
        let mut st = rc.borrow_mut();
        st.media_text = media;
        st.synced_source.as_deref() != Some(css.as_str())
    };
    if let Some(owner) = wrap_node(scope, node_id) {
        set_private(scope, sheet_obj, PRIV_SHEET_OWNER_NODE, owner.into());
    }
    if needs_sync {
        let list = if let Some(existing) = get_private(scope, sheet_obj, PRIV_SHEET_RULES) {
            if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
                obj
            } else {
                let Some(fresh) = new_css_rule_list(scope, &[]) else {
                    return;
                };
                set_private(scope, sheet_obj, PRIV_SHEET_RULES, fresh.into());
                fresh
            }
        } else {
            let Some(fresh) = new_css_rule_list(scope, &[]) else {
                return;
            };
            set_private(scope, sheet_obj, PRIV_SHEET_RULES, fresh.into());
            fresh
        };
        let parsed = parse_rules_from_css(scope, &css, Some(sheet_obj), None);
        set_rule_list_items(scope, list, &parsed);
        rc.borrow_mut().synced_source = Some(css);
    }
}

fn get_or_create_node_sheet_map<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ssl: v8::Local<'s, v8::Object>,
) -> v8::Local<'s, v8::Map> {
    if let Some(existing) = get_private(scope, ssl, PRIV_SSL_NODE_SHEETS) {
        if let Ok(map) = v8::Local::<v8::Map>::try_from(existing) {
            return map;
        }
    }
    let fresh = v8::Map::new(scope);
    set_private(scope, ssl, PRIV_SSL_NODE_SHEETS, fresh.into());
    fresh
}

fn get_or_create_doc_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ssl: v8::Local<'s, v8::Object>,
    doc_id: Option<u32>,
    idx: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let entry = sheet_entry_at(scope, doc_id, idx)?;
    match entry {
        SheetEntry::MainIndex(main_idx) => {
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
            if let Some(existing) = cache.get_index(scope, main_idx as u32) {
                if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
                    if let Some(rc) = WebIdlStore::clone_rc::<StyleSheetState>(
                        scope,
                        obj.into(),
                        InterfaceId::CssStyleSheet,
                    ) {
                        if rc.borrow().doc_index == Some(main_idx) {
                            return Some(obj);
                        }
                    }
                }
            }
            let sheet_obj = new_doc_stylesheet(scope, main_idx)?;
            let _ = cache.set_index(scope, main_idx as u32, sheet_obj.into());
            Some(sheet_obj)
        }
        SheetEntry::StyleNode {
            node_id,
            media,
            css,
        } => {
            // Key dynamic `<style>` sheets by stable arena `node_id` in a
            // separate `v8::Map` so removing/reordering earlier `<style>` nodes
            // or loading dynamic `<link rel="stylesheet">` entries never
            // mutates or aliases an already-captured `CSSStyleSheet` wrapper.
            let node_map = get_or_create_node_sheet_map(scope, ssl);
            let key = v8::Integer::new_from_unsigned(scope, node_id);
            let existing_style_sheet = node_map
                .get(scope, key.into())
                .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
                .filter(|obj| {
                    WebIdlStore::is_instance(scope, (*obj).into(), InterfaceId::CssStyleSheet)
                });
            let sheet_obj = if let Some(obj) = existing_style_sheet {
                obj
            } else {
                let st = Rc::new(RefCell::new(StyleSheetState {
                    doc_index: None,
                    href: None,
                    title: None,
                    disabled: false,
                    media_text: String::new(),
                    synced_source: None,
                }));
                let fresh = WebIdlStore::new_instance(scope, InterfaceId::CssStyleSheet, st)?;
                let _ = node_map.set(scope, key.into(), fresh.into());
                fresh
            };
            sync_style_node_sheet(scope, sheet_obj, node_id, media, css);
            Some(sheet_obj)
        }
    }
}

/// Return the per-context `[SameObject]` native `StyleSheetList` for main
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
    let list = WebIdlStore::new_instance(
        scope,
        InterfaceId::StyleSheetList,
        StyleSheetListState { doc_id: None },
    )?;
    set_private(scope, global, PRIV_DOC_STYLESHEETS, list.into());
    Some(list)
}

/// Return the `[SameObject]` native `StyleSheetList` scoped to `doc_id`
/// (main document delegates to `get_or_create_document_stylesheets`, while
/// iframe/detached documents cache their own list on `doc_obj` via
/// `PRIV_DOC_STYLESHEETS` with zero `v8::Global` cycles).
pub(super) fn get_or_create_document_stylesheets_for_doc<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc_obj: v8::Local<'s, v8::Object>,
    doc_id: u32,
) -> Option<v8::Local<'s, v8::Object>> {
    if doc_id == NodeId::DOCUMENT.to_raw() {
        return get_or_create_document_stylesheets(scope);
    }
    if let Some(existing) = get_private(scope, doc_obj, PRIV_DOC_STYLESHEETS) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            return Some(obj);
        }
    }
    let list = WebIdlStore::new_instance(
        scope,
        InterfaceId::StyleSheetList,
        StyleSheetListState {
            doc_id: Some(doc_id),
        },
    )?;
    set_private(scope, doc_obj, PRIV_DOC_STYLESHEETS, list.into());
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
    let Some(doc_id) = list_doc_id(scope, args.this()) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set_uint32(stylesheet_count_for(scope, doc_id) as u32);
}

fn ssl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(doc_id) = list_doc_id(scope, this) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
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
    match get_or_create_doc_sheet(scope, this, doc_id, idx as usize) {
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
    let Some(doc_id) = list_doc_id(scope, this) else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    let len = stylesheet_count_for(scope, doc_id);
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(len);
    for i in 0..len {
        if let Some(sheet) = get_or_create_doc_sheet(scope, this, doc_id, i) {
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
    let Some(doc_id) = list_doc_id(scope, holder) else {
        return v8::Intercepted::kNo;
    };
    if let Some(sheet) = get_or_create_doc_sheet(scope, holder, doc_id, index as usize) {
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
    let Some(doc_id) = list_doc_id(scope, holder) else {
        return v8::Intercepted::kNo;
    };
    if (index as usize) < stylesheet_count_for(scope, doc_id) {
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
    let Some(doc_id) = list_doc_id(scope, holder) else {
        return;
    };
    let len = stylesheet_count_for(scope, doc_id);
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
