//! Native V8 W3C CSSOM `StyleSheet` (illegal constructor) and constructable
//! `CSSStyleSheet` interfaces.
//!
//! Zero `v8::Global` GC-cycle roots: `[SameObject]` `cssRules`, `media`,
//! `ownerNode`, and `parentStyleSheet` live in `v8::Private` slots on JS
//! wrappers. Document-backed sheets sync bidirectionally with
//! `DomState.stylesheets` and invalidate `cached_rules` + `layout_engine`.

use super::media_list::get_or_create_media_obj;
use super::rules::{
    delete_rule_from_list, get_rule_list_array, insert_rule_into_list, new_css_rule_list,
    parse_rules_from_css, serialize_rule_list, set_rule_list_items,
};
use crate::js_runtime::state::DomState;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_rejected_promise, make_resolved_promise,
    require_construct_call, set_private, throw_type_error, to_rust_string, try_get_opt_bool,
    try_get_opt_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_SHEET_OWNER_NODE: &str = "__bo_sheet_owner_node__";
const PRIV_SHEET_PARENT: &str = "__bo_sheet_parent__";
const PRIV_SHEET_RULES: &str = "__bo_sheet_rules__";

pub(super) struct StyleSheetState {
    pub doc_index: Option<usize>,
    pub href: Option<String>,
    pub title: Option<String>,
    pub disabled: bool,
    pub media_text: String,
    pub synced_source: Option<String>,
}

/// Construct a native `CSSStyleSheet` backed by `DomState.stylesheets[idx]`.
pub(super) fn new_doc_stylesheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    doc_index: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(StyleSheetState {
        doc_index: Some(doc_index),
        href: None,
        title: None,
        disabled: false,
        media_text: String::new(),
        synced_source: None,
    }));
    WebIdlStore::new_instance(scope, InterfaceId::CssStyleSheet, state)
}

fn require_sheet_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<StyleSheetState>>> {
    match WebIdlStore::clone_rc::<StyleSheetState>(scope, this.into(), InterfaceId::StyleSheet) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn require_css_sheet_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<StyleSheetState>>> {
    match WebIdlStore::clone_rc::<StyleSheetState>(scope, this.into(), InterfaceId::CssStyleSheet) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn read_dom_stylesheet(scope: &mut v8::PinScope, idx: usize) -> Option<String> {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let op_state = op_state_rc.borrow();
    let ds = op_state.try_borrow::<DomState>()?;
    ds.stylesheets.get(idx).cloned()
}

fn write_dom_stylesheet(scope: &mut v8::PinScope, idx: usize, css_text: String) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(ds) = op_state.try_borrow_mut::<DomState>()
        && idx < ds.stylesheets.len()
    {
        ds.stylesheets[idx] = css_text;
        ds.forget_cached_rules();
        ds.bump_style_epoch();
        ds.layout_engine.mark_dirty();
    }
}

fn ensure_sheet_rule_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    sheet_obj: v8::Local<'s, v8::Object>,
    rc: &Rc<RefCell<StyleSheetState>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::CssomEnsureRuleList);
    let list = if let Some(existing) = get_private(scope, sheet_obj, PRIV_SHEET_RULES) {
        if let Ok(obj) = v8::Local::<v8::Object>::try_from(existing) {
            obj
        } else {
            let fresh = new_css_rule_list(scope, &[])?;
            set_private(scope, sheet_obj, PRIV_SHEET_RULES, fresh.into());
            fresh
        }
    } else {
        let fresh = new_css_rule_list(scope, &[])?;
        set_private(scope, sheet_obj, PRIV_SHEET_RULES, fresh.into());
        fresh
    };

    let (doc_index, prev_synced) = {
        let st = rc.borrow();
        (st.doc_index, st.synced_source.clone())
    };
    if let Some(idx) = doc_index {
        let cur_css = read_dom_stylesheet(scope, idx).unwrap_or_default();
        if prev_synced.as_deref() != Some(cur_css.as_str()) {
            let parsed = parse_rules_from_css(scope, &cur_css, Some(sheet_obj), None);
            set_rule_list_items(scope, list, &parsed);
            rc.borrow_mut().synced_source = Some(cur_css);
        }
    }
    Some(list)
}

pub(super) fn mark_layout_dirty(scope: &mut v8::PinScope) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(ds) = op_state.try_borrow_mut::<DomState>() {
        ds.bump_style_epoch();
        ds.layout_engine.mark_dirty();
    }
}

fn sync_back_if_doc_sheet(
    scope: &mut v8::PinScope,
    list: v8::Local<v8::Object>,
    rc: &Rc<RefCell<StyleSheetState>>,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::CssomSyncBackDocSheet);
    let doc_idx = rc.borrow().doc_index;
    if let Some(idx) = doc_idx {
        let serialized = serialize_rule_list(scope, list);
        rc.borrow_mut().synced_source = Some(serialized.clone());
        write_dom_stylesheet(scope, idx, serialized);
    } else {
        mark_layout_dirty(scope);
    }
}

/// Sync a `CSSStyleSheet` back to `DomState.stylesheets` if it is doc-backed
/// (or mark layout dirty for constructable sheets) after nested rule mutations.
pub(super) fn sync_sheet_if_doc_backed(scope: &mut v8::PinScope, sheet_obj: v8::Local<v8::Object>) {
    let Some(rc) = WebIdlStore::clone_rc::<StyleSheetState>(
        scope,
        sheet_obj.into(),
        InterfaceId::CssStyleSheet,
    ) else {
        return;
    };
    if let Some(list_val) = get_private(scope, sheet_obj, PRIV_SHEET_RULES)
        && let Ok(list) = v8::Local::<v8::Object>::try_from(list_val)
    {
        sync_back_if_doc_sheet(scope, list, &rc);
    } else {
        mark_layout_dirty(scope);
    }
}

/// Read the live serialized CSS text of a `CSSStyleSheet` (used by
/// `document.adoptedStyleSheets` cascade evaluation).
pub(super) fn read_sheet_live_css(
    scope: &mut v8::PinScope,
    sheet_obj: v8::Local<v8::Object>,
    rc: &Rc<RefCell<StyleSheetState>>,
) -> String {
    if let Some(list_val) = get_private(scope, sheet_obj, PRIV_SHEET_RULES)
        && let Ok(list) = v8::Local::<v8::Object>::try_from(list_val)
    {
        return serialize_rule_list(scope, list);
    }
    let doc_idx = rc.borrow().doc_index;
    if let Some(idx) = doc_idx {
        return read_dom_stylesheet(scope, idx).unwrap_or_default();
    }
    String::new()
}

// ---------------------------------------------------------------------------
// StyleSheet callbacks
// ---------------------------------------------------------------------------

fn ss_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_sheet_rc(scope, args.this()).is_none() {
        return;
    }
    if let Some(s) = v8_str(scope, "text/css") {
        rv.set(s.into());
    }
}

fn ss_get_href<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_sheet_rc(scope, args.this()) else {
        return;
    };
    let href = rc.borrow().href.clone();
    match href {
        Some(h) => {
            if let Some(s) = v8_str(scope, &h) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn ss_get_owner_node<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_sheet_rc(scope, this).is_none() {
        return;
    }
    let val = get_private(scope, this, PRIV_SHEET_OWNER_NODE)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn ss_get_parent_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_sheet_rc(scope, this).is_none() {
        return;
    }
    let val = get_private(scope, this, PRIV_SHEET_PARENT)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn ss_get_title<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_sheet_rc(scope, args.this()) else {
        return;
    };
    let title = rc.borrow().title.clone();
    match title {
        Some(t) => {
            if let Some(s) = v8_str(scope, &t) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn ss_get_media<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_sheet_rc(scope, this).is_none() {
        return;
    }
    if let Some(m) = get_or_create_media_obj(scope, this) {
        rv.set(m.into());
    }
}

fn ss_set_media<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = require_sheet_rc(scope, args.this()) else {
        return;
    };
    let val = args.get(0);
    let txt = if val.is_null() {
        String::new()
    } else {
        let Some(s) = to_rust_string(scope, val) else {
            return;
        };
        s
    };
    rc.borrow_mut().media_text = txt;
    mark_layout_dirty(scope);
}

fn ss_get_disabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_sheet_rc(scope, args.this()) else {
        return;
    };
    rv.set_bool(rc.borrow().disabled);
}

fn ss_set_disabled<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let Some(rc) = require_sheet_rc(scope, args.this()) else {
        return;
    };
    rc.borrow_mut().disabled = args.get(0).boolean_value(scope);
    mark_layout_dirty(scope);
}

// ---------------------------------------------------------------------------
// CSSStyleSheet callbacks
// ---------------------------------------------------------------------------

fn css_sheet_ctor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    if !require_construct_call(scope, &args, "CSSStyleSheet") {
        return;
    }
    let mut href: Option<String> = None;
    let mut media_text = String::new();
    let mut disabled = false;

    if args.length() >= 1 && !args.get(0).is_undefined() && !args.get(0).is_null() {
        let Ok(opts) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
            throw_type_error(
                scope,
                "Failed to construct 'CSSStyleSheet': The provided value is not of type 'CSSStyleSheetInit'.",
            );
            return;
        };
        let Ok(base_url) = try_get_opt_string(scope, opts, "baseURL") else {
            return;
        };
        href = base_url;
        let Ok(media) = try_get_opt_string(scope, opts, "media") else {
            return;
        };
        if let Some(m) = media {
            media_text = m;
        }
        let Ok(dis) = try_get_opt_bool(scope, opts, "disabled") else {
            return;
        };
        if let Some(d) = dis {
            disabled = d;
        }
    }

    let state = Rc::new(RefCell::new(StyleSheetState {
        doc_index: None,
        href,
        title: None,
        disabled,
        media_text,
        synced_source: None,
    }));
    WebIdlStore::wrap(scope, args.this(), InterfaceId::CssStyleSheet, state);
}

fn css_sheet_get_owner_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    if require_css_sheet_rc(scope, args.this()).is_none() {
        return;
    }
    rv.set_null();
}

fn css_sheet_get_css_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    if let Some(list) = ensure_sheet_rule_list(scope, this, &rc) {
        rv.set(list.into());
    }
}

fn css_sheet_insert_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::CssomInsertRule);
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'insertRule' on 'CSSStyleSheet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(rule_text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let index = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(idx) = args.get(1).uint32_value(scope) else {
            return;
        };
        idx
    } else {
        0
    };
    let Some(list) = ensure_sheet_rule_list(scope, this, &rc) else {
        return;
    };
    if let Some(inserted) = insert_rule_into_list(scope, list, &rule_text, index, Some(this), None)
    {
        sync_back_if_doc_sheet(scope, list, &rc);
        rv.set_uint32(inserted);
    }
}

fn css_sheet_delete_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteRule' on 'CSSStyleSheet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(index) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(list) = ensure_sheet_rule_list(scope, this, &rc) else {
        return;
    };
    if delete_rule_from_list(scope, list, index) {
        sync_back_if_doc_sheet(scope, list, &rc);
    }
}

fn css_sheet_add_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::CssomInsertRule);
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    let selector = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(0)) else {
            return;
        };
        s
    } else {
        "undefined".to_string()
    };
    let style_body = if args.length() >= 2 && !args.get(1).is_undefined() {
        let Some(s) = to_rust_string(scope, args.get(1)) else {
            return;
        };
        s
    } else {
        String::new()
    };
    let Some(list) = ensure_sheet_rule_list(scope, this, &rc) else {
        return;
    };
    let len = get_rule_list_array(scope, list).length();
    let index = if args.length() >= 3 && !args.get(2).is_undefined() {
        let Some(idx) = args.get(2).uint32_value(scope) else {
            return;
        };
        idx
    } else {
        len
    };
    let rule_text = format!("{selector} {{ {style_body} }}");
    if insert_rule_into_list(scope, list, &rule_text, index, Some(this), None).is_some() {
        sync_back_if_doc_sheet(scope, list, &rc);
        rv.set_int32(-1);
    }
}

fn css_sheet_remove_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    let index = if args.length() >= 1 && !args.get(0).is_undefined() {
        let Some(idx) = args.get(0).uint32_value(scope) else {
            return;
        };
        idx
    } else {
        0
    };
    let Some(list) = ensure_sheet_rule_list(scope, this, &rc) else {
        return;
    };
    if delete_rule_from_list(scope, list, index) {
        sync_back_if_doc_sheet(scope, list, &rc);
    }
}

fn css_sheet_replace_sync<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'replaceSync' on 'CSSStyleSheet': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(text) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(list) = ensure_sheet_rule_list(scope, this, &rc) else {
        return;
    };
    let parsed = parse_rules_from_css(scope, &text, Some(this), None);
    set_rule_list_items(scope, list, &parsed);
    sync_back_if_doc_sheet(scope, list, &rc);
}

fn css_sheet_replace<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_css_sheet_rc(scope, this) else {
        return;
    };
    if args.length() < 1 {
        if let Some(msg) = v8_str(
            scope,
            "Failed to execute 'replace' on 'CSSStyleSheet': 1 argument required, but only 0 present.",
        ) {
            let err = v8::Exception::type_error(scope, msg);
            if let Some(p) = make_rejected_promise(scope, err) {
                rv.set(p.into());
            }
        }
        return;
    }
    let text = {
        v8::tc_scope!(let tc, scope);
        match to_rust_string(tc, args.get(0)) {
            Some(s) => s,
            None => {
                if let Some(exc) = tc.exception()
                    && let Some(p) = make_rejected_promise(tc, exc)
                {
                    rv.set(p.into());
                }
                return;
            }
        }
    };
    let Some(list) = ensure_sheet_rule_list(scope, this, &rc) else {
        return;
    };
    let parsed = parse_rules_from_css(scope, &text, Some(this), None);
    set_rule_list_items(scope, list, &parsed);
    sync_back_if_doc_sheet(scope, list, &rc);
    if let Some(p) = make_resolved_promise(scope, this.into()) {
        rv.set(p.into());
    }
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::StyleSheet)
        .getter("type", ss_get_type)
        .getter("href", ss_get_href)
        .getter("ownerNode", ss_get_owner_node)
        .getter("parentStyleSheet", ss_get_parent_sheet)
        .getter("title", ss_get_title)
        .getter_setter("media", ss_get_media, ss_set_media)
        .getter_setter("disabled", ss_get_disabled, ss_set_disabled)
        .finish();

    InterfaceBuilder::new(scope, InterfaceId::CssStyleSheet, css_sheet_ctor, 0)
        .inherit(InterfaceId::StyleSheet)
        .getter("ownerRule", css_sheet_get_owner_rule)
        .getter("cssRules", css_sheet_get_css_rules)
        .getter("rules", css_sheet_get_css_rules)
        .method("insertRule", css_sheet_insert_rule, 1)
        .method("deleteRule", css_sheet_delete_rule, 1)
        .method("addRule", css_sheet_add_rule, 0)
        .method("removeRule", css_sheet_remove_rule, 0)
        .method("replaceSync", css_sheet_replace_sync, 1)
        .method("replace", css_sheet_replace, 1)
        .finish();
}
