# CSS Parser — Syntax Level 3 Tokenizer & Parser with CSS Nesting

> **Language**: English | [简体中文](../../zh-CN/architecture/css/parser.md)

Chromia's CSS tokenizer and syntax parser live inside the `chromia` crate at `crates/chromia/src/css_parser/`.

## Licensing & Dependency Rationale

Chromia itself is dual-licensed under **GNU AGPL v3.0 or later** (`AGPL-3.0-or-later`, root [`LICENSE`](../../../LICENSE)) and a **Commercial / OEM License** ([`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)), with upstream `browser_oxide` MIT/Apache-2.0 notices preserved in [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md), while `deny.toml` restricts all third-party crates to permissive licenses (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0). Implementing CSS syntax parsing in pure safe Rust avoids copyleft/weak-copyleft third-party dependencies such as Servo's `cssparser` (MPL-2.0), keeping commercial dual-licensing clean.

## Scope

Implements [CSS Syntax Level 3](https://www.w3.org/TR/css-syntax-3/) and [CSS Nesting Level 1](https://www.w3.org/TR/css-nesting-1/):

1. **Zero-copy tokenizer (§4)** — streams `Token<'a>` values borrowing directly from `&str`, with `resolve_escapes` for CSS escape sequences.
2. **Error-tolerant parser (§5 + Nesting)** — parses stylesheets, qualified rules, at-rules, declarations (with `!important`), functions, and simple blocks (`{}`, `[]`, `()`). It reads tokens as it goes. The engine takes one rule after the other (`Parser::rules`) and turns it into the shared form of `layout/sheet_parse.rs`, so the syntax tree of a large sheet is never in memory as a whole.
3. **Native CSS nesting** — `QualifiedRule` and `Block::DeclarationBlock` support interleaved property declarations and nested rules (`& .child`, implicit selector nesting, nested `@media`/`@layer`).

Semantic property grammars live in [`architecture/css/values.md`](values.md), selector parsing/matching in [`architecture/css/selectors.md`](selectors.md), and cascade/at-rule evaluation in [`architecture/css/cascade.md`](cascade.md).

## Module Layout (`0.2.1`)

```text
crates/chromia/src/css_parser/
├── mod.rs          # Public entrypoints: parse_stylesheet, parse_declaration_list, re-exports
├── source.rs       # Input preprocessing (§3.3) & SourceLocation { offset, line, column }
├── token.rs        # Token<'a>, TokenKind, resolve_escapes
├── tokenizer.rs    # Streaming CSS Syntax §4 tokenizer
├── ast.rs          # Stylesheet, Rule, QualifiedRule, AtRule, Block, Declaration, ComponentValue
├── parser.rs       # CSS Syntax §5 + CSS Nesting recursive-descent parser
├── plain.rs        # Selectors and conditions without comments and needless space
└── error.rs        # Non-fatal ParseError with source location
```

## Tokenizer Coverage (CSS Syntax §4)

| Token Kind | Examples | Spec Section |
|---|---|---|
| `Ident` | `color`, `--custom-prop` | §4.3.11 |
| `Function` | `rgb(`, `var(`, `calc(`, `oklch(` | §4.3.4 |
| `AtKeyword` | `@media`, `@layer`, `@container`, `@supports`, `@property`, `@font-face` | §4.3.3 |
| `Hash` | `#fff`, `#main` (ID vs unrestricted flag) | §4.3.6 |
| `String` | `"hello"`, `'world'` | §4.3.5 |
| `Number` / `Percentage` / `Dimension` | `42`, `50%`, `10px`, `2rem`, `100vh` | §4.3.12–14 |
| `Url` | `url(image.png)` | §4.3.6 |
| `Whitespace`, `Delim` | ` `, `\n`, `+`, `>`, `~`, `&` | §4.3.1 |
| Punctuation & delimiters | `:`, `;`, `,`, `[ ]`, `( )`, `{ }` | §4 |
| `CDO` / `CDC` / `BadString` / `BadUrl` | `<!--`, `-->`, unterminated recovery tokens | §4.3 |

## AST Types (`ast.rs`)

```rust
pub struct Stylesheet<'a> {
    pub rules: Vec<Rule<'a>>,
    pub loc: SourceLocation,
}

pub enum Rule<'a> {
    Qualified(QualifiedRule<'a>),
    At(AtRule<'a>),
}

pub struct QualifiedRule<'a> {
    pub text: &'a str,                     // The selectors as written
    pub prelude: Vec<Token<'a>>,           // Their tokens, for css_selectors
    pub declarations: Vec<Declaration<'a>>,
    pub rules: Vec<Rule<'a>>,              // Nested qualified & at-rules
    pub loc: SourceLocation,
}

pub struct AtRule<'a> {
    pub name: &'a str,                     // Without leading '@'
    pub prelude: Vec<ComponentValue<'a>>,
    pub text: &'a str,                     // The prelude as written
    pub block: Option<Block<'a>>,          // None for statement rules (@import, @charset)
    pub loc: SourceLocation,
}

pub enum Block<'a> {
    RuleList(Vec<Rule<'a>>),
    DeclarationBlock {
        declarations: Vec<Declaration<'a>>,
        rules: Vec<Rule<'a>>,
    },
}

pub struct Declaration<'a> {
    pub text: &'a str,                     // As written, equal ones are read once
    pub name: &'a str,
    pub value: Vec<ComponentValue<'a>>,
    pub important: bool,
    pub loc: SourceLocation,
}
```

## Public API

```rust
use chromia::css_parser::{Rule, parse_declaration_list, parse_stylesheet};

let (stylesheet, errors) = parse_stylesheet(
    ".card { color: black; & .title { font-weight: bold; } @media (width > 768px) { padding: 2rem; } }",
);
assert!(errors.is_empty());

for rule in &stylesheet.rules {
    if let Rule::Qualified(qr) = rule {
        // qr.prelude holds selector tokens; qr.declarations and qr.rules hold interleaved content
        assert_eq!(qr.declarations.len(), 1);
        assert_eq!(qr.rules.len(), 2);
    }
}

let (inline_decls, _) = parse_declaration_list("color: red !important; font-size: 16px");
assert_eq!(inline_decls.len(), 2);
```

## Error Recovery & Safety

- **Forward-compatible recovery (§3.2)**: Malformed declarations, unknown at-rules, and unbalanced brackets are collected into `Vec<ParseError>` without aborting parsing of the rest of the stylesheet. A mistake ends where CSS Syntax 3 says: a declaration at the next `;` or at the end of its block, a rule at the end of its block. `crates/chromia/tests/chrome/sheet_errors.json` has what Chrome 159 keeps of 134 style sheets and `style` attributes with mistakes, and the engine keeps the same in all but five.
- **Limited nesting**: Brackets and blocks nest up to 100 levels. What is deeper is passed over without recursion, so that no style sheet can use up the stack.
- **Limited numbers**: As in Blink, a number ends at ±3.4e38 and a length at about 33.5 million pixels. `1e999px` is a very long length and not a mistake.
- **Zero `unsafe`**: Pure safe Rust (`#![forbid]`-compatible style across Chromia's CSS pipeline); zero panics on adversarial/truncated inputs.
- **Source tracking**: Every token, declaration, rule, and parse error carries a `SourceLocation`.

## Related Documentation

- [`architecture/css/selectors.md`](selectors.md) — Selector parsing and matching over `QualifiedRule.prelude`
- [`architecture/css/values.md`](values.md) — Property grammar parsing over `Declaration.value`
- [`architecture/css/cascade.md`](cascade.md) — Cascade ordering, `@layer`, and `@media` evaluation
