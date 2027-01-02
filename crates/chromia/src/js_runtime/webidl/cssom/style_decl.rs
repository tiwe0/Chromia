//! Native V8 W3C `CSSStyleDeclaration` interface (CSSOM §6.7).
//!
//! Supports three live backing modes via a single native V8 template with V8
//! 158 named + indexed property interceptors:
//! 1. **Inline element style** (`element.style`): synced directly with
//!    `DomState.dom` element `"style"` attribute (and marks layout dirty).
//! 2. **Computed style** (`window.getComputedStyle(el)`): read-only live view
//!    over `DomState` cascade + inheritance + `css_default`.
//! 3. **Rule style** (`CSSStyleRule.style`): mutable shared [`DeclList`] with
//!    `PRIV_STYLE_PARENT_RULE` linking back to its owning `CSSStyleRule` (zero
//!    `v8::Global` GC cycles).

use super::computed_enum::{computed_style_length, computed_style_name_at, computed_style_names};
use super::style_engine::{
    ComputedPseudo, DeclList, compute_single_style, js_prop_to_css_name, read_inline_decls,
    write_inline_decls,
};
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_array_iterator, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_STYLE_PARENT_RULE: &str = "__bo_style_parent_rule__";

#[derive(Clone)]
pub(super) enum StyleDeclKind {
    Inline {
        node_id: i32,
    },
    Computed {
        node_id: i32,
        pseudo: ComputedPseudo,
    },
    Rule(Rc<RefCell<DeclList>>),
}

/// Construct a native mutable inline `CSSStyleDeclaration` bound to `node_id`.
pub(super) fn new_inline_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: i32,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::CssStyleDeclaration,
        StyleDeclKind::Inline { node_id },
    )
}

/// Construct a native read-only computed `CSSStyleDeclaration` bound to `node_id`
/// and optional pseudo-element selector target.
pub(super) fn new_computed_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    node_id: i32,
    pseudo: ComputedPseudo,
) -> Option<v8::Local<'s, v8::Object>> {
    WebIdlStore::new_instance(
        scope,
        InterfaceId::CssStyleDeclaration,
        StyleDeclKind::Computed { node_id, pseudo },
    )
}

/// Construct a native mutable rule-backed `CSSStyleDeclaration` whose
/// `parentRule` points to `parent_rule`.
pub(super) fn new_rule_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    parent_rule: v8::Local<v8::Object>,
    decls: Rc<RefCell<DeclList>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let obj = WebIdlStore::new_instance(
        scope,
        InterfaceId::CssStyleDeclaration,
        StyleDeclKind::Rule(decls),
    )?;
    set_private(scope, obj, PRIV_STYLE_PARENT_RULE, parent_rule.into());
    Some(obj)
}

fn kind_of(scope: &v8::PinScope, obj: v8::Local<v8::Object>) -> Option<StyleDeclKind> {
    WebIdlStore::with_state::<StyleDeclKind, _>(
        scope,
        obj.into(),
        InterfaceId::CssStyleDeclaration,
        Clone::clone,
    )
}

fn require_kind(scope: &mut v8::PinScope, this: v8::Local<v8::Object>) -> Option<StyleDeclKind> {
    match kind_of(scope, this) {
        Some(k) => Some(k),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn throw_readonly(scope: &mut v8::PinScope) {
    throw_dom_exception(
        scope,
        "These styles are computed, and therefore the style declaration is read-only.",
        "NoModificationAllowedError",
    );
}

fn legacy_null_to_empty(scope: &mut v8::PinScope, val: v8::Local<v8::Value>) -> Option<String> {
    if val.is_null() {
        Some(String::new())
    } else {
        to_rust_string(scope, val)
    }
}

fn decl_names_for(scope: &mut v8::PinScope, kind: &StyleDeclKind) -> Vec<String> {
    match kind {
        StyleDeclKind::Inline { node_id } => read_inline_decls(scope, *node_id)
            .decls
            .into_iter()
            .map(|d| d.name)
            .collect(),
        StyleDeclKind::Computed { node_id, pseudo } => {
            computed_style_names(scope, *node_id, pseudo)
        }
        StyleDeclKind::Rule(rc) => rc.borrow().decls.iter().map(|d| d.name.clone()).collect(),
    }
}

fn decl_len_for(scope: &mut v8::PinScope, kind: &StyleDeclKind) -> usize {
    match kind {
        StyleDeclKind::Inline { node_id } => read_inline_decls(scope, *node_id).len(),
        StyleDeclKind::Computed { node_id, pseudo } => {
            computed_style_length(scope, *node_id, pseudo)
        }
        StyleDeclKind::Rule(rc) => rc.borrow().len(),
    }
}

fn decl_name_at(scope: &mut v8::PinScope, kind: &StyleDeclKind, idx: usize) -> Option<String> {
    match kind {
        StyleDeclKind::Inline { node_id } => read_inline_decls(scope, *node_id)
            .decls
            .into_iter()
            .nth(idx)
            .map(|d| d.name),
        StyleDeclKind::Computed { node_id, pseudo } => {
            computed_style_name_at(scope, *node_id, pseudo, idx)
        }
        StyleDeclKind::Rule(rc) => rc.borrow().decls.get(idx).map(|d| d.name.clone()),
    }
}

fn read_prop_value(scope: &mut v8::PinScope, kind: &StyleDeclKind, prop: &str) -> String {
    match kind {
        StyleDeclKind::Inline { node_id } => read_inline_decls(scope, *node_id)
            .get_value(prop)
            .to_string(),
        StyleDeclKind::Computed { node_id, pseudo } => {
            compute_single_style(scope, *node_id, prop, pseudo)
        }
        StyleDeclKind::Rule(rc) => rc.borrow().get_value(prop).to_string(),
    }
}

fn sync_rule_owner_sheet(scope: &mut v8::PinScope, style_obj: v8::Local<v8::Object>) {
    if let Some(rule_val) = get_private(scope, style_obj, PRIV_STYLE_PARENT_RULE)
        && let Ok(rule_obj) = v8::Local::<v8::Object>::try_from(rule_val)
        && let Some(sheet_val) = get_private(scope, rule_obj, super::rules::PRIV_RULE_PARENT_SHEET)
        && let Ok(sheet) = v8::Local::<v8::Object>::try_from(sheet_val)
    {
        super::stylesheets::sync_sheet_if_doc_backed(scope, sheet);
    } else {
        super::stylesheets::mark_layout_dirty(scope);
    }
}

fn write_prop_value(
    scope: &mut v8::PinScope,
    style_obj: v8::Local<v8::Object>,
    kind: &StyleDeclKind,
    prop: &str,
    value: &str,
    priority: &str,
) -> bool {
    match kind {
        StyleDeclKind::Computed { .. } => {
            throw_readonly(scope);
            false
        }
        StyleDeclKind::Inline { node_id } => {
            let mut decls = read_inline_decls(scope, *node_id);
            if decls.set_property(prop, value, priority) {
                write_inline_decls(scope, *node_id, &decls);
            }
            true
        }
        StyleDeclKind::Rule(rc) => {
            rc.borrow_mut().set_property(prop, value, priority);
            sync_rule_owner_sheet(scope, style_obj);
            true
        }
    }
}

/// Replace all declarations on a mutable `CSSStyleDeclaration` (`cssText = ...`).
pub(super) fn set_style_css_text(
    scope: &mut v8::PinScope,
    style_obj: v8::Local<v8::Object>,
    raw_val: v8::Local<v8::Value>,
) {
    let Some(kind) = require_kind(scope, style_obj) else {
        return;
    };
    if matches!(kind, StyleDeclKind::Computed { .. }) {
        throw_readonly(scope);
        return;
    }
    let Some(text) = legacy_null_to_empty(scope, raw_val) else {
        return;
    };
    let parsed = DeclList::parse(&text);
    match kind {
        StyleDeclKind::Inline { node_id } => write_inline_decls(scope, node_id, &parsed),
        StyleDeclKind::Rule(rc) => {
            *rc.borrow_mut() = parsed;
            sync_rule_owner_sheet(scope, style_obj);
        }
        StyleDeclKind::Computed { .. } => {}
    }
}

// ---------------------------------------------------------------------------
// Prototype accessors & methods
// ---------------------------------------------------------------------------

fn style_get_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    let text = match kind {
        StyleDeclKind::Inline { node_id } => read_inline_decls(scope, node_id).serialize(),
        StyleDeclKind::Computed { .. } => String::new(),
        StyleDeclKind::Rule(rc) => rc.borrow().serialize(),
    };
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

fn style_set_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    set_style_css_text(scope, args.this(), args.get(0));
}

fn style_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    rv.set_uint32(decl_len_for(scope, &kind) as u32);
}

fn style_get_parent_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_kind(scope, this).is_none() {
        return;
    }
    let val = get_private(scope, this, PRIV_STYLE_PARENT_RULE)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn style_get_css_float<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    let val = read_prop_value(scope, &kind, "float");
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn style_set_css_float<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(kind) = require_kind(scope, this) else {
        return;
    };
    let Some(val) = legacy_null_to_empty(scope, args.get(0)) else {
        return;
    };
    let _ = write_prop_value(scope, this, &kind, "float", &val, "");
}

fn style_get_property_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getPropertyValue' on 'CSSStyleDeclaration': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(prop) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let val = read_prop_value(scope, &kind, &prop);
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
}

fn style_get_property_priority<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'getPropertyPriority' on 'CSSStyleDeclaration': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(prop) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let prio = match kind {
        StyleDeclKind::Inline { node_id } => read_inline_decls(scope, node_id)
            .get_priority(&prop)
            .to_string(),
        StyleDeclKind::Computed { .. } => String::new(),
        StyleDeclKind::Rule(rc) => rc.borrow().get_priority(&prop).to_string(),
    };
    if let Some(s) = v8_str(scope, &prio) {
        rv.set(s.into());
    }
}

fn style_set_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(kind) = require_kind(scope, this) else {
        return;
    };
    if args.length() < 2 {
        throw_type_error(
            scope,
            &format!(
                "Failed to execute 'setProperty' on 'CSSStyleDeclaration': 2 arguments required, but only {} present.",
                args.length()
            ),
        );
        return;
    }
    let Some(prop) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let Some(val) = legacy_null_to_empty(scope, args.get(1)) else {
        return;
    };
    let prio = if args.length() >= 3 && !args.get(2).is_undefined() {
        let Some(p) = legacy_null_to_empty(scope, args.get(2)) else {
            return;
        };
        p
    } else {
        String::new()
    };
    let _ = write_prop_value(scope, this, &kind, &prop, &val, &prio);
}

fn style_remove_property<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(kind) = require_kind(scope, this) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'removeProperty' on 'CSSStyleDeclaration': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(prop) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let old = match kind {
        StyleDeclKind::Computed { .. } => {
            throw_readonly(scope);
            return;
        }
        StyleDeclKind::Inline { node_id } => {
            let mut decls = read_inline_decls(scope, node_id);
            let old = decls.remove_property(&prop);
            if !old.is_empty() {
                write_inline_decls(scope, node_id, &decls);
            }
            old
        }
        StyleDeclKind::Rule(rc) => {
            let old = rc.borrow_mut().remove_property(&prop);
            sync_rule_owner_sheet(scope, this);
            old
        }
    };
    if let Some(s) = v8_str(scope, &old) {
        rv.set(s.into());
    }
}

fn style_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'CSSStyleDeclaration': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let name = decl_name_at(scope, &kind, idx as usize).unwrap_or_default();
    if let Some(s) = v8_str(scope, &name) {
        rv.set(s.into());
    }
}

fn style_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(kind) = require_kind(scope, args.this()) else {
        return;
    };
    let names = decl_names_for(scope, &kind);
    let mut vals: Vec<v8::Local<v8::Value>> = Vec::with_capacity(names.len());
    for n in &names {
        if let Some(s) = v8_str(scope, n) {
            vals.push(s.into());
        }
    }
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

// ---------------------------------------------------------------------------
// V8 158 Named & Indexed Property Interceptors
// ---------------------------------------------------------------------------

fn style_named_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let Some(kind) = kind_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let Some(css_name) = js_prop_to_css_name(&key) else {
        return v8::Intercepted::kNo;
    };
    let val = read_prop_value(scope, &kind, &css_name);
    if let Some(s) = v8_str(scope, &val) {
        rv.set(s.into());
    }
    v8::Intercepted::kYes
}

fn style_named_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    if kind_of(scope, args.holder()).is_none() {
        return v8::Intercepted::kNo;
    }
    let key = prop_str.to_rust_string_lossy(scope);
    if js_prop_to_css_name(&key).is_some() {
        rv.set_int32(0);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn style_named_setter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    value: v8::Local<'s, v8::Value>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let holder = args.holder();
    let Some(kind) = kind_of(scope, holder) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let Some(css_name) = js_prop_to_css_name(&key) else {
        return v8::Intercepted::kNo;
    };
    let Some(val_str) = legacy_null_to_empty(scope, value) else {
        return v8::Intercepted::kYes;
    };
    let ok = write_prop_value(scope, holder, &kind, &css_name, &val_str, "");
    rv.set_bool(ok);
    v8::Intercepted::kYes
}

fn style_named_definer<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    property: v8::Local<'s, v8::Name>,
    desc: &v8::PropertyDescriptor,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Boolean>,
) -> v8::Intercepted {
    if !desc.has_value() {
        return v8::Intercepted::kNo;
    }
    let Ok(prop_str) = v8::Local::<v8::String>::try_from(property) else {
        return v8::Intercepted::kNo;
    };
    let holder = args.holder();
    let Some(kind) = kind_of(scope, holder) else {
        return v8::Intercepted::kNo;
    };
    let key = prop_str.to_rust_string_lossy(scope);
    let Some(css_name) = js_prop_to_css_name(&key) else {
        return v8::Intercepted::kNo;
    };
    let Some(val_str) = legacy_null_to_empty(scope, desc.value()) else {
        return v8::Intercepted::kYes;
    };
    let ok = write_prop_value(scope, holder, &kind, &css_name, &val_str, "");
    rv.set_bool(ok);
    v8::Intercepted::kYes
}

fn style_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let Some(kind) = kind_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    if let Some(name) = decl_name_at(scope, &kind, index as usize) {
        if let Some(s) = v8_str(scope, &name) {
            rv.set(s.into());
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn style_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let Some(kind) = kind_of(scope, args.holder()) else {
        return v8::Intercepted::kNo;
    };
    let len = decl_len_for(scope, &kind);
    if (index as usize) < len {
        rv.set_int32(0);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn style_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let Some(kind) = kind_of(scope, args.holder()) else {
        return;
    };
    let len = decl_len_for(scope, &kind);
    let arr = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let idx = v8::Integer::new_from_unsigned(scope, i as u32);
        arr.set_index(scope, i as u32, idx.into());
    }
    rv.set(arr);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    let named_cfg = v8::NamedPropertyHandlerConfiguration::new()
        .getter(style_named_getter)
        .query(style_named_query)
        .setter(style_named_setter)
        .definer(style_named_definer)
        .flags(
            v8::PropertyHandlerFlags::NON_MASKING
                | v8::PropertyHandlerFlags::ONLY_INTERCEPT_STRINGS,
        );

    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(style_indexed_getter)
        .query(style_indexed_query)
        .enumerator(style_indexed_enumerator);

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CssStyleDeclaration)
        .getter_setter("cssText", style_get_css_text, style_set_css_text)
        .getter("length", style_get_length)
        .getter("parentRule", style_get_parent_rule)
        .getter_setter("cssFloat", style_get_css_float, style_set_css_float)
        .method("getPropertyValue", style_get_property_value, 1)
        .method("getPropertyPriority", style_get_property_priority, 1)
        .method("setProperty", style_set_property, 2)
        .method("removeProperty", style_remove_property, 1)
        .method("item", style_item, 1)
        .symbol_method(sym_iter, "values", style_iterator, 0)
        .named_property_handler(named_cfg)
        .indexed_property_handler(indexed_cfg)
        .finish();
}
