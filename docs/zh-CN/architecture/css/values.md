# CSS 属性值 — 属性语法解析与 CSS Values Level 4 数学引擎

> **语言**：[English](../../../architecture/css/values.md) | 简体中文

Chromia 的 CSS 属性值解析器位于 `chromia` crate 内部的 `crates/chromia/src/css_values/`（采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可，见根目录 [`LICENSE`](../../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../../COMMERCIAL_LICENSE.md)；依据 `deny.toml` 零 MPL/GPL 第三方依赖）。

它衔接 [`css_parser`](parser.md)（语法记号与组件值）与 [`css_cascade`](cascade.md)、[`layout`](../layout.md)（计算样式与 Taffy 盒模型样式）。

## 模块结构（`0.2.1`）

```text
crates/chromia/src/css_values/
├── mod.rs              # 公共导出：parse_property, PropertyId, CssValue, Color, Length*, Display*, ValueError
├── property.rs         # PropertyId（53 个强类型属性 + Custom(String)）与 CssValue 枚举
├── parse.rs            # 属性名 → 类型化属性值解析分发
├── calc.rs             # CSS Values Level 4 calc() 与完整数学函数解析/求值器
├── error.rs            # ValueError
└── types/
    ├── mod.rs
    ├── color.rs        # Color（Rgba, Hsl, Oklch, Oklab, Lab, Lch, CurrentColor, Transparent）与命名颜色
    ├── custom.rs       # VarReference 与 var() 自定义属性引用
    ├── display.rs      # Display, Position, BoxSizing, Overflow, Float, Clear, Visibility, ContentVisibility, Flex*, Align*, Justify*
    ├── font.rs         # FontWeight, FontStyle, LineHeight, TextAlign, WhiteSpace
    ├── length.rs       # Length, LengthUnit, LengthPercentage, LengthPercentageAuto, CalcExpr, CalcValue, AngleUnit, RoundStrategy
    └── transform.rs    # TransformFunction（translate, scale, rotate, skew, matrix 等）
```

## 属性值解析管线

```text
原始 CSS 文本
  └─ css_parser    ──► ComponentValue<'a> 记号树
       └─ css_values    ──► 按 PropertyId 解析出的强类型指定值 CssValue
            └─ css_cascade   ──► 继承、CSS 全局关键字与 @layer/@media 排序
                 └─ layout/resolve ──► 解析为像素/f32 值与 Taffy Style
```

## 强类型属性（`PropertyId`）

`PropertyId::from_name` 以大小写无关方式将属性名映射为强类型枚举，未知属性及 `--*` 自定义属性归入 `PropertyId::Custom(String)`：

| 类别 | 强类型 `PropertyId` 变体 |
|---|---|
| **显示与定位** | `Display`, `Position`, `BoxSizing`, `OverflowX`, `OverflowY`, `Float`, `Clear`, `ZIndex` |
| **盒尺寸与间距** | `Width`, `Height`, `MinWidth`, `MinHeight`, `MaxWidth`, `MaxHeight`, `Margin{Top,Right,Bottom,Left}`, `Padding{Top,Right,Bottom,Left}`, `Border{Top,Right,Bottom,Left}Width` |
| **Flexbox 与对齐** | `FlexDirection`, `FlexWrap`, `FlexGrow`, `FlexShrink`, `FlexBasis`, `AlignItems`, `AlignSelf`, `AlignContent`, `JustifyContent`, `JustifyItems`, `JustifySelf`, `Gap`, `RowGap`, `ColumnGap` |
| **排版** | `FontSize`, `FontFamily`, `FontWeight`, `FontStyle`, `LineHeight`, `TextAlign`, `WhiteSpace` |
| **颜色与可见性** | `Color`, `BackgroundColor`, `Visibility`, `Opacity`, `ContentVisibility`, `Transform` |
| **CSS 全局关键字** | `CssValue::{Initial, Inherit, Unset, Revert, RevertLayer}` |

## 颜色模型（`types/color.rs`）

同时支持传统语法与现代 CSS Color 4 颜色空间：

- CSS 命名颜色（`named_color`、`transparent`、`currentcolor`）与十六进制（`#rgb`、`#rgba`、`#rrggbb`、`#rrggbbaa`）
- `Color::Rgba { r, g, b, a }`（`rgb()` / `rgba()`）
- `Color::Hsl { h, s, l, a }`（`hsl()` / `hsla()`）
- `Color::Oklch`、`Color::Oklab`、`Color::Lab`、`Color::Lch`

## CSS Values Level 4 数学引擎（`calc.rs`）

许多反爬探针会注入包含三角函数、指数函数与步进函数的深层嵌套 `calc()` 表达式，再经由 `getComputedStyle` 回读浮点精度结果以识别内核。`css_values::calc` 完整实现了 Chrome 现代 CSS Values 4 数学函数集：

- **算术运算**：`+`、`-`、`*`、`/`（支持长度、百分比与纯数混合）
- **比较函数**：`min(...)`、`max(...)`、`clamp(min, val, max)`
- **步进函数**：`round([strategy,] a [, b])`、`mod(a, b)`、`rem(a, b)`
- **三角函数**：`sin`、`cos`、`tan`、`asin`、`acos`、`atan`、`atan2`（含 `AngleUnit` 角度换算）
- **指数与符号**：`pow(b, e)`、`sqrt(x)`、`hypot(...)`、`log(x [, b])`、`exp(x)`、`abs(x)`、`sign(x)`
- **数学常量**：`pi`、`e`、`infinity`、`-infinity`、`NaN`

表达式被解析为 `CalcExpr` 语法树，并在 [`layout/resolve.rs`](../layout.md) 中结合实时视口、字号与百分比上下文以 `f64` 精度求值。

## 使用示例

```rust
use chromia::css_parser::parse_declaration_list;
use chromia::css_values::{CssValue, Display, PropertyId, parse_property};

let (decls, _) = parse_declaration_list("display: flex; width: calc(50% - 1rem); opacity: 0.9");
let disp = parse_property(&PropertyId::Display, &decls[0].value).unwrap();
assert_eq!(disp, CssValue::Display(Display::Flex));
```

## 相关文档

- [`architecture/css/parser.md`](parser.md) — 产出 `Declaration` 与 `ComponentValue` 输入
- [`architecture/css/cascade.md`](cascade.md) — 处理 `Initial`/`Inherit`/`Unset` 与计算样式
- [`architecture/layout.md`](../layout.md) — 将 `LengthPercentage` / `CalcExpr` 求值为最终盒尺寸
