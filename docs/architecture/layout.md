# Layout — Taffy Box Model & `BudgetedLayoutTree`

> **Language**: English | [简体中文](../zh-CN/architecture/layout.md)

Chromia's layout engine lives inside the `chromia` crate at `crates/chromia/src/layout/` (dual-licensed under **AGPL-3.0-or-later** / Commercial OEM, root [`LICENSE`](../../LICENSE) and [`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md)). It uses permissive MIT-licensed **`taffy 0.12`** for CSS Block, Flexbox, and Grid box computation so `getBoundingClientRect()`, `offset*`, `client*`, `scroll*`, `ResizeObserver`, `IntersectionObserver`, and Σ-Λ click/hover coordinate resolution return realistic geometry without running a GPU compositor.

The result is an approximation. Blocks, flex boxes and absolute positions are laid out. The columns of a grid, `gap`, floats, table cells, `inline-block` and elements within a line are not: they stand one below the other, as wide as their container.

## Module Layout

```text
crates/chromia/src/layout/
├── mod.rs           # Public exports: LayoutEngine, LayoutUnit, DOMRect, LayoutRule, Viewport
├── engine.rs        # LayoutEngine: DOM + CSS rules → BudgetedLayoutTree, dirty/generation tracking
├── engine_incremental.rs # The layout after a change: styles and boxes of the elements concerned
├── changes.rs       # Which elements must be styled again at the next layout
├── concerned.rs     # The elements whose style a change may concern
├── dependencies.rs  # What the rules of a document depend on besides the element itself
├── budget_tree.rs   # BudgetedLayoutTree: 64-entry associative measurement cache + step/time/depth guards
├── rules.rs         # LayoutRule, LayoutRuleIndex, non-rendered tag filtering
├── borders.rs       # Declarations of borders, also where a variable gives the width
├── resolve.rs       # ResolveContext: em/rem/vh/vw/% and CSS Values 4 calc() resolution
├── style_map.rs     # ComputedStyle → taffy::Style mapping
├── viewport.rs      # Viewport { width, height, device_pixel_ratio }
├── layout_unit.rs   # LayoutUnit helpers
└── query.rs         # DOMRect & getBoundingClientRect / offset* / client* / scroll* queries
```

## Pipeline Overview

```text
Dom (main document or iframe root) + collected stylesheets + inline style="..."
  │
  ▼  rules.rs (LayoutRuleIndex) + resolve.rs (ResolveContext) + style_map.rs
BudgetedLayoutTree (taffy::LayoutPartialTree / LayoutFlexboxContainer / LayoutGridContainer)
  │
  ▼  taffy::compute_root_layout + round_layout (bounded by step, wall-clock & depth budgets)
query.rs (DOMRect, offsetWidth/Height, clientWidth/Height, scrollWidth/Height)
```

## `BudgetedLayoutTree` (`budget_tree.rs`) — Eliminating Nested-Flex Blowups

Chromia implements `taffy`'s low-level tree traits (`LayoutPartialTree`, `LayoutBlockContainer`, `LayoutFlexboxContainer`, `LayoutGridContainer`, `CacheTree`, `RoundTree`) on a custom flat-arena **`BudgetedLayoutTree`** instead of using `taffy::TaffyTree` directly:

1. **64-Entry Associative Measurement Cache (`MAX_MEASURE_CACHE_ENTRIES = 64`)**:
   - `taffy 0.12`'s stock 9-slot direct-mapped cache maps `AvailableSpace::MaxContent` and every `AvailableSpace::Definite(w)` into the same slot (and distinct known widths into one slot). On deep nested `display: flex` trees (20–30+ levels deep, e.g., `react-native-web` on `x.com`), alternating `MaxContent` / `MinContent` / `Definite(w)` probes thrash those slots at every level, causing an exponential $O(2^d)$–$O(3^d)$ blowup (15–31 seconds per layout pass).
   - `BudgetedLayoutTree` stores up to **64 distinct `MeasureCacheKey` entries per node** for `RunMode::ComputeSize` (mirroring `x_axis_parent_size` equivalence on `parent_size.width`) plus an exact `FinalCacheKey` slot for `RunMode::PerformLayout`, bringing nested flexbox layout back to **$O(N)$ (< 5 ms)**.
2. **Synchronous Preemption Guards**:
   - Because Rust layout runs synchronously on a tab's dedicated single-threaded OS thread, neither `V8DeadlineWatcher` nor `tokio::time::timeout` can preempt an unbounded layout recursion.
   - `BudgetedLayoutTree` enforces hard limits on every layout pass:
     - **`DEFAULT_MAX_LAYOUT_STEPS = 120_000`** cache-miss evaluations
     - **`DEFAULT_MAX_LAYOUT_DURATION = 120 ms`** wall-clock budget (sampled every `DEADLINE_CHECK_STRIDE = 256` cache-miss steps to avoid hot-path clock syscalls)
     - **`MAX_LAYOUT_DEPTH = 96`** maximum recursive layout nesting depth
   - If any budget is exceeded, `BudgetedLayoutTree` sets `budget_exceeded` and returns bounded fallback sizes so every layout pass finishes deterministically even on adversarial CSS trees.

## Lazy Computation, Document Roots & `Viewport`

- **`LayoutEngine` (`engine.rs`)**:
  - Computes lazily when JS or native interactions query geometry (`needs_layout_for(root_doc, rules_len)`).
  - Tracks a monotonic `generation: u64` incremented on `mark_dirty()` and `set_viewport(...)` so per-document stylesheet caches invalidate cleanly.
  - Supports both the main document (`compute_with_rules`) and nested iframe documents (`compute_for_root_with_rules(dom, root_doc, rules)`), with quirks-mode detection (`<!DOCTYPE ...>`).
- **`Viewport` (`viewport.rs`)**:
  ```rust
  pub struct Viewport {
      pub width: f32,              // Default: 1920.0 (synced to StealthProfile)
      pub height: f32,             // Default: 1080.0 (synced to StealthProfile)
      pub device_pixel_ratio: f32, // Default: 1.0 (synced to StealthProfile)
  }
  ```

## Layout after a change

A page that changes one element and then asks for a box should not pay for all boxes. What a change may affect is found out when it happens, and the next layout visits these elements only.

- **`dependencies.rs`** reads the layout rules of a document once and notes what the style of an element may depend on besides itself: `:has()`, keys inside `:not()` and `:is()`, parts of values such as `[class*="wide"]`, `:empty`, `:defined`, the place among the siblings. Each rule is filed under the id, the class or the attribute that must change before it counts.
- **`concerned.rs`** looks up which of these rules a change can count for (an element inserted or taken out, an attribute, a text) and walks to the elements that they style: for `.open:has(+ .menu) .item` and a new `.menu` to the element before it and, if that is `.open`, to the `.item`s in it.
- **`changes.rs`** keeps the set of elements to be styled again. Everything is laid out anew if that would be as much work: more than a quarter of the boxes (at least 256), or a search that takes too long.
- **`engine_incremental.rs`** styles the elements of the set, puts new boxes into the tree, drops the cached sizes from there to the root, and lets `taffy` measure what is left.

`tests/has_layout.rs` makes random changes to random trees with random rules and compares every box with a layout from nothing. `CHROMIA_TEST_SEEDS=3000` makes 180,000 of them.

## JS Geometry API Mapping

| JS Property / Method | Backing Source |
|---|---|
| `Element.getBoundingClientRect()` | `DOMRect` from `LayoutEngine` absolute position & rounded box size, scroll-adjusted |
| `offsetWidth` / `offsetHeight` | Border-box width / height (content + padding + border) |
| `clientWidth` / `clientHeight` | Padding-box width / height (content + padding) |
| `offsetTop` / `offsetLeft` | Box offset relative to containing block / `offsetParent` |
| `scrollWidth` / `scrollHeight` | Content overflow extents |
| `window.innerWidth` / `window.innerHeight` | Active `Viewport` dimensions synced from [`StealthProfile`](../reference/stealth.md) |

## Related Documentation

- [`architecture/dom.md`](dom.md) — Arena DOM tree consumed by `LayoutEngine`
- [`architecture/css/cascade.md`](css/cascade.md) — Computed styles feeding `style_map.rs`
- [`architecture/memory.md`](memory.md) — Per-tab memory bounds including `BudgetedLayoutTree`
