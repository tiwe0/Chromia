//! Native `Document.prototype.adoptedStyleSheets` (W3C Constructable
//! Stylesheets) and live adopted-stylesheet rule extraction for `getComputedStyle`.
//!
//! Zero `v8::Global` GC-cycle roots: each `Document`'s adopted stylesheet
//! array lives in `PRIV_DOC_ADOPTED_SHEETS` directly on the JS `Document`
//! object, traced natively by V8 GC and cleared cleanly on warm reuse.

use super::at_rules::{AtPropertyDef, component_values_to_css, parse_at_property_def};
use super::css_supports::eval_css_supports_condition;
use super::media_query::{MediaEnv, eval_media_query_with_env};
use super::stylesheets::{StyleSheetState, read_sheet_live_css};
use crate::css_parser::ast::{Block, Rule};
use crate::dom::NodeId;
use crate::js_runtime::state::{CachedRule, DomState};
use crate::js_runtime::webidl::builder::{
    delete_private, get_private, get_prop, set_private, throw_type_error, v8_str,
};
use crate::js_runtime::webidl::dom::{PRIV_WIN_DOCUMENT, wrap_node};
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::{JsRuntime, v8};
use std::collections::HashMap;

const PRIV_DOC_ADOPTED_SHEETS: &str = "__bo_doc_adopted_sheets__";
const PRIV_DOC_ADOPTED_INSTALLED: &str = "__bo_doc_adopted_installed__";

fn mark_layout_dirty(scope: &mut v8::PinScope) {
    let op_state_rc = JsRuntime::op_state_from(scope);
    let mut op_state = op_state_rc.borrow_mut();
    if let Some(ds) = op_state.try_borrow_mut::<DomState>() {
        ds.bump_style_epoch();
        ds.layout_engine.mark_dirty();
    }
}

fn doc_get_adopted_stylesheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::Document) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    if let Some(existing) = get_private(scope, this, PRIV_DOC_ADOPTED_SHEETS)
        && existing.is_object()
    {
        rv.set(existing);
        return;
    }
    let arr = v8::Array::new(scope, 0);
    set_private(scope, this, PRIV_DOC_ADOPTED_SHEETS, arr.into());
    rv.set(arr.into());
}

fn collect_iterable_values<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    val: v8::Local<'s, v8::Value>,
) -> Option<Vec<v8::Local<'s, v8::Value>>> {
    if let Ok(arr) = v8::Local::<v8::Array>::try_from(val) {
        let len = arr.length();
        let mut items = Vec::with_capacity(len as usize);
        for i in 0..len {
            let elem = arr.get_index(scope, i)?;
            items.push(elem);
        }
        return Some(items);
    }
    let Ok(obj) = v8::Local::<v8::Object>::try_from(val) else {
        throw_type_error(
            scope,
            "Failed to set the 'adoptedStyleSheets' property on 'Document': The provided value cannot be converted to a sequence.",
        );
        return None;
    };
    let sym_iter = v8::Symbol::get_iterator(scope);
    let iter_method = obj.get(scope, sym_iter.into())?;
    let Ok(iter_fn) = v8::Local::<v8::Function>::try_from(iter_method) else {
        throw_type_error(
            scope,
            "Failed to set the 'adoptedStyleSheets' property on 'Document': The object must have a callable @@iterator property.",
        );
        return None;
    };
    let iter_val = iter_fn.call(scope, obj.into(), &[])?;
    let Ok(iter_obj) = v8::Local::<v8::Object>::try_from(iter_val) else {
        throw_type_error(
            scope,
            "Failed to set the 'adoptedStyleSheets' property on 'Document': Iterator result is not an object.",
        );
        return None;
    };
    let next_val = get_prop(scope, iter_obj, "next")?;
    let Ok(next_fn) = v8::Local::<v8::Function>::try_from(next_val) else {
        throw_type_error(
            scope,
            "Failed to set the 'adoptedStyleSheets' property on 'Document': Iterator next is not callable.",
        );
        return None;
    };

    let mut items = Vec::new();
    for _ in 0..10_000 {
        let step_val = next_fn.call(scope, iter_obj.into(), &[])?;
        let Ok(step_obj) = v8::Local::<v8::Object>::try_from(step_val) else {
            throw_type_error(scope, "Iterator result is not an object.");
            return None;
        };
        let done = get_prop(scope, step_obj, "done")
            .map(|v| v.boolean_value(scope))
            .unwrap_or(false);
        if done {
            break;
        }
        let item =
            get_prop(scope, step_obj, "value").unwrap_or_else(|| v8::undefined(scope).into());
        items.push(item);
    }
    Some(items)
}

fn doc_set_adopted_stylesheets<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    _rv: v8::ReturnValue,
) {
    let this = args.this();
    if !WebIdlStore::is_instance(scope, this.into(), InterfaceId::Document) {
        throw_type_error(scope, "Illegal invocation");
        return;
    }
    let Some(items) = collect_iterable_values(scope, args.get(0)) else {
        return;
    };
    for &item in &items {
        if !WebIdlStore::is_instance(scope, item, InterfaceId::CssStyleSheet) {
            throw_type_error(
                scope,
                "Failed to set the 'adoptedStyleSheets' property on 'Document': Failed to convert value to 'CSSStyleSheet'.",
            );
            return;
        }
    }
    let arr = v8::Array::new_with_elements(scope, &items);
    set_private(scope, this, PRIV_DOC_ADOPTED_SHEETS, arr.into());
    mark_layout_dirty(scope);
}

/// Define `Document.prototype.adoptedStyleSheets` in the current realm (safe to
/// call multiple times; idempotent per `Document.prototype`).
pub(crate) fn install_document_adopted_stylesheets(scope: &mut v8::PinScope) {
    let Some(doc_proto) = WebIdlStore::get_prototype(scope, InterfaceId::Document) else {
        return;
    };
    if get_private(scope, doc_proto, PRIV_DOC_ADOPTED_INSTALLED).is_some_and(|v| v.is_true()) {
        return;
    }
    let Some(getter) = v8::Function::builder(doc_get_adopted_stylesheets)
        .length(0)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(gn) = v8_str(scope, "get adoptedStyleSheets") {
        getter.set_name(gn);
    }
    let Some(setter) = v8::Function::builder(doc_set_adopted_stylesheets)
        .length(1)
        .constructor_behavior(v8::ConstructorBehavior::Throw)
        .build(scope)
    else {
        return;
    };
    if let Some(sn) = v8_str(scope, "set adoptedStyleSheets") {
        setter.set_name(sn);
    }
    if let Some(key) = v8_str(scope, "adoptedStyleSheets") {
        let mut desc = v8::PropertyDescriptor::new_from_get_set(getter.into(), setter.into());
        desc.set_enumerable(true);
        desc.set_configurable(true);
        let _ = doc_proto.define_property(scope, key.into(), &desc);
        let mark = v8::Boolean::new(scope, true);
        set_private(scope, doc_proto, PRIV_DOC_ADOPTED_INSTALLED, mark.into());
    }
}

/// Reset the main document's `adoptedStyleSheets` on warm page reuse.
pub(super) fn reset_adopted_stylesheets(scope: &mut v8::PinScope) {
    let global = scope.get_current_context().global(scope);
    if let Some(doc_val) = get_private(scope, global, PRIV_WIN_DOCUMENT)
        && let Ok(doc_obj) = v8::Local::<v8::Object>::try_from(doc_val)
    {
        delete_private(scope, doc_obj, PRIV_DOC_ADOPTED_SHEETS);
        mark_layout_dirty(scope);
    }
}

/// Flatten parsed rules from a CSS string (supporting qualified rules,
/// `@media`, `@layer`, `@supports`, and `@property`).
fn collect_rules_from_css(
    rules: &[Rule<'_>],
    media_env: &MediaEnv,
    out_rules: &mut Vec<CachedRule>,
    out_props: &mut Vec<AtPropertyDef>,
    depth: usize,
) {
    if depth > 16 {
        return;
    }
    for rule in rules {
        match rule {
            Rule::Qualified(qr) => {
                let selector_str = component_values_to_css(&qr.prelude).trim().to_string();
                if selector_str.is_empty() {
                    continue;
                }
                let mut declarations = HashMap::new();
                for d in &qr.declarations {
                    let name = if d.name.starts_with("--") {
                        d.name.to_string()
                    } else {
                        d.name.to_ascii_lowercase()
                    };
                    declarations.insert(name, component_values_to_css(&d.value).trim().to_string());
                }
                let selectors =
                    crate::css_selectors::parse_selector_list(&selector_str).unwrap_or_default();
                out_rules.push(CachedRule {
                    selector_str,
                    selectors,
                    declarations,
                });
            }
            Rule::At(at) => {
                if at.name.eq_ignore_ascii_case("property") {
                    if let Some(def) = parse_at_property_def(at) {
                        out_props.push(def);
                    }
                } else if at.name.eq_ignore_ascii_case("media") {
                    let prelude = component_values_to_css(&at.prelude);
                    if eval_media_query_with_env(media_env, &prelude)
                        && let Some(Block::RuleList(inner)) = &at.block
                    {
                        collect_rules_from_css(inner, media_env, out_rules, out_props, depth + 1);
                    }
                } else if at.name.eq_ignore_ascii_case("layer") {
                    if let Some(Block::RuleList(inner)) = &at.block {
                        collect_rules_from_css(inner, media_env, out_rules, out_props, depth + 1);
                    }
                } else if at.name.eq_ignore_ascii_case("supports") {
                    let prelude = component_values_to_css(&at.prelude);
                    if eval_css_supports_condition(&prelude)
                        && let Some(Block::RuleList(inner)) = &at.block
                    {
                        collect_rules_from_css(inner, media_env, out_rules, out_props, depth + 1);
                    }
                }
            }
        }
    }
}

/// Collect live cascade rules and `@property` definitions from
/// `doc.adoptedStyleSheets` for `root_doc` (respecting `sheet.disabled` and
/// `sheet.media.mediaText`).
pub(super) fn collect_adopted_rules_for_doc(
    scope: &mut v8::PinScope,
    root_doc: NodeId,
    media_env: &MediaEnv,
) -> (Vec<CachedRule>, Vec<AtPropertyDef>) {
    let doc_obj = if root_doc == NodeId::DOCUMENT {
        let global = scope.get_current_context().global(scope);
        get_private(scope, global, PRIV_WIN_DOCUMENT)
            .and_then(|v| v8::Local::<v8::Object>::try_from(v).ok())
    } else {
        wrap_node(scope, root_doc.to_raw())
    };
    let Some(doc_obj) = doc_obj else {
        return (Vec::new(), Vec::new());
    };
    let Some(arr) = get_private(scope, doc_obj, PRIV_DOC_ADOPTED_SHEETS)
        .and_then(|v| v8::Local::<v8::Array>::try_from(v).ok())
    else {
        return (Vec::new(), Vec::new());
    };

    let len = arr.length();
    if len == 0 {
        return (Vec::new(), Vec::new());
    }

    let mut out_rules = Vec::new();
    let mut out_props = Vec::new();
    for i in 0..len {
        let Some(item) = arr.get_index(scope, i) else {
            continue;
        };
        let Ok(sheet_obj) = v8::Local::<v8::Object>::try_from(item) else {
            continue;
        };
        let Some(rc) = WebIdlStore::clone_rc::<StyleSheetState>(
            scope,
            sheet_obj.into(),
            InterfaceId::CssStyleSheet,
        ) else {
            continue;
        };
        let (disabled, media_text) = {
            let st = rc.borrow();
            (st.disabled, st.media_text.clone())
        };
        if disabled {
            continue;
        }
        if !media_text.trim().is_empty() && !eval_media_query_with_env(media_env, &media_text) {
            continue;
        }
        let css = read_sheet_live_css(scope, sheet_obj, &rc);
        if css.trim().is_empty() {
            continue;
        }
        let (parsed, _) = crate::css_parser::parse_stylesheet(&css);
        collect_rules_from_css(&parsed.rules, media_env, &mut out_rules, &mut out_props, 0);
    }

    (out_rules, out_props)
}
