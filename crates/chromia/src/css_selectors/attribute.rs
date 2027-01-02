//! The values of attributes in selectors.

use super::ast::{AttributeOperator, AttributeValue, CaseSensitivity};
use crate::layout::fast_hash::split_ascii_whitespace;

/// Whether HTML compares the values of the attribute `name` without case, see
/// <https://html.spec.whatwg.org/multipage/semantics-other.html#case-sensitivity-of-selectors>.
pub(super) fn has_no_case(name: &str) -> bool {
    const NAMES: [&str; 46] = [
        "accept",
        "accept-charset",
        "align",
        "alink",
        "axis",
        "bgcolor",
        "charset",
        "checked",
        "clear",
        "codetype",
        "color",
        "compact",
        "declare",
        "defer",
        "dir",
        "direction",
        "disabled",
        "enctype",
        "face",
        "frame",
        "hreflang",
        "http-equiv",
        "lang",
        "language",
        "link",
        "media",
        "method",
        "multiple",
        "nohref",
        "noresize",
        "noshade",
        "nowrap",
        "readonly",
        "rel",
        "rev",
        "rules",
        "scope",
        "scrolling",
        "selected",
        "shape",
        "target",
        "text",
        "type",
        "valign",
        "valuetype",
        "vlink",
    ];
    NAMES.iter().any(|known| known.eq_ignore_ascii_case(name))
}

impl AttributeValue {
    /// Whether `own` is a value as this selector wants it, for an element that
    /// lies in an HTML document if `in_html`.
    pub(super) fn fits(&self, own: &str, in_html: bool) -> bool {
        let has_case = match self.case_sensitivity {
            CaseSensitivity::CaseSensitive => true,
            CaseSensitivity::CaseInsensitive => false,
            CaseSensitivity::CaseInsensitiveInHtml => !in_html,
        };
        let text = &self.text[..];
        let is_equal = |own: &str| match has_case {
            true => own == text,
            false => own.eq_ignore_ascii_case(text),
        };
        // Parts of a value without letters are in no value.
        let has_part = |start: Option<usize>, end: usize| {
            !text.is_empty()
                && start
                    .and_then(|start| own.get(start..end))
                    .is_some_and(is_equal)
        };
        match self.operator {
            AttributeOperator::Exact => is_equal(own),
            AttributeOperator::Includes => split_ascii_whitespace(own).any(is_equal),
            AttributeOperator::DashMatch => {
                is_equal(own)
                    || own.as_bytes().get(text.len()) == Some(&b'-')
                        && own.get(..text.len()).is_some_and(is_equal)
            }
            AttributeOperator::Prefix => has_part(Some(0), text.len()),
            AttributeOperator::Suffix => has_part(own.len().checked_sub(text.len()), own.len()),
            AttributeOperator::Substring if text.is_empty() => false,
            AttributeOperator::Substring if has_case => own.contains(text),
            AttributeOperator::Substring => own
                .to_ascii_lowercase()
                .contains(&text.to_ascii_lowercase()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fits(operator: AttributeOperator, text: &str, own: &str) -> [bool; 2] {
        [
            CaseSensitivity::CaseSensitive,
            CaseSensitivity::CaseInsensitive,
        ]
        .map(|case| {
            let value = AttributeValue {
                operator,
                text: text.into(),
                case_sensitivity: case,
            };
            value.fits(own, true)
        })
    }

    #[test]
    fn values_with_and_without_case() {
        use AttributeOperator::*;
        for operator in [Exact, Includes, DashMatch, Prefix, Suffix, Substring] {
            assert_eq!(fits(operator, "en", "en"), [true, true], "{operator:?}");
            assert_eq!(fits(operator, "en", "EN"), [false, true], "{operator:?}");
            assert_eq!(fits(operator, "en", "é"), [false, false], "{operator:?}");
        }
        assert_eq!(fits(Includes, "b", "a B\tc"), [false, true]);
        assert_eq!(fits(Includes, "b", "a\u{a0}b"), [false, false]);
        assert_eq!(fits(DashMatch, "en", "en-GB"), [true, true]);
        assert_eq!(fits(DashMatch, "en", "eng"), [false, false]);
        assert_eq!(fits(Prefix, "e", "en"), [true, true]);
        assert_eq!(fits(Suffix, "N", "en"), [false, true]);
        assert_eq!(fits(Substring, "É", "été"), [false, false]);
        assert_eq!(fits(Substring, "té", "été"), [true, true]);
    }

    #[test]
    fn nothing_contains_an_empty_part() {
        use AttributeOperator::*;
        for operator in [Includes, Prefix, Suffix, Substring] {
            assert_eq!(fits(operator, "", "a"), [false, false], "{operator:?}");
            assert_eq!(fits(operator, "", ""), [false, false], "{operator:?}");
        }
        assert_eq!(fits(Exact, "", ""), [true, true]);
        assert_eq!(fits(DashMatch, "", "-a"), [true, true]);
        assert_eq!(fits(DashMatch, "", "a"), [false, false]);
    }

    #[test]
    fn letters_of_several_bytes_are_not_cut() {
        use AttributeOperator::*;
        for operator in [DashMatch, Prefix, Suffix, Substring] {
            assert_eq!(fits(operator, "a", "é"), [false, false], "{operator:?}");
        }
    }
}
