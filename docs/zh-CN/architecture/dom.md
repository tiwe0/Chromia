# DOM — 可变 Arena DOM 树、Shadow DOM 与文本提取

> **语言**：[English](../../architecture/dom.md) | 简体中文

Chromia 的 DOM 实现在单一 `chromia` 引擎 crate 内部（`crates/chromia/src/dom/` 与 `crates/chromia/src/dom_text.rs`），采用 **AGPL-3.0-or-later** / 商业 OEM 双重许可（见根目录 [`LICENSE`](../../../LICENSE) 与 [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)；上游 `browser_oxide` 的 MIT/Apache-2.0 版权声明保留于 [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md)）。HTML 解析采用宽松许可的 `html5ever 0.39` 与 `markup5ever 0.39`（MIT/Apache-2.0）。

所有核心子系统——HTML 解析器、CSS 选择器匹配器、布局引擎、V8 原生 WebIDL 绑定、Σ-Λ 拟人化交互动作与可见文本提取——都直接在该 Arena 上运行。

## 模块结构

```text
crates/chromia/src/
├── dom/
│   ├── node.rs, name.rs    # NodeId, Node, NodeData, ElementData, QualName，以及驻留的名称
│   ├── arena.rs            # Arena：创建、插入、摘除节点
│   ├── walk.rs             # 遍历一棵树，可包含或不包含 shadow tree
│   ├── hosts.rs            # Shadow root 与 <template> 的内容
│   ├── copy.rs, script.rs  # cloneNode()；<script> 的内容及其是否已执行
│   ├── base.rs             # <base href> 与绝对地址
│   ├── parse_xml.rs, namespaces.rs
│   ├── serialize.rs, serialize_xml.rs
│   └── element.rs          # 供 css_selectors 使用的 DomElement，:hover 与 popover 状态
├── view/                   # 读者看到的页面：innerText、页面文本、offsetParent
├── dom_text.rs             # 不看样式的粗略文本，用于判断服务器返回的是哪类页面
└── html_parser/            # 构建 Dom 的 html5ever TreeSink
```

脚本对 DOM 树的所有修改都经过 `js_runtime/webidl/dom/node_mutations.rs`（`insert`、`remove`、`replace`、`replace_all`、`set_text`）。只有在这里，自定义元素、MutationObserver、iframe、脚本与布局才会得知变更，因此新增 DOM 方法时不得直接调用 `Dom` 的修改函数。

## Arena 存储结构（`dom/node.rs` 与 `dom/arena.rs`）

所有节点都存放在扁平的 `Vec<Option<Node>>` 中，空出的位置会被重复使用。`NodeId` 是 4 字节的 `Copy` 句柄，`Option<NodeId>` 同样只占 4 字节：

```rust
pub struct NodeId(NonZeroU32); // from_raw / to_raw 与 u32 互转；NodeId::DOCUMENT 为 0

pub enum NodeData {
    Document,
    DocumentType { name: Box<str>, public_id: Box<str>, system_id: Box<str> },
    Element(ElementData),
    Text(String),
    Comment(String),
    ProcessingInstruction { target: String, data: String },
    DocumentFragment,
    ShadowRoot { mode: ShadowRootMode, host: NodeId, options: ShadowOptions },
}

pub struct ElementData {
    pub name: QualName, // HTML 元素的 ns 为 None；名称均为驻留字符串
    pub attrs: Vec<Attribute>,
    pub shadow_root: Option<NodeId>,
    pub popover_open: bool,
    pub hovered: bool,
    pub(crate) script_started: bool,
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

- **O(1) 树变更**：`append_child`、`insert_before` 与 `detach` 直接更新兄弟/父节点链接，无 `Rc<RefCell<...>>` 开销。
- **不会成环**：每次插入都会检查新子节点是否包含其父节点（跨越 shadow tree 与 template）。脚本会得到 `HierarchyRequestError`；Arena 自身则记录日志并跳过该次插入。
- **不使用递归**：遍历、复制、解析与序列化都使用自己的栈，页面的嵌套深度不会导致栈溢出。遍历在 `WALK_LIMIT = 2_000_000` 个节点后结束。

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

## 页面文本（`view/`）

引擎输出的所有文本都由同一处代码生成：`innerText`、`Page::text_content()`、`Page::extract()` 的 `text` 字段，以及定位到的元素的文本。只需遍历一次树，不执行 JavaScript，也不做布局：

- `view/walk.rs` 访问页面上会显示的节点，并解析少数几个影响阅读的属性（`display`、`visibility`、`position`、`float`、`white-space`、`text-transform`）。所用索引只包含声明了这些属性的规则，在第一次读取文本时才建立（`DocumentRules::readers`）。
- `view/lines.rs` 按浏览器的方式分行：合并空白，块级元素独占一行，表格单元格之间用制表符分隔。
- `innerText` 遍历脚本看到的树。提供给智能体的文本遍历页面实际呈现的树：shadow root 取代宿主的子节点，行尾没有空格，连续空行最多一行。

Chrome 对 218 段标记的结果保存在 `tests/chrome/inner_text.json`，`offsetParent` 的结果在 `tests/chrome/offset_parent.json`。已知差异列在 `tests/like_chrome.rs` 中。

## Zero-JS 原生 WebIDL、表单/`FileList` 与 `iframe`

Chromia 通过 **100% 原生 Rust V8 WebIDL 绑定**（`crates/chromia/src/` 下 `0` 个 `.js` 文件，详见 [`architecture/js-runtime.md`](js-runtime.md)）暴露完整的 DOM、HTML、Shadow DOM、`MutationObserver`、`ResizeObserver`、`IntersectionObserver`、`DOMParser`、`XMLSerializer`、`Range`、`TreeWalker`、`FormData` 与 `CustomElementRegistry` 接口。

- **表单与原生 `FileList`（`page_files.rs`）**：`Page::set_input_files` 在 `<input type="file">` 上构造真正的原生 WebIDL `File` 与 `FileList` 对象，将 `input.value` 更新为 `C:\fakepath\<basename>`，并派发受信任的 `input` / `change` 事件（单次最多 16 个文件、单文件 ≤ 16 MiB、总计 ≤ 32 MiB）。
- **统一 `iframe` DOM（`page_frames.rs`、`iframe.rs`）**：同源 / `srcdoc` / `about:blank` iframe 在父 Isolate 内为各自文档树托管子 `v8::Context` Realm；跨源 iframe 运行独立 `ChildIframe` 实例，拥有隔离 Arena 与 `postMessage()` 通信边界。

## 相关文档

- [`architecture/css/selectors.md`](css/selectors.md) — Selectors Level 4 匹配（`:hover`、`:scope`、`:popover-open`、`:has()`）
- [`architecture/layout.md`](layout.md) — 基于 `Dom` 的盒模型布局与 `getBoundingClientRect()` 计算
- [`architecture/js-runtime.md`](js-runtime.md) — V8 158 原生 WebIDL 绑定与弱引用槽生命周期
