# Chromia 文档中心（`0.2.1`）

> **语言**：[English](../README.md) | 简体中文

欢迎来到 Chromia 文档中心——一款基于 Rust 编写的原生隐身无头浏览器引擎（Rust 2024 Edition、MSRV 1.91、V8 158 / `deno_core` 0.415、BoringSSL 4.15、零 JS 100% 原生 WebIDL），提供 Python、Node.js、REST/WebSocket、MCP 与 CDP 多端接口。

> **代码仓库**：[`tiwe0/Chromia`](https://github.com/tiwe0/Chromia) ·
> **许可证**：[MITNC-1.1](../../LICENSE)（`LicenseRef-MITNC-1.1`，源码可用；上游 `browser_oxide` 声明完整保留于 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)）

---

## 快速上手（SDK 与控制面）

| 接入方式 | 安装 / 入口 | 文档 |
|---|---|---|
| **Python（`chromia`）** | `pip install chromia`（PyPI `0.2.1`，Python 3.8+） | [getting-started-python.md](getting-started-python.md) · [python/README.md](../../python/README.md) |
| **Node.js（`chromia-browser`）** | `npm install chromia-browser`（npm `0.2.1`，Node ≥ 18） | [getting-started-node.md](getting-started-node.md) · [node/README.md](../../node/README.md) |
| **Rust（`chromia`）** | 单一引擎 crate（`crates/chromia`） | [getting-started-rust.md](getting-started-rust.md) |
| **控制面服务（`chromia-server`）** | 多租户 REST + WebSocket JSON-RPC + `--features debug` `/ui` | [crates/chromia_server/README.md](../../crates/chromia_server/README.md) |
| **MCP 服务（`chromia-mcp`）** | AI Agent / LLM 工具服务 | [crates/chromia_mcp/README.md](../../crates/chromia_mcp/README.md) |
| **LLM 上下文索引** | 精简的机器可读项目索引 | [llms.txt](../../llms.txt) |

---

## 实践指南

| 指南 | 涵盖主题 |
|---|---|
| [guides/PROFILES.md](guides/PROFILES.md) | Chrome 160 / Firefox 135 / Safari 18 预设、贝叶斯指纹生成器、`FsProfileStore` 持久化、Tier B 多标签上下文、代理与 `NO_PROXY`、GeoIP 对齐 |
| [guides/INTERACTIONS_AND_IFRAMES.md](guides/INTERACTIONS_AND_IFRAMES.md) | 多标签 `BrowserContext`、Σ-Λ 拟人化 `click`/`type`/`scroll`/`wait_for`/`hover`/`press`/`select_option`、同源与跨源 `<iframe>` 统一操作 |
| [guides/NETWORK_AND_FILES.md](guides/NETWORK_AND_FILES.md) | Wave A HTTP 捕获/拦截/Mock/`APIRequestContext`、C1 跨标签 `SubresourceCache`、WebSocket 旁路捕获、`<input type="file">` 上传与 `DownloadInterceptor` |
| [guides/CHALLENGES.md](guides/CHALLENGES.md) | `ChallengeVerdict`、实时 DOM 薄壳校准、诚实边界说明、可插拔 `ChallengeSolver` Trait |
| [guides/CDP.md](guides/CDP.md) | 兼容 Puppeteer/Playwright 的 `CdpServer`，以及 CDP、原生 SDK 与 `chromia-server` 的选型建议 |
| [guides/DEBUGGING.md](guides/DEBUGGING.md) | `--features debug` 内置 Web 检查器 `/ui`、`/diagnostics` 与 `/preview`、`CHROMIA_DEBUG_NAV`、CLI 探针与结构化错误码 |
| [guides/STEALTH_FAQ.md](guides/STEALTH_FAQ.md) | 零 JS 原生 WebIDL 对比魔改 Chromium 的优势、真实能力与诚实边界 |

---

## 配置、隐身指纹与基准测试

- [CONFIGURATION.md](CONFIGURATION.md) — 环境变量参考（`CHROMIA_NAV_BUDGET_MS`、`CHROMIA_HOST_BUDGET_MS`、`CHROMIA_HEAP_MAX_MB`、`CHROMIA_PROXY`、追踪与性能剖析标志）
- [STEALTH.md](STEALTH.md) — `StealthProfile` 完整字段参考、贝叶斯生成器、代理隔离、Σ-Λ 行为模型与 `validate()` 一致性规则
- [BENCHMARK.md](BENCHMARK.md) — 126 站点反爬语料库评测方法与历史干净环境实测结果、C1 `SubresourceCache` 规格与复现方式

---

## 机器可读 API 规范

- **OpenAPI 3.1.0（REST 控制面）：**
  - 主入口：[openapi.yaml](../openapi.yaml)
  - 拆分路径与 Schema 文件：[openapi-paths-tabs.yaml](../openapi-paths-tabs.yaml)、[openapi-schemas.yaml](../openapi-schemas.yaml)、[openapi-schemas-waves.yaml](../openapi-schemas-waves.yaml)
- **WebSocket JSON-RPC 2.0 Schema（Draft 2020-12）：**
  - 主入口：[ws-schema.json](../ws-schema.json)
  - 共享定义：[ws-schema-defs.json](../ws-schema-defs.json)
- **协议参考**：[PROTOCOL.md](PROTOCOL.md)（CDP 与 Chromia 控制面协议）

---

## 引擎架构与子系统内部设计

| 子系统 | 技术参考 |
|---|---|
| **架构总览与工作区** | [ARCHITECTURE.md](ARCHITECTURE.md) |
| **网络栈与 TLS** | [NETWORKING.md](NETWORKING.md) |
| **JS 运行时与原生 WebIDL** | [JS_RUNTIME.md](JS_RUNTIME.md) |
| **事件循环与 SPA 加载器** | [EVENT_LOOP.md](EVENT_LOOP.md) |
| **Workers 与通信通道** | [WORKERS.md](WORKERS.md) |
| **内存、页面池与环形缓冲** | [MEMORY.md](MEMORY.md) |
| **DOM Arena 与表单** | [DOM.md](DOM.md) |
| **CSS 管线** | [CSS_PARSER.md](CSS_PARSER.md) · [CSS_SELECTORS.md](CSS_SELECTORS.md) · [CSS_VALUES.md](CSS_VALUES.md) · [CSS_CASCADE.md](CSS_CASCADE.md) |
| **布局引擎（`BudgetedLayoutTree`）** | [LAYOUT.md](LAYOUT.md) |
| **Canvas 2D 与 WebGL** | [CANVAS.md](CANVAS.md) |

---

## 项目治理与发布记录

- [README.md](../../README.md) · [README.zh-CN.md](../../README.zh-CN.md) — 项目总览（英文与简体中文）
- [CHANGELOG.md](../../CHANGELOG.md) — 版本变更记录（`0.2.1`、`0.2.0`、`0.1.x`）
- [SCOPE.md](../../SCOPE.md) — 适用范围与明确的非目标边界
- [CONTRIBUTING.md](../../CONTRIBUTING.md) — 贡献指南、DCO 签署与本地验证命令
- [SECURITY.md](../../SECURITY.md) — 安全漏洞报告策略
