//! Reads selectors as Chrome does, whose answers are in
//! `tests/chrome/selectors.json` and `tests/chrome/pseudo_elements.json`.

use super::ast::*;
use super::error::SelectorParseError;
use super::{attribute, nth, pseudo, specificity};
use crate::css_parser::{MAX_NESTING, Token, TokenKind, Tokenizer, resolve_escapes};
use std::borrow::Cow;
use std::sync::Arc;

type Result<T> = std::result::Result<T, SelectorParseError>;

/// Parse a comma-separated selector list.
pub fn parse_selector_list(input: &str) -> Result<SelectorList> {
    read(input, Surroundings::default(), |parser| parser.list())
}

/// The same for the tokens of such a list.
pub(crate) fn read_selector_list(tokens: &[Token<'_>]) -> Result<SelectorList> {
    read_tokens(tokens, Surroundings::default(), |parser| parser.list())
}

/// Parse a forgiving selector list (invalid selectors are dropped).
/// Used for `:is()`, `:where()`.
pub fn parse_selector_list_forgiving(input: &str) -> SelectorList {
    read(input, Surroundings::default(), |parser| {
        parser.forgiving_list()
    })
    .unwrap_or_default()
}

/// Whether `input` is one selector that is known in all its parts. This is what
/// `selector()` of `CSS.supports()` and `@supports` asks, where not even
/// `:is()` forgives.
pub(crate) fn is_supported(input: &str) -> bool {
    let strict = Surroundings {
        is_strict: true,
        ..Default::default()
    };
    read(input, strict, |parser| parser.only()).is_ok()
}

fn read<T>(
    input: &str,
    surroundings: Surroundings,
    read: impl FnOnce(&mut Parser<'_, '_, '_>) -> Result<T>,
) -> Result<T> {
    let tokens: Vec<Token> = Tokenizer::new(input).collect();
    read_tokens(&tokens, surroundings, read)
}

fn read_tokens<T>(
    tokens: &[Token<'_>],
    surroundings: Surroundings,
    read: impl FnOnce(&mut Parser<'_, '_, '_>) -> Result<T>,
) -> Result<T> {
    read(&mut Parser {
        tokens,
        surroundings,
        components: &mut Vec::new(),
    })
}

/// What the functions around a selector ask of it.
#[derive(Clone, Copy, Default)]
struct Surroundings {
    /// How many there are.
    depth: usize,
    /// `:is()`, `:not()` and others hold no pseudo-elements.
    no_pseudo_elements: bool,
    /// `:host()` and others hold no combinators.
    no_combinators: bool,
    /// `:has()` holds no other `:has()`.
    no_has: bool,
    /// Nothing unknown is forgiven.
    is_strict: bool,
    /// The pseudo-element before the function, as in `::part(a):not(:hover)`.
    behind: Option<&'static str>,
}

struct Parser<'p, 't, 'a> {
    /// What is left to read.
    tokens: &'t [Token<'a>],
    surroundings: Surroundings,
    /// The parts of the selectors that are being read, from left to right. They
    /// move on to where they belong as soon as their number is known.
    components: &'p mut Vec<Component>,
}

/// What stands before the `|` of a name.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Namespace {
    /// There is no `|`.
    Unsaid,
    Any,
    None,
}

impl<'t, 'a> Parser<'_, 't, 'a> {
    fn peek(&self) -> &'t TokenKind<'a> {
        self.tokens.first().map_or(&TokenKind::Eof, |t| &t.kind)
    }

    fn advance(&mut self) {
        self.tokens = self.tokens.get(1..).unwrap_or_default();
    }

    /// Goes on behind the next token if it is `kind`.
    fn take(&mut self, kind: &TokenKind) -> bool {
        let is_next = self.peek() == kind;
        if is_next {
            self.advance();
        }
        is_next
    }

    fn skip_space(&mut self) {
        while self.take(&TokenKind::Whitespace) {}
    }

    fn take_ident(&mut self) -> Option<Cow<'a, str>> {
        let TokenKind::Ident(name) = self.peek() else {
            return None;
        };
        self.advance();
        Some(resolve_escapes(name))
    }

    /// What lies in the bracket that the last token has opened and `end` closes.
    /// Goes on behind it. As everywhere in CSS, the end of the text closes all
    /// brackets.
    fn take_block(&mut self, end: TokenKind) -> &'t [Token<'a>] {
        let (block, rest) = split_at(self.tokens, &end);
        self.tokens = rest;
        block
    }

    fn unexpected(&self, message: &str) -> SelectorParseError {
        match self.tokens.first() {
            Some(token) => SelectorParseError::UnexpectedToken {
                loc: token.loc,
                message: message.into(),
            },
            None => SelectorParseError::UnexpectedEof,
        }
    }

    fn expect_end(&self) -> Result<()> {
        match self.tokens {
            [] => Ok(()),
            _ => Err(self.unexpected("expected the end of the selector")),
        }
    }

    /// Everything up to the end: selectors with commas between them.
    fn list(&mut self) -> Result<SelectorList> {
        let mut selectors = Vec::with_capacity(1);
        loop {
            self.skip_space();
            selectors.push(self.complex()?);
            if !self.take(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_end()?;
        selectors.shrink_to_fit();
        Ok(selectors)
    }

    /// The same, but without those that are wrong or unknown.
    fn forgiving_list(&mut self) -> Result<SelectorList> {
        if self.surroundings.is_strict {
            return self.list();
        }
        let mut selectors = Vec::new();
        let begun = self.components.len();
        while !self.tokens.is_empty() {
            let (selector, rest) = split_at(self.tokens, &TokenKind::Comma);
            self.tokens = selector;
            match self.only() {
                Ok(selector) => selectors.push(selector),
                Err(_) => self.components.truncate(begun),
            }
            self.tokens = rest;
        }
        selectors.shrink_to_fit();
        Ok(selectors)
    }

    /// The selectors in `:has()`, which may begin with a combinator.
    fn relative_list(&mut self) -> Result<Vec<RelativeSelector>> {
        let mut relatives = Vec::with_capacity(1);
        loop {
            self.skip_space();
            relatives.push(RelativeSelector {
                combinator: self.take_combinator(),
                selector: self.complex()?,
            });
            if !self.take(&TokenKind::Comma) {
                break;
            }
        }
        self.expect_end()?;
        relatives.shrink_to_fit();
        Ok(relatives)
    }

    /// Everything up to the end as one selector.
    fn only(&mut self) -> Result<Selector> {
        self.skip_space();
        let selector = self.complex()?;
        self.expect_end()?;
        Ok(selector)
    }

    /// One such as `ul > li.a`, with the space behind it.
    fn complex(&mut self) -> Result<Selector> {
        let begun = self.components.len();
        let mut must_end = self.compound()?;
        while let Some(combinator) = self.take_combinator() {
            if must_end || self.surroundings.no_combinators {
                return Err(self.unexpected("no combinator can be here"));
            }
            self.components.push(Component::Combinator(combinator));
            must_end = self.compound()?;
        }
        // Matching goes from right to left.
        let components: Arc<[Component]> = self.components.drain(begun..).rev().collect();
        let specificity = specificity::of(&components);
        Ok(Selector::new(components, specificity))
    }

    /// What connects a compound selector with the one that follows. `None` if
    /// none follows.
    fn take_combinator(&mut self) -> Option<Combinator> {
        let has_space = self.peek().is_whitespace();
        self.skip_space();
        let combinator = match self.peek() {
            TokenKind::Delim('>') => Combinator::Child,
            TokenKind::Delim('+') => Combinator::NextSibling,
            TokenKind::Delim('~') => Combinator::SubsequentSibling,
            TokenKind::Comma | TokenKind::Eof => return None,
            _ => return has_space.then_some(Combinator::Descendant),
        };
        self.advance();
        self.skip_space();
        Some(combinator)
    }

    /// One such as `li.a:hover`. Says whether it ends with a pseudo-element,
    /// behind which nothing more can come.
    fn compound(&mut self) -> Result<bool> {
        let begun = self.components.len();
        let mut behind = self.surroundings.behind;
        if let Some((namespace, name)) = self.take_name()? {
            if behind.is_some() {
                return Err(self.unexpected("no name can be behind a pseudo-element"));
            }
            if namespace == Namespace::None {
                self.push(SimpleSelector::NoNamespace);
            }
            self.push(name.map_or(SimpleSelector::Universal, SimpleSelector::Type));
        }
        loop {
            let next = self.peek();
            if matches!(next, TokenKind::Colon) {
                self.advance();
                let simple = self.pseudo(&mut behind)?;
                self.push(simple);
                continue;
            }
            let simple = match next {
                TokenKind::Hash { value, is_id: true } => {
                    self.advance();
                    SimpleSelector::Id(resolve_escapes(value).into_owned())
                }
                TokenKind::Delim('.') => {
                    self.advance();
                    let name = self.take_ident();
                    let name = name.ok_or_else(|| self.unexpected("expected a class"))?;
                    SimpleSelector::Class(name.into_owned())
                }
                TokenKind::OpenSquare => {
                    self.advance();
                    let block = self.take_block(TokenKind::CloseSquare);
                    SimpleSelector::Attribute(Box::new(self.within(block).attribute()?))
                }
                TokenKind::Delim('&') => {
                    self.advance();
                    SimpleSelector::Nesting
                }
                _ => break,
            };
            if behind.is_some() {
                return Err(self.unexpected("this cannot be behind a pseudo-element"));
            }
            self.push(simple);
        }
        if self.components.len() == begun {
            return Err(SelectorParseError::EmptySelector);
        }
        Ok(behind != self.surroundings.behind)
    }

    fn push(&mut self, simple: SimpleSelector) {
        self.components.push(Component::Simple(simple));
    }

    /// A parser for `tokens`, which lie in a bracket here.
    fn within(&mut self, tokens: &'t [Token<'a>]) -> Parser<'_, 't, 'a> {
        Parser {
            tokens,
            surroundings: self.surroundings,
            components: self.components,
        }
    }

    /// A name like `p`, `*`, `*|p` or `|p`, which is `None` for `*`.
    fn take_name(&mut self) -> Result<Option<(Namespace, Option<String>)>> {
        let first = self.take_local_name();
        let has_bar = matches!(self.peek(), TokenKind::Delim('|'));
        // `|=` is an operator of attributes.
        let is_operator = matches!(
            self.tokens.get(1).map(|token| &token.kind),
            Some(TokenKind::Delim('='))
        );
        if !has_bar || is_operator {
            return Ok(first.map(|name| (Namespace::Unsaid, name)));
        }
        let namespace = match first {
            None => Namespace::None,
            Some(None) => Namespace::Any,
            Some(Some(_)) => return Err(self.unexpected("unknown namespace")),
        };
        self.advance();
        match self.take_local_name() {
            Some(name) => Ok(Some((namespace, name))),
            None => Err(self.unexpected("expected a name")),
        }
    }

    fn take_local_name(&mut self) -> Option<Option<String>> {
        if self.take(&TokenKind::Delim('*')) {
            return Some(None);
        }
        self.take_ident().map(|name| Some(name.into_owned()))
    }

    /// What lies in the brackets of `[name]` or `[name="value" i]`.
    fn attribute(&mut self) -> Result<AttributeSelector> {
        self.skip_space();
        let Some((namespace, Some(name))) = self.take_name()? else {
            return Err(self.unexpected("expected the name of an attribute"));
        };
        self.skip_space();
        let value = match self.tokens {
            [] => None,
            _ => Some(self.attribute_value(&name)?),
        };
        Ok(AttributeSelector {
            name,
            any_namespace: namespace == Namespace::Any,
            value,
        })
    }

    fn attribute_value(&mut self, name: &str) -> Result<AttributeValue> {
        let operator = match self.peek() {
            TokenKind::Delim('=') => AttributeOperator::Exact,
            TokenKind::Delim('~') => AttributeOperator::Includes,
            TokenKind::Delim('|') => AttributeOperator::DashMatch,
            TokenKind::Delim('^') => AttributeOperator::Prefix,
            TokenKind::Delim('$') => AttributeOperator::Suffix,
            TokenKind::Delim('*') => AttributeOperator::Substring,
            _ => return Err(self.unexpected("expected an operator")),
        };
        self.advance();
        if operator != AttributeOperator::Exact && !self.take(&TokenKind::Delim('=')) {
            return Err(self.unexpected("expected `=`"));
        }
        self.skip_space();
        let (TokenKind::Ident(text) | TokenKind::String(text)) = self.peek() else {
            return Err(self.unexpected("expected the value of an attribute"));
        };
        self.advance();
        self.skip_space();
        let case_sensitivity = match self.take_ident() {
            Some(flag) if flag.eq_ignore_ascii_case("i") => CaseSensitivity::CaseInsensitive,
            Some(_) => return Err(self.unexpected("unknown flag")),
            None if attribute::has_no_case(name) => CaseSensitivity::CaseInsensitiveInHtml,
            None => CaseSensitivity::CaseSensitive,
        };
        self.skip_space();
        self.expect_end()?;
        Ok(AttributeValue {
            operator,
            text: resolve_escapes(text).into_owned(),
            case_sensitivity,
        })
    }

    /// What stands behind a colon, as in `:hover`, `:not(p)` or `::before`.
    /// `behind` is the pseudo-element before it in the same compound selector.
    fn pseudo(&mut self, behind: &mut Option<&'static str>) -> Result<SimpleSelector> {
        let has_two_colons = self.take(&TokenKind::Colon);
        let (name, is_function) = match self.peek() {
            TokenKind::Ident(name) => (name, false),
            TokenKind::Function(name) => (name, true),
            _ => return Err(self.unexpected("expected a pseudo-class or a pseudo-element")),
        };
        self.advance();
        let arguments = is_function.then(|| self.take_block(TokenKind::CloseParen));
        let name = resolve_escapes(name).to_ascii_lowercase();
        if has_two_colons || !is_function && pseudo::needs_one_colon(&name) {
            return self
                .pseudo_element(name, arguments, behind)
                .map(SimpleSelector::PseudoElement);
        }
        if behind.is_some_and(|element| !pseudo::class_may_follow(element, &name)) {
            return Err(SelectorParseError::UnsupportedPseudoClass(name));
        }
        let class = match arguments {
            Some(arguments) => self.class_function(name, arguments, *behind)?,
            None => pseudo::class(&name).ok_or(SelectorParseError::UnsupportedPseudoClass(name))?,
        };
        Ok(SimpleSelector::PseudoClass(class))
    }

    /// A parser for the arguments of a function.
    fn for_arguments(
        &mut self,
        arguments: &'t [Token<'a>],
        behind: Option<&'static str>,
    ) -> Result<Parser<'_, 't, 'a>> {
        let mut inner = self.within(arguments);
        inner.surroundings.depth += 1;
        inner.surroundings.behind = behind;
        if inner.surroundings.depth > MAX_NESTING {
            return Err(SelectorParseError::NestedTooDeep);
        }
        inner.skip_space();
        Ok(inner)
    }

    fn class_function(
        &mut self,
        name: String,
        arguments: &'t [Token<'a>],
        behind: Option<&'static str>,
    ) -> Result<PseudoClass> {
        let mut inner = self.for_arguments(arguments, behind)?;
        if matches!(
            &name[..],
            "-webkit-any" | "has" | "host" | "host-context" | "is" | "not" | "where"
        ) {
            inner.surroundings.no_pseudo_elements = true;
        }
        if matches!(&name[..], "-webkit-any" | "host" | "host-context") {
            inner.surroundings.no_combinators = true;
        }
        Ok(match &name[..] {
            "is" => PseudoClass::Is(inner.forgiving_list()?),
            "where" => PseudoClass::Where(inner.forgiving_list()?),
            "-webkit-any" => PseudoClass::Is(inner.list()?),
            "not" => PseudoClass::Not(inner.list()?),
            "has" if !inner.surroundings.no_has => {
                inner.surroundings.no_has = true;
                PseudoClass::Has(inner.relative_list()?)
            }
            "nth-child" => {
                let (nth, of) = inner.nth_child()?;
                PseudoClass::NthChild(nth, of)
            }
            "nth-last-child" => {
                let (nth, of) = inner.nth_child()?;
                PseudoClass::NthLastChild(nth, of)
            }
            "nth-of-type" => PseudoClass::NthOfType(inner.only_nth()?),
            "nth-last-of-type" => PseudoClass::NthLastOfType(inner.only_nth()?),
            "lang" => PseudoClass::Lang(inner.only_ident()?.into_owned()),
            "dir" => match inner.only_ident()? {
                direction if direction.eq_ignore_ascii_case("ltr") => {
                    PseudoClass::Dir(Direction::Ltr)
                }
                direction if direction.eq_ignore_ascii_case("rtl") => {
                    PseudoClass::Dir(Direction::Rtl)
                }
                _ => PseudoClass::Never,
            },
            "host" | "host-context" => {
                inner.only()?;
                PseudoClass::Never
            }
            "state" => {
                inner.only_ident()?;
                PseudoClass::Never
            }
            "active-view-transition-type" => {
                inner.idents(Some(&TokenKind::Comma))?;
                PseudoClass::Never
            }
            _ => return Err(SelectorParseError::UnsupportedPseudoClass(name)),
        })
    }

    /// The one name that the arguments are.
    fn only_ident(&mut self) -> Result<Cow<'a, str>> {
        let name = self.take_ident();
        let name = name.ok_or_else(|| self.unexpected("expected a name"))?;
        self.skip_space();
        self.expect_end()?;
        Ok(name)
    }

    /// The names that the arguments are, with `separator` or only space between
    /// them.
    fn idents(&mut self, separator: Option<&TokenKind>) -> Result<Vec<String>> {
        let mut names = Vec::with_capacity(1);
        loop {
            let name = self.take_ident();
            let name = name.ok_or_else(|| self.unexpected("expected a name"))?;
            names.push(name.into_owned());
            self.skip_space();
            if self.tokens.is_empty() {
                names.shrink_to_fit();
                return Ok(names);
            }
            if separator.is_some_and(|separator| !self.take(separator)) {
                return Err(self.unexpected("expected a comma"));
            }
            self.skip_space();
        }
    }

    /// The `2n + 1` of `2n + 1 of .a`.
    fn take_nth(&mut self) -> Result<NthExpr> {
        let mut rest = self.tokens;
        let nth = nth::take(&mut rest).ok_or_else(|| {
            let token = self.tokens.first().map(|token| format!("{:?}", token.kind));
            SelectorParseError::InvalidNth(token.unwrap_or_default())
        })?;
        self.tokens = rest;
        self.skip_space();
        Ok(nth)
    }

    fn only_nth(&mut self) -> Result<NthExpr> {
        let nth = self.take_nth()?;
        self.expect_end()?;
        Ok(nth)
    }

    /// The arguments of `:nth-child(2n + 1 of .a)`.
    fn nth_child(&mut self) -> Result<(NthExpr, Option<SelectorList>)> {
        let nth = self.take_nth()?;
        if self.tokens.is_empty() {
            return Ok((nth, None));
        }
        if !self.take(&TokenKind::Ident("of")) {
            return Err(self.unexpected("expected `of`"));
        }
        Ok((nth, Some(self.list()?)))
    }

    fn pseudo_element(
        &mut self,
        name: String,
        arguments: Option<&'t [Token<'a>]>,
        behind: &mut Option<&'static str>,
    ) -> Result<PseudoElement> {
        let Some(known) = pseudo::element_name(&name, arguments.is_some()) else {
            return Err(SelectorParseError::UnsupportedPseudoElement(name));
        };
        if self.surroundings.no_pseudo_elements
            || behind.is_some_and(|element| !pseudo::element_may_follow(element, known))
        {
            return Err(self.unexpected("no pseudo-element can be here"));
        }
        *behind = Some(known);
        let Some(arguments) = arguments else {
            return Ok(pseudo::element(name));
        };
        let mut inner = self.for_arguments(arguments, None)?;
        inner.surroundings.no_pseudo_elements = true;
        inner.surroundings.no_combinators = true;
        match known {
            "part()" => return Ok(PseudoElement::Part(inner.idents(None)?)),
            "slotted()" => return Ok(PseudoElement::Slotted(Box::new(inner.only()?))),
            "cue()" => {
                inner.list()?;
            }
            _ => inner.name_and_classes(known)?,
        }
        Ok(PseudoElement::Function(name))
    }

    /// The arguments of `::highlight(x)` or `::view-transition-group(x.a.b)`.
    fn name_and_classes(&mut self, element: &str) -> Result<()> {
        let has_classes = element.starts_with("view-transition-");
        let begins_with_class = has_classes && matches!(self.peek(), TokenKind::Delim('.'));
        let name = self.take_local_name();
        let is_known = name.is_some_and(|name| pseudo::takes_argument(element, name.as_deref()));
        if !is_known && !begins_with_class {
            return Err(self.unexpected("unknown argument of a pseudo-element"));
        }
        self.skip_space();
        while has_classes && self.take(&TokenKind::Delim('.')) {
            let class = self.take_ident();
            class.ok_or_else(|| self.unexpected("expected a class"))?;
            self.skip_space();
        }
        self.expect_end()
    }
}

/// What lies before and behind the first `end` in `tokens` that no bracket holds.
fn split_at<'t, 'a>(
    tokens: &'t [Token<'a>],
    end: &TokenKind,
) -> (&'t [Token<'a>], &'t [Token<'a>]) {
    // The brackets that the ones opened so far are waiting for.
    let mut open: Vec<TokenKind> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if open.is_empty() && token.kind == *end {
            return (&tokens[..index], &tokens[index + 1..]);
        }
        match &token.kind {
            TokenKind::Function(_) | TokenKind::OpenParen => open.push(TokenKind::CloseParen),
            TokenKind::OpenSquare => open.push(TokenKind::CloseSquare),
            TokenKind::OpenCurly => open.push(TokenKind::CloseCurly),
            kind if open.last() == Some(kind) => {
                open.pop();
            }
            _ => {}
        }
    }
    (tokens, &[])
}

#[cfg(test)]
#[path = "parser_tests.rs"]
mod tests;
