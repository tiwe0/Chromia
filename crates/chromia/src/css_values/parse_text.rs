//! Parsers for the properties of text.

use crate::css_parser::ComponentValue;
use crate::css_values::error::ValueError;
use crate::css_values::parse::expect_single_ident;
use crate::css_values::property::CssValue;
use crate::css_values::types::display::{TextAlign, TextTransform, WhiteSpace};

pub(super) fn parse_text_align(value: &[ComponentValue<'_>]) -> Result<CssValue, ValueError> {
    let ident = expect_single_ident(value)?;
    let a = match ident.to_ascii_lowercase().as_str() {
        "left" => TextAlign::Left,
        "right" => TextAlign::Right,
        "center" => TextAlign::Center,
        "justify" => TextAlign::Justify,
        "start" => TextAlign::Start,
        "end" => TextAlign::End,
        _ => {
            return Err(ValueError::InvalidValue(format!(
                "invalid text-align: {}",
                ident
            )));
        }
    };
    Ok(CssValue::TextAlign(a))
}

pub(super) fn parse_text_transform(value: &[ComponentValue<'_>]) -> Result<CssValue, ValueError> {
    let ident = expect_single_ident(value)?;
    let t = match ident.to_ascii_lowercase().as_str() {
        "none" | "full-width" | "full-size-kana" => TextTransform::None,
        "uppercase" => TextTransform::Uppercase,
        "lowercase" => TextTransform::Lowercase,
        "capitalize" => TextTransform::Capitalize,
        _ => {
            return Err(ValueError::InvalidValue(format!(
                "invalid text-transform: {}",
                ident
            )));
        }
    };
    Ok(CssValue::TextTransform(t))
}

pub(super) fn parse_white_space(value: &[ComponentValue<'_>]) -> Result<CssValue, ValueError> {
    let ident = expect_single_ident(value)?;
    let w = match ident.to_ascii_lowercase().as_str() {
        "normal" => WhiteSpace::Normal,
        "nowrap" => WhiteSpace::Nowrap,
        "pre" => WhiteSpace::Pre,
        "pre-wrap" => WhiteSpace::PreWrap,
        "pre-line" => WhiteSpace::PreLine,
        "break-spaces" => WhiteSpace::BreakSpaces,
        _ => {
            return Err(ValueError::InvalidValue(format!(
                "invalid white-space: {}",
                ident
            )));
        }
    };
    Ok(CssValue::WhiteSpace(w))
}
