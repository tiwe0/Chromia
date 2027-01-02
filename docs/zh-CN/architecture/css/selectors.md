# CSS 选择器 — Selectors Level 4 解析器与匹配引擎

> **语言**：[English](../../../architecture/css/selectors.md) | 简体中文

Chromia 的 CSS 选择器解析器、匹配引擎与特异度计算器位于 `chromia` crate 内部的 `crates/chromia/src/css_selectors/`。

## 许可证与依赖考量

作为 Chromia 的组成部分（采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可，见根目录 [`LICENSE`](../../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../../COMMERCIAL_LICENSE.md)；上游 `browser_oxide` 的 MIT/Apache-2.0 声明保留在 [`THIRD_PARTY_NOTICES.md`](../../../../THIRD_PARTY_NOTICES.md)），本模块在 [`css_parser`](parser.md) 之上以纯安全 Rust 从零构建，从而避免引入 Servo `selectors`（MPL-2.0）等依赖（`deny.toml` 仅允许宽松许可第三方依赖）。

## 规范范围

实现 [Selectors Level 4](https://www.w3.org/TR/selectors-4/)：

1. **选择器解析器**：将选择器列表解析为强类型 AST（`parse_selector_list` 以及面向 `:is()`/`:where()` 的宽容模式 `parse_selector_list_forgiving`）。
2. **自右向左匹配器**：基于泛型 `Element` trait 对任意 DOM 树执行匹配与查询（`matches_selector`、`matches_any`、`query_selector`、`query_selector_all`）。
3. **特异度计算器（§17）**：通过 `compute_specificity` 计算 `(a, b, c)` 特异度元组。

## 模块结构

```text
crates/chromia/src/css_selectors/
├── mod.rs          # 公共导出：Element, parse_selector_list*, matches_*, query_selector*, compute_specificity
├── ast.rs          # SelectorList, Selector, Component, SimpleSelector, PseudoClass, PseudoElement, Combinator
├── element.rs      # 泛型 Element trait（标识、属性、树遍历、:scope、:hover、:popover-open、表单状态）
├── parser.rs       # 复用 css_parser 词法流的选择器解析器
├── pseudo.rs       # Chrome 认得的伪类与伪元素，以及每个伪元素后面能跟什么
├── nth.rs          # An+B 微语法解析器（odd, even, 3n+1, -n+6 等）
├── matching.rs     # 自右向左复杂选择器匹配与 DOM 树查询遍历
├── relative.rs     # :has()
├── effort.rs       # 在长时间的查找中记住结果，并随脚本一起结束
├── attribute.rs    # 属性值的比较
├── specificity.rs  # Selectors Level 4 §17 特异度计算
└── error.rs        # SelectorParseError
```

元素自身的信息在 `dom/element.rs`，语言和文字方向在 `dom/language.rs`，在众多兄弟元素中的位置在 `dom/places.rs`。

## 支持的语法

| 类别 | 支持特性 |
|---|---|
| **简单选择器（§5）** | 类型（`div`、`*\|div`、`\|div`）、通配（`*`）、类（`.foo`）、ID（`#bar`）、嵌套（`&`）、属性存在与运算符（`=`、`~=`、`\|=`、`^=`、`$=`、`*=`）、大小写标志（`i` / `s`） |
| **组合器（§16）** | 后代（`A B`）、子代（`A > B`）、紧邻兄弟（`A + B`）、后续兄弟（`A ~ B`） |
| **用户交互与 UI 状态** | **`:hover`**（真实 DOM 悬停态）、`:active`、`:focus`、`:focus-within`、`:focus-visible`、**`:popover-open`**、`:target` |
| **链接与语言** | `:any-link`、`:link`、`:visited`、`:lang(...)`、`:dir(...)` |
| **输入与表单状态** | `:enabled`、`:disabled`、`:checked`、`:default`、`:indeterminate`、`:required`、`:optional`、`:read-write`、`:read-only`、`:valid`、`:invalid`、`:user-valid`、`:user-invalid`、`:in-range`、`:out-of-range`、`:placeholder-shown` |
| **树结构伪类（§14）** | `:root`、`:scope`、`:empty`、`:first-child`、`:last-child`、`:only-child`、`:nth-child(An+B)`、`:nth-last-child(An+B)`、`:first-of-type`、`:last-of-type`、`:only-of-type`、`:nth-of-type(An+B)`、`:nth-last-of-type(An+B)` |
| **函数式伪类（§4）** | `:is(...)`、`:where(...)`（宽容选择器列表；`:where` 特异度为 `0`）、`:not(...)`、`:has(...)`、`:nth-child(An+B of ...)` |
| **伪元素（§15）** | Chrome 认得的都合法，CSS 2 的那几个也可以只写一个冒号。它们从不匹配元素 |

## 与 Chrome 答案一致

`crates/chromia/tests/chrome/selectors.json` 记录了 Chrome 159 对 558 个选择器的回答：是否合法，以及在查询和样式表中匹配页面里的哪些元素。`languages.json` 对应 `:lang()` 与 `:dir()`，`pseudo_elements.json` 对应所有伪元素名称及其后可以跟随的内容，`namespaces.json` 对应 XML 与 HTML 中的名称。`cargo test --test like_chrome` 将它们与引擎逐条比较，没有差异。

## 真实的 `:hover`、`:popover-open` 与 `:scope` 匹配

Chromia 将真实 DOM 交互状态直接接入选择器匹配引擎（`crates/chromia/src/dom/element.rs` + `css_selectors/matching.rs`）：

- **`:hover`（`Element::is_hover`）**：直接读取 [`Dom`](../dom.md) 上的 `ElementData.hovered`。调用原生 Σ-Λ `hover(selector)`（或派发指针移动）会经由 `set_hovered_element` 在目标元素及其扁平树祖先链（跨越 Shadow Host）上设置 `hovered = true`；当悬停节点从 DOM 摘除时，`clear_subtree_transient_state` 会自动清除残留 `:hover` 状态，确保 CSS 悬停菜单、提示框与 `:hover` 选择器表现与桌面浏览器一致。
- **`:popover-open`（`Element::is_popover_open`）**：读取 `ElementData.popover_open`，节点摘除时同样自动清除。
- **`:scope`（`Element::is_scope` / `with_self_as_scope`）**：明确区分文档根匹配（`ScopeMode::DocumentRoot`，此时 `:scope` 等价于 `:root`）与元素作用域查询（`ScopeMode::Element(id)`，用于 `el.querySelector(":scope > li")`、`el.matches` 与 `el.closest`）。

## 泛型 `Element` Trait（`element.rs`）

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

    // 实时伪类状态钩子（默认 false，由 DomElement 覆写）
    fn is_hover(&self) -> bool { false }
    fn is_popover_open(&self) -> bool { false }
    fn is_focus(&self) -> bool { false }
    fn is_checked(&self) -> bool { false }
    // ……以及 :link, :visited, :active, :enabled, :disabled, :required, :valid 等
}
```

## 使用示例

```rust
use chromia::css_selectors::{
    compute_specificity, matches_selector, parse_selector_list, parse_selector_list_forgiving,
};

let selectors = parse_selector_list("div#main .menu:hover > a[href^='https']").unwrap();
let spec = compute_specificity(&selectors[0]);
// (a=1 个 ID, b=3 个类/属性/伪类, c=2 个类型)

// 宽容解析会丢弃非法项（用于 :is() 与 :where()）
let forgiving = parse_selector_list_forgiving("div, :invalid-pseudo((, span");
assert_eq!(forgiving.len(), 2);
```

## 关键设计决策

1. **自右向左求值**：从最右侧主体复合选择器出发，依次查看祖先与兄弟，尽早排除不匹配的元素。
2. **线性时间**：`a b c d` 有多少种选取祖先的方式，就有多少种匹配途径。匹配器只记住最后试过的那个祖先和兄弟，因此对选择器的每一部分，每个元素只看一次。`random_tests.rs` 用随机的树和选择器，把它与一个逐一尝试所有途径的简单实现作对照。
3. **不会没完没了**：选择器与这里的所有 CSS 一样，最多嵌套 100 层；发起查询的脚本用完时间后，查询随之停止。
4. **位置只数一次**：对 `:nth-child()` 等伪类，兄弟超过 32 个的元素会一起计数，结果在树改变之前一直有效。
5. **基于 Trait 解耦**：匹配逻辑仅依赖 `Element` trait，既可驱动 `DomElement`，也可配合轻量 Mock 元素做单元测试。
6. **零 `unsafe` 且复用词法器**：直接复用 `css_parser` 词法分析结果，避免重复实现 CSS 词法规则。

## 相关文档

- [`architecture/dom.md`](../dom.md) — `DomElement`、`ElementData.hovered` 与 `Dom::detach` 瞬态状态清理
- [`architecture/css/parser.md`](parser.md) — 词法分析与样式表 AST
- [`architecture/css/cascade.md`](cascade.md) — 在层叠排序中使用选择器特异度
