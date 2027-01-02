/// Source position in the CSS input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceLocation {
    pub offset: usize,
    pub line: u32,
    pub column: u32,
}

impl Default for SourceLocation {
    fn default() -> Self {
        Self {
            offset: 0,
            line: 1,
            column: 1,
        }
    }
}

/// Zero-copy input reader with CR/LF normalization and source location tracking.
///
/// Per CSS Syntax §3.3: Replace CR, FF with LF; replace NULL with U+FFFD.
/// We do this on-the-fly during consumption, not by modifying the input.
pub struct SourceInput<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    column: u32,
}

impl<'a> SourceInput<'a> {
    pub fn new(input: &'a str) -> Self {
        let bytes = input.as_bytes();
        let mut pos = 0;

        // Skip BOM (U+FEFF = 0xEF 0xBB 0xBF in UTF-8)
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            pos = 3;
        }

        Self {
            input,
            bytes,
            pos,
            line: 1,
            column: 1,
        }
    }

    pub fn location(&self) -> SourceLocation {
        SourceLocation {
            offset: self.pos,
            line: self.line,
            column: self.column,
        }
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// Peek at the current code point without consuming.
    /// Returns normalized character (CR→LF, NULL→U+FFFD).
    #[inline]
    pub fn current_char(&self) -> Option<char> {
        self.char_at(self.pos).map(normalize)
    }

    /// Peek ahead by `n` code points (0 = current).
    pub fn peek_char(&self, n: usize) -> Option<char> {
        let mut pos = self.pos;
        for _ in 0..n {
            pos = self.behind(pos, self.char_at(pos)?);
        }
        self.char_at(pos).map(normalize)
    }

    /// Consume and return the current code point, advancing position.
    #[inline]
    pub fn next_char(&mut self) -> Option<char> {
        let written = self.char_at(self.pos)?;
        self.pos = self.behind(self.pos, written);
        let ch = normalize(written);
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    /// Pass the characters in front that can stand in a name as they are.
    pub(crate) fn skip_name(&mut self) {
        for byte in &self.bytes[self.pos..] {
            match byte {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'\0' | 0xC0.. => {
                    self.column += 1;
                }
                // Inside of a character.
                0x80..0xC0 => {}
                _ => return,
            }
            self.pos += 1;
        }
    }

    /// Reconsume: back up one code point. Only valid after next_char().
    /// Note: this is approximate for multi-byte chars but sufficient for CSS.
    pub fn reconsume(&mut self) {
        if self.pos > 0 {
            // Walk backwards to find start of previous char
            let mut back = self.pos - 1;
            while back > 0 && !self.input.is_char_boundary(back) {
                back -= 1;
            }
            self.pos = back;
            // Column tracking becomes approximate after reconsume, but
            // source locations on tokens are captured before consumption.
            if self.column > 1 {
                self.column -= 1;
            }
        }
    }

    /// Get a slice of the original input.
    pub fn slice(&self, start: usize, end: usize) -> &'a str {
        &self.input[start..end]
    }

    /// Get a slice from `start` to current position.
    pub fn slice_from(&self, start: usize) -> &'a str {
        &self.input[start..self.pos]
    }

    /// Check if the next bytes match a pattern (case-insensitive for CSS).
    pub fn starts_with_ignore_case(&self, pattern: &str) -> bool {
        let remaining = &self.bytes[self.pos..];
        if remaining.len() < pattern.len() {
            return false;
        }
        remaining[..pattern.len()]
            .iter()
            .zip(pattern.bytes())
            .all(|(&a, b)| a.eq_ignore_ascii_case(&b))
    }

    /// The character at `pos` as it is written.
    #[inline]
    fn char_at(&self, pos: usize) -> Option<char> {
        let first = *self.bytes.get(pos)?;
        if first.is_ascii() {
            Some(char::from(first))
        } else {
            self.input[pos..].chars().next()
        }
    }

    /// Where the input goes on behind `written`, which is at `pos`. A CR takes
    /// the LF behind it along.
    #[inline]
    fn behind(&self, pos: usize, written: char) -> usize {
        let next = pos + written.len_utf8();
        let is_pair = written == '\r' && self.bytes.get(next) == Some(&b'\n');
        next + usize::from(is_pair)
    }
}

#[inline]
fn normalize(ch: char) -> char {
    match ch {
        '\0' => '\u{FFFD}',
        '\r' | '\x0C' => '\n',
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bom_is_skipped() {
        let input = "\u{FEFF}hello";
        let mut src = SourceInput::new(input);
        assert_eq!(src.next_char(), Some('h'));
    }

    #[test]
    fn cr_normalized_to_lf() {
        let input = "a\rb";
        let mut src = SourceInput::new(input);
        assert_eq!(src.next_char(), Some('a'));
        assert_eq!(src.next_char(), Some('\n'));
        assert_eq!(src.next_char(), Some('b'));
    }

    #[test]
    fn crlf_normalized_to_single_lf() {
        let input = "a\r\nb";
        let mut src = SourceInput::new(input);
        assert_eq!(src.next_char(), Some('a'));
        assert_eq!(src.next_char(), Some('\n'));
        assert_eq!(src.next_char(), Some('b'));
    }

    #[test]
    fn null_replaced_with_replacement() {
        let input = "a\0b";
        let mut src = SourceInput::new(input);
        assert_eq!(src.next_char(), Some('a'));
        assert_eq!(src.next_char(), Some('\u{FFFD}'));
        assert_eq!(src.next_char(), Some('b'));
    }

    #[test]
    fn form_feed_normalized_to_lf() {
        let input = "a\x0Cb";
        let mut src = SourceInput::new(input);
        assert_eq!(src.next_char(), Some('a'));
        assert_eq!(src.next_char(), Some('\n'));
        assert_eq!(src.next_char(), Some('b'));
    }

    /// What is looked at is what will be read.
    #[test]
    fn ends_of_lines_are_lf_before_they_are_read() {
        for end in ["\n", "\r", "\r\n", "\x0C"] {
            let input = format!("{end}b");
            let mut src = SourceInput::new(&input);
            assert_eq!(src.current_char(), Some('\n'), "{end:?}");
            assert_eq!(src.peek_char(1), Some('b'), "{end:?}");
            assert_eq!(src.next_char(), Some('\n'), "{end:?}");
            assert_eq!(src.current_char(), Some('b'), "{end:?}");
        }
    }

    #[test]
    fn a_name_is_passed_at_once() {
        let mut src = SourceInput::new("größe_1-\0名 x");
        src.skip_name();
        assert_eq!(src.slice_from(0), "größe_1-\0名");
        assert_eq!(src.location().column, 11);
        src.skip_name();
        assert_eq!(src.current_char(), Some(' '));
    }

    #[test]
    fn location_tracking() {
        let input = "ab\ncd";
        let mut src = SourceInput::new(input);
        assert_eq!(
            src.location(),
            SourceLocation {
                offset: 0,
                line: 1,
                column: 1
            }
        );
        src.next_char(); // a
        assert_eq!(
            src.location(),
            SourceLocation {
                offset: 1,
                line: 1,
                column: 2
            }
        );
        src.next_char(); // b
        assert_eq!(
            src.location(),
            SourceLocation {
                offset: 2,
                line: 1,
                column: 3
            }
        );
        src.next_char(); // \n
        assert_eq!(
            src.location(),
            SourceLocation {
                offset: 3,
                line: 2,
                column: 1
            }
        );
        src.next_char(); // c
        assert_eq!(
            src.location(),
            SourceLocation {
                offset: 4,
                line: 2,
                column: 2
            }
        );
    }

    #[test]
    fn peek_ahead() {
        let input = "abc";
        let src = SourceInput::new(input);
        assert_eq!(src.current_char(), Some('a'));
        assert_eq!(src.peek_char(0), Some('a'));
        assert_eq!(src.peek_char(1), Some('b'));
        assert_eq!(src.peek_char(2), Some('c'));
        assert_eq!(src.peek_char(3), None);
    }

    #[test]
    fn eof() {
        let input = "";
        let mut src = SourceInput::new(input);
        assert!(src.is_eof());
        assert_eq!(src.next_char(), None);
    }
}
