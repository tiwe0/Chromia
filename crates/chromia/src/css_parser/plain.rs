//! The text of selectors and conditions as CSSOM shows it.

use crate::css_parser::{TokenKind, Tokenizer};

/// `text` without comments, with one space for every white space, and with none
/// at its ends.
pub(crate) fn plain(text: &str) -> String {
    let mut tokenizer = Tokenizer::new(text);
    let mut plain = String::with_capacity(text.len());
    let mut end = 0;
    loop {
        let token = tokenizer.next_token();
        let start = token.loc.offset;
        // Without the comment between them, two tokens could become one.
        if start > end && !plain.is_empty() && !plain.ends_with(' ') {
            plain.push_str("/**/");
        }
        end = tokenizer.position();
        match token.kind {
            TokenKind::Eof => break,
            TokenKind::Whitespace if plain.is_empty() || plain.ends_with(' ') => {}
            TokenKind::Whitespace => {
                plain.truncate(plain.trim_end_matches("/**/").len());
                plain.push(' ');
            }
            _ => plain.push_str(&text[start..end]),
        }
    }
    plain.truncate(plain.trim_end_matches("/**/").trim_ascii_end().len());
    plain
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
            ("[a='x  \"y\"']", "[a='x  \"y\"']"),
            ("[a=\"/* x */\"]", "[a=\"/* x */\"]"),
            (".md\\:flex", ".md\\:flex"),
            ("/* x */ a /* y */", "a"),
            ("/* x */a/* y */", "a"),
            ("a /* x */ b", "a b"),
            ("a/* x */ b", "a b"),
            ("a/* x *//* y */b", "a/**/b"),
            ("a\r\nb", "a b"),
            ("\u{FEFF}a", "a"),
            ("", ""),
            ("/* x */", ""),
        ] {
            assert_eq!(plain(text), expected, "{text}");
        }
    }
}
