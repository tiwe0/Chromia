//! Layout stylesheet rule types, `LayoutProp` table, pre-parsed declaration
//! compilation (`CompiledDeclAction`), and CSS parsing helpers shared with
//! [`crate::layout::rule_index`].

use std::collections::HashMap;

use crate::css_parser::parse_declaration_list;
use crate::css_selectors::ast::Selector;
use crate::css_values::parse_property;
use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::length::{Length, LengthPercentageAuto};
use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeId};
use crate::layout::resolve::{ResolveContext, resolve_length};
use crate::layout::rule_index::CompiledLayoutRuleIndex;
use crate::layout::style_map::EdgeInsets;

/// CSS cascade key `(important, is_inline, spec_id, spec_class, spec_tag, order)`.
/// Natural tuple ordering matches CSS Cascading Level 4:
/// normal author < normal inline < `!important` author < `!important` inline.
pub(crate) type CascadeRank = (bool, bool, u32, u32, u32, u32);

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

macro_rules! define_layout_props {
    ($( $variant:ident => $css:literal ),* $(,)?) => {
        /// Compact index of all CSS properties that participate in Taffy layout,
        /// `position: fixed` tracking, or `scrollWidth`/`scrollHeight` clipping,
        /// and of those that decide how the text of a page reads.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        #[repr(u8)]
        pub(crate) enum LayoutProp {
            $( $variant ),*
        }

        impl LayoutProp {
            pub(crate) const ALL: &'static [Self] = &[ $( Self::$variant ),* ];
            pub(crate) const COUNT: usize = Self::ALL.len();

            pub(crate) fn from_name(name: &str) -> Option<Self> {
                let lower: std::borrow::Cow<'_, str> =
                    if name.bytes().any(|b| b.is_ascii_uppercase()) {
                        std::borrow::Cow::Owned(name.to_ascii_lowercase())
                    } else {
                        std::borrow::Cow::Borrowed(name)
                    };
                Some(match lower.as_ref() {
                    $( $css => Self::$variant, )*
                    _ => return None,
                })
            }

            pub(crate) fn canonical_name(self) -> &'static str {
                match self {
                    $( Self::$variant => $css, )*
                }
            }
        }
    };
}

define_layout_props! {
    Display => "display",
    Position => "position",
    Width => "width",
    Height => "height",
    MinWidth => "min-width",
    MinHeight => "min-height",
    MaxWidth => "max-width",
    MaxHeight => "max-height",
    Margin => "margin",
    MarginTop => "margin-top",
    MarginRight => "margin-right",
    MarginBottom => "margin-bottom",
    MarginLeft => "margin-left",
    Padding => "padding",
    PaddingTop => "padding-top",
    PaddingRight => "padding-right",
    PaddingBottom => "padding-bottom",
    PaddingLeft => "padding-left",
    Border => "border",
    BorderWidth => "border-width",
    BorderStyle => "border-style",
    BorderTop => "border-top",
    BorderRight => "border-right",
    BorderBottom => "border-bottom",
    BorderLeft => "border-left",
    BorderTopWidth => "border-top-width",
    BorderRightWidth => "border-right-width",
    BorderBottomWidth => "border-bottom-width",
    BorderLeftWidth => "border-left-width",
    BorderTopStyle => "border-top-style",
    BorderRightStyle => "border-right-style",
    BorderBottomStyle => "border-bottom-style",
    BorderLeftStyle => "border-left-style",
    Top => "top",
    Right => "right",
    Bottom => "bottom",
    Left => "left",
    Inset => "inset",
    BoxSizing => "box-sizing",
    FlexDirection => "flex-direction",
    FlexWrap => "flex-wrap",
    FlexGrow => "flex-grow",
    FlexShrink => "flex-shrink",
    FlexBasis => "flex-basis",
    AlignItems => "align-items",
    AlignSelf => "align-self",
    AlignContent => "align-content",
    JustifyContent => "justify-content",
    JustifyItems => "justify-items",
    JustifySelf => "justify-self",
    Gap => "gap",
    RowGap => "row-gap",
    ColumnGap => "column-gap",
    FontSize => "font-size",
    Overflow => "overflow",
    OverflowX => "overflow-x",
    OverflowY => "overflow-y",
    // No effect on boxes, see `LayoutProp::moves_boxes`.
    Float => "float",
    Visibility => "visibility",
    WhiteSpace => "white-space",
    TextTransform => "text-transform",
}

impl LayoutProp {
    /// Whether the property can move or resize a box of the layout engine.
    #[inline]
    pub(crate) fn moves_boxes(self) -> bool {
        !matches!(
            self,
            Self::Float | Self::Visibility | Self::WhiteSpace | Self::TextTransform
        )
    }

    /// Whether the property decides how the text of a page reads, see
    /// [`crate::view`].
    #[inline]
    pub(crate) fn is_read(self) -> bool {
        matches!(self, Self::Display | Self::Position) || !self.moves_boxes()
    }

    /// Shorthand-before-longhand tie-breaker within the same specificity bucket.
    #[inline]
    pub(crate) fn longhand_priority(self) -> u8 {
        match self {
            Self::Margin
            | Self::Padding
            | Self::Inset
            | Self::Border
            | Self::BorderWidth
            | Self::BorderStyle
            | Self::Gap
            | Self::Overflow => 0,
            Self::BorderTop | Self::BorderRight | Self::BorderBottom | Self::BorderLeft => 1,
            _ => 2,
        }
    }
}

/// Returns `true` if `name` (case-insensitive) is a CSS property that affects
/// Taffy layout geometry, `position: fixed` tracking, or scroll clipping.
pub fn is_layout_property(name: &str) -> bool {
    LayoutProp::from_name(name).is_some_and(LayoutProp::moves_boxes)
}

/// Pre-parsed layout declaration payload (compiled once when indexing rules).
#[derive(Debug, Clone)]
pub(crate) enum CompiledDeclAction {
    Standard {
        props: Vec<(PropertyId, CssValue)>,
        has_explicit_display: bool,
        has_explicit_height: bool,
        border_width_side: Option<(usize, Length)>,
    },
    Insets([Option<LengthPercentageAuto>; 4]),
    BorderStyles([Option<bool>; 4]),
    BorderWidths([Option<Length>; 4]),
    BorderShorthand {
        sides_mask: u8,
        visible: bool,
        width: Option<Length>,
    },
}

/// Backwards-compatible wrapper over [`CompiledLayoutRuleIndex`] for callers
/// passing borrowed [`LayoutRule`] slices directly.
pub struct LayoutRuleIndex {
    inner: CompiledLayoutRuleIndex,
}

impl LayoutRuleIndex {
    /// Build a bucketed index over all rules that declare at least one
    /// layout-affecting CSS property.
    pub fn new(rules: &[LayoutRule<'_>]) -> Self {
        Self {
            inner: CompiledLayoutRuleIndex::from_layout_rules(rules),
        }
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
        self.inner.resolve_element(dom, node_id, elem, ctx)
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}

pub(crate) fn strip_important_flag(raw: &str) -> (&str, bool) {
    let trimmed = raw.trim();
    if let Some(idx) = trimmed.rfind('!')
        && trimmed[idx + 1..].trim().eq_ignore_ascii_case("important")
    {
        return (trimmed[..idx].trim(), true);
    }
    (trimmed, false)
}

pub(crate) fn compile_declaration(prop: LayoutProp, val: &str) -> Option<CompiledDeclAction> {
    if val.is_empty() {
        return None;
    }
    match prop {
        LayoutProp::Top | LayoutProp::Right | LayoutProp::Bottom | LayoutProp::Left => {
            let side = match prop {
                LayoutProp::Top => 0,
                LayoutProp::Right => 1,
                LayoutProp::Bottom => 2,
                _ => 3,
            };
            let mut arr = [None, None, None, None];
            arr[side] = Some(parse_lpa_value(val)?);
            return Some(CompiledDeclAction::Insets(arr));
        }
        LayoutProp::Inset => {
            let synth = format!("margin: {val}");
            let (decls, _) = parse_declaration_list(&synth);
            let d = decls.first()?;
            let props = parse_property("margin", &d.value, false).ok()?;
            let mut arr = [None, None, None, None];
            let mut any = false;
            for p in props {
                if let CssValue::LengthPercentageAuto(lpa) = p.value {
                    let idx = match p.property {
                        PropertyId::MarginTop => Some(0),
                        PropertyId::MarginRight => Some(1),
                        PropertyId::MarginBottom => Some(2),
                        PropertyId::MarginLeft => Some(3),
                        _ => None,
                    };
                    if let Some(i) = idx {
                        arr[i] = Some(lpa);
                        any = true;
                    }
                }
            }
            return any.then_some(CompiledDeclAction::Insets(arr));
        }
        LayoutProp::Border => return Some(compile_border_shorthand(val, 0b1111)),
        LayoutProp::BorderTop => return Some(compile_border_shorthand(val, 0b0001)),
        LayoutProp::BorderRight => return Some(compile_border_shorthand(val, 0b0010)),
        LayoutProp::BorderBottom => return Some(compile_border_shorthand(val, 0b0100)),
        LayoutProp::BorderLeft => return Some(compile_border_shorthand(val, 0b1000)),
        LayoutProp::BorderWidth => {
            let widths: Vec<Length> = val
                .split_whitespace()
                .filter_map(parse_border_width_length)
                .collect();
            let expanded = match widths.as_slice() {
                [a] => [
                    Some(a.clone()),
                    Some(a.clone()),
                    Some(a.clone()),
                    Some(a.clone()),
                ],
                [v, h] => [
                    Some(v.clone()),
                    Some(h.clone()),
                    Some(v.clone()),
                    Some(h.clone()),
                ],
                [t, h, b] => [
                    Some(t.clone()),
                    Some(h.clone()),
                    Some(b.clone()),
                    Some(h.clone()),
                ],
                [t, r, b, l] => [
                    Some(t.clone()),
                    Some(r.clone()),
                    Some(b.clone()),
                    Some(l.clone()),
                ],
                _ => return None,
            };
            return Some(CompiledDeclAction::BorderWidths(expanded));
        }
        LayoutProp::BorderStyle => {
            let flags: Vec<bool> = val
                .split_whitespace()
                .filter_map(parse_border_style)
                .collect();
            let expanded = match flags.as_slice() {
                [a] => [Some(*a); 4],
                [v, h] => [Some(*v), Some(*h), Some(*v), Some(*h)],
                [t, h, b] => [Some(*t), Some(*h), Some(*b), Some(*h)],
                [t, r, b, l] => [Some(*t), Some(*r), Some(*b), Some(*l)],
                _ => return None,
            };
            return Some(CompiledDeclAction::BorderStyles(expanded));
        }
        LayoutProp::BorderTopStyle
        | LayoutProp::BorderRightStyle
        | LayoutProp::BorderBottomStyle
        | LayoutProp::BorderLeftStyle => {
            let side = match prop {
                LayoutProp::BorderTopStyle => 0,
                LayoutProp::BorderRightStyle => 1,
                LayoutProp::BorderBottomStyle => 2,
                _ => 3,
            };
            let mut arr = [None; 4];
            arr[side] = Some(parse_border_style(val)?);
            return Some(CompiledDeclAction::BorderStyles(arr));
        }
        _ => {}
    }

    let synth = format!("{}: {val}", prop.canonical_name());
    let (decls, _) = parse_declaration_list(&synth);
    let decl = decls.first()?;
    let parsed = parse_property(decl.name, &decl.value, decl.important).ok()?;
    if parsed.is_empty() {
        return None;
    }

    let mut has_explicit_display = false;
    let mut has_explicit_height = false;
    let mut border_width_side = None;
    let mut props = Vec::with_capacity(parsed.len());
    for p in parsed {
        match p.property {
            PropertyId::Display => has_explicit_display = true,
            PropertyId::Height | PropertyId::MinHeight => has_explicit_height = true,
            PropertyId::BorderTopWidth
            | PropertyId::BorderRightWidth
            | PropertyId::BorderBottomWidth
            | PropertyId::BorderLeftWidth => {
                if let CssValue::Length(ref l) = p.value {
                    let side = match p.property {
                        PropertyId::BorderTopWidth => 0,
                        PropertyId::BorderRightWidth => 1,
                        PropertyId::BorderBottomWidth => 2,
                        _ => 3,
                    };
                    border_width_side = Some((side, l.clone()));
                }
            }
            _ => {}
        }
        props.push((p.property, p.value));
    }
    Some(CompiledDeclAction::Standard {
        props,
        has_explicit_display,
        has_explicit_height,
        border_width_side,
    })
}

pub(crate) fn apply_compiled_action(
    action: &CompiledDeclAction,
    ctx: &ResolveContext,
    out: &mut ElementLayoutStyle,
    border_visible: &mut [Option<bool>; 4],
) {
    match action {
        CompiledDeclAction::Standard {
            props,
            has_explicit_display,
            has_explicit_height,
            border_width_side,
        } => {
            if *has_explicit_display {
                out.has_explicit_display = true;
            }
            if *has_explicit_height {
                out.has_explicit_height = true;
            }
            if let Some((side, l)) = border_width_side {
                out.explicit_borders[*side] = Some(resolve_length(l, ctx));
            }
            for (pid, val) in props {
                out.cascaded.insert(pid.clone(), val.clone());
            }
        }
        CompiledDeclAction::Insets(arr) => {
            if let Some(v) = &arr[0] {
                out.insets.top = Some(v.clone());
            }
            if let Some(v) = &arr[1] {
                out.insets.right = Some(v.clone());
            }
            if let Some(v) = &arr[2] {
                out.insets.bottom = Some(v.clone());
            }
            if let Some(v) = &arr[3] {
                out.insets.left = Some(v.clone());
            }
        }
        CompiledDeclAction::BorderStyles(arr) => {
            for (slot, flag) in border_visible.iter_mut().zip(arr.iter()) {
                if let Some(f) = flag {
                    *slot = Some(*f);
                }
            }
        }
        CompiledDeclAction::BorderWidths(arr) => {
            for (slot, len_opt) in out.explicit_borders.iter_mut().zip(arr.iter()) {
                if let Some(l) = len_opt {
                    *slot = Some(resolve_border_len(l, ctx));
                }
            }
        }
        CompiledDeclAction::BorderShorthand {
            sides_mask,
            visible,
            width,
        } => {
            let resolved_w = if *visible {
                width.as_ref().map_or(3.0, |l| resolve_border_len(l, ctx))
            } else {
                0.0
            };
            for (side, (vis, exp)) in border_visible
                .iter_mut()
                .zip(out.explicit_borders.iter_mut())
                .enumerate()
            {
                if (sides_mask & (1 << side)) != 0 {
                    *vis = Some(*visible);
                    *exp = Some(resolved_w);
                }
            }
        }
    }
}

fn compile_border_shorthand(raw: &str, sides_mask: u8) -> CompiledDeclAction {
    let mut found_style: Option<bool> = None;
    let mut found_width: Option<Length> = None;
    for tok in raw.split_whitespace() {
        if let Some(vis) = parse_border_style(tok) {
            found_style = Some(vis);
        } else if found_width.is_none()
            && let Some(l) = parse_border_width_length(tok)
        {
            found_width = Some(l);
        }
    }
    CompiledDeclAction::BorderShorthand {
        sides_mask,
        visible: found_style == Some(true),
        width: found_width,
    }
}

pub(crate) fn resolve_border_len(l: &Length, ctx: &ResolveContext) -> f32 {
    match l {
        Length::Zero => 0.0,
        _ => resolve_length(l, ctx).max(0.0),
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

fn parse_border_width_length(token: &str) -> Option<Length> {
    let synth = format!("border-top-width: {token}");
    let (decls, _) = parse_declaration_list(&synth);
    let decl = decls.first()?;
    let props = parse_property("border-top-width", &decl.value, false).ok()?;
    match props.into_iter().next()?.value {
        CssValue::Length(l) => Some(l),
        _ => None,
    }
}

pub(crate) fn format_component_values(values: &[crate::css_parser::ComponentValue<'_>]) -> String {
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
