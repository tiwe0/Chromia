//! Puts text on lines the way a browser does: white space collapses, blocks
//! start on lines of their own, and spaces at the edges of a line vanish.

use crate::css_values::types::display::{TextTransform, WhiteSpace};

/// Text on lines, being written from left to right.
#[derive(Default)]
pub(crate) struct Lines {
    out: String,
    /// Line breaks that are due before the next text: the most that any block
    /// between here and there asks for. Ignored at both ends of the text.
    breaks: usize,
    /// A collapsed space, written only if the line goes on.
    space: bool,
    /// Whether the line has content, so that a space after it counts.
    line_started: bool,
}

impl Lines {
    /// Start a block, or end one: what follows goes to a new line, `breaks - 1`
    /// blank lines further down.
    pub(crate) fn block_edge(&mut self, breaks: usize) {
        self.breaks = self.breaks.max(breaks);
        self.end_line();
    }

    /// End the line without a line break of its own, as at the edges of a
    /// table cell or of a box within a line.
    pub(crate) fn end_line(&mut self) {
        self.space = false;
        self.line_started = false;
    }

    /// Pass a box within the line that has no text, such as an image.
    pub(crate) fn pass_box(&mut self) {
        if self.space {
            self.push(' ');
            self.space = false;
        }
        self.line_started = true;
    }

    /// `<br>`, or a line break in preformatted text.
    pub(crate) fn line_break(&mut self) {
        self.end_line();
        self.push('\n');
    }

    /// A separator between two boxes, such as the tab between table cells.
    pub(crate) fn separate(&mut self, separator: char) {
        self.end_line();
        self.push(separator);
    }

    /// The text of one node.
    pub(crate) fn text(&mut self, text: &str, white_space: WhiteSpace, transform: TextTransform) {
        let (keep_spaces, keep_breaks) = match white_space {
            WhiteSpace::Normal | WhiteSpace::Nowrap => {
                if transform == TextTransform::None {
                    return self.plain_text(text);
                }
                (false, false)
            }
            WhiteSpace::PreLine => (false, true),
            WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::BreakSpaces => (true, true),
        };
        let mut rest = text.chars().peekable();
        while let Some(c) = rest.next() {
            match c {
                '\r' if keep_breaks && rest.peek() == Some(&'\n') => {}
                '\n' if keep_spaces => {
                    self.pass_box();
                    self.line_break();
                }
                '\n' if keep_breaks => self.line_break(),
                ' ' | '\t' | '\n' | '\r' if !keep_spaces => {
                    self.space |= self.line_started;
                }
                _ => self.letter(c, transform),
            }
        }
    }

    /// Text as most of it is: white space collapses, letters stay. Words with
    /// single spaces between them are written in one go.
    fn plain_text(&mut self, text: &str) {
        let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r');
        let mut rest = text;
        loop {
            let words = rest.trim_start_matches(is_space);
            self.space |= words.len() < rest.len() && self.line_started;
            if words.is_empty() {
                return;
            }
            let bytes = words.as_bytes();
            let line = memchr::memchr3(b'\t', b'\n', b'\r', bytes).unwrap_or(bytes.len());
            let end = memchr::memmem::find(&bytes[..line], b"  ").unwrap_or(line);
            let run = words[..end].trim_end_matches(' ');
            self.pass_box();
            self.start_line();
            self.out.push_str(run);
            rest = &words[run.len()..];
        }
    }

    fn letter(&mut self, c: char, transform: TextTransform) {
        self.pass_box();
        match transform {
            TextTransform::None => self.push(c),
            TextTransform::Uppercase => c.to_uppercase().for_each(|c| self.push(c)),
            TextTransform::Lowercase => c.to_lowercase().for_each(|c| self.push(c)),
            TextTransform::Capitalize => {
                let before = self.out.chars().next_back().filter(|_| self.breaks == 0);
                if before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '\'' | '’')) {
                    self.push(c);
                } else {
                    c.to_uppercase().for_each(|c| self.push(c));
                }
            }
        }
    }

    fn push(&mut self, c: char) {
        self.start_line();
        self.out.push(c);
    }

    /// Write the line breaks that are due.
    fn start_line(&mut self) {
        if self.breaks > 0 {
            if !self.out.is_empty() {
                self.out.extend(std::iter::repeat_n('\n', self.breaks));
            }
            self.breaks = 0;
        }
    }

    pub(crate) fn finish(self) -> String {
        self.out
    }
}
