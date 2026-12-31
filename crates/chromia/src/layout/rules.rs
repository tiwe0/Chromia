use crate::css_parser::parse_declaration_list;
use crate::css_selectors::ast::{Component, Selector, SimpleSelector};
use crate::css_selectors::{compute_specificity, matches_selector, selector_has_pseudo_element};
use crate::css_values::parse_property;
use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::length::{Length, LengthPercentageAuto};
use crate::dom::Dom;
use crate::dom::element::DomElement;
use crate::dom::node::{ElementData, NodeId};
use crate::layout::resolve::{ResolveContext, resolve_length};
use crate::layout::style_map::EdgeInsets;
use std::borrow::Cow;
use std::collections::HashMap;

/// CSS cascade key `(important, is_inline, spec_id, spec_class, spec_tag, order)`.
/// Natural tuple ordering matches CSS Cascading Level 4:
/// normal author < normal inline < `!important` author < `!important` inline.
type CascadeRank = (bool, bool, u32, u32, u32, u32);

/// Borrowed CSS rule passed from the runtime's parsed stylesheets into layout.
#[derive(Debug, Clone, Copy)]
pub struct LayoutRule<'a> {
    pub selectors: &'a [Selector],
    pub declarations: &'a HashMap<String, String>,
}

/// Resolved layout declarations for a single element after matching author
/// stylesheets and inline `style="..."` attributes.
#[derive(Debug, Default)]
pub struct ElementLayoutStyle {
    pub cascaded: HashMap<PropertyId, CssValue>,
    pub insets: EdgeInsets,
    /// Explicitly declared border widths `[top, right, bottom, left]` in px.
    /// `None` means no visible border was declared (CSS `border-style: none`
    /// computes to `0px`, not the unstyled `medium` = `3px` initial width).
    pub explicit_borders: [Option<f32>; 4],
    /// Whether an author rule or inline style explicitly set `display`.
    pub has_explicit_display: bool,
    /// Whether an author rule or inline style explicitly set `height`/`min-height`.
    pub has_explicit_height: bool,
}

/// Returns true for HTML metadata/non-rendered elements that have
/// `display: none` in the default HTML user-agent stylesheet.
pub fn is_non_rendered_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "head" | "title" | "base" | "link" | "meta" | "style" | "script" | "template"
    )
}

/// Bucketed selector index over layout-affecting stylesheet rules so matching
/// stays fast on large real-world pages with thousands of nodes and rules.
pub struct LayoutRuleIndex<'a> {
    by_id: HashMap<String, Vec<IndexedSelector<'a>>>,
    by_class: HashMap<String, Vec<IndexedSelector<'a>>>,
    by_tag: HashMap<String, Vec<IndexedSelector<'a>>>,
    universal: Vec<IndexedSelector<'a>>,
}

#[derive(Clone, Copy)]
struct IndexedSelector<'a> {
    selector: &'a Selector,
    declarations: &'a HashMap<String, String>,
    source_order: u32,
}

impl<'a> LayoutRuleIndex<'a> {
    /// Build a bucketed index over all rules that declare at least one
    /// layout-affecting CSS property.
    pub fn new(rules: &'a [LayoutRule<'a>]) -> Self {
        let mut index = Self {
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_tag: HashMap::new(),
            universal: Vec::new(),
        };

        for (i, rule) in rules.iter().enumerate() {
            if !rule.declarations.keys().any(|k| is_layout_property(k)) {
                continue;
            }
            let source_order = i as u32;
            for selector in rule.selectors {
                if selector_has_pseudo_element(selector) {
                    continue;
                }
                let entry = IndexedSelector {
                    selector,
                    declarations: rule.declarations,
                    source_order,
                };
                match classify_subject_bucket(selector) {
                    Bucket::Id(id) => index.by_id.entry(id).or_default().push(entry),
                    Bucket::Class(cls) => index.by_class.entry(cls).or_default().push(entry),
                    Bucket::Tag(tag) => index.by_tag.entry(tag).or_default().push(entry),
                    Bucket::Universal => index.universal.push(entry),
                }
            }
        }

        index
    }

    /// Resolve layout declarations for `node_id` by combining matching
    /// stylesheet rules (ordered by specificity and source order) with inline
    /// `style="..."` declarations.
    pub fn resolve_element(
        &self,
        dom: &Dom,
        node_id: NodeId,
        elem: &ElementData,
        ctx: &ResolveContext,
    ) -> ElementLayoutStyle {
        let mut winning: HashMap<String, (CascadeRank, Cow<'a, str>)> = HashMap::new();

        if !self.is_empty()
            && let Some(dom_el) = DomElement::new(dom, node_id)
        {
            let mut consider = |bucket: &[IndexedSelector<'a>]| {
                for entry in bucket {
                    if matches_selector(&dom_el, entry.selector) {
                        let s = compute_specificity(entry.selector);
                        for (name, val) in entry.declarations {
                            if !is_layout_property(name) {
                                continue;
                            }
                            let (clean_val, is_important) = strip_important_flag(val.as_str());
                            let rank: CascadeRank =
                                (is_important, false, s.a, s.b, s.c, entry.source_order);
                            let key = name.to_ascii_lowercase();
                            match winning.get_mut(&key) {
                                Some((best_rank, best_val)) if rank >= *best_rank => {
                                    *best_rank = rank;
                                    *best_val = Cow::Borrowed(clean_val);
                                }
                                None => {
                                    winning.insert(key, (rank, Cow::Borrowed(clean_val)));
                                }
                                _ => {}
                            }
                        }
                    }
                }
            };

            if let Some(id_attr) = elem
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("id"))
                && let Some(bucket) = self.by_id.get(id_attr.value.as_str())
            {
                consider(bucket);
            }
            if let Some(cls_attr) = elem
                .attrs
                .iter()
                .find(|a| a.name.local.eq_ignore_ascii_case("class"))
            {
                for cls in cls_attr.value.split_whitespace() {
                    if let Some(bucket) = self.by_class.get(cls) {
                        consider(bucket);
                    }
                }
            }
            let tag_lower = elem.name.local.to_ascii_lowercase();
            if let Some(bucket) = self.by_tag.get(&tag_lower) {
                consider(bucket);
            }
            if !self.universal.is_empty() {
                consider(&self.universal);
            }
        }

        // Merge inline `style="..."` declarations into the unified cascade so
        // normal inline beats normal author rules, author `!important` beats
        // normal inline, and inline `!important` beats author `!important`.
        if let Some(attr) = elem
            .attrs
            .iter()
            .find(|a| a.name.local.eq_ignore_ascii_case("style"))
        {
            let (decls, _) = parse_declaration_list(&attr.value);
            for (idx, decl) in decls.iter().enumerate() {
                if !is_layout_property(decl.name) {
                    continue;
                }
                let raw = format_component_values(&decl.value);
                let (clean, trailing_imp) = strip_important_flag(&raw);
                let is_important = decl.important || trailing_imp;
                let rank: CascadeRank = (is_important, true, 0, 0, 0, idx as u32);
                let key = decl.name.to_ascii_lowercase();
                let owned = clean.to_string();
                match winning.get_mut(&key) {
                    Some((best_rank, best_val)) if rank >= *best_rank => {
                        *best_rank = rank;
                        *best_val = Cow::Owned(owned);
                    }
                    None => {
                        winning.insert(key, (rank, Cow::Owned(owned)));
                    }
                    _ => {}
                }
            }
        }

        let mut out = ElementLayoutStyle::default();
        let mut border_visible: [Option<bool>; 4] = [None; 4];

        // Apply all winning declarations in CSS cascade order (lowest rank
        // first; within the same rank, shorthands run before longhands so
        // longhands override shorthands).
        let mut ordered: Vec<(CascadeRank, &str, &str)> = winning
            .iter()
            .map(|(k, (rank, v))| (*rank, k.as_str(), v.as_ref()))
            .collect();
        ordered.sort_by_key(|(rank, name, _)| (*rank, is_longhand_priority(name), *name));
        for (_, name, raw_val) in ordered {
            apply_declaration_str(name, raw_val, ctx, &mut out, &mut border_visible);
        }

        // CSS Backgrounds & Borders Level 3 §3.3: initial `border-style` is
        // `none`, so computed border-width is `0px` unless a visible border
        // style is active; a visible style with no explicit width uses `3px`
        // (`medium`).
        for (visible, border) in border_visible.iter().zip(out.explicit_borders.iter_mut()) {
            match visible {
                Some(true) if border.is_none() => *border = Some(3.0),
                Some(true) => {}
                Some(false) | None => *border = Some(0.0),
            }
        }

        out
    }

    fn is_empty(&self) -> bool {
        self.by_id.is_empty()
            && self.by_class.is_empty()
            && self.by_tag.is_empty()
            && self.universal.is_empty()
    }
}

enum Bucket {
    Id(String),
    Class(String),
    Tag(String),
    Universal,
}

fn classify_subject_bucket(selector: &Selector) -> Bucket {
    let mut class_key: Option<String> = None;
    let mut tag_key: Option<String> = None;
    for comp in selector.components() {
        match comp {
            Component::Combinator(_) => break,
            Component::Simple(SimpleSelector::Id(id)) => return Bucket::Id(id.clone()),
            Component::Simple(SimpleSelector::Class(cls)) if class_key.is_none() => {
                class_key = Some(cls.clone());
            }
            Component::Simple(SimpleSelector::Type(tag)) if tag_key.is_none() => {
                tag_key = Some(tag.to_ascii_lowercase());
            }
            Component::Simple(_) => {}
        }
    }
    if let Some(cls) = class_key {
        Bucket::Class(cls)
    } else if let Some(tag) = tag_key {
        Bucket::Tag(tag)
    } else {
        Bucket::Universal
    }
}

/// Returns 0 for shorthands and 1 for longhands so longhands always override
/// shorthands from the same specificity bucket.
fn is_longhand_priority(name: &str) -> u8 {
    match name {
        "margin" | "padding" | "inset" | "border" | "border-width" | "border-style"
        | "overflow" => 0,
        "border-top" | "border-right" | "border-bottom" | "border-left" => 1,
        _ => 2,
    }
}

fn is_layout_property(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "display"
            | "position"
            | "width"
            | "height"
            | "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "margin"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "border"
            | "border-width"
            | "border-style"
            | "border-top"
            | "border-right"
            | "border-bottom"
            | "border-left"
            | "border-top-width"
            | "border-right-width"
            | "border-bottom-width"
            | "border-left-width"
            | "border-top-style"
            | "border-right-style"
            | "border-bottom-style"
            | "border-left-style"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "inset"
            | "box-sizing"
            | "flex-direction"
            | "flex-wrap"
            | "flex-grow"
            | "flex-shrink"
            | "flex-basis"
            | "align-items"
            | "align-self"
            | "align-content"
            | "justify-content"
            | "justify-items"
            | "justify-self"
            | "gap"
            | "row-gap"
            | "column-gap"
            | "font-size"
            | "overflow"
            | "overflow-x"
            | "overflow-y"
    )
}

fn strip_important_flag(raw: &str) -> (&str, bool) {
    let trimmed = raw.trim();
    if let Some(idx) = trimmed.rfind('!')
        && trimmed[idx + 1..].trim().eq_ignore_ascii_case("important")
    {
        return (trimmed[..idx].trim(), true);
    }
    (trimmed, false)
}

fn apply_declaration_str(
    name: &str,
    raw_value: &str,
    ctx: &ResolveContext,
    out: &mut ElementLayoutStyle,
    border_visible: &mut [Option<bool>; 4],
) {
    let (val, _) = strip_important_flag(raw_value);
    if val.is_empty() {
        return;
    }

    // Handle inset properties (`top`, `right`, `bottom`, `left`, `inset`) by
    // reusing `css_values`'s `LengthPercentageAuto` parser via `margin*`.
    match name {
        "top" => {
            if let Some(lpa) = parse_lpa_value(val) {
                out.insets.top = Some(lpa);
            }
            return;
        }
        "right" => {
            if let Some(lpa) = parse_lpa_value(val) {
                out.insets.right = Some(lpa);
            }
            return;
        }
        "bottom" => {
            if let Some(lpa) = parse_lpa_value(val) {
                out.insets.bottom = Some(lpa);
            }
            return;
        }
        "left" => {
            if let Some(lpa) = parse_lpa_value(val) {
                out.insets.left = Some(lpa);
            }
            return;
        }
        "inset" => {
            let synth = format!("margin: {val}");
            let (decls, _) = parse_declaration_list(&synth);
            if let Some(d) = decls.first()
                && let Ok(props) = parse_property("margin", &d.value, false)
            {
                for p in props {
                    if let CssValue::LengthPercentageAuto(lpa) = p.value {
                        match p.property {
                            PropertyId::MarginTop => out.insets.top = Some(lpa),
                            PropertyId::MarginRight => out.insets.right = Some(lpa),
                            PropertyId::MarginBottom => out.insets.bottom = Some(lpa),
                            PropertyId::MarginLeft => out.insets.left = Some(lpa),
                            _ => {}
                        }
                    }
                }
            }
            return;
        }
        _ => {}
    }

    // Handle border shorthands and styles explicitly so unstyled elements
    // remain borderless (`0px`) while real borders resolve accurately.
    match name {
        "border" => {
            apply_border_shorthand(val, ctx, [0, 1, 2, 3].as_slice(), out, border_visible);
            return;
        }
        "border-top" => {
            apply_border_shorthand(val, ctx, &[0], out, border_visible);
            return;
        }
        "border-right" => {
            apply_border_shorthand(val, ctx, &[1], out, border_visible);
            return;
        }
        "border-bottom" => {
            apply_border_shorthand(val, ctx, &[2], out, border_visible);
            return;
        }
        "border-left" => {
            apply_border_shorthand(val, ctx, &[3], out, border_visible);
            return;
        }
        "border-width" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            let widths: Vec<f32> = parts
                .iter()
                .filter_map(|p| parse_border_width_token(p, ctx))
                .collect();
            let expanded = match widths.as_slice() {
                [a] => Some([*a, *a, *a, *a]),
                [v, h] => Some([*v, *h, *v, *h]),
                [t, h, b] => Some([*t, *h, *b, *h]),
                [t, r, b, l] => Some([*t, *r, *b, *l]),
                _ => None,
            };
            if let Some(w) = expanded {
                for (slot, width) in out.explicit_borders.iter_mut().zip(w) {
                    *slot = Some(width);
                }
            }
            return;
        }
        "border-style" => {
            let parts: Vec<&str> = val.split_whitespace().collect();
            let flags: Vec<bool> = parts.iter().filter_map(|p| parse_border_style(p)).collect();
            let expanded = match flags.as_slice() {
                [a] => Some([*a, *a, *a, *a]),
                [v, h] => Some([*v, *h, *v, *h]),
                [t, h, b] => Some([*t, *h, *b, *h]),
                [t, r, b, l] => Some([*t, *r, *b, *l]),
                _ => None,
            };
            if let Some(f) = expanded {
                for (slot, flag) in border_visible.iter_mut().zip(f) {
                    *slot = Some(flag);
                }
            }
            return;
        }
        "border-top-style" => {
            if let Some(vis) = parse_border_style(val) {
                border_visible[0] = Some(vis);
            }
            return;
        }
        "border-right-style" => {
            if let Some(vis) = parse_border_style(val) {
                border_visible[1] = Some(vis);
            }
            return;
        }
        "border-bottom-style" => {
            if let Some(vis) = parse_border_style(val) {
                border_visible[2] = Some(vis);
            }
            return;
        }
        "border-left-style" => {
            if let Some(vis) = parse_border_style(val) {
                border_visible[3] = Some(vis);
            }
            return;
        }
        _ => {}
    }

    // Standard CSS layout properties via `css_values::parse_property`.
    let synth = format!("{name}: {val}");
    let (decls, _) = parse_declaration_list(&synth);
    let Some(decl) = decls.first() else {
        return;
    };
    let Ok(props) = parse_property(decl.name, &decl.value, decl.important) else {
        return;
    };
    for prop in props {
        match prop.property {
            PropertyId::Display => out.has_explicit_display = true,
            PropertyId::Height | PropertyId::MinHeight => out.has_explicit_height = true,
            PropertyId::BorderTopWidth => {
                if let CssValue::Length(ref l) = prop.value {
                    out.explicit_borders[0] = Some(resolve_length(l, ctx));
                }
            }
            PropertyId::BorderRightWidth => {
                if let CssValue::Length(ref l) = prop.value {
                    out.explicit_borders[1] = Some(resolve_length(l, ctx));
                }
            }
            PropertyId::BorderBottomWidth => {
                if let CssValue::Length(ref l) = prop.value {
                    out.explicit_borders[2] = Some(resolve_length(l, ctx));
                }
            }
            PropertyId::BorderLeftWidth => {
                if let CssValue::Length(ref l) = prop.value {
                    out.explicit_borders[3] = Some(resolve_length(l, ctx));
                }
            }
            _ => {}
        }
        out.cascaded.insert(prop.property, prop.value);
    }
}

fn parse_lpa_value(raw: &str) -> Option<LengthPercentageAuto> {
    let synth = format!("margin-top: {raw}");
    let (decls, _) = parse_declaration_list(&synth);
    let decl = decls.first()?;
    let props = parse_property("margin-top", &decl.value, false).ok()?;
    match props.into_iter().next()?.value {
        CssValue::LengthPercentageAuto(lpa) => Some(lpa),
        _ => None,
    }
}

fn parse_border_style(token: &str) -> Option<bool> {
    match token.to_ascii_lowercase().as_str() {
        "none" | "hidden" => Some(false),
        "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
            Some(true)
        }
        _ => None,
    }
}

fn parse_border_width_token(token: &str, ctx: &ResolveContext) -> Option<f32> {
    let synth = format!("border-top-width: {token}");
    let (decls, _) = parse_declaration_list(&synth);
    let decl = decls.first()?;
    let props = parse_property("border-top-width", &decl.value, false).ok()?;
    match props.into_iter().next()?.value {
        CssValue::Length(Length::Zero) => Some(0.0),
        CssValue::Length(l) => Some(resolve_length(&l, ctx).max(0.0)),
        _ => None,
    }
}

fn apply_border_shorthand(
    raw: &str,
    ctx: &ResolveContext,
    sides: &[usize],
    out: &mut ElementLayoutStyle,
    border_visible: &mut [Option<bool>; 4],
) {
    let mut found_style: Option<bool> = None;
    let mut found_width: Option<f32> = None;
    for tok in raw.split_whitespace() {
        if let Some(vis) = parse_border_style(tok) {
            found_style = Some(vis);
        } else if found_width.is_none()
            && let Some(w) = parse_border_width_token(tok, ctx)
        {
            found_width = Some(w);
        }
    }
    match found_style {
        Some(true) => {
            let w = found_width.unwrap_or(3.0);
            for &side in sides {
                border_visible[side] = Some(true);
                out.explicit_borders[side] = Some(w);
            }
        }
        Some(false) | None => {
            // CSS Borders L3 §3.4: omitted border-style in `border*` shorthand
            // resets `border-style` to `none`, so computed border width is 0px.
            for &side in sides {
                border_visible[side] = Some(false);
                out.explicit_borders[side] = Some(0.0);
            }
        }
    }
}

fn format_component_values(values: &[crate::css_parser::ComponentValue<'_>]) -> String {
    use crate::css_parser::{ComponentValue, TokenKind};
    let mut out = String::new();
    for cv in values {
        match cv {
            ComponentValue::Token(t) => match &t.kind {
                TokenKind::Whitespace => out.push(' '),
                TokenKind::Ident(s) => out.push_str(s),
                TokenKind::Number { value, .. } => out.push_str(&value.to_string()),
                TokenKind::Percentage { value, .. } => {
                    out.push_str(&value.to_string());
                    out.push('%');
                }
                TokenKind::Dimension { value, unit, .. } => {
                    out.push_str(&value.to_string());
                    out.push_str(unit);
                }
                TokenKind::Hash { value, .. } => {
                    out.push('#');
                    out.push_str(value);
                }
                TokenKind::String(s) => {
                    out.push('"');
                    out.push_str(s);
                    out.push('"');
                }
                TokenKind::Delim(c) => out.push(*c),
                TokenKind::Comma => out.push(','),
                TokenKind::Colon => out.push(':'),
                _ => {}
            },
            ComponentValue::Function(f) => {
                out.push_str(f.name);
                out.push('(');
                out.push_str(&format_component_values(&f.arguments));
                out.push(')');
            }
            ComponentValue::SimpleBlock(b) => {
                out.push_str(&format_component_values(&b.value));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css_selectors::parse_selector_list;
    use crate::css_values::types::length::LengthPercentageAuto;
    use crate::dom::node::{Attribute, QualName};

    fn make_div(attrs: Vec<(&str, &str)>) -> (Dom, NodeId) {
        let mut dom = Dom::new();
        let div = dom.create_element(
            QualName::new("div"),
            attrs
                .into_iter()
                .map(|(k, v)| Attribute {
                    name: QualName::new(k),
                    value: v.to_string(),
                })
                .collect(),
        );
        dom.append_child(NodeId::DOCUMENT, div);
        (dom, div)
    }

    #[test]
    fn border_width_without_style_and_border_shorthand_without_style_zero_out() {
        let ctx = ResolveContext::default();
        let empty = LayoutRuleIndex::new(&[]);

        // `border-width: 10px` with no border-style computes to 0px (CSS Borders L3 §3.3).
        let (dom, div) = make_div(vec![("style", "border-width: 10px; border-top-width: 8px")]);
        let res =
            empty.resolve_element(&dom, div, dom.get(div).unwrap().as_element().unwrap(), &ctx);
        assert_eq!(res.explicit_borders, [Some(0.0); 4]);

        // `border: 5px` shorthand with omitted style resets border-style to `none` -> 0px.
        let (dom, div) = make_div(vec![("style", "border: 5px solid #000; border: 2px")]);
        let res =
            empty.resolve_element(&dom, div, dom.get(div).unwrap().as_element().unwrap(), &ctx);
        assert_eq!(res.explicit_borders, [Some(0.0); 4]);

        // Explicit visible style + width (and style-only `medium` = 3px) apply cleanly.
        let (dom, div) = make_div(vec![(
            "style",
            "border-top-style: solid; border-top-width: 4px; border-left-style: solid",
        )]);
        let res =
            empty.resolve_element(&dom, div, dom.get(div).unwrap().as_element().unwrap(), &ctx);
        assert_eq!(
            res.explicit_borders,
            [Some(4.0), Some(0.0), Some(0.0), Some(3.0)]
        );
    }

    #[test]
    fn important_cascade_beats_normal_author_and_normal_inline() {
        let ctx = ResolveContext::default();
        let sel_class = parse_selector_list(".box").unwrap();
        let sel_id = parse_selector_list("#target").unwrap();
        let mut decl_class = HashMap::new();
        decl_class.insert("width".to_string(), "100px !important".to_string());
        decl_class.insert(
            "border-top".to_string(),
            "1px #fff solid !important".to_string(),
        );
        let mut decl_id = HashMap::new();
        decl_id.insert("width".to_string(), "300px".to_string());
        decl_id.insert("border-top".to_string(), "6px solid #000".to_string());

        let rules = [
            LayoutRule {
                selectors: &sel_class,
                declarations: &decl_class,
            },
            LayoutRule {
                selectors: &sel_id,
                declarations: &decl_id,
            },
        ];
        let index = LayoutRuleIndex::new(&rules);

        // Author `!important` beats both `#target` normal rule AND normal inline style.
        let (dom, div) = make_div(vec![
            ("id", "target"),
            ("class", "box"),
            ("style", "width: 200px; border: 5px solid #000"),
        ]);
        let res =
            index.resolve_element(&dom, div, dom.get(div).unwrap().as_element().unwrap(), &ctx);
        assert_eq!(
            res.cascaded.get(&PropertyId::Width),
            Some(&CssValue::LengthPercentageAuto(
                LengthPercentageAuto::Length(Length::Px(100.0))
            ))
        );
        assert_eq!(
            res.explicit_borders,
            [Some(1.0), Some(5.0), Some(5.0), Some(5.0)]
        );

        // Inline `!important` beats author `!important`.
        let (dom, div) = make_div(vec![
            ("id", "target"),
            ("class", "box"),
            ("style", "width: 250px !important"),
        ]);
        let res =
            index.resolve_element(&dom, div, dom.get(div).unwrap().as_element().unwrap(), &ctx);
        assert_eq!(
            res.cascaded.get(&PropertyId::Width),
            Some(&CssValue::LengthPercentageAuto(
                LengthPercentageAuto::Length(Length::Px(250.0))
            ))
        );
    }

    #[test]
    fn pseudo_element_selectors_excluded_from_layout_index() {
        let sel_tw = parse_selector_list("::-webkit-datetime-edit").unwrap();
        let sel_anc = parse_selector_list("div::before > span").unwrap();
        let decl = HashMap::from([("display".to_string(), "inline-flex".to_string())]);
        let rules = [
            LayoutRule {
                selectors: &sel_tw,
                declarations: &decl,
            },
            LayoutRule {
                selectors: &sel_anc,
                declarations: &decl,
            },
        ];
        assert!(LayoutRuleIndex::new(&rules).is_empty());
    }
}
