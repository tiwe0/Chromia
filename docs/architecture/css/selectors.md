# CSS Selectors — Selectors Level 4 Parser & Matching Engine

> **Language**: English | [简体中文](../../zh-CN/architecture/css/selectors.md)

Chromia's CSS selector parser, matcher, and specificity calculator live inside the `chromia` crate at `crates/chromia/src/css_selectors/`.

## Licensing & Dependency Rationale

Part of Chromia (dual-licensed under **AGPL-3.0-or-later** / Commercial OEM, root [`LICENSE`](../../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md); upstream `browser_oxide` MIT/Apache-2.0 notices in [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md)). Built from scratch in pure safe Rust over [`css_parser`](parser.md) so Chromia avoids MPL-2.0 crates such as Servo's `selectors` (`deny.toml` allows only permissive third-party dependencies).

## Scope

Implements [Selectors Level 4](https://www.w3.org/TR/selectors-4/):

1. **Selector parser** — parses selector lists into a typed AST (`parse_selector_list` and forgiving `parse_selector_list_forgiving` for `:is()`/`:where()`).
2. **Right-to-left matcher** — evaluates selectors against any DOM implementing the generic `Element` trait (`matches_selector`, `matches_any`, `query_selector`, `query_selector_all`).
3. **Specificity calculator (§17)** — computes `(a, b, c)` specificity tuples via `compute_specificity`.

## Module Layout

```text
crates/chromia/src/css_selectors/
├── mod.rs          # Public exports: Element, parse_selector_list*, matches_*, query_selector*, compute_specificity
├── ast.rs          # SelectorList, Selector, Component, SimpleSelector, PseudoClass, PseudoElement, Combinator
├── element.rs      # Generic Element trait (identity, attributes, tree nav, :scope, :hover, :popover-open, input states)
├── parser.rs       # Selector syntax parser using css_parser tokens
├── pseudo.rs       # The pseudo-classes and pseudo-elements that Chrome knows, and what may follow each of them
├── nth.rs          # An+B microsyntax parser (odd, even, 3n+1, -n+6, etc.)
├── matching.rs     # Right-to-left complex selector matcher & DOM tree query walkers
├── relative.rs     # :has()
├── effort.rs       # Remembers answers in a long search, and ends it with its script
├── attribute.rs    # Comparing the values of attributes
├── specificity.rs  # Selectors Level 4 §17 specificity computation
└── error.rs        # SelectorParseError
```

What an element says about itself lies in `dom/element.rs`, its language and direction in `dom/language.rs`, and its place among many siblings in `dom/places.rs`.

## Supported Syntax

| Category | Supported Features |
|---|---|
| **Simple selectors (§5)** | Type (`div`, `*\|div`, `\|div`), universal (`*`), class (`.foo`), ID (`#bar`), nesting (`&`), attribute presence/operators (`=`, `~=`, `\|=`, `^=`, `$=`, `*=`), case flags (`i` / `s`) |
| **Combinators (§16)** | Descendant (`A B`), child (`A > B`), next-sibling (`A + B`), subsequent-sibling (`A ~ B`) |
| **User-action & UI states** | **`:hover`** (live DOM state), `:active`, `:focus`, `:focus-within`, `:focus-visible`, **`:popover-open`**, `:target` |
| **Location & linguistic** | `:any-link`, `:link`, `:visited`, `:lang(...)`, `:dir(...)` |
| **Input & form states** | `:enabled`, `:disabled`, `:checked`, `:default`, `:indeterminate`, `:required`, `:optional`, `:read-write`, `:read-only`, `:valid`, `:invalid`, `:user-valid`, `:user-invalid`, `:in-range`, `:out-of-range`, `:placeholder-shown` |
| **Tree-structural (§14)** | `:root`, `:scope`, `:empty`, `:first-child`, `:last-child`, `:only-child`, `:nth-child(An+B)`, `:nth-last-child(An+B)`, `:first-of-type`, `:last-of-type`, `:only-of-type`, `:nth-of-type(An+B)`, `:nth-last-of-type(An+B)` |
| **Functional (§4)** | `:is(...)`, `:where(...)` (forgiving selector lists; `:where` contributes `0` specificity), `:not(...)`, `:has(...)`, `:nth-child(An+B of ...)` |
| **Pseudo-elements (§15)** | All that Chrome knows are valid, also with one colon where CSS 2 has it. They never describe an element |

## The Same Answers as Chrome

`crates/chromia/tests/chrome/selectors.json` has what Chrome 159 says about 558 selectors: whether each is valid, and which elements of a page it describes, in a query and in a style sheet. `languages.json` does the same for `:lang()` and `:dir()`, `pseudo_elements.json` for all names of pseudo-elements and what may follow them, and `namespaces.json` for names in XML and HTML. `cargo test --test like_chrome` compares them with the engine and finds no difference.

## Real `:hover`, `:popover-open`, and `:scope` Matching

Chromia wires live DOM interaction state directly into selector matching (`crates/chromia/src/dom/element.rs` + `css_selectors/matching.rs`):

- **`:hover` (`Element::is_hover`)**: Reflects `ElementData.hovered` on [`Dom`](../dom.md). Calling native Σ-Λ `hover(selector)` (or dispatching pointer moves) sets `hovered = true` on the hit element and its flat-tree ancestor chain (crossing shadow hosts) via `set_hovered_element`. Detaching a hovered node automatically clears stale `:hover` flags via `clear_subtree_transient_state`, so CSS hover menus, tooltips, and `:hover` selectors work identically to desktop browsers.
- **`:popover-open` (`Element::is_popover_open`)**: Reflects `ElementData.popover_open`, automatically cleared on DOM detach.
- **`:scope` (`Element::is_scope` / `with_self_as_scope`)**: Distinguishes document-root matching (`ScopeMode::DocumentRoot`, where `:scope` matches `:root`) from element-scoped queries (`ScopeMode::Element(id)` for `el.querySelector(":scope > li")`, `el.matches`, and `el.closest`).

## Generic `Element` Trait (`element.rs`)

```rust
pub trait Element: Sized + Clone {
    fn local_name(&self) -> &str;
    fn namespace(&self) -> Option<&str> { None }
    fn id(&self) -> Option<&str>;
    fn has_class(&self, name: &str) -> bool;
    fn has_attribute(&self, name: &str) -> bool;
    fn attribute_value(&self, name: &str) -> Option<&str>;

    fn parent_element(&self) -> Option<Self>;
    fn prev_sibling_element(&self) -> Option<Self>;
    fn next_sibling_element(&self) -> Option<Self>;
    fn first_child_element(&self) -> Option<Self>;
    fn last_child_element(&self) -> Option<Self>;

    fn is_root(&self) -> bool { self.parent_element().is_none() }
    fn is_scope(&self) -> bool { self.is_root() }
    fn with_self_as_scope(&self) -> Self { self.clone() }
    fn is_empty(&self) -> bool { self.first_child_element().is_none() }

    // Live pseudo-class state hooks (default false, overridden by DomElement)
    fn is_hover(&self) -> bool { false }
    fn is_popover_open(&self) -> bool { false }
    fn is_focus(&self) -> bool { false }
    fn is_checked(&self) -> bool { false }
    // ... plus :link, :visited, :active, :enabled, :disabled, :required, :valid, etc.
}
```

## Usage Example

```rust
use chromia::css_selectors::{
    compute_specificity, matches_selector, parse_selector_list, parse_selector_list_forgiving,
};

let selectors = parse_selector_list("div#main .menu:hover > a[href^='https']").unwrap();
let spec = compute_specificity(&selectors[0]);
// (a=1 ID, b=3 class/attr/pseudo-class, c=2 type)

// Forgiving list drops invalid entries (used by :is() and :where())
let forgiving = parse_selector_list_forgiving("div, :invalid-pseudo((, span");
assert_eq!(forgiving.len(), 2);
```

## Key Design Decisions

1. **Right-to-left evaluation**: Complex selectors match from the subject compound selector outward toward ancestors/siblings for immediate early rejection.
2. **Linear time**: `a b c d` has as many ways to fit as there are choices of ancestors. Only the last ancestor and the last sibling that were tried count, so each is looked at once for each part of the selector. `random_tests.rs` compares the matcher with a simple one that tries all ways, on random trees and selectors.
3. **Nothing without an end**: selectors nest up to 100 levels, like all of CSS here. Queries stop when the script that asked has used up its time.
4. **Places are counted once**: for `:nth-child()` and the like, elements with more than 32 siblings are counted together, and the result holds until the tree changes.
5. **Trait-based decoupling**: Matching depends only on `Element`, making it straightforward to test with lightweight mock elements as well as `DomElement`.
6. **Zero `unsafe` & shared tokenizer**: Reuses `css_parser` tokenization rather than duplicating CSS lexing.

## Related Documentation

- [`architecture/dom.md`](../dom.md) — `DomElement`, `ElementData.hovered`, and `Dom::detach` transient state cleanup
- [`architecture/css/parser.md`](parser.md) — Tokenization and stylesheet AST
- [`architecture/css/cascade.md`](cascade.md) — Using selector specificity during cascade sorting
