# CSS 层叠 — 来源优先级、`@layer`、`@media` 与属性继承

> **语言**：[English](../../../architecture/css/cascade.md) | 简体中文

Chromia 的 CSS 层叠、继承与媒体查询原语位于 `chromia` crate 内部的 `crates/chromia/src/css_cascade/`（采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可，见根目录 [`LICENSE`](../../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../../COMMERCIAL_LICENSE.md)；上游 `browser_oxide` 的 MIT/Apache-2.0 声明保留在 [`THIRD_PARTY_NOTICES.md`](../../../../THIRD_PARTY_NOTICES.md)；依据 `deny.toml` 零 MPL/GPL 第三方依赖）。

`css_cascade` 实现了 [CSS Cascading and Inheritance Level 4](https://www.w3.org/TR/css-cascade-4/) 的核心层叠原语，而 `crates/chromia/src/layout/{rules.rs, resolve.rs, engine.rs}` 负责在 DOM 树上索引样式表规则并计算最终样式。

## 模块结构（`0.2.1`）

```text
crates/chromia/src/css_cascade/
├── mod.rs          # 公共导出：CascadeEntry, Origin, cascade_sort, ComputedStyle, is_inherited, initial_value, LayerId, LayerOrder, MediaFeatures, evaluate_media_query
├── cascade.rs      # 来源与 !important 优先级、层序、特异度、源码顺序排序（cascade_sort）
├── layers.rs       # @layer 声明顺序管理（LayerId, LayerOrder，支持嵌套层与匿名层）
├── media.rs        # 基于 MediaFeatures 的 @media 前导求值（视口、DPR、配色方案、指针/悬停能力）
├── inheritance.rs  # 属性默认继承表（is_inherited）
├── initial.rs      # 各 PropertyId 的规范初始值（initial_value）
└── computed.rs     # ComputedStyle 存储与继承/CSS 全局关键字解析
```

## 层叠优先级（`cascade.rs` 与 `layers.rs`）

`cascade_sort` 严格按 CSS Cascade Level 4 规则对竞争的 `CascadeEntry` 声明排序：

1. **来源与重要性（`Origin`）**：普通声明按 User-Agent < User < Author 排序；`!important` 反转来源优先级。
2. **层叠层（`@layer`，由 `LayerOrder` / `LayerId` 维护）**：普通声明中未分层作者规则优先级高于具名层，具名层按首次声明顺序生效（支持 `@layer framework.base` 嵌套层与匿名层）；`!important` 反转层优先级。
3. **特异度**：由 [`css_selectors::compute_specificity`](selectors.md) 计算的 `(a, b, c)`。
4. **源码顺序**：后声明者胜出。

## `@media` 媒体查询求值（`media.rs`）

`evaluate_media_query(prelude, features)` 依据当前虚拟视口与 [`StealthProfile`](../../reference/stealth.md) 构建的 `MediaFeatures` 快照对 `@media` 条件求值：

| `MediaFeatures` 字段 | 默认值 | 支持的媒体特性查询 |
|---|---|---|
| `width`, `height` | `1920.0`, `1080.0` | `min-width`, `max-width`, `min-height`, `max-height`, `orientation` 及 Level 4 范围语法（`width > 768px`, `width >= 768px` 等） |
| `device_pixel_ratio` | `1.0` | `resolution`, `min-resolution`, `device-pixel-ratio`, `-webkit-min-device-pixel-ratio` |
| `prefers_color_scheme` | `ColorScheme::Light` | `(prefers-color-scheme: light \| dark)` |
| `prefers_reduced_motion` | `ReducedMotion::NoPreference` | `(prefers-reduced-motion: no-preference \| reduce)` |
| `pointer` | `PointerType::Fine` | `(pointer: none \| coarse \| fine)` |
| `hover` | `HoverCapability::Hover` | `(hover: none \| hover)` |
| `scripting` | `Scripting::Enabled` | `(scripting: none \| enabled)` |

同时支持媒体类型（`all`、`screen`、`print`）、逗号分隔 OR 列表、`screen and ...` / `all and ...` 前缀与 `not (...)` 取反。

## 继承与 `ComputedStyle`（`computed.rs`、`inheritance.rs`、`initial.rs`）

`ComputedStyle::resolve(cascaded, parent)` 为每个已知 `PropertyId` 解析最终 `CssValue`：

1. 显式 `CssValue::Initial` → `initial_value(prop)`。
2. 显式 `CssValue::Inherit` → 取父元素计算值（根节点回退至 `initial_value(prop)`）。
3. 显式 `CssValue::Unset` / `Revert` / `RevertLayer` → 若 `is_inherited(prop)` 为真则继承父值，否则取 `initial_value(prop)`。
4. 其余已层叠值 → 直接保留。
5. 未声明属性 → 若 `is_inherited(prop)` 为真（如 `color`、`font-size`、`font-family`、`font-weight`、`font-style`、`line-height`、`text-align`、`white-space`、`visibility`）则从 `parent` 继承，否则回退为 `initial_value(prop)`。

## 使用示例

```rust
use chromia::css_cascade::{ComputedStyle, MediaFeatures, evaluate_media_query};
use chromia::css_parser::parse_stylesheet;
use chromia::css_values::{CssValue, Display, PropertyId};
use std::collections::HashMap;

let (sheet, _) = parse_stylesheet("@media screen and (min-width: 1024px) { main { display: flex; } }");
let features = MediaFeatures::default(); // 1920x1080 桌面视口
if let chromia::css_parser::Rule::At(at) = &sheet.rules[0] {
    assert!(evaluate_media_query(&at.prelude, &features));
}

let mut cascaded = HashMap::new();
cascaded.insert(PropertyId::Display, CssValue::Display(Display::Flex));
let computed = ComputedStyle::resolve(&cascaded, None);
assert_eq!(computed.get(&PropertyId::Display), Some(&CssValue::Display(Display::Flex)));
```

## 相关文档

- [`architecture/css/parser.md`](parser.md) — 产出 `@media` 前导、`@layer` 规则与声明
- [`architecture/css/selectors.md`](selectors.md) — 提供选择器匹配与特异度
- [`architecture/css/values.md`](values.md) — 提供 `PropertyId` 与 `CssValue`
- [`architecture/layout.md`](../layout.md) — 在布局阶段消费 `ComputedStyle` 与索引后的 `LayoutRule`
