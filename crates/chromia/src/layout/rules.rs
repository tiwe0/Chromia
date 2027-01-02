//! Layout stylesheet rule types, `LayoutProp` table, pre-parsed declaration
//! compilation (`CompiledDeclAction`), and CSS parsing helpers shared with
//! [`crate::layout::rule_index`].

use std::collections::HashMap;
use std::slice;

use crate::css_parser::{ComponentValue, TokenKind, lowercase};
use crate::css_selectors::ast::Selector;
use crate::css_values::parse::{parse_property, parts_of, try_ident};
use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::length::{Length, LengthPercentageAuto};
use crate::dom::Dom;
use crate::dom::node::{ElementData, NodeId};
use crate::layout::resolve::{ResolveContext, resolve_length};
use crate::layout::rule_index::CompiledLayoutRuleIndex;
use crate::layout::style_map::EdgeInsets;

/// The bits for the top, right, bottom and left side of a box.
const ALL_SIDES: u8 = 0b1111;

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

/// What the declaration of `prop` with this `value` does, `None` if it is not
/// valid.
pub(crate) fn compile_declaration(
    prop: LayoutProp,
    value: &[ComponentValue<'_>],
) -> Option<CompiledDeclAction> {
    parts_of(value).next()?;
    match prop {
        LayoutProp::Top => return compile_inset(0, value),
        LayoutProp::Right => return compile_inset(1, value),
        LayoutProp::Bottom => return compile_inset(2, value),
        LayoutProp::Left => return compile_inset(3, value),
        LayoutProp::Inset => return compile_inset_shorthand(value),
        LayoutProp::Border => return compile_border_shorthand(value, ALL_SIDES),
        LayoutProp::BorderTop => return compile_border_shorthand(value, 0b0001),
        LayoutProp::BorderRight => return compile_border_shorthand(value, 0b0010),
        LayoutProp::BorderBottom => return compile_border_shorthand(value, 0b0100),
        LayoutProp::BorderLeft => return compile_border_shorthand(value, 0b1000),
        LayoutProp::BorderWidth => {
            let widths: Option<Vec<_>> = parts_of(value).map(parse_border_width).collect();
            return on_all_sides(widths?).map(CompiledDeclAction::BorderWidths);
        }
        LayoutProp::BorderStyle => {
            let styles: Option<Vec<_>> = parts_of(value).map(parse_border_style).collect();
            return on_all_sides(styles?).map(CompiledDeclAction::BorderStyles);
        }
        LayoutProp::BorderTopStyle => return compile_border_style(0, value),
        LayoutProp::BorderRightStyle => return compile_border_style(1, value),
        LayoutProp::BorderBottomStyle => return compile_border_style(2, value),
        LayoutProp::BorderLeftStyle => return compile_border_style(3, value),
        _ => {}
    }

    let parsed = parse_property(prop.canonical_name(), value, false).ok()?;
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

/// The values of the top, right, bottom and left side if one to four of them
/// are written.
fn on_all_sides<T: Clone>(written: Vec<T>) -> Option<[Option<T>; 4]> {
    let places = match written.len() {
        1 => [0, 0, 0, 0],
        2 => [0, 1, 0, 1],
        3 => [0, 1, 2, 1],
        4 => [0, 1, 2, 3],
        _ => return None,
    };
    Some(places.map(|place| Some(written[place].clone())))
}

fn compile_inset(side: usize, value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    // The sides take the same values as margins.
    let parsed = parse_property("margin-top", value, false).ok()?;
    let CssValue::LengthPercentageAuto(inset) = parsed.into_iter().next()?.value else {
        return None;
    };
    let mut insets = [None, None, None, None];
    insets[side] = Some(inset);
    Some(CompiledDeclAction::Insets(insets))
}

fn compile_inset_shorthand(value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    let mut insets = [None, None, None, None];
    for declaration in parse_property("margin", value, false).ok()? {
        let side = match declaration.property {
            PropertyId::MarginTop => 0,
            PropertyId::MarginRight => 1,
            PropertyId::MarginBottom => 2,
            PropertyId::MarginLeft => 3,
            _ => continue,
        };
        if let CssValue::LengthPercentageAuto(inset) = declaration.value {
            insets[side] = Some(inset);
        }
    }
    let is_any = insets.iter().any(Option::is_some);
    is_any.then_some(CompiledDeclAction::Insets(insets))
}

fn compile_border_style(side: usize, value: &[ComponentValue<'_>]) -> Option<CompiledDeclAction> {
    let mut parts = parts_of(value);
    let style = parse_border_style(parts.next()?)?;
    let mut styles = [None; 4];
    styles[side] = Some(style);
    let is_alone = parts.next().is_none();
    is_alone.then_some(CompiledDeclAction::BorderStyles(styles))
}

/// A border has a width, a style and a color in any order, and not two widths or
/// two styles.
fn compile_border_shorthand(
    value: &[ComponentValue<'_>],
    sides_mask: u8,
) -> Option<CompiledDeclAction> {
    let mut style: Option<bool> = None;
    let mut width: Option<Length> = None;
    // Chrome allows a comma behind each of them, though not for a single side.
    let mut may_be_comma = false;
    for part in parts_of(value) {
        if may_be_comma && is_comma(part) {
            may_be_comma = false;
            continue;
        }
        may_be_comma = sides_mask == ALL_SIDES;
        let is_wrong = if let Some(is_visible) = parse_border_style(part) {
            style.replace(is_visible).is_some()
        } else if let Some(length) = parse_border_width(part) {
            width.replace(length).is_some()
        } else {
            !may_be_color(part)
        };
        if is_wrong {
            return None;
        }
    }
    Some(CompiledDeclAction::BorderShorthand {
        sides_mask,
        visible: style == Some(true),
        width,
    })
}

fn is_comma(part: &ComponentValue<'_>) -> bool {
    matches!(part, ComponentValue::Token(token) if token.kind == TokenKind::Comma)
}

/// Whether `part` looks like a color, or like `var()`, `inherit` and the like.
fn may_be_color(part: &ComponentValue<'_>) -> bool {
    match part {
        ComponentValue::Token(token) => {
            matches!(token.kind, TokenKind::Ident(_) | TokenKind::Hash { .. })
        }
        ComponentValue::Function(_) => true,
        ComponentValue::SimpleBlock(_) => false,
    }
}

pub(crate) fn resolve_border_len(l: &Length, ctx: &ResolveContext) -> f32 {
    match l {
        Length::Zero => 0.0,
        _ => resolve_length(l, ctx).max(0.0),
    }
}

/// Whether a border of this style shows, `None` if it is no style of a border.
fn parse_border_style(part: &ComponentValue<'_>) -> Option<bool> {
    match &*lowercase(try_ident(part)?) {
        "none" | "hidden" => Some(false),
        "solid" | "dashed" | "dotted" | "double" | "groove" | "ridge" | "inset" | "outset" => {
            Some(true)
        }
        _ => None,
    }
}

fn parse_border_width(part: &ComponentValue<'_>) -> Option<Length> {
    let parsed = parse_property("border-top-width", slice::from_ref(part), false).ok()?;
    match parsed.into_iter().next()?.value {
        CssValue::Length(width) => Some(width),
        _ => None,
    }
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
        let sel_old = parse_selector_list("div > span:before").unwrap();
        let decl = HashMap::from([("display".to_string(), "inline-flex".to_string())]);
        let rules = [
            LayoutRule {
                selectors: &sel_tw,
                declarations: &decl,
            },
            LayoutRule {
                selectors: &sel_old,
                declarations: &decl,
            },
        ];
        assert!(LayoutRuleIndex::new(&rules).is_empty());
    }
}
