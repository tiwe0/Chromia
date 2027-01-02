//! The texts of selectors and conditions as CSSOM shows them.

use crate::css_parser::{TokenKind, Tokenizer, resolve_escapes};

/// `text` without comments, with one space for every white space, with none at
/// its ends, and with double quotes around strings.
pub(crate) fn plain(text: &str) -> String {
    let mut tokenizer = Tokenizer::new(text);
    let mut plain = String::with_capacity(text.len());
    let mut last = TokenKind::Whitespace;
    let mut end = 0;
    loop {
        let token = tokenizer.next_token();
        let start = token.loc.offset;
        let is_behind_comment = start > end;
        end = tokenizer.position();
        if token.kind == TokenKind::Eof {
            return plain;
        }
        if token.kind != TokenKind::Whitespace {
            if last == TokenKind::Whitespace && !plain.is_empty() {
                plain.push(' ');
            } else if is_behind_comment && would_join(&last, &token.kind) {
                plain.push_str("/**/");
            }
            match &token.kind {
                TokenKind::String(raw) => push_string(&mut plain, &resolve_escapes(raw)),
                _ => plain.push_str(&text[start..end]),
            }
        }
        last = token.kind;
    }
}

/// `text` from its first token on, with one space for every white space. This is
/// how the condition of `@supports` is shown.
pub(crate) fn condition(text: &str) -> String {
    let mut tokenizer = Tokenizer::new(text);
    let start = loop {
        let token = tokenizer.next_token();
        if token.kind != TokenKind::Whitespace {
            break token.loc.offset;
        }
    };
    let parts: Vec<&str> = text[start..].split_ascii_whitespace().collect();
    parts.join(" ")
}

/// Whether two tokens would become others without a comment between them, as
/// CSS Syntax lists them under "Serialization".
fn would_join(first: &TokenKind<'_>, second: &TokenKind<'_>) -> bool {
    use TokenKind::*;
    let is_number = matches!(second, Number { .. } | Percentage { .. } | Dimension { .. });
    let is_word = matches!(second, Ident(_) | Function(_) | Url(_) | BadUrl);
    match first {
        Ident(_) | AtKeyword(_) | Hash { .. } | Dimension { .. } | Delim('#' | '-') => {
            is_word
                || is_number
                || matches!(second, Delim('-') | Cdc)
                || matches!((first, second), (Ident(_), OpenParen))
        }
        Number { .. } => is_word || is_number || matches!(second, Delim('%')),
        Delim('@') => is_word || matches!(second, Delim('-')),
        Delim('.' | '+') => is_number,
        Delim('/') => matches!(second, Delim('*')),
        _ => false,
    }
}

/// Put `value` at the end of `text`, in quotes.
fn push_string(text: &mut String, value: &str) {
    text.push('"');
    for character in value.chars() {
        match character {
            '"' | '\\' => text.extend(['\\', character]),
            _ if character.is_ascii_control() => {
                text.push_str(&format!("\\{:x} ", u32::from(character)));
            }
            _ => text.push(character),
        }
    }
    text.push('"');
}

#[cfg(test)]
mod tests {
    use super::plain;

    #[test]
    fn leaves_everything_but_comments_and_white_space() {
        for (text, expected) in [
            ("a", "a"),
            (" a ,\n\tb > c ", "a , b > c"),
            ("li:nth-child( 2n+1 )", "li:nth-child( 2n+1 )"),
            (":nth-child(-n+3)", ":nth-child(-n+3)"),
            (".md\\:flex", ".md\\:flex"),
            (".ends-with-a-space\\ ", ".ends-with-a-space\\ "),
            ("/* x */ a /* y */", "a"),
            ("/* x */a/* y */", "a"),
            ("a /* x */ b", "a b"),
            ("a/* x */ b", "a b"),
            (".a/* x */.b/* y */:hover", ".a.b:hover"),
            ("a/* x *//* y */b", "a/**/b"),
            ("a\r\nb", "a b"),
            ("\u{FEFF}a", "a"),
            ("", ""),
            ("/* x */", ""),
        ] {
            assert_eq!(plain(text), expected, "{text}");
        }
    }

    #[test]
    fn strings_are_in_double_quotes() {
        for (text, expected) in [
            ("[a='b']", r#"[a="b"]"#),
            (r#"[a='x  "y"']"#, r#"[a="x  \"y\""]"#),
            (r#"[a="/* x */"]"#, r#"[a="/* x */"]"#),
            (r"[a='\41\'\\']", r#"[a="A'\\"]"#),
            (r"[a='\a b']", r#"[a="\a b"]"#),
        ] {
            assert_eq!(plain(text), expected, "{text}");
        }
    }
}
