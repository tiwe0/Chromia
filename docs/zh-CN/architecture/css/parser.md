# CSS 解析器 — CSS Syntax Level 3 词法分析器与支持嵌套的语法解析器

> **语言**：[English](../../../architecture/css/parser.md) | 简体中文

Chromia 的 CSS 词法分析器与语法解析器位于 `chromia` crate 内部的 `crates/chromia/src/css_parser/`。

## 许可证与依赖考量

Chromia 本体采用 **GNU AGPL v3.0 或更高版本**（`AGPL-3.0-or-later`，见根目录 [`LICENSE`](../../../../LICENSE)）与 **商业 / OEM 许可**（[`COMMERCIAL_LICENSE.md`](../../../../COMMERCIAL_LICENSE.md)）双重许可，上游 `browser_oxide` 的 MIT/Apache-2.0 声明保留在 [`THIRD_PARTY_NOTICES.md`](../../../../THIRD_PARTY_NOTICES.md)；同时 `deny.toml` 要求所有第三方依赖仅使用宽松许可证（MIT、Apache-2.0、BSD、ISC、Zlib、Unicode-3.0）。采用纯安全 Rust 从零实现 CSS 语法解析，可避免引入 Servo `cssparser`（MPL-2.0）等弱著佐权依赖，确保商业双重许可干净合规。

## 规范范围

实现 [CSS Syntax Level 3](https://www.w3.org/TR/css-syntax-3/) 与 [CSS Nesting Level 1](https://www.w3.org/TR/css-nesting-1/)：

1. **零拷贝词法分析器（§4）**：直接从 `&str` 借用并流式产出 `Token<'a>`，并提供 `resolve_escapes` 处理 CSS 转义序列。
2. **容错语法解析器（§5 + Nesting）**：解析样式表、限定规则（qualified rule）、@ 规则、声明（含 `!important`）、函数与简单块（`{}`、`[]`、`()`）。解析器边读记号边解析；引擎逐条取出规则（`Parser::rules`），由 `layout/sheet_parse.rs` 转成页面间共享的形式，因此大型样式表的语法树不会整棵留在内存里。
3. **原生 CSS 嵌套**：`QualifiedRule` 与 `Block::DeclarationBlock` 支持属性声明与嵌套规则交错出现（如 `& .child`、隐式选择器嵌套、嵌套 `@media`/`@layer`）。

具体属性值的语义解析在 [`architecture/css/values.md`](values.md)，选择器解析与匹配在 [`architecture/css/selectors.md`](selectors.md)，层叠与 @ 规则求值在 [`architecture/css/cascade.md`](cascade.md)。

## 模块结构（`0.2.1`）

```text
crates/chromia/src/css_parser/
├── mod.rs          # 公共入口：parse_stylesheet, parse_declaration_list 与类型重导出
├── source.rs       # 输入预处理（§3.3）与 SourceLocation { offset, line, column }
├── token.rs        # Token<'a>, TokenKind, resolve_escapes
├── tokenizer.rs    # 流式 CSS Syntax §4 词法分析器
├── ast.rs          # Stylesheet, Rule, QualifiedRule, AtRule, Block, Declaration, ComponentValue
├── parser.rs       # CSS Syntax §5 + CSS Nesting 递归下降解析器
├── plain.rs        # 去掉注释与多余空白的选择器和条件
└── error.rs        # 带源码位置的非致命 ParseError
```

## 词法记号覆盖（CSS Syntax §4）

| Token 类型 | 示例 | 规范章节 |
|---|---|---|
| `Ident` | `color`, `--custom-prop` | §4.3.11 |
| `Function` | `rgb(`, `var(`, `calc(`, `oklch(` | §4.3.4 |
| `AtKeyword` | `@media`, `@layer`, `@container`, `@supports`, `@property`, `@font-face` | §4.3.3 |
| `Hash` | `#fff`, `#main`（区分 ID 与非受限标志） | §4.3.6 |
| `String` | `"hello"`, `'world'` | §4.3.5 |
| `Number` / `Percentage` / `Dimension` | `42`, `50%`, `10px`, `2rem`, `100vh` | §4.3.12–14 |
| `Url` | `url(image.png)` | §4.3.6 |
| `Whitespace`, `Delim` | ` `, `\n`, `+`, `>`, `~`, `&` | §4.3.1 |
| 标点与分隔符 | `:`, `;`, `,`, `[ ]`, `( )`, `{ }` | §4 |
| `CDO` / `CDC` / `BadString` / `BadUrl` | `<!--`, `-->`, 未闭合错误恢复记号 | §4.3 |

## AST 类型（`ast.rs`）

```rust
pub struct Stylesheet<'a> {
    pub rules: Vec<Rule<'a>>,
    pub loc: SourceLocation,
}

pub enum Rule<'a> {
    Qualified(QualifiedRule<'a>),
    At(AtRule<'a>),
}

pub struct QualifiedRule<'a> {
    pub text: &'a str,                     // 选择器原文
    pub prelude: Vec<Token<'a>>,           // 选择器的记号，交给 css_selectors
    pub declarations: Vec<Declaration<'a>>,
    pub rules: Vec<Rule<'a>>,              // 嵌套限定规则与嵌套 @ 规则
    pub loc: SourceLocation,
}

pub struct AtRule<'a> {
    pub name: &'a str,                     // 不含前导 '@'
    pub prelude: Vec<ComponentValue<'a>>,
    pub text: &'a str,                     // prelude 原文
    pub block: Option<Block<'a>>,          // 语句型 @ 规则（如 @import、@charset）为 None
    pub loc: SourceLocation,
}

pub enum Block<'a> {
    RuleList(Vec<Rule<'a>>),
    DeclarationBlock {
        declarations: Vec<Declaration<'a>>,
        rules: Vec<Rule<'a>>,
    },
}

pub struct Declaration<'a> {
    pub text: &'a str,                     // 声明原文，相同的只解析一次
    pub name: &'a str,
    pub value: Vec<ComponentValue<'a>>,
    pub important: bool,
    pub loc: SourceLocation,
}
```

## 公共 API 示例

```rust
use chromia::css_parser::{Rule, parse_declaration_list, parse_stylesheet};

let (stylesheet, errors) = parse_stylesheet(
    ".card { color: black; & .title { font-weight: bold; } @media (width > 768px) { padding: 2rem; } }",
);
assert!(errors.is_empty());

for rule in &stylesheet.rules {
    if let Rule::Qualified(qr) = rule {
        // qr.prelude 保存选择器记号；qr.declarations 与 qr.rules 保存交错声明与嵌套规则
        assert_eq!(qr.declarations.len(), 1);
        assert_eq!(qr.rules.len(), 2);
    }
}

let (inline_decls, _) = parse_declaration_list("color: red !important; font-size: 16px");
assert_eq!(inline_decls.len(), 2);
```

## 错误恢复与安全性

- **前向兼容错误恢复（§3.2）**：遇到非法声明、未知 @ 规则或不匹配括号时，错误被收集到 `Vec<ParseError>`，不会中断剩余样式表的解析。错误的范围按 CSS Syntax 3 界定：声明到下一个 `;` 或所在块的末尾为止，规则到自己的块结束为止。`crates/chromia/tests/chrome/sheet_errors.json` 记录了 Chrome 159 对 134 段带错误的样式表与 `style` 属性保留了什么，引擎除 5 段外全部相同。
- **嵌套有上限**：括号与块最多嵌套 100 层，更深的部分不经递归直接跳过，任何样式表都无法耗尽栈。
- **数值有上限**：与 Blink 一致，数字到 ±3.4e38 为止，长度到约 3355 万像素为止。`1e999px` 是一个很长的长度，而不是错误。
- **零 `unsafe`**：纯安全 Rust 实现；面对恶意或截断 CSS 输入绝不 panic。
- **源码位置追踪**：每个词法记号、声明、规则与解析错误均附带 `SourceLocation`。

## 相关文档

- [`architecture/css/selectors.md`](selectors.md) — 解析并匹配 `QualifiedRule.prelude` 中的选择器
- [`architecture/css/values.md`](values.md) — 将 `Declaration.value` 解析为类型化 CSS 属性值
- [`architecture/css/cascade.md`](cascade.md) — 层叠排序、`@layer` 与 `@media` 求值
