use super::*;

fn tokenize(input: &str) -> Vec<TokenKind<'_>> {
    Tokenizer::new(input).map(|t| t.kind).collect()
}

#[test]
fn simple_ident() {
    assert_eq!(tokenize("color"), vec![TokenKind::Ident("color")]);
}

#[test]
fn ident_with_dash() {
    assert_eq!(
        tokenize("--custom-prop"),
        vec![TokenKind::Ident("--custom-prop")]
    );
}

#[test]
fn function_token() {
    assert_eq!(
        tokenize("rgb("),
        vec![TokenKind::Function("rgb"), TokenKind::Eof][..1],
        // Actually the ( is consumed as part of Function
    );
    let tokens = tokenize("rgb(255)");
    assert_eq!(tokens[0], TokenKind::Function("rgb"));
    assert!(matches!(tokens[1], TokenKind::Number { value, .. } if value == 255.0));
    assert_eq!(tokens[2], TokenKind::CloseParen);
}

#[test]
fn at_keyword() {
    assert_eq!(tokenize("@media"), vec![TokenKind::AtKeyword("media")]);
    assert_eq!(tokenize("@layer"), vec![TokenKind::AtKeyword("layer")]);
}

#[test]
fn hash_id() {
    let tokens = tokenize("#foo");
    assert_eq!(
        tokens,
        vec![TokenKind::Hash {
            value: "foo",
            is_id: true
        }]
    );
}

#[test]
fn hash_unrestricted() {
    let tokens = tokenize("#123");
    assert_eq!(
        tokens,
        vec![TokenKind::Hash {
            value: "123",
            is_id: false
        }]
    );
}

#[test]
fn string_double_quotes() {
    assert_eq!(
        tokenize("\"hello world\""),
        vec![TokenKind::String("hello world")]
    );
}

#[test]
fn string_single_quotes() {
    assert_eq!(tokenize("'hello'"), vec![TokenKind::String("hello")]);
}

#[test]
fn bad_string_newline() {
    let tokens = tokenize("\"unterminated\n");
    assert_eq!(tokens[0], TokenKind::BadString);
}

#[test]
fn number_integer() {
    let tokens = tokenize("42");
    assert_eq!(
        tokens,
        vec![TokenKind::Number {
            value: 42.0,
            int_value: Some(42),
            has_sign: false,
        }]
    );
}

#[test]
#[allow(
    clippy::approx_constant,
    reason = "3.14 is the literal under test, not pi"
)]
fn number_float() {
    let tokens = tokenize("3.14");
    assert_eq!(
        tokens,
        vec![TokenKind::Number {
            value: 3.14,
            int_value: None,
            has_sign: false,
        }]
    );
}

#[test]
fn number_scientific() {
    let tokens = tokenize("1e10");
    assert!(matches!(
        &tokens[0],
        TokenKind::Number { value, int_value: None, .. } if (*value - 1e10).abs() < 1.0
    ));
}

#[test]
fn number_signed() {
    let tokens = tokenize("+5");
    assert_eq!(
        tokens,
        vec![TokenKind::Number {
            value: 5.0,
            int_value: Some(5),
            has_sign: true,
        }]
    );
}

#[test]
fn percentage() {
    let tokens = tokenize("50%");
    assert_eq!(
        tokens,
        vec![TokenKind::Percentage {
            value: 50.0,
            int_value: Some(50),
        }]
    );
}

#[test]
fn dimension() {
    let tokens = tokenize("10px");
    assert_eq!(
        tokens,
        vec![TokenKind::Dimension {
            value: 10.0,
            int_value: Some(10),
            unit: "px",
        }]
    );
}

#[test]
fn dimension_em() {
    let tokens = tokenize("2em");
    assert_eq!(
        tokens,
        vec![TokenKind::Dimension {
            value: 2.0,
            int_value: Some(2),
            unit: "em",
        }]
    );
}

#[test]
fn whitespace_collapsed() {
    let tokens = tokenize("  \t\n  ");
    assert_eq!(tokens, vec![TokenKind::Whitespace]);
}

#[test]
fn ends_of_lines_are_white_space() {
    for ends in ["\r\n\r\n", "\r\r", "\x0C\n", " \r\n\t"] {
        assert_eq!(tokenize(ends), [TokenKind::Whitespace], "{ends:?}");
    }
    for end in ["\n", "\r", "\r\n", "\x0C"] {
        let css = format!("a\\{end}b");
        let no_escape = [
            TokenKind::Ident("a"),
            TokenKind::Delim('\\'),
            TokenKind::Whitespace,
            TokenKind::Ident("b"),
        ];
        assert_eq!(tokenize(&css), no_escape, "{end:?}");
    }
}

#[test]
fn numbers_have_an_end() {
    let largest = f64::from(f32::MAX);
    let long = format!("1{}", "0".repeat(400));
    for (css, expected) in [
        ("1e999", largest),
        ("-1e999", -largest),
        (&long, largest),
        ("1e39", largest),
        ("3e38", 3e38),
        ("1e-999", 0.0),
    ] {
        let [TokenKind::Number { value, .. }] = tokenize(css)[..] else {
            panic!("one number: {css}");
        };
        assert_eq!(value, expected, "{css}");
    }
}

#[test]
fn delimiters() {
    assert_eq!(tokenize("*"), vec![TokenKind::Delim('*')]);
    assert_eq!(tokenize(">"), vec![TokenKind::Delim('>')]);
    assert_eq!(tokenize("~"), vec![TokenKind::Delim('~')]);
}

#[test]
fn punctuation() {
    assert_eq!(tokenize(":"), vec![TokenKind::Colon]);
    assert_eq!(tokenize(";"), vec![TokenKind::Semicolon]);
    assert_eq!(tokenize(","), vec![TokenKind::Comma]);
    assert_eq!(tokenize("{"), vec![TokenKind::OpenCurly]);
    assert_eq!(tokenize("}"), vec![TokenKind::CloseCurly]);
    assert_eq!(tokenize("["), vec![TokenKind::OpenSquare]);
    assert_eq!(tokenize("]"), vec![TokenKind::CloseSquare]);
    assert_eq!(tokenize("("), vec![TokenKind::OpenParen]);
    assert_eq!(tokenize(")"), vec![TokenKind::CloseParen]);
}

#[test]
fn cdo_cdc() {
    assert_eq!(tokenize("<!--"), vec![TokenKind::Cdo]);
    assert_eq!(tokenize("-->"), vec![TokenKind::Cdc]);
}

#[test]
fn url_token() {
    let tokens = tokenize("url(image.png)");
    assert_eq!(tokens, vec![TokenKind::Url("image.png")]);
}

#[test]
fn url_with_whitespace() {
    let tokens = tokenize("url(  image.png  )");
    assert_eq!(tokens, vec![TokenKind::Url("image.png")]);
}

#[test]
fn url_with_quotes_becomes_function() {
    let tokens = tokenize("url(\"image.png\")");
    assert_eq!(tokens[0], TokenKind::Function("url"));
    assert_eq!(tokens[1], TokenKind::String("image.png"));
    assert_eq!(tokens[2], TokenKind::CloseParen);
}

#[test]
fn comment_skipped() {
    let tokens = tokenize("a /* comment */ b");
    assert_eq!(
        tokens,
        vec![
            TokenKind::Ident("a"),
            TokenKind::Whitespace,
            TokenKind::Whitespace,
            TokenKind::Ident("b"),
        ]
    );
}

#[test]
fn full_rule() {
    let tokens = tokenize("h1 { color: red; }");
    assert_eq!(
        tokens,
        vec![
            TokenKind::Ident("h1"),
            TokenKind::Whitespace,
            TokenKind::OpenCurly,
            TokenKind::Whitespace,
            TokenKind::Ident("color"),
            TokenKind::Colon,
            TokenKind::Whitespace,
            TokenKind::Ident("red"),
            TokenKind::Semicolon,
            TokenKind::Whitespace,
            TokenKind::CloseCurly,
        ]
    );
}

#[test]
fn empty_input() {
    assert_eq!(tokenize(""), Vec::<TokenKind>::new());
}

#[test]
fn negative_dimension() {
    let tokens = tokenize("-10px");
    assert_eq!(
        tokens,
        vec![TokenKind::Dimension {
            value: -10.0,
            int_value: Some(-10),
            unit: "px",
        }]
    );
}
