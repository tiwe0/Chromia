# CSS Cascade — Origin Ordering, `@layer`, `@media`, and Inheritance

> **Language**: English | [简体中文](../../zh-CN/architecture/css/cascade.md)

Chromia's cascade, inheritance, and media-query primitives live inside the `chromia` crate at `crates/chromia/src/css_cascade/` (dual-licensed under **AGPL-3.0-or-later** / Commercial OEM, root [`LICENSE`](../../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md); upstream `browser_oxide` MIT/Apache-2.0 notices in [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md); zero MPL/GPL third-party dependencies per `deny.toml`).

`css_cascade` implements the core [CSS Cascading and Inheritance Level 4](https://www.w3.org/TR/css-cascade-4/) resolution primitives, while `crates/chromia/src/layout/{rules.rs, resolve.rs, engine.rs}` indexes stylesheet rules and computes styles across the DOM tree.

## Module Layout (`0.2.1`)

```text
crates/chromia/src/css_cascade/
├── mod.rs          # Public exports: CascadeEntry, Origin, cascade_sort, ComputedStyle, is_inherited, initial_value, LayerId, LayerOrder, MediaFeatures, evaluate_media_query
├── cascade.rs      # Origin & !important ordering, layer priority, specificity, source order (cascade_sort)
├── layers.rs       # @layer declaration ordering (LayerId, LayerOrder, nested/anonymous layers)
├── media.rs        # @media prelude evaluation against MediaFeatures (viewport, DPR, color scheme, pointer/hover)
├── inheritance.rs  # Property inheritance table (is_inherited)
├── initial.rs      # Spec initial values for every PropertyId (initial_value)
└── computed.rs     # ComputedStyle storage and inheritance/CSS-wide keyword resolution
```

## Cascade Priority (`cascade.rs` & `layers.rs`)

`cascade_sort` orders competing `CascadeEntry` declarations according to CSS Cascade Level 4:

1. **Origin & Importance (`Origin`)**: User-Agent < User < Author for normal declarations; `!important` reverses origin precedence.
2. **Cascade Layers (`@layer` via `LayerOrder` / `LayerId`)**: Unlayered author rules beat named layers in normal declarations; named layers follow first-declared order (including dotted nested layers like `@layer framework.base` and anonymous layers). `!important` reverses layer precedence.
3. **Specificity**: `(a, b, c)` computed by [`css_selectors::compute_specificity`](selectors.md).
4. **Source order**: Later declarations win ties.

## `@media` Evaluation (`media.rs`)

`evaluate_media_query(prelude, features)` evaluates `@media` preludes against a `MediaFeatures` snapshot derived from the active virtual viewport and [`StealthProfile`](../../reference/stealth.md):

| `MediaFeatures` Field | Default | Supported Queries |
|---|---|---|
| `width`, `height` | `1920.0`, `1080.0` | `min-width`, `max-width`, `min-height`, `max-height`, `orientation`, range syntax (`width > 768px`, `width >= 768px`, etc.) |
| `device_pixel_ratio` | `1.0` | `resolution`, `min-resolution`, `device-pixel-ratio`, `-webkit-min-device-pixel-ratio` |
| `prefers_color_scheme` | `ColorScheme::Light` | `(prefers-color-scheme: light \| dark)` |
| `prefers_reduced_motion` | `ReducedMotion::NoPreference` | `(prefers-reduced-motion: no-preference \| reduce)` |
| `pointer` | `PointerType::Fine` | `(pointer: none \| coarse \| fine)` |
| `hover` | `HoverCapability::Hover` | `(hover: none \| hover)` |
| `scripting` | `Scripting::Enabled` | `(scripting: none \| enabled)` |

Also handles media types (`all`, `screen`, `print`), comma-separated OR lists, `screen and ...` / `all and ...` prefixes, and `not (...)` negation.

## Inheritance & `ComputedStyle` (`computed.rs`, `inheritance.rs`, `initial.rs`)

`ComputedStyle::resolve(cascaded, parent)` computes the final `CssValue` for every known `PropertyId`:

1. Explicit `CssValue::Initial` → `initial_value(prop)`.
2. Explicit `CssValue::Inherit` → parent's computed value (falling back to `initial_value(prop)` at root).
3. Explicit `CssValue::Unset` / `Revert` / `RevertLayer` → inherits if `is_inherited(prop)`, otherwise `initial_value(prop)`.
4. Any other cascaded value → kept directly.
5. Missing declaration → inherits from `parent` when `is_inherited(prop)` is `true` (e.g., `color`, `font-size`, `font-family`, `font-weight`, `font-style`, `line-height`, `text-align`, `white-space`, `visibility`), otherwise `initial_value(prop)`.

## Usage Example

```rust
use chromia::css_cascade::{ComputedStyle, MediaFeatures, evaluate_media_query};
use chromia::css_parser::parse_stylesheet;
use chromia::css_values::{CssValue, Display, PropertyId};
use std::collections::HashMap;

let (sheet, _) = parse_stylesheet("@media screen and (min-width: 1024px) { main { display: flex; } }");
let features = MediaFeatures::default(); // 1920x1080 desktop
if let chromia::css_parser::Rule::At(at) = &sheet.rules[0] {
    assert!(evaluate_media_query(&at.prelude, &features));
}

let mut cascaded = HashMap::new();
cascaded.insert(PropertyId::Display, CssValue::Display(Display::Flex));
let computed = ComputedStyle::resolve(&cascaded, None);
assert_eq!(computed.get(&PropertyId::Display), Some(&CssValue::Display(Display::Flex)));
```

## Related Documentation

- [`architecture/css/parser.md`](parser.md) — Produces `@media` preludes, `@layer` rules, and declarations
- [`architecture/css/selectors.md`](selectors.md) — Provides selector matching and specificity
- [`architecture/css/values.md`](values.md) — Provides `PropertyId` and `CssValue`
- [`architecture/layout.md`](../layout.md) — Consumes `ComputedStyle` and indexed `LayoutRule`s during layout
