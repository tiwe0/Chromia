//! Native V8 W3C CSSOM `CSSRule`, `CSSStyleRule`, and `CSSRuleList` interfaces.
//!
//! Zero `v8::Global` GC-cycle roots: `parentRule`, `parentStyleSheet`,
//! `[SameObject]` `style`, nested `cssRules`, and `CSSRuleList` items all live
//! in `v8::Private` slots on the JS wrappers.

use super::at_rules_proto::format_rule_css_text;
use super::style_decl::{new_rule_style, set_style_css_text};
use super::style_engine::DeclList;
use crate::css_parser::ast::Rule;
use crate::js_runtime::utils::tokens_to_string;
use crate::js_runtime::webidl::builder::{
    InterfaceBuilder, get_private, make_array_iterator, set_private, throw_dom_exception,
    throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) const PRIV_RULE_PARENT_RULE: &str = "__bo_rule_parent_rule__";
pub(super) const PRIV_RULE_PARENT_SHEET: &str = "__bo_rule_parent_sheet__";
const PRIV_RULE_STYLE: &str = "__bo_rule_style__";
pub(super) const PRIV_RULE_NESTED_RULES: &str = "__bo_rule_nested_rules__";
pub(super) const PRIV_RULELIST_ITEMS: &str = "__bo_rulelist_items__";

/// Discriminant for native `CSSRule` subclasses sharing `CssRuleState`.
pub(super) enum CssRuleKind {
    Style,
    LayerBlock {
        name: String,
    },
    LayerStatement {
        name_list: Vec<String>,
    },
    Property {
        name: String,
        syntax: String,
        inherits: bool,
        initial_value: Option<String>,
    },
    Media {
        condition: String,
    },
    Supports {
        condition: String,
    },
}

/// Shared POD backing state for `CSSRule`, `CSSStyleRule`, and CSSOM at-rules.
pub(super) struct CssRuleState {
    pub rule_type: u32,
    pub selector_text: String,
    pub decls: Rc<RefCell<DeclList>>,
    pub kind: CssRuleKind,
}

impl CssRuleState {
    pub fn format_style_css_text(&self) -> String {
        let body = self.decls.borrow().serialize();
        if body.is_empty() {
            format!("{} {{ }}", self.selector_text)
        } else {
            format!("{} {{ {} }}", self.selector_text, body)
        }
    }
}

/// Marker state for `CSSRuleList` (elements stored in `PRIV_RULELIST_ITEMS`).
struct CssRuleListState;

/// Create a native `CSSRuleList` backed by a `v8::Private` `v8::Array`.
pub(super) fn new_css_rule_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    items: &[v8::Local<'s, v8::Value>],
) -> Option<v8::Local<'s, v8::Object>> {
    let list = WebIdlStore::new_instance(scope, InterfaceId::CssRuleList, CssRuleListState)?;
    let arr = v8::Array::new_with_elements(scope, items);
    set_private(scope, list, PRIV_RULELIST_ITEMS, arr.into());
    Some(list)
}

/// Replace the backing array of a `CSSRuleList` in place (preserving `[SameObject]`
/// identity of `sheet.cssRules`).
pub(super) fn set_rule_list_items<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<v8::Object>,
    items: &[v8::Local<'s, v8::Value>],
) {
    let arr = v8::Array::new_with_elements(scope, items);
    set_private(scope, list, PRIV_RULELIST_ITEMS, arr.into());
}

/// Read the `v8::Array` backing a `CSSRuleList`.
pub(super) fn get_rule_list_array<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    list: v8::Local<v8::Object>,
) -> v8::Local<'s, v8::Array> {
    if let Some(val) = get_private(scope, list, PRIV_RULELIST_ITEMS)
        && let Ok(arr) = v8::Local::<v8::Array>::try_from(val)
    {
        return arr;
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, list, PRIV_RULELIST_ITEMS, arr.into());
    arr
}

/// Construct a native `CSSStyleRule` instance with its `parentStyleSheet` /
/// `parentRule` private slots wired.
pub(super) fn new_css_style_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    selector_text: String,
    decls: DeclList,
    parent_sheet: Option<v8::Local<v8::Object>>,
    parent_rule: Option<v8::Local<v8::Object>>,
) -> Option<v8::Local<'s, v8::Object>> {
    let state = Rc::new(RefCell::new(CssRuleState {
        rule_type: 1,
        selector_text,
        decls: Rc::new(RefCell::new(decls)),
        kind: CssRuleKind::Style,
    }));
    let obj = WebIdlStore::new_instance(scope, InterfaceId::CssStyleRule, state)?;
    if let Some(sheet) = parent_sheet {
        set_private(scope, obj, PRIV_RULE_PARENT_SHEET, sheet.into());
    }
    if let Some(pr) = parent_rule {
        set_private(scope, obj, PRIV_RULE_PARENT_RULE, pr.into());
    }
    Some(obj)
}

/// Convert a parsed AST rule slice into native CSSOM JS rule wrappers
/// (`CSSStyleRule`, `CSSLayerBlockRule`, `CSSLayerStatementRule`,
/// `CSSPropertyRule`, `CSSMediaRule`, `CSSSupportsRule`).
pub(super) fn parse_rule_slice<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    rules: &[Rule<'_>],
    parent_sheet: Option<v8::Local<v8::Object>>,
    parent_rule: Option<v8::Local<v8::Object>>,
    depth: usize,
) -> Vec<v8::Local<'s, v8::Value>> {
    let mut out = Vec::new();
    for rule in rules {
        match rule {
            Rule::Qualified(qr) => {
                let selector = super::at_rules::component_values_to_css(&qr.prelude)
                    .trim()
                    .to_string();
                if selector.is_empty() {
                    continue;
                }
                let mut decls = DeclList::default();
                for d in &qr.declarations {
                    let val = tokens_to_string(&d.value).trim().to_string();
                    let prio = if d.important { "important" } else { "" };
                    decls.set_property(d.name, &val, prio);
                }
                if let Some(rule_obj) =
                    new_css_style_rule(scope, selector, decls, parent_sheet, parent_rule)
                {
                    out.push(rule_obj.into());
                }
            }
            Rule::At(at) => {
                if let Some(at_obj) = super::at_rules::parse_at_rule_to_js(
                    scope,
                    at,
                    parent_sheet,
                    parent_rule,
                    depth,
                ) {
                    out.push(at_obj.into());
                }
            }
        }
    }
    out
}

/// Parse a CSS stylesheet string into a `Vec` of native CSSOM `CSSRule` objects.
pub(super) fn parse_rules_from_css<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    css_text: &str,
    parent_sheet: Option<v8::Local<v8::Object>>,
    parent_rule: Option<v8::Local<v8::Object>>,
) -> Vec<v8::Local<'s, v8::Value>> {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::CssomParseRules);
    crate::perf_profile::record_op_bytes(
        crate::perf_profile::OpKind::CssomParseRules,
        css_text.len() as u64,
    );
    let (sheet, _errors) = crate::css_parser::parse_stylesheet(css_text);
    parse_rule_slice(scope, &sheet.rules, parent_sheet, parent_rule, 0)
}

/// Serialize all rules currently inside a `CSSRuleList` back to CSS text.
pub(super) fn serialize_rule_list(scope: &mut v8::PinScope, list: v8::Local<v8::Object>) -> String {
    let _hp = crate::perf_profile::scope(crate::perf_profile::OpKind::CssomSerializeRuleList);
    let arr = get_rule_list_array(scope, list);
    let len = arr.length();
    let mut parts = Vec::with_capacity(len as usize);
    for i in 0..len {
        if let Some(val) = arr.get_index(scope, i)
            && let Ok(rule_obj) = v8::Local::<v8::Object>::try_from(val)
        {
            let text = format_rule_css_text(scope, rule_obj);
            if !text.is_empty() {
                parts.push(text);
            }
        }
    }
    let out = parts.join("\n");
    crate::perf_profile::record_op_bytes(
        crate::perf_profile::OpKind::CssomSerializeRuleList,
        out.len() as u64,
    );
    out
}

/// Insert a single parsed CSS rule into `list` at `index`, validating bounds
/// (`IndexSizeError`) and syntax (`SyntaxError`).
pub(super) fn insert_rule_into_list(
    scope: &mut v8::PinScope,
    list: v8::Local<v8::Object>,
    rule_text: &str,
    index: u32,
    parent_sheet: Option<v8::Local<v8::Object>>,
    parent_rule: Option<v8::Local<v8::Object>>,
) -> Option<u32> {
    let arr = get_rule_list_array(scope, list);
    let len = arr.length();
    if index > len {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'insertRule': The index provided ({index}) is larger than the maximum index ({len})."
            ),
            "IndexSizeError",
        );
        return None;
    }
    let parsed = parse_rules_from_css(scope, rule_text, parent_sheet, parent_rule);
    let Some(new_rule) = parsed.into_iter().next() else {
        throw_dom_exception(
            scope,
            &format!("Failed to parse the rule '{rule_text}'."),
            "SyntaxError",
        );
        return None;
    };
    let mut items: Vec<v8::Local<v8::Value>> = Vec::with_capacity(len as usize + 1);
    for i in 0..len {
        if let Some(v) = arr.get_index(scope, i) {
            items.push(v);
        }
    }
    items.insert(index as usize, new_rule);
    set_rule_list_items(scope, list, &items);
    Some(index)
}

/// Delete a rule at `index` from `list`, throwing `IndexSizeError` if out of bounds.
pub(super) fn delete_rule_from_list(
    scope: &mut v8::PinScope,
    list: v8::Local<v8::Object>,
    index: u32,
) -> bool {
    let arr = get_rule_list_array(scope, list);
    let len = arr.length();
    if index >= len {
        throw_dom_exception(
            scope,
            &format!(
                "Failed to execute 'deleteRule': The index provided ({index}) is larger than the maximum index ({}).",
                len.saturating_sub(1)
            ),
            "IndexSizeError",
        );
        return false;
    }
    let mut items: Vec<v8::Local<v8::Value>> = Vec::with_capacity(len as usize - 1);
    for i in 0..len {
        if i != index
            && let Some(v) = arr.get_index(scope, i)
        {
            items.push(v);
        }
    }
    set_rule_list_items(scope, list, &items);
    true
}

// ---------------------------------------------------------------------------
// CSSRule callbacks
// ---------------------------------------------------------------------------

fn require_rule_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<CssRuleState>>> {
    match WebIdlStore::clone_rc::<CssRuleState>(scope, this.into(), InterfaceId::CssRule) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn rule_get_type<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_rc(scope, args.this()) else {
        return;
    };
    rv.set_uint32(rc.borrow().rule_type);
}

fn rule_get_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_rule_rc(scope, this).is_none() {
        return;
    }
    let text = format_rule_css_text(scope, this);
    if let Some(s) = v8_str(scope, &text) {
        rv.set(s.into());
    }
}

fn rule_set_css_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    // Per CSSOM §6.4.1, setting `CSSRule.cssText` is a no-op (still brand-checked).
    let _ = require_rule_rc(scope, args.this());
}

fn rule_get_parent_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_rule_rc(scope, this).is_none() {
        return;
    }
    let val = get_private(scope, this, PRIV_RULE_PARENT_RULE)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

fn rule_get_parent_style_sheet<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_rule_rc(scope, this).is_none() {
        return;
    }
    let val = get_private(scope, this, PRIV_RULE_PARENT_SHEET)
        .filter(|v| !v.is_undefined())
        .unwrap_or_else(|| v8::null(scope).into());
    rv.set(val);
}

// ---------------------------------------------------------------------------
// CSSStyleRule callbacks
// ---------------------------------------------------------------------------

fn require_style_rule_rc(
    scope: &mut v8::PinScope,
    this: v8::Local<v8::Object>,
) -> Option<Rc<RefCell<CssRuleState>>> {
    match WebIdlStore::clone_rc::<CssRuleState>(scope, this.into(), InterfaceId::CssStyleRule) {
        Some(rc) => Some(rc),
        None => {
            throw_type_error(scope, "Illegal invocation");
            None
        }
    }
}

fn sr_get_selector_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_style_rule_rc(scope, args.this()) else {
        return;
    };
    let sel = rc.borrow().selector_text.clone();
    if let Some(s) = v8_str(scope, &sel) {
        rv.set(s.into());
    }
}

fn sync_parent_sheet(scope: &mut v8::PinScope, rule_obj: v8::Local<v8::Object>) {
    if let Some(sheet_val) = get_private(scope, rule_obj, PRIV_RULE_PARENT_SHEET)
        && let Ok(sheet) = v8::Local::<v8::Object>::try_from(sheet_val)
    {
        super::stylesheets::sync_sheet_if_doc_backed(scope, sheet);
    } else {
        super::stylesheets::mark_layout_dirty(scope);
    }
}

fn sr_set_selector_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_style_rule_rc(scope, this) else {
        return;
    };
    let Some(new_sel) = to_rust_string(scope, args.get(0)) else {
        return;
    };
    let trimmed = new_sel.trim();
    if !trimmed.is_empty() {
        rc.borrow_mut().selector_text = trimmed.to_string();
        sync_parent_sheet(scope, this);
    }
}

fn get_or_create_rule_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
    rc: &Rc<RefCell<CssRuleState>>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, this, PRIV_RULE_STYLE)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let decls_rc = rc.borrow().decls.clone();
    let style_obj = new_rule_style(scope, this, decls_rc)?;
    set_private(scope, this, PRIV_RULE_STYLE, style_obj.into());
    Some(style_obj)
}

fn sr_get_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_style_rule_rc(scope, this) else {
        return;
    };
    if let Some(style_obj) = get_or_create_rule_style(scope, this, &rc) {
        rv.set(style_obj.into());
    }
}

fn sr_set_style<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_style_rule_rc(scope, this) else {
        return;
    };
    if let Some(style_obj) = get_or_create_rule_style(scope, this, &rc) {
        set_style_css_text(scope, style_obj, args.get(0));
    }
}

fn get_or_create_nested_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    this: v8::Local<'s, v8::Object>,
) -> Option<v8::Local<'s, v8::Object>> {
    if let Some(existing) = get_private(scope, this, PRIV_RULE_NESTED_RULES)
        && let Ok(obj) = v8::Local::<v8::Object>::try_from(existing)
    {
        return Some(obj);
    }
    let list = new_css_rule_list(scope, &[])?;
    set_private(scope, this, PRIV_RULE_NESTED_RULES, list.into());
    Some(list)
}

fn sr_get_css_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_style_rule_rc(scope, this).is_none() {
        return;
    }
    if let Some(list) = get_or_create_nested_rules(scope, this) {
        rv.set(list.into());
    }
}

fn sr_insert_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_style_rule_rc(scope, this).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'insertRule' on 'CSSStyleRule': 1 argument required, but only 0 present.",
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
    let Some(list) = get_or_create_nested_rules(scope, this) else {
        return;
    };
    let parent_sheet = get_private(scope, this, PRIV_RULE_PARENT_SHEET)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    if let Some(inserted) =
        insert_rule_into_list(scope, list, &rule_text, index, parent_sheet, Some(this))
    {
        sync_parent_sheet(scope, this);
        rv.set_uint32(inserted);
    }
}

fn sr_delete_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if require_style_rule_rc(scope, this).is_none() {
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteRule' on 'CSSStyleRule': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(index) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(list) = get_or_create_nested_rules(scope, this) else {
        return;
    };
    if delete_rule_from_list(scope, list, index) {
        sync_parent_sheet(scope, this);
    }
}

// ---------------------------------------------------------------------------
// CSSRuleList callbacks & indexed interceptors
// ---------------------------------------------------------------------------

fn rl_get_length<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::CssRuleList) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let arr = get_rule_list_array(scope, this);
    rv.set_uint32(arr.length());
}

fn rl_item<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::CssRuleList) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'item' on 'CSSRuleList': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(idx) = args.get(0).uint32_value(scope) else {
        return;
    };
    let arr = get_rule_list_array(scope, this);
    if idx < arr.length()
        && let Some(val) = arr.get_index(scope, idx)
    {
        rv.set(val);
        return;
    }
    rv.set_null();
}

fn rl_iterator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::CssRuleList) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let arr = get_rule_list_array(scope, this);
    let len = arr.length();
    let mut vals = Vec::with_capacity(len as usize);
    for i in 0..len {
        if let Some(v) = arr.get_index(scope, i) {
            vals.push(v);
        }
    }
    if let Some(iter) = make_array_iterator(scope, &vals) {
        rv.set(iter);
    }
}

fn rl_indexed_getter<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Value>,
) -> v8::Intercepted {
    let holder = args.holder();
    if !WebIdlStore::is_instance(scope, holder.into(), InterfaceId::CssRuleList) {
        return v8::Intercepted::kNo;
    }
    let arr = get_rule_list_array(scope, holder);
    if index < arr.length() {
        if let Some(val) = arr.get_index(scope, index) {
            rv.set(val);
        }
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn rl_indexed_query<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    index: u32,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Integer>,
) -> v8::Intercepted {
    let holder = args.holder();
    if !WebIdlStore::is_instance(scope, holder.into(), InterfaceId::CssRuleList) {
        return v8::Intercepted::kNo;
    }
    let arr = get_rule_list_array(scope, holder);
    if index < arr.length() {
        rv.set_int32(0);
        return v8::Intercepted::kYes;
    }
    v8::Intercepted::kNo
}

fn rl_indexed_enumerator<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::PropertyCallbackArguments<'s>,
    mut rv: v8::ReturnValue<v8::Array>,
) {
    let holder = args.holder();
    if !WebIdlStore::is_instance(scope, holder.into(), InterfaceId::CssRuleList) {
        return;
    }
    let len = get_rule_list_array(scope, holder).length();
    let arr = v8::Array::new(scope, len as i32);
    for i in 0..len {
        let idx = v8::Integer::new_from_unsigned(scope, i);
        arr.set_index(scope, i, idx.into());
    }
    rv.set(arr);
}

pub(super) fn install(scope: &mut v8::PinScope) {
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CssRule)
        .getter("type", rule_get_type)
        .getter_setter("cssText", rule_get_css_text, rule_set_css_text)
        .getter("parentRule", rule_get_parent_rule)
        .getter("parentStyleSheet", rule_get_parent_style_sheet)
        .constant_u32("STYLE_RULE", 1)
        .constant_u32("CHARSET_RULE", 2)
        .constant_u32("IMPORT_RULE", 3)
        .constant_u32("MEDIA_RULE", 4)
        .constant_u32("FONT_FACE_RULE", 5)
        .constant_u32("PAGE_RULE", 6)
        .constant_u32("KEYFRAMES_RULE", 7)
        .constant_u32("KEYFRAME_RULE", 8)
        .constant_u32("MARGIN_RULE", 9)
        .constant_u32("NAMESPACE_RULE", 10)
        .constant_u32("COUNTER_STYLE_RULE", 11)
        .constant_u32("SUPPORTS_RULE", 12)
        .constant_u32("FONT_FEATURE_VALUES_RULE", 14)
        .finish();

    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CssStyleRule)
        .inherit(InterfaceId::CssRule)
        .getter_setter("selectorText", sr_get_selector_text, sr_set_selector_text)
        .getter_setter("style", sr_get_style, sr_set_style)
        .getter("cssRules", sr_get_css_rules)
        .method("insertRule", sr_insert_rule, 1)
        .method("deleteRule", sr_delete_rule, 1)
        .finish();

    let indexed_cfg = v8::IndexedPropertyHandlerConfiguration::new()
        .getter(rl_indexed_getter)
        .query(rl_indexed_query)
        .enumerator(rl_indexed_enumerator);

    let sym_iter = v8::Symbol::get_iterator(scope);
    InterfaceBuilder::illegal_constructor(scope, InterfaceId::CssRuleList)
        .getter("length", rl_get_length)
        .method("item", rl_item, 1)
        .symbol_method(sym_iter, "values", rl_iterator, 0)
        .indexed_property_handler(indexed_cfg)
        .finish();
}
