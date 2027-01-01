# DOM — 可变 Arena DOM 树、Shadow DOM 与文本提取

> **语言**：[English](../../architecture/dom.md) | 简体中文

Chromia 的 DOM 实现在单一 `chromia` 引擎 crate 内部（`crates/chromia/src/dom/` 与 `crates/chromia/src/dom_text.rs`），采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可（见根目录 [`LICENSE`](../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)；上游 `browser_oxide` 的 MIT/Apache-2.0 版权声明保留于 [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md)）。HTML 解析采用宽松许可的 `html5ever 0.39` 与 `markup5ever 0.39`（MIT/Apache-2.0）。

所有核心子系统——HTML 解析器、CSS 选择器匹配器、布局引擎、V8 原生 WebIDL 绑定、Σ-Λ 拟人化交互动作与可见文本提取——都直接在该 Arena 上运行。

## 模块结构（`0.2.1`）

```text
crates/chromia/src/
├── dom/
│   ├── mod.rs         # 公共导出（Dom, Node, NodeData, NodeId, ElementData, DomElement, ScopeMode）
│   ├── node.rs        # NodeId, QualName, Attribute, NodeData, ElementData, ShadowRootMode, Node
│   ├── arena.rs       # 扁平 Vec<Option<Node>> Arena、O(1) 树变更、成环保护与遍历
│   └── element.rs     # 实现 css_selectors::Element 的 DomElement、hover 与瞬态状态清理
├── dom_text.rs        # 原生 Rust 可见文本提取器（跳过 script/style/hidden/display:none）
├── html_parser/       # 将 html5ever TreeSink 接入 Dom
├── page_files.rs      # <input type="file"> 的原生 WebIDL File / FileList 注入
└── page_frames*.rs    # 统一同源（v8::Context）与跨源（ChildIframe）iframe DOM
```

## Arena 存储结构（`dom/node.rs` 与 `dom/arena.rs`）

所有节点都存放在扁平的 `Vec<Option<Node>>` 中，并通过 `free_list: Vec<usize>` 回收槽位，使用轻量 `Copy` 句柄 `NodeId(usize)` 索引：

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub(crate) usize); // NodeId::DOCUMENT == NodeId(0)；提供 from_raw / to_raw 供 u32 FFI 使用

pub enum NodeData {
    Document,
    DocumentType { name: String, public_id: String, system_id: String },
    Element(ElementData),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
    DocumentFragment,
    ShadowRoot { mode: ShadowRootMode, host: NodeId },
}

pub struct ElementData {
    pub name: QualName,
    pub attrs: Vec<Attribute>,
    pub shadow_root: Option<NodeId>,
    pub popover_open: bool,
    pub hovered: bool,
}

pub struct Node {
    pub id: NodeId,
    pub data: NodeData,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}
```

### 变更与遍历安全保障

- **O(1) 树变更**：`append_child`、`insert_before`、`detach` 与 `remove` 直接更新双向兄弟/父节点指针，无 `Rc<RefCell<...>>` 开销。
- **防成环保护**：每次插入都会通过 `is_ancestor_or_self` 检查祖先链（上限 `ANCESTOR_LIMIT = 10_000`），遇到非法自嵌套插入时记录日志并跳过，避免跨越 V8 FFI 边界发生 panic。
- **有界遍历**：树遍历辅助函数同时使用 `visited` 集合与 `WALK_LIMIT = 2_000_000` 步数上限，遇到极端畸形树时优雅返回部分结果，绝不导致进程中止。

## 瞬态状态清理（`ElementData.hovered` 与 `popover_open`）

当 `Dom::detach(id)` 将节点从父节点摘除时，会立即调用 `dom::element::clear_subtree_transient_state(self, id, old_parent)`：

1. 递归遍历 `id`、所有 Light DOM 后代以及附加的 `ShadowRoot` 子树。
2. 将每个被摘除元素的 `popover_open = false` 与 `hovered = false` 复位。
3. 若被摘除子树中存在处于悬停状态的元素，还会沿 `old_parent` 的扁平树祖先链（跨越 `ShadowRoot` → `host` 边界）向上清除 `hovered = false`，防止已移除元素让祖先节点永久卡在 `:hover` 状态。

实时悬停切换由 `set_hovered_element(dom, prev_chain, prev, next)` 驱动，严格遵循 CSS Selectors Level 4 §8.2 在 Light DOM 与 Shadow Host 祖先链上传播 `:hover` 状态。

## Shadow DOM 与扁平树集成

- `Element.attachShadow({ mode: "open" | "closed" })` 分配 `NodeData::ShadowRoot { mode, host }` 并将其 `NodeId` 保存在 `ElementData.shadow_root` 中。
- `DomElement`（`dom/element.rs`）将 `Dom` 桥接到 [`css_selectors::Element`](css/selectors.md)，同时支持文档根作用域匹配（`ScopeMode::DocumentRoot`）与元素作用域查询（`ScopeMode::Element(NodeId)`，服务于 `Element.querySelector*`、`Element.matches` 与 `Element.closest`）。
- 事件派发实现捕获、目标、冒泡三阶段，支持 `composed` 跨边界传播与 Shadow Host 目标重定向。

## 原生可见文本提取（`dom_text.rs`）

`Page::text_content()` 直接在 Rust Arena 中提取干净的可见文本，无需在 V8 中执行 JavaScript：

- 定位 `<body>`（不存在时回退至 `NodeId::DOCUMENT`），受 `MAX_DOM_WALK_STEPS = 500_000` 上限保护。
- 跳过不可见子树：`<script>`、`<style>`、`<noscript>`、`<template>`、`<head>`、带 `hidden` 属性的元素，以及内联 `style` 显式声明 `display: none`（含或不含 `!important`）的元素。
- 在块级标签（`p`、`div`、`h1`–`h6`、`li`、`tr`、`section`、`article`、`table`、`form` 等）周围插入清晰换行，分隔表格单元格（`td`/`th`），并原样保留 `<pre>` 空白字符。

## Zero-JS 原生 WebIDL、表单/`FileList` 与 `iframe`

Chromia 通过 **100% 原生 Rust V8 WebIDL 绑定**（`crates/chromia/src/` 下 `0` 个 `.js` 文件，详见 [`architecture/js-runtime.md`](js-runtime.md)）暴露完整的 DOM、HTML、Shadow DOM、`MutationObserver`、`ResizeObserver`、`IntersectionObserver`、`DOMParser`、`XMLSerializer`、`Range`、`TreeWalker`、`FormData` 与 `CustomElementRegistry` 接口。

- **表单与原生 `FileList`（`page_files.rs`）**：`Page::set_input_files` 在 `<input type="file">` 上构造真正的原生 WebIDL `File` 与 `FileList` 对象，将 `input.value` 更新为 `C:\fakepath\<basename>`，并派发受信任的 `input` / `change` 事件（单次最多 16 个文件、单文件 ≤ 16 MiB、总计 ≤ 32 MiB）。
- **统一 `iframe` DOM（`page_frames.rs`、`iframe.rs`）**：同源 / `srcdoc` / `about:blank` iframe 在父 Isolate 内为各自文档树托管子 `v8::Context` Realm；跨源 iframe 运行独立 `ChildIframe` 实例，拥有隔离 Arena 与 `postMessage()` 通信边界。

## 相关文档

- [`architecture/css/selectors.md`](css/selectors.md) — Selectors Level 4 匹配（`:hover`、`:scope`、`:popover-open`、`:has()`）
- [`architecture/layout.md`](layout.md) — 基于 `Dom` 的盒模型布局与 `getBoundingClientRect()` 计算
- [`architecture/js-runtime.md`](js-runtime.md) — V8 158 原生 WebIDL 绑定与弱引用槽生命周期
