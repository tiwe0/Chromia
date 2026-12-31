//! Native CSSOM at-rule representations (`CSSLayerBlockRule`,
//! `CSSLayerStatementRule`, `CSSPropertyRule`, `CSSMediaRule`,
//! `CSSSupportsRule`) and `@property` extraction for computed-style resolution.
//!
//! Zero `v8::Global` GC-cycle roots: nested `CSSRuleList`s live in
//! `PRIV_RULE_NESTED_RULES` on the JS rule instances, and subtype prototypes
//! (`CSSGroupingRule`, `CSSConditionRule`, `CSSLayerBlockRule`,
//! `CSSLayerStatementRule`, `CSSPropertyRule`, `CSSMediaRule`,
//! `CSSSupportsRule`) are resolved lazily from the current realm so Wave 3A
//! CSSOM and Wave 10 surface stubs compose cleanly with zero ordering friction.

use super::at_rules_proto::{
    ensure_layer_block_proto, ensure_layer_statement_proto, ensure_media_rule_proto,
    ensure_property_rule_proto, ensure_supports_rule_proto,
};
use super::css_supports::{
    validate_custom_property_name, validate_property_initial_value, validate_property_syntax,
};
use super::rules::{
    CssRuleKind, CssRuleState, PRIV_RULE_NESTED_RULES, PRIV_RULE_PARENT_RULE,
    PRIV_RULE_PARENT_SHEET, new_css_rule_list, parse_rule_slice,
};
use super::style_engine::DeclList;
use crate::css_parser::ast::{AtRule, Block, ComponentValue, Rule};
use crate::css_parser::token::TokenKind;
use crate::js_runtime::webidl::builder::set_private;
use crate::js_runtime::webidl::store::{InterfaceId, WebIdlStore};
use deno_core::v8;
use std::cell::RefCell;
use std::rc::Rc;

/// Parsed `@property` descriptor used by `style_engine` to supply custom
/// property `inherits` semantics and `initial-value` fallbacks.
#[derive(Debug, Clone)]
pub(super) struct AtPropertyDef {
    pub name: String,
    pub syntax: String,
    pub inherits: bool,
    pub initial_value: Option<String>,
}

/// Serialize a CSS `ComponentValue` slice preserving `SimpleBlock` delimiters
/// (`(...)`, `[...]`, `{...}`) for `@media`, `@supports`, and `@layer` preludes.
pub(super) fn component_values_to_css(values: &[ComponentValue<'_>]) -> String {
    let mut s = String::new();
    for v in values {
        match v {
            ComponentValue::Token(t) => match &t.kind {
                TokenKind::Ident(name) => s.push_str(name),
                TokenKind::String(val) => {
                    s.push('"');
                    s.push_str(val);
                    s.push('"');
                }
                TokenKind::Hash { value, .. } => {
                    s.push('#');
                    s.push_str(value);
                }
                TokenKind::Number { value, .. } => s.push_str(&value.to_string()),
                TokenKind::Percentage { value, .. } => {
                    s.push_str(&value.to_string());
                    s.push('%');
                }
                TokenKind::Dimension { value, unit, .. } => {
                    s.push_str(&value.to_string());
                    s.push_str(unit);
                }
                TokenKind::Whitespace => s.push(' '),
                TokenKind::Delim(c) => s.push(*c),
                TokenKind::Colon => s.push(':'),
                TokenKind::Semicolon => s.push(';'),
                TokenKind::Comma => s.push(','),
                TokenKind::OpenParen => s.push('('),
                TokenKind::CloseParen => s.push(')'),
                TokenKind::OpenSquare => s.push('['),
                TokenKind::CloseSquare => s.push(']'),
                TokenKind::Function(name) => {
                    s.push_str(name);
                    s.push('(');
                }
                _ => {}
            },
            ComponentValue::Function(f) => {
                s.push_str(f.name);
                s.push('(');
                s.push_str(&component_values_to_css(&f.arguments));
                s.push(')');
            }
            ComponentValue::SimpleBlock(b) => {
                s.push(b.token);
                s.push_str(&component_values_to_css(&b.value));
                let close = match b.token {
                    '(' => ')',
                    '[' => ']',
                    '{' => '}',
                    other => other,
                };
                s.push(close);
            }
        }
    }
    s
}

/// Extract a valid `@property` descriptor from an [`AtRule`], returning `None`
/// if the rule does not conform to CSS Properties & Values Level 1.
pub(super) fn parse_at_property_def(at: &AtRule<'_>) -> Option<AtPropertyDef> {
    if !at.name.eq_ignore_ascii_case("property") {
        return None;
    }
    let name = component_values_to_css(&at.prelude).trim().to_string();
    if !validate_custom_property_name(&name) {
        return None;
    }
    let Some(Block::DeclarationBlock { declarations, .. }) = &at.block else {
        return None;
    };

    let mut syntax_raw: Option<String> = None;
    let mut inherits: Option<bool> = None;
    let mut initial_value: Option<String> = None;

    for decl in declarations {
        let prop_lower = decl.name.to_ascii_lowercase();
        match prop_lower.as_str() {
            "syntax" => {
                let mut found: Option<String> = None;
                let mut extra_non_ws = false;
                for cv in &decl.value {
                    match cv {
                        ComponentValue::Token(t) if matches!(t.kind, TokenKind::Whitespace) => {}
                        ComponentValue::Token(t) => match &t.kind {
                            TokenKind::String(s) if found.is_none() => {
                                found = Some((*s).to_string());
                            }
                            _ => {
                                extra_non_ws = true;
                                break;
                            }
                        },
                        _ => {
                            extra_non_ws = true;
                            break;
                        }
                    }
                }
                if !extra_non_ws && let Some(raw) = found {
                    syntax_raw = Some(raw);
                }
            }
            "inherits" => {
                let val = component_values_to_css(&decl.value)
                    .trim()
                    .to_ascii_lowercase();
                if val == "true" {
                    inherits = Some(true);
                } else if val == "false" {
                    inherits = Some(false);
                }
            }
            "initial-value" => {
                let val = component_values_to_css(&decl.value).trim().to_string();
                initial_value = Some(val);
            }
            _ => {}
        }
    }

    let syntax = validate_property_syntax(syntax_raw.as_deref()?).ok()?;
    let inherits = inherits?;
    if syntax != "*" && initial_value.is_none() {
        return None;
    }
    if let Some(ref iv) = initial_value
        && !validate_property_initial_value(&syntax, iv)
    {
        return None;
    }

    Some(AtPropertyDef {
        name,
        syntax,
        inherits,
        initial_value,
    })
}

/// Extract all valid `@property` definitions from a CSS stylesheet string
/// (including nested `@layer` blocks), in source order.
pub(super) fn extract_at_property_rules(css_text: &str, out: &mut Vec<AtPropertyDef>) {
    if !css_text.contains("@property") && !css_text.contains("@PROPERTY") {
        return;
    }
    let (sheet, _) = crate::css_parser::parse_stylesheet(css_text);
    collect_at_properties_from_rules(&sheet.rules, out, 0);
}

fn collect_at_properties_from_rules(
    rules: &[Rule<'_>],
    out: &mut Vec<AtPropertyDef>,
    depth: usize,
) {
    if depth > 16 {
        return;
    }
    for rule in rules {
        if let Rule::At(at) = rule {
            if let Some(def) = parse_at_property_def(at) {
                out.push(def);
            } else if at.name.eq_ignore_ascii_case("layer")
                && let Some(Block::RuleList(inner)) = &at.block
            {
                collect_at_properties_from_rules(inner, out, depth + 1);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// AST `AtRule` -> native JS CSSOM rule wrapper
// ---------------------------------------------------------------------------

fn attach_rule_links(
    scope: &mut v8::PinScope,
    obj: v8::Local<v8::Object>,
    parent_sheet: Option<v8::Local<v8::Object>>,
    parent_rule: Option<v8::Local<v8::Object>>,
) {
    if let Some(sheet) = parent_sheet {
        set_private(scope, obj, PRIV_RULE_PARENT_SHEET, sheet.into());
    }
    if let Some(pr) = parent_rule {
        set_private(scope, obj, PRIV_RULE_PARENT_RULE, pr.into());
    }
}

/// Convert a parsed CSS [`AtRule`] into its native CSSOM JS rule wrapper
/// (`CSSLayerBlockRule`, `CSSLayerStatementRule`, `CSSPropertyRule`,
/// `CSSMediaRule`, or `CSSSupportsRule`), returning `None` for unsupported or
/// invalid at-rules.
pub(super) fn parse_at_rule_to_js<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    at: &AtRule<'_>,
    parent_sheet: Option<v8::Local<v8::Object>>,
    parent_rule: Option<v8::Local<v8::Object>>,
    depth: usize,
) -> Option<v8::Local<'s, v8::Object>> {
    if depth > 16 {
        return None;
    }
    let at_name = at.name.to_ascii_lowercase();
    match at_name.as_str() {
        "layer" => {
            let prelude = component_values_to_css(&at.prelude).trim().to_string();
            match &at.block {
                Some(Block::RuleList(inner)) => {
                    if prelude.contains(',') {
                        return None;
                    }
                    let state = Rc::new(RefCell::new(CssRuleState {
                        rule_type: 0,
                        selector_text: String::new(),
                        decls: Rc::new(RefCell::new(DeclList::default())),
                        kind: CssRuleKind::LayerBlock { name: prelude },
                    }));
                    let obj = WebIdlStore::new_instance(scope, InterfaceId::CssRule, state)?;
                    if let Some(proto) = ensure_layer_block_proto(scope) {
                        let _ = obj.set_prototype(scope, proto.into());
                    }
                    attach_rule_links(scope, obj, parent_sheet, parent_rule);
                    let child_rules =
                        parse_rule_slice(scope, inner, parent_sheet, Some(obj), depth + 1);
                    if let Some(list) = new_css_rule_list(scope, &child_rules) {
                        set_private(scope, obj, PRIV_RULE_NESTED_RULES, list.into());
                    }
                    Some(obj)
                }
                None => {
                    let names: Vec<String> = prelude
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if names.is_empty() {
                        return None;
                    }
                    let state = Rc::new(RefCell::new(CssRuleState {
                        rule_type: 0,
                        selector_text: String::new(),
                        decls: Rc::new(RefCell::new(DeclList::default())),
                        kind: CssRuleKind::LayerStatement { name_list: names },
                    }));
                    let obj = WebIdlStore::new_instance(scope, InterfaceId::CssRule, state)?;
                    if let Some(proto) = ensure_layer_statement_proto(scope) {
                        let _ = obj.set_prototype(scope, proto.into());
                    }
                    attach_rule_links(scope, obj, parent_sheet, parent_rule);
                    Some(obj)
                }
                _ => None,
            }
        }
        "property" => {
            let def = parse_at_property_def(at)?;
            let state = Rc::new(RefCell::new(CssRuleState {
                rule_type: 0,
                selector_text: String::new(),
                decls: Rc::new(RefCell::new(DeclList::default())),
                kind: CssRuleKind::Property {
                    name: def.name,
                    syntax: def.syntax,
                    inherits: def.inherits,
                    initial_value: def.initial_value,
                },
            }));
            let obj = WebIdlStore::new_instance(scope, InterfaceId::CssRule, state)?;
            if let Some(proto) = ensure_property_rule_proto(scope) {
                let _ = obj.set_prototype(scope, proto.into());
            }
            attach_rule_links(scope, obj, parent_sheet, parent_rule);
            Some(obj)
        }
        "media" => {
            let Block::RuleList(inner) = at.block.as_ref()? else {
                return None;
            };
            let condition = component_values_to_css(&at.prelude).trim().to_string();
            let state = Rc::new(RefCell::new(CssRuleState {
                rule_type: 4,
                selector_text: String::new(),
                decls: Rc::new(RefCell::new(DeclList::default())),
                kind: CssRuleKind::Media { condition },
            }));
            let obj = WebIdlStore::new_instance(scope, InterfaceId::CssRule, state)?;
            if let Some(proto) = ensure_media_rule_proto(scope) {
                let _ = obj.set_prototype(scope, proto.into());
            }
            attach_rule_links(scope, obj, parent_sheet, parent_rule);
            let child_rules = parse_rule_slice(scope, inner, parent_sheet, Some(obj), depth + 1);
            if let Some(list) = new_css_rule_list(scope, &child_rules) {
                set_private(scope, obj, PRIV_RULE_NESTED_RULES, list.into());
            }
            Some(obj)
        }
        "supports" => {
            let Block::RuleList(inner) = at.block.as_ref()? else {
                return None;
            };
            let condition = component_values_to_css(&at.prelude).trim().to_string();
            let state = Rc::new(RefCell::new(CssRuleState {
                rule_type: 12,
                selector_text: String::new(),
                decls: Rc::new(RefCell::new(DeclList::default())),
                kind: CssRuleKind::Supports { condition },
            }));
            let obj = WebIdlStore::new_instance(scope, InterfaceId::CssRule, state)?;
            if let Some(proto) = ensure_supports_rule_proto(scope) {
                let _ = obj.set_prototype(scope, proto.into());
            }
            attach_rule_links(scope, obj, parent_sheet, parent_rule);
            let child_rules = parse_rule_slice(scope, inner, parent_sheet, Some(obj), depth + 1);
            if let Some(list) = new_css_rule_list(scope, &child_rules) {
                set_private(scope, obj, PRIV_RULE_NESTED_RULES, list.into());
            }
            Some(obj)
        }
        _ => None,
    }
}
