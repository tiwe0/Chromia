//! Lazy prototype wiring, callbacks, and `cssText` formatting for CSSOM at-rule
//! subclasses (`CSSGroupingRule`, `CSSConditionRule`, `CSSLayerBlockRule`,
//! `CSSLayerStatementRule`, `CSSPropertyRule`, `CSSMediaRule`,
//! `CSSSupportsRule`).

use super::rules::{
    CssRuleKind, CssRuleState, PRIV_RULE_NESTED_RULES, PRIV_RULE_PARENT_SHEET,
    delete_rule_from_list, get_rule_list_array, insert_rule_into_list, new_css_rule_list,
};
use super::stylesheets::sync_sheet_if_doc_backed;
use crate::js_runtime::webidl::builder::{
    get_private, get_prop, set_private, throw_type_error, to_rust_string, v8_str,
};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

const PRIV_AT_PROTO_WIRED: &str = "__bo_css_at_proto_wired__";

fn define_getter(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    name: &str,
    get_cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(getter) = v8::Function::builder(get_cb)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gn) = v8_str(scope, &format!("get {name}")) {
        getter.set_name(gn);
    }
    if let Some(k) = v8_str(scope, name) {
        let mut desc =
            v8::PropertyDescriptor::new_from_get_set(getter.into(), v8::undefined(scope).into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = target.define_property(scope, k.into(), &desc);
    }
}

fn define_method(
    scope: &mut v8::PinScope,
    target: v8::Local<v8::Object>,
    name: &str,
    length: i32,
    cb: impl v8::MapFnTo<v8::FunctionCallback>,
) {
    let Some(func) = v8::Function::builder(cb)
        .length(length)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(k) = v8_str(scope, name) {
        func.set_name(k);
        let _ =
            target.define_own_property(scope, k.into(), func.into(), v8::PropertyAttribute::NONE);
    }
}

fn get_global_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    ctor_name: &str,
) -> Option<v8::Local<'s, v8::Object>> {
    let global = scope.get_current_context().global(scope);
    let ctor = get_prop(scope, global, ctor_name)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())?;
    get_prop(scope, ctor, "prototype").and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
}

fn require_rule_state(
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

fn ensure_grouping_proto(scope: &mut v8::PinScope) {
    let Some(proto) = get_global_proto(scope, "CSSGroupingRule") else {
        return;
    };
    if get_private(scope, proto, PRIV_AT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        return;
    }
    define_getter(scope, proto, "cssRules", grp_get_css_rules);
    define_method(scope, proto, "insertRule", 1, grp_insert_rule);
    define_method(scope, proto, "deleteRule", 1, grp_delete_rule);
    let mark = v8::Boolean::new(scope, true);
    set_private(scope, proto, PRIV_AT_PROTO_WIRED, mark.into());
}

fn ensure_condition_proto(scope: &mut v8::PinScope) {
    ensure_grouping_proto(scope);
    let Some(proto) = get_global_proto(scope, "CSSConditionRule") else {
        return;
    };
    if get_private(scope, proto, PRIV_AT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        return;
    }
    define_getter(scope, proto, "conditionText", cond_get_condition_text);
    let mark = v8::Boolean::new(scope, true);
    set_private(scope, proto, PRIV_AT_PROTO_WIRED, mark.into());
}

pub(super) fn ensure_layer_block_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    ensure_grouping_proto(scope);
    let proto = get_global_proto(scope, "CSSLayerBlockRule")?;
    if !get_private(scope, proto, PRIV_AT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        define_getter(scope, proto, "name", layer_block_get_name);
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, proto, PRIV_AT_PROTO_WIRED, mark.into());
    }
    Some(proto)
}

pub(super) fn ensure_layer_statement_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let proto = get_global_proto(scope, "CSSLayerStatementRule")?;
    if !get_private(scope, proto, PRIV_AT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        define_getter(scope, proto, "nameList", layer_stmt_get_name_list);
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, proto, PRIV_AT_PROTO_WIRED, mark.into());
    }
    Some(proto)
}

pub(super) fn ensure_property_rule_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    let proto = get_global_proto(scope, "CSSPropertyRule")?;
    if !get_private(scope, proto, PRIV_AT_PROTO_WIRED).is_some_and(|v| v.is_true()) {
        define_getter(scope, proto, "name", prop_rule_get_name);
        define_getter(scope, proto, "syntax", prop_rule_get_syntax);
        define_getter(scope, proto, "inherits", prop_rule_get_inherits);
        define_getter(scope, proto, "initialValue", prop_rule_get_initial_value);
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, proto, PRIV_AT_PROTO_WIRED, mark.into());
    }
    Some(proto)
}

pub(super) fn ensure_media_rule_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    ensure_condition_proto(scope);
    get_global_proto(scope, "CSSMediaRule")
}

pub(super) fn ensure_supports_rule_proto<'s>(
    scope: &mut v8::PinScope<'s, '_>,
) -> Option<v8::Local<'s, v8::Object>> {
    ensure_condition_proto(scope);
    get_global_proto(scope, "CSSSupportsRule")
}

// ---------------------------------------------------------------------------
// Callbacks & `cssText` formatting
// ---------------------------------------------------------------------------

fn get_or_create_group_list<'s>(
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

fn grp_get_css_rules<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rule_state(scope, this) else {
        return;
    };
    if !matches!(
        rc.borrow().kind,
        CssRuleKind::LayerBlock { .. } | CssRuleKind::Media { .. } | CssRuleKind::Supports { .. }
    ) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(list) = get_or_create_group_list(scope, this) {
        rv.set(list.into());
    }
}

fn grp_insert_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rule_state(scope, this) else {
        return;
    };
    if !matches!(
        rc.borrow().kind,
        CssRuleKind::LayerBlock { .. } | CssRuleKind::Media { .. } | CssRuleKind::Supports { .. }
    ) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'insertRule' on 'CSSGroupingRule': 1 argument required, but only 0 present.",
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
    let Some(list) = get_or_create_group_list(scope, this) else {
        return;
    };
    let parent_sheet = get_private(scope, this, PRIV_RULE_PARENT_SHEET)
        .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok());
    if let Some(inserted) =
        insert_rule_into_list(scope, list, &rule_text, index, parent_sheet, Some(this))
    {
        if let Some(sheet) = parent_sheet {
            sync_sheet_if_doc_backed(scope, sheet);
        }
        rv.set_uint32(inserted);
    }
}

fn grp_delete_rule<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    let Some(rc) = require_rule_state(scope, this) else {
        return;
    };
    if !matches!(
        rc.borrow().kind,
        CssRuleKind::LayerBlock { .. } | CssRuleKind::Media { .. } | CssRuleKind::Supports { .. }
    ) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if args.length() < 1 {
        throw_type_error(
            scope,
            "Failed to execute 'deleteRule' on 'CSSGroupingRule': 1 argument required, but only 0 present.",
        );
        return;
    }
    let Some(index) = args.get(0).uint32_value(scope) else {
        return;
    };
    let Some(list) = get_or_create_group_list(scope, this) else {
        return;
    };
    if delete_rule_from_list(scope, list, index)
        && let Some(sheet) = get_private(scope, this, PRIV_RULE_PARENT_SHEET)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    {
        sync_sheet_if_doc_backed(scope, sheet);
    }
}

fn cond_get_condition_text<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let st = rc.borrow();
    let cond = match &st.kind {
        CssRuleKind::Media { condition } | CssRuleKind::Supports { condition } => {
            condition.as_str()
        }
        _ => {
            throw_type_error(scope, "Illegal invocation");
            return;
        }
    };
    if let Some(s) = v8_str(scope, cond) {
        rv.set(s.into());
    }
}

fn layer_block_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let st = rc.borrow();
    let CssRuleKind::LayerBlock { ref name } = st.kind else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(s) = v8_str(scope, name) {
        rv.set(s.into());
    }
}

fn layer_stmt_get_name_list<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let names = {
        let st = rc.borrow();
        let CssRuleKind::LayerStatement { ref name_list } = st.kind else {
            throw_type_error(scope, "Illegal invocation");
            return;
        };
        name_list.clone()
    };
    let arr = v8::Array::new(scope, names.len() as i32);
    for (i, n) in names.iter().enumerate() {
        if let Some(s) = v8_str(scope, n) {
            let _ = arr.set_index(scope, i as u32, s.into());
        }
    }
    let _ = arr.set_integrity_level(scope, v8::IntegrityLevel::Frozen);
    rv.set(arr.into());
}

fn prop_rule_get_name<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let st = rc.borrow();
    let CssRuleKind::Property { ref name, .. } = st.kind else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(s) = v8_str(scope, name) {
        rv.set(s.into());
    }
}

fn prop_rule_get_syntax<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let st = rc.borrow();
    let CssRuleKind::Property { ref syntax, .. } = st.kind else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    if let Some(s) = v8_str(scope, syntax) {
        rv.set(s.into());
    }
}

fn prop_rule_get_inherits<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let st = rc.borrow();
    let CssRuleKind::Property { inherits, .. } = st.kind else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    rv.set_bool(inherits);
}

fn prop_rule_get_initial_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Some(rc) = require_rule_state(scope, args.this()) else {
        return;
    };
    let st = rc.borrow();
    let CssRuleKind::Property {
        ref initial_value, ..
    } = st.kind
    else {
        throw_type_error(scope, "Illegal invocation");
        return;
    };
    match initial_value {
        Some(iv) => {
            if let Some(s) = v8_str(scope, iv) {
                rv.set(s.into());
            }
        }
        None => rv.set_null(),
    }
}

fn format_grouped_rule_text(
    scope: &mut v8::PinScope,
    header: &str,
    rule_obj: v8::Local<v8::Object>,
) -> String {
    let mut children = Vec::new();
    if let Some(list_val) = get_private(scope, rule_obj, PRIV_RULE_NESTED_RULES)
        && let Ok(list_obj) = v8::Local::<v8::Object>::try_from(list_val)
    {
        let arr = get_rule_list_array(scope, list_obj);
        for i in 0..arr.length() {
            if let Some(val) = arr.get_index(scope, i)
                && let Ok(child_obj) = v8::Local::<v8::Object>::try_from(val)
            {
                let child_text = format_rule_css_text(scope, child_obj);
                if !child_text.is_empty() {
                    let indented = child_text
                        .lines()
                        .map(|l| format!("  {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    children.push(indented);
                }
            }
        }
    }
    if children.is_empty() {
        format!("{header} {{\n}}")
    } else {
        format!("{header} {{\n{}\n}}", children.join("\n"))
    }
}

/// Serialize any native `CSSRule` instance into its canonical Chrome `cssText`.
pub(super) fn format_rule_css_text(
    scope: &mut v8::PinScope,
    rule_obj: v8::Local<v8::Object>,
) -> String {
    let Some(rc) =
        WebIdlStore::clone_rc::<CssRuleState>(scope, rule_obj.into(), InterfaceId::CssRule)
    else {
        return String::new();
    };
    let header_or_done = {
        let st = rc.borrow();
        match &st.kind {
            CssRuleKind::Style => Ok(st.format_style_css_text()),
            CssRuleKind::LayerStatement { name_list } => {
                Ok(format!("@layer {};", name_list.join(", ")))
            }
            CssRuleKind::Property {
                name,
                syntax,
                inherits,
                initial_value,
            } => match initial_value {
                Some(iv) => Ok(format!(
                    "@property {name} {{ syntax: \"{syntax}\"; inherits: {inherits}; initial-value: {iv}; }}"
                )),
                None => Ok(format!(
                    "@property {name} {{ syntax: \"{syntax}\"; inherits: {inherits}; }}"
                )),
            },
            CssRuleKind::LayerBlock { name } => Err(if name.is_empty() {
                "@layer".to_string()
            } else {
                format!("@layer {name}")
            }),
            CssRuleKind::Media { condition } => Err(format!("@media {condition}")),
            CssRuleKind::Supports { condition } => Err(format!("@supports {condition}")),
        }
    };
    match header_or_done {
        Ok(text) => text,
        Err(header) => format_grouped_rule_text(scope, &header, rule_obj),
    }
}
