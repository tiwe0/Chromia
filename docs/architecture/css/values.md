# CSS Values — Property Value Parsing & CSS Values Level 4 Math

> **Language**: English | [简体中文](../../zh-CN/architecture/css/values.md)

Chromia's CSS property value parser lives inside the `chromia` crate at `crates/chromia/src/css_values/` (dual-licensed under **AGPL-3.0-or-later** / Commercial OEM, root [`LICENSE`](../../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md); zero MPL/GPL third-party dependencies per `deny.toml`).

It sits between [`css_parser`](parser.md) (syntax tokens / component values) and [`css_cascade`](cascade.md) + [`layout`](../layout.md) (computed values and Taffy box styles).

## Module Layout (`0.2.1`)

```text
crates/chromia/src/css_values/
├── mod.rs              # Public exports: parse_property, PropertyId, CssValue, Color, Length*, Display*, ValueError
├── property.rs         # PropertyId (53 typed properties + Custom(String)) and CssValue enum
├── parse.rs            # Property name → typed value parser dispatch
├── calc.rs             # CSS Values Level 4 calc() and full math function parser/evaluator
├── error.rs            # ValueError
└── types/
    ├── mod.rs
    ├── color.rs        # Color (Rgba, Hsl, Oklch, Oklab, Lab, Lch, CurrentColor, Transparent) + named colors
    ├── custom.rs       # VarReference and var() custom property references
    ├── display.rs      # Display, Position, BoxSizing, Overflow, Float, Clear, Visibility, ContentVisibility, Flex*, Align*, Justify*
    ├── font.rs         # FontWeight, FontStyle, LineHeight, TextAlign, WhiteSpace
    ├── length.rs       # Length, LengthUnit, LengthPercentage, LengthPercentageAuto, CalcExpr, CalcValue, AngleUnit, RoundStrategy
    └── transform.rs    # TransformFunction (translate, scale, rotate, skew, matrix, etc.)
```

## Value Resolution Pipeline

```text
Raw CSS text
  └─ css_parser    ──► ComponentValue<'a> token trees
       └─ css_values    ──► Typed specified CssValue per PropertyId
            └─ css_cascade   ──► Inheritance, CSS-wide keywords, @layer/@media sorting
                 └─ layout/resolve ──► Resolved px/f32 values & Taffy Style
```

## Typed Properties (`PropertyId`)

`PropertyId::from_name` maps CSS property names (case-insensitively) into typed variants plus `PropertyId::Custom(String)` for `--*` custom properties and untyped properties:

| Category | Typed `PropertyId` Variants |
|---|---|
| **Display & Positioning** | `Display`, `Position`, `BoxSizing`, `OverflowX`, `OverflowY`, `Float`, `Clear`, `ZIndex` |
| **Box Sizing & Spacing** | `Width`, `Height`, `MinWidth`, `MinHeight`, `MaxWidth`, `MaxHeight`, `Margin{Top,Right,Bottom,Left}`, `Padding{Top,Right,Bottom,Left}`, `Border{Top,Right,Bottom,Left}Width` |
| **Flexbox & Alignment** | `FlexDirection`, `FlexWrap`, `FlexGrow`, `FlexShrink`, `FlexBasis`, `AlignItems`, `AlignSelf`, `AlignContent`, `JustifyContent`, `JustifyItems`, `JustifySelf`, `Gap`, `RowGap`, `ColumnGap` |
| **Typography** | `FontSize`, `FontFamily`, `FontWeight`, `FontStyle`, `LineHeight`, `TextAlign`, `WhiteSpace` |
| **Color & Visibility** | `Color`, `BackgroundColor`, `Visibility`, `Opacity`, `ContentVisibility`, `Transform` |
| **CSS-Wide Keywords** | `CssValue::{Initial, Inherit, Unset, Revert, RevertLayer}` |

## Color Representation (`types/color.rs`)

Supports legacy and modern CSS Color 4 syntax:

- Named CSS colors (`named_color`, `transparent`, `currentcolor`) and `#hex` (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`)
- `Color::Rgba { r, g, b, a }` (`rgb()` / `rgba()`)
- `Color::Hsl { h, s, l, a }` (`hsl()` / `hsla()`)
- `Color::Oklch`, `Color::Oklab`, `Color::Lab`, `Color::Lch`

## CSS Values Level 4 Math Engine (`calc.rs`)

Anti-bot probes frequently inject nested `calc()` expressions containing trigonometric, exponential, and stepped math functions and read back computed lengths via `getComputedStyle`. `css_values::calc` implements the complete Chrome CSS Values 4 math surface:

- **Arithmetic**: `+`, `-`, `*`, `/` with mixed lengths, percentages, and numbers
- **Comparison**: `min(...)`, `max(...)`, `clamp(min, val, max)`
- **Stepped**: `round([strategy,] a [, b])`, `mod(a, b)`, `rem(a, b)`
- **Trigonometric**: `sin`, `cos`, `tan`, `asin`, `acos`, `atan`, `atan2` (with `AngleUnit` conversion)
- **Exponential & Sign**: `pow(b, e)`, `sqrt(x)`, `hypot(...)`, `log(x [, b])`, `exp(x)`, `abs(x)`, `sign(x)`
- **Constants**: `pi`, `e`, `infinity`, `-infinity`, `NaN`

Expressions parse into `CalcExpr` trees and evaluate in `f64` precision inside [`layout/resolve.rs`](../layout.md) against live viewport, font-size, and percentage contexts.

## Usage Example

```rust
use chromia::css_parser::parse_declaration_list;
use chromia::css_values::{CssValue, Display, PropertyId, parse_property};

let (decls, _) = parse_declaration_list("display: flex; width: calc(50% - 1rem); opacity: 0.9");
let disp = parse_property(&PropertyId::Display, &decls[0].value).unwrap();
assert_eq!(disp, CssValue::Display(Display::Flex));
```

## Related Documentation

- [`architecture/css/parser.md`](parser.md) — Produces `Declaration` and `ComponentValue` inputs
- [`architecture/css/cascade.md`](cascade.md) — Resolves `Initial`/`Inherit`/`Unset` and computes styles
- [`architecture/layout.md`](../layout.md) — Evaluates `LengthPercentage` / `CalcExpr` into box dimensions
