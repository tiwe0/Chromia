//! Expressions like `2n + 1`, which the standard calls An+B.

use super::ast::NthExpr;
use crate::css_parser::{Token, TokenKind};

/// Takes an expression like `2n + 1`, `-n+3`, `odd` or `5` from the front of
/// `tokens`, with the space behind its `n`.
pub(super) fn take(tokens: &mut &[Token]) -> Option<NthExpr> {
    let first = next(tokens)?;
    let (a, rest) = match *first {
        TokenKind::Number {
            int_value: Some(b), ..
        } => return Some(NthExpr { a: 0, b: clamp(b) }),
        TokenKind::Ident(name) if name.eq_ignore_ascii_case("odd") => {
            return Some(NthExpr { a: 2, b: 1 });
        }
        TokenKind::Ident(name) if name.eq_ignore_ascii_case("even") => {
            return Some(NthExpr { a: 2, b: 0 });
        }
        TokenKind::Delim('+') => match *next(tokens)? {
            TokenKind::Ident(rest) => (1, rest),
            _ => return None,
        },
        TokenKind::Dimension {
            int_value: Some(a),
            unit,
            ..
        } => (clamp(a), unit),
        TokenKind::Ident(name) => match name.strip_prefix('-') {
            Some(rest) => (-1, rest),
            None => (1, name),
        },
        _ => return None,
    };
    while let [Token { kind, .. }, rest @ ..] = *tokens
        && kind.is_whitespace()
    {
        *tokens = rest;
    }
    // Of `n-3` and `n- 3`, the sign and often the number belong to the name.
    let rest = rest.strip_prefix(['n', 'N'])?;
    let b = match rest {
        "" => second(tokens)?,
        "-" => -unsigned(tokens)?,
        _ => rest.strip_prefix('-').and_then(digits)?,
    };
    Some(NthExpr { a, b })
}

/// The number behind `2n`, which may be missing.
fn second(tokens: &mut &[Token]) -> Option<i32> {
    let sign = match tokens.first().map(|token| &token.kind) {
        Some(TokenKind::Number {
            int_value: Some(b),
            has_sign: true,
            ..
        }) => {
            *tokens = &tokens[1..];
            return Some(clamp(*b));
        }
        Some(TokenKind::Delim('+')) => 1,
        Some(TokenKind::Delim('-')) => -1,
        Some(TokenKind::Number { .. } | TokenKind::Delim(_)) => return None,
        _ => return Some(0),
    };
    *tokens = &tokens[1..];
    Some(sign * unsigned(tokens)?)
}

/// A number without a sign, and the space before it.
fn unsigned(tokens: &mut &[Token]) -> Option<i32> {
    loop {
        match *next(tokens)? {
            TokenKind::Whitespace => {}
            TokenKind::Number {
                int_value: Some(b),
                has_sign: false,
                ..
            } => return Some(clamp(b)),
            _ => return None,
        }
    }
}

/// The negative number whose digits are `text`.
fn digits(text: &str) -> Option<i32> {
    let is_number = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    is_number.then(|| {
        text.parse::<i64>()
            .map_or(-i32::MAX, |number| clamp(-number))
    })
}

fn clamp(number: i64) -> i32 {
    let largest = i64::from(i32::MAX);
    // `-i32::MIN` would not fit.
    number.clamp(-largest, largest) as i32
}

fn next<'t, 'a>(tokens: &mut &'t [Token<'a>]) -> Option<&'t TokenKind<'a>> {
    let (first, rest) = tokens.split_first()?;
    *tokens = rest;
    Some(&first.kind)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css_parser::Tokenizer;

    /// The expression that `text` is, if it is one from start to end.
    fn parse(text: &str) -> Option<(i32, i32)> {
        let tokens: Vec<Token> = Tokenizer::new(text).collect();
        let mut rest = &tokens[..];
        let nth = take(&mut rest)?;
        rest.is_empty().then_some((nth.a, nth.b))
    }

    #[test]
    fn keywords_and_numbers() {
        assert_eq!(parse("odd"), Some((2, 1)));
        assert_eq!(parse("EVEN"), Some((2, 0)));
        assert_eq!(parse("5"), Some((0, 5)));
        assert_eq!(parse("-5"), Some((0, -5)));
        assert_eq!(parse("1.5"), None);
    }

    #[test]
    fn steps() {
        for (text, nth) in [
            ("n", (1, 0)),
            ("+n", (1, 0)),
            ("-n", (-1, 0)),
            ("-3N", (-3, 0)),
            ("3n+1", (3, 1)),
            ("3n + 1", (3, 1)),
            ("3n +1", (3, 1)),
            ("-n+6", (-1, 6)),
            ("2n-1", (2, -1)),
            ("2n- 1", (2, -1)),
            ("2n - 1", (2, -1)),
            ("-n-1", (-1, -1)),
        ] {
            assert_eq!(parse(text), Some(nth), "{text}");
        }
    }

    #[test]
    fn mistakes() {
        for text in [
            "", "a", "2 n", "- n", "+ n", "2n 1", "2n + +1", "2n + -1", "2n+", "2n-", "2n+1.5",
            "2n-a", "1.5n", "2m", "2n *",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn numbers_without_end() {
        let many = "9".repeat(30);
        let largest = i32::MAX;
        assert_eq!(parse(&many), Some((0, largest)));
        assert_eq!(parse(&format!("-{many}")), Some((0, -largest)));
        assert_eq!(parse(&format!("{many}n")), Some((largest, 0)));
        assert_eq!(parse(&format!("n-{many}")), Some((1, -largest)));
        assert_eq!(parse(&format!("n - {many}")), Some((1, -largest)));
        for index in [1, largest] {
            assert!(!NthExpr { a: 0, b: -largest }.matches(index));
            assert!(NthExpr { a: 1, b: -largest }.matches(index));
            assert!(!NthExpr { a: -1, b: -largest }.matches(index));
        }
    }

    #[test]
    fn places_that_match() {
        let places = |a, b| -> Vec<i32> {
            let nth = NthExpr { a, b };
            (1..=7).filter(|&index| nth.matches(index)).collect()
        };
        assert_eq!(places(2, 1), [1, 3, 5, 7]);
        assert_eq!(places(0, 3), [3]);
        assert_eq!(places(-1, 3), [1, 2, 3]);
        assert_eq!(places(3, -1), [2, 5]);
        assert_eq!(places(-2, 5), [1, 3, 5]);
    }
}
