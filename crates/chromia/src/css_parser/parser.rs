use std::collections::HashMap;

use crate::css_parser::MAX_NESTING;
use crate::css_parser::ast::*;
use crate::css_parser::error::ParseError;
use crate::css_parser::source::SourceLocation;
use crate::css_parser::token::{Token, TokenKind};
use crate::css_parser::tokenizer::Tokenizer;

/// CSS parser. Buffers all tokens for nesting disambiguation.
pub struct Parser<'a> {
    input: &'a str,
    tokens: Vec<Token<'a>>,
    pos: usize,
    /// How many brackets around the current token are open.
    nesting: usize,
    /// Where the blocks that begin with `{` end, once somebody has asked.
    ends_of_blocks: Option<HashMap<usize, usize>>,
    errors: Vec<ParseError>,
}

impl<'a> Parser<'a> {
    fn new(input: &'a str) -> Self {
        let tokens: Vec<Token<'a>> = {
            let mut tokenizer = Tokenizer::new(input);
            let mut tokens = Vec::new();
            loop {
                let token = tokenizer.next_token();
                let is_eof = token.kind == TokenKind::Eof;
                tokens.push(token);
                if is_eof {
                    break;
                }
            }
            tokens
        };

        Self {
            input,
            tokens,
            pos: 0,
            nesting: 0,
            ends_of_blocks: None,
            errors: Vec::new(),
        }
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
        &self.tokens[self.pos.min(self.tokens.len() - 1)]
    }

    fn current_kind(&self) -> &TokenKind<'a> {
        &self.current().kind
    }

    fn current_location(&self) -> SourceLocation {
        self.current().loc
    }

    fn advance(&mut self) -> &Token<'a> {
        let token = &self.tokens[self.pos.min(self.tokens.len() - 1)];
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        token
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

    /// Whether the block that begins here is the last thing in a declaration.
    /// To read each block for that would take long if they lie in each other.
    fn ends_with_block(&mut self) -> bool {
        let tokens = &self.tokens;
        let ends = self
            .ends_of_blocks
            .get_or_insert_with(|| ends_of_blocks(tokens));
        let end = ends.get(&self.pos).copied().unwrap_or(self.pos);
        let mut behind = tokens.iter().skip(end + 1).map(|token| &token.kind);
        let next = behind.find(|kind| !kind.is_whitespace());
        matches!(
            next,
            None | Some(TokenKind::Semicolon | TokenKind::CloseCurly | TokenKind::Eof)
        )
    }

    // --- Parsing algorithms (§5.4) ---

    /// Consume a list of rules (§5.4.1).
    fn consume_rule_list(&mut self, top_level: bool) -> Vec<Rule<'a>> {
        let mut rules = Vec::new();
        loop {
            self.skip_whitespace();
            match self.current_kind() {
                TokenKind::Eof => return rules,
                TokenKind::CloseCurly if !top_level => return rules,
                TokenKind::AtKeyword(_) => {
                    if let Some(rule) = self.consume_at_rule(!top_level) {
                        rules.push(Rule::At(rule));
                    }
                }
                TokenKind::Cdo | TokenKind::Cdc if top_level => {
                    self.advance();
                }
                _ => {
                    let around = if top_level {
                        Around::Sheet
                    } else {
                        Around::Rules
                    };
                    if let Some(rule) = self.consume_qualified_rule(around) {
                        rules.push(Rule::Qualified(rule));
                    }
                }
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
        while !matches!(
            self.current_kind(),
            TokenKind::Semicolon | TokenKind::Eof | TokenKind::OpenCurly
        ) && !(in_block && matches!(self.current_kind(), TokenKind::CloseCurly))
        {
            prelude.push(self.consume_component_value());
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
        let mut prelude = Vec::new();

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
                _ => {
                    prelude.push(self.consume_component_value());
                }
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
        loop {
            // With a block beside something else this is no value, but a rule such
            // as `a:hover {…}`.
            if *self.current_kind() == TokenKind::OpenCurly
                && !is_custom
                && !(value.is_empty() && self.ends_with_block())
            {
                return None;
            }
            match self.current_kind() {
                TokenKind::Semicolon => {
                    self.advance();
                    break;
                }
                TokenKind::CloseCurly | TokenKind::Eof => {
                    break;
                }
                _ => value.push(self.consume_component_value()),
            }
        }

        // Check for !important at the end of value
        let important = check_and_strip_important(&mut value);

        Some(Declaration {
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
                let token = self.advance().clone();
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

/// For each `{` in `tokens` the place of the `}` that closes it, or of the last
/// token if there is none.
fn ends_of_blocks(tokens: &[Token<'_>]) -> HashMap<usize, usize> {
    let mut ends = HashMap::new();
    let mut open = Vec::new();
    for (place, token) in tokens.iter().enumerate() {
        if let Some(closing) = closing_bracket(&token.kind) {
            open.push((place, closing));
        } else if let Some((start, _)) = open.pop_if(|(_, closing)| *closing == token.kind) {
            ends.insert(start, place);
        }
    }
    let last = tokens.len().saturating_sub(1);
    ends.extend(open.into_iter().map(|(start, _)| (start, last)));
    ends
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
