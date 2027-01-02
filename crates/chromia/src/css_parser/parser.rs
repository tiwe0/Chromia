use std::collections::HashMap;
use std::iter;

use crate::css_parser::MAX_NESTING;
use crate::css_parser::ast::*;
use crate::css_parser::error::ParseError;
use crate::css_parser::source::SourceLocation;
use crate::css_parser::token::{Token, TokenKind};
use crate::css_parser::tokenizer::Tokenizer;

/// CSS parser. Keeps the tokens of the rule or declaration that it reads: what
/// looks like a declaration can turn out to be a rule, and is read again then.
pub struct Parser<'a> {
    input: &'a str,
    tokenizer: Tokenizer<'a>,
    /// The tokens that are kept, among them always the one at `pos`.
    tokens: Vec<Token<'a>>,
    pos: usize,
    /// How many tokens were before those.
    forgotten: usize,
    /// How many brackets around the current token are open.
    nesting: usize,
    /// Where blocks that begin with `{` end, counted in all tokens.
    ends_of_blocks: HashMap<usize, usize>,
    errors: Vec<ParseError>,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        let mut tokenizer = Tokenizer::new(input);
        Self {
            input,
            tokens: vec![tokenizer.next_token()],
            tokenizer,
            pos: 0,
            forgotten: 0,
            nesting: 0,
            ends_of_blocks: HashMap::new(),
            errors: Vec::new(),
        }
    }

    /// The rules of a style sheet, each of which is read when it is asked for.
    pub(crate) fn rules(input: &'a str) -> impl Iterator<Item = Rule<'a>> {
        let mut parser = Self::new(input);
        iter::from_fn(move || parser.next_rule(true))
    }

    /// Parse a complete stylesheet (§5.3.3).
    pub fn parse_stylesheet(input: &'a str) -> (Stylesheet<'a>, Vec<ParseError>) {
        let mut parser = Self::new(input);
        let loc = parser.current_location();
        let rules = parser.consume_rule_list(true);
        let errors = parser.errors;
        (Stylesheet { rules, loc }, errors)
    }

    /// Parse a list of declarations (§5.3.5). For `style=""` attributes.
    pub fn parse_declaration_list(input: &'a str) -> (Vec<Declaration<'a>>, Vec<ParseError>) {
        let mut parser = Self::new(input);
        let (declarations, _rules) = parser.consume_block_contents();
        let errors = parser.errors;
        (declarations, errors)
    }

    // --- Token access ---

    fn current(&self) -> &Token<'a> {
        &self.tokens[self.pos]
    }

    fn current_kind(&self) -> &TokenKind<'a> {
        &self.current().kind
    }

    fn current_location(&self) -> SourceLocation {
        self.current().loc
    }

    /// Go on to the next token. Behind the last one, `Eof`, there is none.
    fn advance(&mut self) {
        if !self.is_eof() {
            self.pos += 1;
            self.token_at(self.pos);
        }
    }

    /// One of the tokens that are kept or are still to come.
    fn token_at(&mut self, place: usize) -> &TokenKind<'a> {
        while self.tokens.len() <= place {
            self.tokens.push(self.tokenizer.next_token());
        }
        &self.tokens[place].kind
    }

    /// Forget the tokens before the current one, where a rule or a declaration
    /// begins. Not while many are left behind it: to move those takes time.
    fn forget_passed(&mut self) {
        if self.pos > self.tokens.len() / 2 {
            self.tokens.drain(..self.pos);
            self.forgotten += self.pos;
            self.pos = 0;
        }
    }

    fn is_eof(&self) -> bool {
        matches!(self.current_kind(), TokenKind::Eof)
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.current_kind(), TokenKind::Whitespace) {
            self.advance();
        }
    }

    /// What is written between the token at `start` and the current one.
    fn text_since(&self, start: SourceLocation) -> &'a str {
        &self.input[start.offset..self.current_location().offset]
    }

    /// Pass the bracket that opens here, `read` what is inside of it, and pass
    /// the one that closes it. Too far down nothing is read.
    fn nested<T: Default>(&mut self, read: impl FnOnce(&mut Self, &TokenKind<'a>) -> T) -> T {
        let Some(closing) = closing_bracket(self.current_kind()) else {
            return T::default();
        };
        self.advance();
        let inside = if self.nesting < MAX_NESTING {
            self.nesting += 1;
            let inside = read(self, &closing);
            self.nesting -= 1;
            inside
        } else {
            self.skip_to(&closing);
            T::default()
        };
        if *self.current_kind() == closing {
            self.advance();
        }
        inside
    }

    /// Pass everything up to `closing`, the end of the bracket around it.
    fn skip_to(&mut self, closing: &TokenKind<'a>) {
        let mut open = Vec::new();
        while !self.is_eof() {
            if self.current_kind() == open.last().unwrap_or(closing) {
                if open.pop().is_none() {
                    return;
                }
            } else {
                open.extend(closing_bracket(self.current_kind()));
            }
            self.advance();
        }
    }

    /// Pass a component value without keeping it.
    fn skip_component_value(&mut self) {
        let closing = closing_bracket(self.current_kind());
        self.advance();
        if let Some(closing) = closing {
            self.skip_to(&closing);
            self.advance();
        }
    }

    /// Whether the block that begins here is the last thing in a declaration.
    fn ends_with_block(&mut self) -> bool {
        let mut behind = self.end_of_block() + 1;
        while self.token_at(behind).is_whitespace() {
            behind += 1;
        }
        matches!(
            self.token_at(behind),
            TokenKind::Semicolon | TokenKind::CloseCurly | TokenKind::Eof
        )
    }

    /// The place of the `}` that closes the block that begins here, or of the end
    /// of the input. Notes where the blocks in it end as well: to look for the end
    /// of each anew would take long if they lie in each other.
    fn end_of_block(&mut self) -> usize {
        if let Some(end) = self.ends_of_blocks.get(&(self.forgotten + self.pos)) {
            return end - self.forgotten;
        }
        let mut open = Vec::new();
        let mut place = self.pos;
        loop {
            let kind = *self.token_at(place);
            let place_in_all = self.forgotten + place;
            if let Some(closing) = closing_bracket(&kind) {
                open.push((place_in_all, closing));
            } else if kind == TokenKind::Eof {
                let unclosed = open.drain(..).map(|(start, _)| (start, place_in_all));
                self.ends_of_blocks.extend(unclosed);
            } else if let Some((start, _)) = open.pop_if(|(_, closing)| *closing == kind) {
                self.ends_of_blocks.insert(start, place_in_all);
            }
            if open.is_empty() {
                return place;
            }
            place += 1;
        }
    }

    // --- Parsing algorithms (§5.4) ---

    /// Consume a list of rules (§5.4.1).
    fn consume_rule_list(&mut self, top_level: bool) -> Vec<Rule<'a>> {
        iter::from_fn(|| self.next_rule(top_level)).collect()
    }

    /// Consume the next rule of such a list, if there is one.
    fn next_rule(&mut self, top_level: bool) -> Option<Rule<'a>> {
        loop {
            self.skip_whitespace();
            self.forget_passed();
            let rule = match self.current_kind() {
                TokenKind::Eof => return None,
                TokenKind::CloseCurly if !top_level => return None,
                TokenKind::AtKeyword(_) => self.consume_at_rule(!top_level).map(Rule::At),
                TokenKind::Cdo | TokenKind::Cdc if top_level => {
                    self.advance();
                    None
                }
                _ => {
                    let around = if top_level {
                        Around::Sheet
                    } else {
                        Around::Rules
                    };
                    self.consume_qualified_rule(around).map(Rule::Qualified)
                }
            };
            if rule.is_some() {
                return rule;
            }
        }
    }

    /// Consume an at-rule (§5.4.2), which ends with the block around it if it is
    /// `in_block`.
    fn consume_at_rule(&mut self, in_block: bool) -> Option<AtRule<'a>> {
        let loc = self.current_location();
        let name = match self.current_kind() {
            TokenKind::AtKeyword(n) => *n,
            _ => return None,
        };
        self.advance();

        let start = self.current_location();
        let mut prelude = Vec::new();
        loop {
            match self.current_kind() {
                TokenKind::Semicolon | TokenKind::Eof | TokenKind::OpenCurly => break,
                TokenKind::CloseCurly if in_block => break,
                _ => prelude.push(self.consume_component_value()),
            }
        }
        let text = self.text_since(start);
        let block = match self.current_kind() {
            TokenKind::OpenCurly => {
                Some(self.nested(|parser, _| parser.consume_at_rule_block(name)))
            }
            TokenKind::Semicolon => {
                self.advance();
                None
            }
            _ => None,
        };
        Some(AtRule {
            name,
            text,
            prelude,
            block,
            loc,
        })
    }

    /// Determine block type for an at-rule and consume accordingly.
    fn consume_at_rule_block(&mut self, name: &str) -> Block<'a> {
        // At-rules that contain rules (not declarations)
        let is_rule_list = matches!(
            name.to_ascii_lowercase().as_str(),
            "media" | "supports" | "layer" | "container" | "scope" | "document" | "keyframes"
        );

        if is_rule_list {
            Block::RuleList(self.consume_rule_list(false))
        } else {
            let (declarations, rules) = self.consume_block_contents();
            Block::DeclarationBlock {
                declarations,
                rules,
            }
        }
    }

    /// Consume a qualified rule (§5.4.3). What turns out to be none ends with the
    /// block around it, and among declarations also at the next `;`.
    fn consume_qualified_rule(&mut self, around: Around) -> Option<QualifiedRule<'a>> {
        let loc = self.current_location();
        let start = self.pos;

        loop {
            match self.current_kind() {
                TokenKind::Eof => {
                    self.errors.push(ParseError::UnexpectedEof {
                        loc: self.current_location(),
                    });
                    return None;
                }
                TokenKind::CloseCurly if around != Around::Sheet => return None,
                TokenKind::Semicolon if around == Around::Declarations => return None,
                TokenKind::OpenCurly => {
                    let text = self.text_since(loc);
                    let prelude = self.tokens[start..self.pos].to_vec();
                    let (declarations, rules) =
                        self.nested(|parser, _| parser.consume_block_contents());
                    return Some(QualifiedRule {
                        text,
                        prelude,
                        declarations,
                        rules,
                        loc,
                    });
                }
                _ => self.skip_component_value(),
            }
        }
    }

    /// Consume block contents: interleaved declarations and nested rules (CSS Nesting §5.4.4).
    ///
    /// This is the nesting-aware algorithm. Inside a `{ ... }`, we must
    /// distinguish declarations (`property: value;`) from nested rules
    /// (`selector { ... }`).
    fn consume_block_contents(&mut self) -> (Vec<Declaration<'a>>, Vec<Rule<'a>>) {
        let mut declarations = Vec::new();
        let mut rules = Vec::new();

        loop {
            self.skip_whitespace();
            self.forget_passed();
            match self.current_kind() {
                TokenKind::Eof | TokenKind::CloseCurly => {
                    return (declarations, rules);
                }
                TokenKind::Semicolon => {
                    self.advance();
                }
                TokenKind::AtKeyword(_) => {
                    if let Some(at_rule) = self.consume_at_rule(true) {
                        rules.push(Rule::At(at_rule));
                    }
                }
                // Ident might be a declaration or a type selector
                TokenKind::Ident(_) => {
                    // Try to parse as declaration first (save position for backtrack)
                    let saved_pos = self.pos;
                    if let Some(decl) = self.try_consume_declaration() {
                        declarations.push(decl);
                    } else {
                        // Backtrack and parse as nested qualified rule
                        self.pos = saved_pos;
                        if let Some(rule) = self.consume_qualified_rule(Around::Declarations) {
                            rules.push(Rule::Qualified(rule));
                        }
                    }
                }
                // `&` nesting selector or other selector-starting tokens → nested rule
                _ => {
                    if let Some(rule) = self.consume_qualified_rule(Around::Declarations) {
                        rules.push(Rule::Qualified(rule));
                    }
                }
            }
        }
    }

    /// Try to consume a declaration. Returns None if this doesn't look like one.
    fn try_consume_declaration(&mut self) -> Option<Declaration<'a>> {
        let loc = self.current_location();

        // Must start with ident
        let name = match self.current_kind() {
            TokenKind::Ident(n) => *n,
            _ => return None,
        };
        self.advance();

        self.skip_whitespace();

        // Must be followed by `:`
        if !matches!(self.current_kind(), TokenKind::Colon) {
            return None;
        }
        self.advance(); // :

        self.skip_whitespace();

        // Consume value tokens until `;`, `}`, or EOF
        let mut value = Vec::new();
        let is_custom = name.starts_with("--");
        while !matches!(
            self.current_kind(),
            TokenKind::Semicolon | TokenKind::CloseCurly | TokenKind::Eof
        ) {
            // With a block beside something else this is no value, but a rule such
            // as `a:hover {…}`.
            if *self.current_kind() == TokenKind::OpenCurly
                && !is_custom
                && !(value.is_empty() && self.ends_with_block())
            {
                return None;
            }
            value.push(self.consume_component_value());
        }
        let text = self.text_since(loc);
        if *self.current_kind() == TokenKind::Semicolon {
            self.advance();
        }

        // Check for !important at the end of value
        let important = check_and_strip_important(&mut value);

        Some(Declaration {
            text,
            name,
            value,
            important,
            loc,
        })
    }

    /// Consume a component value (§5.4.6).
    fn consume_component_value(&mut self) -> ComponentValue<'a> {
        match self.current_kind() {
            TokenKind::OpenCurly | TokenKind::OpenSquare | TokenKind::OpenParen => {
                ComponentValue::SimpleBlock(self.consume_simple_block())
            }
            TokenKind::Function(_) => ComponentValue::Function(self.consume_function()),
            _ => {
                let token = *self.current();
                self.advance();
                ComponentValue::Token(token)
            }
        }
    }

    /// Consume a simple block (§5.4.7).
    fn consume_simple_block(&mut self) -> SimpleBlock<'a> {
        let loc = self.current_location();
        let opening = match self.current_kind() {
            TokenKind::OpenCurly => '{',
            TokenKind::OpenSquare => '[',
            TokenKind::OpenParen => '(',
            _ => unreachable!(),
        };
        SimpleBlock {
            token: opening,
            value: self.nested(Self::consume_values_until),
            loc,
        }
    }

    /// Consume values up to the token that closes them.
    fn consume_values_until(&mut self, closing: &TokenKind<'a>) -> Vec<ComponentValue<'a>> {
        let mut value = Vec::new();
        while !self.is_eof() && self.current_kind() != closing {
            value.push(self.consume_component_value());
        }
        value
    }

    /// Consume a function (§5.4.8).
    fn consume_function(&mut self) -> CssFunction<'a> {
        let loc = self.current_location();
        let name = match self.current_kind() {
            TokenKind::Function(n) => *n,
            _ => unreachable!(),
        };
        CssFunction {
            name,
            arguments: self.nested(Self::consume_values_until),
            loc,
        }
    }
}

/// What a qualified rule stands in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Around {
    /// The style sheet, where a `}` too many belongs to the next selector.
    Sheet,
    /// A block of rules, such as that of `@media`.
    Rules,
    /// A block of declarations.
    Declarations,
}

/// The bracket that closes `opening`, if that opens one.
fn closing_bracket<'a>(opening: &TokenKind<'_>) -> Option<TokenKind<'a>> {
    Some(match opening {
        TokenKind::OpenCurly => TokenKind::CloseCurly,
        TokenKind::OpenSquare => TokenKind::CloseSquare,
        // The token of a function has its bracket in it.
        TokenKind::OpenParen | TokenKind::Function(_) => TokenKind::CloseParen,
        _ => return None,
    })
}

/// Check if the last tokens in a value are `!` `important` and strip them.
fn check_and_strip_important(value: &mut Vec<ComponentValue<'_>>) -> bool {
    // Walk backwards past whitespace
    let mut i = value.len();
    while i > 0 {
        i -= 1;
        match &value[i] {
            ComponentValue::Token(Token {
                kind: TokenKind::Whitespace,
                ..
            }) => continue,
            ComponentValue::Token(Token {
                kind: TokenKind::Ident(name),
                ..
            }) if name.eq_ignore_ascii_case("important") => {
                // Look for `!` before it (past whitespace)
                while i > 0 {
                    i -= 1;
                    match &value[i] {
                        ComponentValue::Token(Token {
                            kind: TokenKind::Whitespace,
                            ..
                        }) => continue,
                        ComponentValue::Token(Token {
                            kind: TokenKind::Delim('!'),
                            ..
                        }) => {
                            value.truncate(i);
                            // Trim trailing whitespace
                            while value
                                .last()
                                .map(|v| {
                                    matches!(
                                        v,
                                        ComponentValue::Token(Token {
                                            kind: TokenKind::Whitespace,
                                            ..
                                        })
                                    )
                                })
                                .unwrap_or(false)
                            {
                                value.pop();
                            }
                            return true;
                        }
                        _ => return false,
                    }
                }
                return false;
            }
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
