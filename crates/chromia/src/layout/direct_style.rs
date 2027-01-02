//! Zero-allocation direct translation from [`CompiledDeclAction`] to
//! [`ResolvedTaffyStyle`] / [`taffy::Style`], eliminating both per-element
//! `HashMap<PropertyId, CssValue>` allocations (`ElementLayoutStyle.cascaded`
//! and `ComputedStyle`) on the [`crate::layout::LayoutEngine`] hot path.

use crate::css_values::property::{CssValue, PropertyId};
use crate::css_values::types::display::{
    BoxSizing, Display, FlexDirection, FlexWrap, Overflow, Position,
};
use crate::css_values::types::length::{LengthPercentage as CssLP, LengthPercentageAuto as CssLPA};
use crate::layout::resolve::{ResolveContext, resolve_length, resolve_length_percentage};
use crate::layout::rules::{CompiledDeclAction, resolve_border_len};

/// Stack-allocated layout resolution output produced directly from winning
/// [`CompiledDeclAction`]s with zero intermediate `HashMap` allocations.
#[derive(Debug, Clone)]
pub struct ResolvedTaffyStyle {
    pub taffy: taffy::Style,
    pub position: Position,
    pub is_display_none: bool,
    pub has_explicit_display: bool,
    pub has_explicit_height: bool,
    /// Bitmask of axes that clip descendant scroll extent:
    /// `bit 0` = X (`overflow-x`), `bit 1` = Y (`overflow-y`).
    pub scroll_clip_mask: u8,
}

impl Default for ResolvedTaffyStyle {
    #[inline]
    fn default() -> Self {
        // `taffy::Style::default()` uses `Display::Flex` and
        // `BoxSizing::BorderBox`, whereas CSS initial layout values are
        // `Display::Block` (for `inline` default) and `BoxSizing::ContentBox`.
        // All other Taffy defaults match CSS initial values (`Relative`,
        // `Dimension::auto()`, zero margin/padding/border/gap,
        // `FlexDirection::Row`, `FlexWrap::NoWrap`, `flex_grow: 0.0`,
        // `flex_shrink: 1.0`, `inset: auto`).
        let taffy = taffy::Style {
            display: taffy::Display::Block,
            box_sizing: taffy::BoxSizing::ContentBox,
            ..taffy::Style::default()
        };
        Self {
            taffy,
            position: Position::Static,
            is_display_none: false,
            has_explicit_display: false,
            has_explicit_height: false,
            scroll_clip_mask: 0,
        }
    }
}

/// Apply one winning [`CompiledDeclAction`] directly into `out`, tracking
/// border visibility/widths for final CSS Borders Level 3 §3.3 resolution.
pub(crate) fn apply_compiled_action_direct(
    action: &CompiledDeclAction,
    ctx: &ResolveContext,
    out: &mut ResolvedTaffyStyle,
    border_visible: &mut [Option<bool>; 4],
    explicit_borders: &mut [Option<f32>; 4],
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
                explicit_borders[*side] = Some(resolve_length(l, ctx));
            }
            for (pid, val) in props {
                apply_property_direct(pid, val, ctx, out);
            }
        }
        CompiledDeclAction::Insets(arr) => {
            if let Some(v) = &arr[0] {
                out.taffy.inset.top = lpa_to_taffy_inset(v, ctx);
            }
            if let Some(v) = &arr[1] {
                out.taffy.inset.right = lpa_to_taffy_inset(v, ctx);
            }
            if let Some(v) = &arr[2] {
                out.taffy.inset.bottom = lpa_to_taffy_inset(v, ctx);
            }
            if let Some(v) = &arr[3] {
                out.taffy.inset.left = lpa_to_taffy_inset(v, ctx);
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
            for (slot, len_opt) in explicit_borders.iter_mut().zip(arr.iter()) {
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
                .zip(explicit_borders.iter_mut())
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

/// Finalize resolved border widths directly onto `out.taffy.border` per CSS
/// Backgrounds & Borders Level 3 §3.3 (`border-style: none` -> `0px`, visible
/// style with no explicit width -> `3px`).
#[inline]
pub(crate) fn finalize_direct_borders(
    out: &mut ResolvedTaffyStyle,
    border_visible: &[Option<bool>; 4],
    explicit_borders: &[Option<f32>; 4],
) {
    let side_px = |i: usize| match border_visible[i] {
        Some(true) => explicit_borders[i].unwrap_or(3.0),
        Some(false) | None => 0.0,
    };
    out.taffy.border.top = taffy::LengthPercentage::length(side_px(0));
    out.taffy.border.right = taffy::LengthPercentage::length(side_px(1));
    out.taffy.border.bottom = taffy::LengthPercentage::length(side_px(2));
    out.taffy.border.left = taffy::LengthPercentage::length(side_px(3));
}

#[inline]
fn apply_property_direct(
    pid: &PropertyId,
    val: &CssValue,
    ctx: &ResolveContext,
    out: &mut ResolvedTaffyStyle,
) {
    match pid {
        PropertyId::Display => match val {
            CssValue::Display(Display::None) => {
                out.taffy.display = taffy::Display::None;
                out.is_display_none = true;
            }
            CssValue::Display(Display::Flex | Display::InlineFlex) => {
                out.taffy.display = taffy::Display::Flex;
                out.is_display_none = false;
            }
            CssValue::Display(Display::Grid | Display::InlineGrid) => {
                out.taffy.display = taffy::Display::Grid;
                out.is_display_none = false;
            }
            _ => {
                out.taffy.display = taffy::Display::Block;
                out.is_display_none = false;
            }
        },
        PropertyId::Position => match val {
            CssValue::Position(p) => {
                out.position = *p;
                out.taffy.position = match p {
                    Position::Absolute | Position::Fixed => taffy::Position::Absolute,
                    _ => taffy::Position::Relative,
                };
            }
            _ => {
                out.position = Position::Static;
                out.taffy.position = taffy::Position::Relative;
            }
        },
        PropertyId::Width => out.taffy.size.width = val_to_dimension(val, ctx),
        PropertyId::Height => out.taffy.size.height = val_to_dimension(val, ctx),
        PropertyId::MinWidth => out.taffy.min_size.width = val_to_dimension(val, ctx),
        PropertyId::MinHeight => out.taffy.min_size.height = val_to_dimension(val, ctx),
        PropertyId::MaxWidth => out.taffy.max_size.width = val_to_dimension(val, ctx),
        PropertyId::MaxHeight => out.taffy.max_size.height = val_to_dimension(val, ctx),
        PropertyId::MarginTop => out.taffy.margin.top = val_to_margin_lpa(val, ctx),
        PropertyId::MarginRight => out.taffy.margin.right = val_to_margin_lpa(val, ctx),
        PropertyId::MarginBottom => out.taffy.margin.bottom = val_to_margin_lpa(val, ctx),
        PropertyId::MarginLeft => out.taffy.margin.left = val_to_margin_lpa(val, ctx),
        PropertyId::PaddingTop => out.taffy.padding.top = val_to_padding_lp(val, ctx),
        PropertyId::PaddingRight => out.taffy.padding.right = val_to_padding_lp(val, ctx),
        PropertyId::PaddingBottom => out.taffy.padding.bottom = val_to_padding_lp(val, ctx),
        PropertyId::PaddingLeft => out.taffy.padding.left = val_to_padding_lp(val, ctx),
        PropertyId::FlexDirection => {
            out.taffy.flex_direction = match val {
                CssValue::FlexDirection(FlexDirection::Row) => taffy::FlexDirection::Row,
                CssValue::FlexDirection(FlexDirection::RowReverse) => {
                    taffy::FlexDirection::RowReverse
                }
                CssValue::FlexDirection(FlexDirection::Column) => taffy::FlexDirection::Column,
                CssValue::FlexDirection(FlexDirection::ColumnReverse) => {
                    taffy::FlexDirection::ColumnReverse
                }
                _ => taffy::FlexDirection::Row,
            };
        }
        PropertyId::FlexWrap => {
            out.taffy.flex_wrap = match val {
                CssValue::FlexWrap(FlexWrap::Nowrap) => taffy::FlexWrap::NoWrap,
                CssValue::FlexWrap(FlexWrap::Wrap) => taffy::FlexWrap::Wrap,
                CssValue::FlexWrap(FlexWrap::WrapReverse) => taffy::FlexWrap::WrapReverse,
                _ => taffy::FlexWrap::NoWrap,
            };
        }
        PropertyId::FlexGrow => {
            out.taffy.flex_grow = match val {
                CssValue::Number(v) => *v as f32,
                _ => 0.0,
            };
        }
        PropertyId::FlexShrink => {
            out.taffy.flex_shrink = match val {
                CssValue::Number(v) => *v as f32,
                _ => 1.0,
            };
        }
        PropertyId::RowGap => {
            out.taffy.gap.height = match val {
                CssValue::LengthPercentage(lp) => taffy::LengthPercentage::length(
                    resolve_length_percentage(lp, ctx, ctx.viewport_h),
                ),
                _ => taffy::LengthPercentage::length(0.0),
            };
        }
        PropertyId::ColumnGap => {
            out.taffy.gap.width = match val {
                CssValue::LengthPercentage(lp) => taffy::LengthPercentage::length(
                    resolve_length_percentage(lp, ctx, ctx.viewport_w),
                ),
                _ => taffy::LengthPercentage::length(0.0),
            };
        }
        PropertyId::BoxSizing => {
            out.taffy.box_sizing = match val {
                CssValue::BoxSizing(BoxSizing::BorderBox) => taffy::BoxSizing::BorderBox,
                _ => taffy::BoxSizing::ContentBox,
            };
        }
        PropertyId::OverflowX => {
            if clips_overflow(val) {
                out.scroll_clip_mask |= 1;
            } else {
                out.scroll_clip_mask &= !1;
            }
        }
        PropertyId::OverflowY => {
            if clips_overflow(val) {
                out.scroll_clip_mask |= 2;
            } else {
                out.scroll_clip_mask &= !2;
            }
        }
        _ => {}
    }
}

#[inline]
fn clips_overflow(val: &CssValue) -> bool {
    matches!(
        val,
        CssValue::Overflow(Overflow::Hidden | Overflow::Scroll | Overflow::Auto | Overflow::Clip)
    )
}

#[inline]
fn val_to_dimension(val: &CssValue, ctx: &ResolveContext) -> taffy::Dimension {
    match val {
        CssValue::LengthPercentageAuto(lpa) => match lpa {
            CssLPA::Length(l) => taffy::Dimension::length(resolve_length(l, ctx)),
            CssLPA::Percentage(p) => taffy::Dimension::percent(*p as f32 / 100.0),
            CssLPA::Auto | CssLPA::Calc(_) => taffy::Dimension::auto(),
        },
        CssValue::LengthPercentage(lp) => match lp {
            CssLP::Length(l) => taffy::Dimension::length(resolve_length(l, ctx)),
            CssLP::Percentage(p) => taffy::Dimension::percent(*p as f32 / 100.0),
            CssLP::Calc(_) => taffy::Dimension::auto(),
        },
        CssValue::Length(l) => taffy::Dimension::length(resolve_length(l, ctx)),
        _ => taffy::Dimension::auto(),
    }
}

#[inline]
fn val_to_margin_lpa(val: &CssValue, ctx: &ResolveContext) -> taffy::LengthPercentageAuto {
    match val {
        CssValue::LengthPercentageAuto(lpa) => match lpa {
            CssLPA::Length(l) => taffy::LengthPercentageAuto::length(resolve_length(l, ctx)),
            CssLPA::Percentage(p) => taffy::LengthPercentageAuto::percent(*p as f32 / 100.0),
            CssLPA::Auto | CssLPA::Calc(_) => taffy::LengthPercentageAuto::auto(),
        },
        _ => taffy::LengthPercentageAuto::length(0.0),
    }
}

#[inline]
fn val_to_padding_lp(val: &CssValue, ctx: &ResolveContext) -> taffy::LengthPercentage {
    match val {
        CssValue::LengthPercentage(lp) => match lp {
            CssLP::Length(l) => taffy::LengthPercentage::length(resolve_length(l, ctx)),
            CssLP::Percentage(p) => taffy::LengthPercentage::percent(*p as f32 / 100.0),
            CssLP::Calc(_) => taffy::LengthPercentage::length(0.0),
        },
        _ => taffy::LengthPercentage::length(0.0),
    }
}

#[inline]
fn lpa_to_taffy_inset(lpa: &CssLPA, ctx: &ResolveContext) -> taffy::LengthPercentageAuto {
    match lpa {
        CssLPA::Length(l) => taffy::LengthPercentageAuto::length(resolve_length(l, ctx)),
        CssLPA::Percentage(p) => taffy::LengthPercentageAuto::percent(*p as f32 / 100.0),
        CssLPA::Auto | CssLPA::Calc(_) => taffy::LengthPercentageAuto::auto(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::css_selectors::parse_selector_list;
    use crate::dom::Dom;
    use crate::dom::node::{Attribute, NodeId, QualName};
    use crate::js_runtime::state::CachedRule;
    use crate::layout::bloom::AncestorMask;
    use crate::layout::query::resolve_layout_computed;
    use crate::layout::rule_index::CompiledLayoutRuleIndex;
    use crate::layout::rules::LayoutProp;
    use crate::layout::style_map::computed_to_taffy_with_extras;

    fn make_rule(sel: &str, decls: &[(&str, &str)]) -> CachedRule {
        CachedRule {
            selector_str: sel.to_string(),
            selectors: parse_selector_list(sel).unwrap(),
            declarations: decls
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect::<HashMap<_, _>>(),
        }
    }

    fn assert_direct_matches_reference(label: &str, rules: &[CachedRule], attrs: &[(&str, &str)]) {
        let idx = CompiledLayoutRuleIndex::from_cached_rules(rules);
        let mut dom = Dom::new();
        let el = dom.create_element(
            QualName::new("div"),
            attrs
                .iter()
                .map(|(k, v)| Attribute {
                    name: QualName::new(*k),
                    value: (*v).to_string(),
                })
                .collect(),
        );
        dom.append_child(NodeId::DOCUMENT, el);
        let elem = dom.get(el).unwrap().as_element().unwrap();
        let ctx = ResolveContext {
            font_size: 16.0,
            root_font_size: 16.0,
            viewport_w: 1280.0,
            viewport_h: 800.0,
        };

        let legacy = idx.resolve_element_with_mask(&dom, el, elem, &ctx, AncestorMask::ALL);
        let legacy_has_disp = legacy.has_explicit_display;
        let legacy_has_h = legacy.has_explicit_height;
        let legacy_insets = legacy.insets;
        let legacy_borders = legacy.explicit_borders;
        let computed = resolve_layout_computed(legacy.cascaded);
        let expected_taffy =
            computed_to_taffy_with_extras(&computed, &ctx, &legacy_insets, &legacy_borders);
        let expected_disp_none = matches!(
            computed.get(&PropertyId::Display),
            Some(CssValue::Display(Display::None))
        );
        let expected_pos = match computed.get(&PropertyId::Position) {
            Some(CssValue::Position(p)) => *p,
            _ => Position::Static,
        };
        let expected_clip = u8::from(
            computed
                .get(&PropertyId::OverflowX)
                .is_some_and(clips_overflow),
        ) | (u8::from(
            computed
                .get(&PropertyId::OverflowY)
                .is_some_and(clips_overflow),
        ) << 1);

        let direct = idx.resolve_element_to_taffy(&dom, el, elem, &ctx, AncestorMask::ALL);

        assert_eq!(
            direct.taffy, expected_taffy,
            "[{label}] taffy::Style mismatch"
        );
        assert_eq!(direct.position, expected_pos, "[{label}] position mismatch");
        assert_eq!(
            direct.is_display_none, expected_disp_none,
            "[{label}] is_display_none mismatch"
        );
        assert_eq!(
            direct.has_explicit_display, legacy_has_disp,
            "[{label}] has_explicit_display mismatch"
        );
        assert_eq!(
            direct.has_explicit_height, legacy_has_h,
            "[{label}] has_explicit_height mismatch"
        );
        assert_eq!(
            direct.scroll_clip_mask, expected_clip,
            "[{label}] scroll_clip_mask mismatch"
        );
    }

    #[test]
    fn direct_taffy_pipeline_matches_reference_across_all_layout_props_and_keywords() {
        // 1. Default unstyled element (verifies ContentBox default + flex_shrink=1.0).
        assert_direct_matches_reference("default", &[], &[]);

        // 2. Every single LayoutProp individually & combined.
        let sample_vals: &[(&str, &str)] = &[
            ("display", "flex"),
            ("position", "fixed"),
            ("width", "320px"),
            ("height", "50%"),
            ("min-width", "10rem"),
            ("min-height", "20vh"),
            ("max-width", "90vw"),
            ("max-height", "600px"),
            ("margin", "4px 8px 12px 16px"),
            ("margin-top", "auto"),
            ("margin-right", "10%"),
            ("margin-bottom", "6px"),
            ("margin-left", "2px"),
            ("padding", "2px 4px"),
            ("padding-top", "5px"),
            ("padding-right", "7px"),
            ("padding-bottom", "9px"),
            ("padding-left", "11px"),
            ("border", "2px solid #000"),
            ("border-width", "1px 2px 3px 4px"),
            ("border-style", "solid none dashed hidden"),
            ("border-top", "5px dashed #111"),
            ("border-right", "3px solid #222"),
            ("border-bottom", "none"),
            ("border-left", "solid"),
            ("border-top-width", "6px"),
            ("border-right-width", "4px"),
            ("border-bottom-width", "8px"),
            ("border-left-width", "2px"),
            ("border-top-style", "solid"),
            ("border-right-style", "hidden"),
            ("border-bottom-style", "dotted"),
            ("border-left-style", "none"),
            ("top", "12px"),
            ("right", "5%"),
            ("bottom", "auto"),
            ("left", "0"),
            ("inset", "1px 2px 3px 4px"),
            ("box-sizing", "border-box"),
            ("flex-direction", "column-reverse"),
            ("flex-wrap", "wrap-reverse"),
            ("flex-grow", "2.5"),
            ("flex-shrink", "0.25"),
            ("flex-basis", "100px"),
            ("align-items", "center"),
            ("align-self", "flex-end"),
            ("align-content", "space-between"),
            ("justify-content", "space-around"),
            ("justify-items", "center"),
            ("justify-self", "start"),
            ("gap", "8px 16px"),
            ("row-gap", "10px"),
            ("column-gap", "20px"),
            ("font-size", "18px"),
            ("overflow", "hidden"),
            ("overflow-x", "auto"),
            ("overflow-y", "visible"),
            ("float", "left"),
            ("visibility", "hidden"),
            ("white-space", "pre"),
            ("text-transform", "uppercase"),
        ];
        assert_eq!(
            sample_vals.len(),
            LayoutProp::COUNT,
            "parity test must exercise every single LayoutProp variant"
        );
        for &(prop, val) in sample_vals {
            let r = [make_rule("div", &[(prop, val)])];
            assert_direct_matches_reference(prop, &r, &[]);
        }
        let all_combined = [make_rule("div", sample_vals)];
        assert_direct_matches_reference("all_combined", &all_combined, &[]);

        // 3. Shorthands, longhands, `!important`, inline overrides, borders, and position.
        let complex_rules = [
            make_rule(
                ".card",
                &[
                    ("display", "grid"),
                    ("position", "absolute"),
                    ("width", "100px !important"),
                    ("margin", "10px"),
                    ("border", "4px solid #000"),
                    ("overflow", "hidden"),
                    ("box-sizing", "border-box"),
                    ("flex-grow", "3"),
                    ("flex-shrink", "0"),
                    ("gap", "12px"),
                ],
            ),
            make_rule(
                "#hero",
                &[
                    ("display", "none"),
                    ("width", "400px"),
                    ("border-top-style", "none"),
                    ("border-left-style", "solid"),
                    ("overflow-x", "visible"),
                    ("inset", "10px 20px"),
                ],
            ),
        ];
        assert_direct_matches_reference(
            "complex_cascade_inline",
            &complex_rules,
            &[
                ("id", "hero"),
                ("class", "card"),
                (
                    "style",
                    "display: inline-flex; width: 250px; top: 4px; border-right: 7px solid red",
                ),
            ],
        );

        // 4. CSS-wide keywords (`initial`, `unset`, `inherit`, `revert`) resetting prior rules.
        let reset_rules = [
            make_rule(
                "div",
                &[
                    ("display", "none"),
                    ("position", "fixed"),
                    ("width", "200px"),
                    ("height", "100px"),
                    ("margin-top", "15px"),
                    ("padding-left", "12px"),
                    ("box-sizing", "border-box"),
                    ("flex-direction", "column"),
                    ("flex-wrap", "wrap"),
                    ("flex-grow", "4"),
                    ("flex-shrink", "0"),
                    ("row-gap", "10px"),
                    ("column-gap", "14px"),
                    ("overflow", "hidden"),
                ],
            ),
            make_rule(
                ".reset",
                &[
                    ("display", "initial"),
                    ("position", "unset"),
                    ("width", "initial"),
                    ("height", "unset"),
                    ("margin-top", "initial"),
                    ("padding-left", "unset"),
                    ("box-sizing", "initial"),
                    ("flex-direction", "unset"),
                    ("flex-wrap", "initial"),
                    ("flex-grow", "initial"),
                    ("flex-shrink", "unset"),
                    ("row-gap", "initial"),
                    ("column-gap", "unset"),
                    ("overflow-x", "initial"),
                    ("overflow-y", "revert"),
                ],
            ),
        ];
        assert_direct_matches_reference(
            "css_wide_keyword_resets",
            &reset_rules,
            &[("class", "reset")],
        );
    }
}
