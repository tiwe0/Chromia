# 布局引擎 — Taffy 盒模型与 `BudgetedLayoutTree`

> **语言**：[English](../../architecture/layout.md) | 简体中文

Chromia 的布局引擎位于 `chromia` crate 内部的 `crates/chromia/src/layout/`（采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可，见根目录 [`LICENSE`](../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)）。引擎基于 MIT 许可的 **`taffy 0.12`** 计算 CSS Block、Flexbox 与 Grid 盒模型几何尺寸，使 `getBoundingClientRect()`、`offset*`、`client*`、`scroll*`、`ResizeObserver`、`IntersectionObserver` 以及 Σ-Λ 点击/悬停坐标解析无需 GPU 合成器即可返回真实几何信息。

## 模块结构（`0.2.1`）

```text
crates/chromia/src/layout/
├── mod.rs           # 公共导出：LayoutEngine, LayoutUnit, DOMRect, LayoutRule, Viewport
├── engine.rs        # LayoutEngine：DOM + CSS 规则 → BudgetedLayoutTree、脏标记与代次追踪
├── budget_tree.rs   # BudgetedLayoutTree：64 项关联测量缓存 + 步数/耗时/深度硬性保护
├── rules.rs         # LayoutRule, LayoutRuleIndex, 非渲染标签过滤
├── resolve.rs       # ResolveContext：em/rem/vh/vw/% 与 CSS Values 4 calc() 求值
├── style_map.rs     # ComputedStyle → taffy::Style 映射
├── viewport.rs      # Viewport { width, height, device_pixel_ratio }
├── layout_unit.rs   # LayoutUnit 辅助类型
└── query.rs         # DOMRect 与 getBoundingClientRect / offset* / client* / scroll* 查询
```

## 布局管线概览

```text
Dom（主文档或 iframe 文档根）+ 已收集样式表 + 内联 style="..."
  │
  ▼  rules.rs (LayoutRuleIndex) + resolve.rs (ResolveContext) + style_map.rs
BudgetedLayoutTree (taffy::LayoutPartialTree / LayoutFlexboxContainer / LayoutGridContainer)
  │
  ▼  taffy::compute_root_layout + round_layout（受步数、耗时与深度预算约束）
query.rs (DOMRect, offsetWidth/Height, clientWidth/Height, scrollWidth/Height)
```

## `BudgetedLayoutTree`（`budget_tree.rs`）——消除深层嵌套 Flex 指数爆炸

Chromia 未直接使用 `taffy::TaffyTree`，而是在自定义扁平 Arena 结构 **`BudgetedLayoutTree`** 上实现了 `taffy` 底层树 Trait（`LayoutPartialTree`、`LayoutBlockContainer`、`LayoutFlexboxContainer`、`LayoutGridContainer`、`CacheTree`、`RoundTree`）：

1. **每节点 64 项关联测量缓存（`MAX_MEASURE_CACHE_ENTRIES = 64`）**：
   - `taffy 0.12` 内置的 9 槽直接映射缓存会将 `AvailableSpace::MaxContent` 与所有 `AvailableSpace::Definite(w)` 映射到同一槽位（不同已知宽度也会在同一槽位冲突）。在深层嵌套 `display: flex` 树（20–30+ 层，如 `x.com` 的 `react-native-web` DOM）中，交替的 `MaxContent` / `MinContent` / `Definite(w)` 测量会在每一层持续抖动，引发 $O(2^d)$–$O(3^d)$ 指数级卡顿（单次布局高达 15–31 秒）。
   - `BudgetedLayoutTree` 为 `RunMode::ComputeSize` 提供每节点最多 **64 项 `MeasureCacheKey` 关联缓存**（复刻 `x_axis_parent_size` 对 `parent_size.width` 的等价性），并为 `RunMode::PerformLayout` 保留精确 `FinalCacheKey` 槽位，将深层嵌套 Flex 布局拉回 **$O(N)$（< 5 ms）**。
2. **同步执行硬性保护阈值**：
   - 由于 Rust 布局在标签页的单线程 OS 线程上同步运行，`V8DeadlineWatcher` 与 `tokio::time::timeout` 都无法抢占失控的递归布局。
   - `BudgetedLayoutTree` 在每次布局中强制执行三道硬上限：
     - **`DEFAULT_MAX_LAYOUT_STEPS = 120_000`** 次缓存未命中求值步数
     - **`DEFAULT_MAX_LAYOUT_DURATION = 120 ms`** 墙钟耗时预算（每 `DEADLINE_CHECK_STRIDE = 256` 步采样一次时钟，避免热路径频繁系统调用）
     - **`MAX_LAYOUT_DEPTH = 96`** 最大递归布局嵌套深度
   - 触达任一预算时，设置 `budget_exceeded` 并返回有界回退尺寸，确保即便面对对抗性 CSS 树也能在有限时间内返回有限盒模型。

## 惰性计算、多文档根与 `Viewport`

- **`LayoutEngine`（`engine.rs`）**：
  - 仅在 JS 或原生交互查询几何信息且布局脏时按需重算（`needs_layout_for(root_doc, rules_len)`）。
  - 通过单调递增的 `generation: u64`（每次 `mark_dirty()` 或 `set_viewport(...)` 自增）精确触发单文档 CSS 规则缓存失效。
  - 同时支持主文档（`compute_with_rules`）与嵌套 iframe 文档（`compute_for_root_with_rules(dom, root_doc, rules)`），具备 `<!DOCTYPE ...>` 怪异模式检测与 `LAYOUT_BUILD_LIMIT = 100_000` 构建防成环上限。
- **`Viewport`（`viewport.rs`）**：
  ```rust
  pub struct Viewport {
      pub width: f32,              // 默认 1920.0（与 StealthProfile 同步）
      pub height: f32,             // 默认 1080.0（与 StealthProfile 同步）
      pub device_pixel_ratio: f32, // 默认 1.0（与 StealthProfile 同步）
  }
  ```

## JS 几何 API 映射

| JS 属性 / 方法 | 底层数据来源 |
|---|---|
| `Element.getBoundingClientRect()` | `LayoutEngine` 绝对坐标与取整盒尺寸构建的 `DOMRect`（含滚动偏移） |
| `offsetWidth` / `offsetHeight` | 边框盒宽高（content + padding + border） |
| `clientWidth` / `clientHeight` | 内边距盒宽高（content + padding） |
| `offsetTop` / `offsetLeft` | 相对包含块 / `offsetParent` 的偏移量 |
| `scrollWidth` / `scrollHeight` | 内容溢出区域尺寸 |
| `window.innerWidth` / `window.innerHeight` | 从 [`StealthProfile`](../reference/stealth.md) 同步的当前 `Viewport` 尺寸 |

## 相关文档

- [`architecture/dom.md`](dom.md) — `LayoutEngine` 消费的 Arena DOM 树
- [`architecture/css/cascade.md`](css/cascade.md) — 输入 `style_map.rs` 的计算样式
- [`architecture/memory.md`](memory.md) — 包含 `BudgetedLayoutTree` 在内的单标签页内存上限
