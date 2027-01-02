//! From the text of a style sheet to the rules that pages share.
//!
//! Style sheets repeat themselves: on ten well-known sites, 36 to 76 percent of
//! the declarations have been there before, letter by letter. Each text is read
//! once, and all rules with it share the result.

use std::collections::HashMap;
use std::sync::Arc;

use super::{ParsedDecl, ParsedSheetItem, ParsedStyleRule, ParsedStylesheet, sheet_weight};
use crate::css_parser::ast::{AtRule, Block, QualifiedRule, Rule};
use crate::css_parser::{Declaration, Parser, lowercase, plain};
use crate::css_selectors::read_selector_list;
use crate::js_runtime::webidl::cssom::at_rules::{component_values_to_css, parse_at_property_def};
use crate::layout::rule_index::CompiledDecl;

const MAX_CSS_RULE_DEPTH: usize = 16;

pub(super) fn parse_stylesheet(css_text: &str, hash: u64) -> Arc<ParsedStylesheet> {
    let mut reader = SheetReader::default();
    let items = reader.rules(Parser::rules(css_text), 0);
    let flat_unconditional: Option<Arc<[_]>> = (!reader.has_conditional_or_layer).then(|| {
        let flat: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                ParsedSheetItem::Style(r) => Some(Arc::clone(r)),
                _ => None,
            })
            .collect();
        Arc::from(flat)
    });
    let flat_bytes = flat_unconditional.as_deref().map_or(0, size_of_val);
    let declarations = reader.known.values();
    Arc::new(ParsedStylesheet {
        source: css_text.into(),
        source_hash: hash,
        bytes: size_of::<ParsedStylesheet>()
            + sheet_weight::of_text(css_text)
            + sheet_weight::of_items(&items)
            + declarations.map(KnownDeclaration::weight).sum::<usize>()
            + flat_bytes,
        items,
        has_property_rules: reader.has_property_rules,
        flat_unconditional,
    })
}

/// A declaration for all rules in which it stands.
struct KnownDeclaration {
    written: Arc<ParsedDecl>,
    compiled: Option<CompiledDecl>,
}

impl KnownDeclaration {
    fn of(declaration: &Declaration<'_>) -> Self {
        let name = match declaration.name {
            custom if custom.starts_with("--") => custom.into(),
            name => lowercase(name).into(),
        };
        Self {
            written: Arc::new(ParsedDecl {
                name,
                value: component_values_to_css(&declaration.value).trim().into(),
                important: declaration.important,
            }),
            compiled: CompiledDecl::of(declaration),
        }
    }

    fn weight(&self) -> usize {
        let compiled = self.compiled.as_ref();
        sheet_weight::of_decl(&self.written) + compiled.map_or(0, sheet_weight::of_layout_decl)
    }
}

#[derive(Default)]
struct SheetReader<'a> {
    /// The declarations so far, by their text.
    known: HashMap<&'a str, KnownDeclaration>,
    has_conditional_or_layer: bool,
    has_property_rules: bool,
}

impl<'a> SheetReader<'a> {
    fn rules(
        &mut self,
        rules: impl IntoIterator<Item = Rule<'a>>,
        depth: usize,
    ) -> Box<[ParsedSheetItem]> {
        if depth > MAX_CSS_RULE_DEPTH {
            return Box::new([]);
        }
        let items = rules.into_iter().filter_map(|rule| match rule {
            Rule::Qualified(rule) => self.style_rule(&rule),
            Rule::At(rule) => self.at_rule(rule, depth),
        });
        items.collect()
    }

    fn style_rule(&mut self, rule: &QualifiedRule<'a>) -> Option<ParsedSheetItem> {
        if rule.prelude.is_empty() {
            return None;
        }
        let mut decls = Vec::with_capacity(rule.declarations.len());
        let mut layout_decls = Vec::new();
        for declaration in &rule.declarations {
            let known = self.known.entry(declaration.text);
            let known = known.or_insert_with(|| KnownDeclaration::of(declaration));
            decls.push(Arc::clone(&known.written));
            layout_decls.extend(known.compiled.clone());
        }
        Some(ParsedSheetItem::Style(Arc::new(ParsedStyleRule {
            selector_str: rule.text.trim().into(),
            selectors: read_selector_list(&rule.prelude).unwrap_or_default(),
            has_custom_props: decls.iter().any(|decl| decl.name.starts_with("--")),
            decls: decls.into_boxed_slice(),
            layout_decls: layout_decls.into(),
        })))
    }

    fn at_rule(&mut self, rule: AtRule<'a>, depth: usize) -> Option<ParsedSheetItem> {
        match &*lowercase(rule.name) {
            "media" => {
                let prelude = component_values_to_css(&rule.prelude).trim().into();
                let items = self.rules(rules_in(rule)?, depth + 1);
                self.has_conditional_or_layer = true;
                Some(ParsedSheetItem::Media { prelude, items })
            }
            "supports" => {
                let prelude = plain(rule.text).into();
                let items = self.rules(rules_in(rule)?, depth + 1);
                self.has_conditional_or_layer = true;
                Some(ParsedSheetItem::Supports { prelude, items })
            }
            "layer" => self.layer(rule, depth),
            "property" => {
                let property = parse_at_property_def(&rule)?;
                self.has_property_rules = true;
                Some(ParsedSheetItem::Property(property))
            }
            _ => None,
        }
    }

    /// Either the rules of one layer, or only the names of some in their order.
    fn layer(&mut self, rule: AtRule<'a>, depth: usize) -> Option<ParsedSheetItem> {
        let prelude = component_values_to_css(&rule.prelude);
        let names = prelude.split(',').map(str::trim);
        let mut names: Vec<Box<str>> = names.filter(|s| !s.is_empty()).map(Box::from).collect();
        let item = match rules_in(rule) {
            Some(_) if prelude.contains(',') => return None,
            Some(inner) => ParsedSheetItem::LayerBlock {
                name: names.pop(),
                items: self.rules(inner, depth + 1),
            },
            None if names.is_empty() => return None,
            None => ParsedSheetItem::LayerStatement {
                names: names.into_boxed_slice(),
            },
        };
        self.has_conditional_or_layer = true;
        Some(item)
    }
}

/// The rules in the block of `rule`, if it has such a block.
fn rules_in(rule: AtRule<'_>) -> Option<Vec<Rule<'_>>> {
    match rule.block? {
        Block::RuleList(rules) => Some(rules),
        Block::DeclarationBlock { .. } => None,
    }
}
