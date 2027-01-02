# Chromia 文档中心（`0.3.4`）

> **语言**：[English](../README.md) | 简体中文

欢迎来到 Chromia 文档中心——一款基于 Rust 编写的原生隐身无头浏览器引擎（Rust 2024 Edition、MSRV 1.91、V8 158 / `deno_core` 0.415、BoringSSL 4.15、零 JS 100% 原生 WebIDL），提供 Python、Node.js、REST/WebSocket、MCP 与 CDP 多端接口。

> **代码仓库**：[`tiwe0/Chromia`](https://github.com/tiwe0/Chromia) ·
> **许可证**：[AGPL-3.0-or-later](../../LICENSE) / [商业 OEM 许可](../../COMMERCIAL_LICENSE.md)（上游 `browser_oxide` 声明完整保留于 [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md)）

## 目录结构

```text
docs/
├── getting-started/    # 按语言分类的快速上手指南（python、node、rust）
├── guides/             # 实践工作流指南（profiles、interactions-and-iframes、network-and-files、challenges、cdp、debugging、stealth-faq）
├── architecture/       # 引擎架构与子系统模块（overview、networking、js-runtime、event-loop、workers、memory、dom、layout、canvas、css/）
├── reference/          # 参考手册与基准测试（configuration、stealth、protocol、performance、benchmark）
├── api/                # 共享的 OpenAPI 3.1 与 WebSocket JSON-RPC 2.0 机器可读规范
└── zh-CN/              # 与英文目录结构 1:1 完全镜像的简体中文文档树
```

---

## 快速上手（SDK 与控制面）

| 接入方式 | 安装 / 入口 | 文档 |
|---|---|---|
| **Python（`chromia`）** | `pip install chromia`（PyPI `0.3.4`，Python 3.8+） | [getting-started/python.md](getting-started/python.md) · [python/README.md](../../python/README.md) |
| **Node.js（`chromia-browser`）** | `npm install chromia-browser`（npm `0.3.4`，Node ≥ 18） | [getting-started/node.md](getting-started/node.md) · [node/README.md](../../node/README.md) |
| **Rust（`chromia`）** | 单一引擎 crate（`crates/chromia`） | [getting-started/rust.md](getting-started/rust.md) |
| **控制面服务（`chromia-manager`）** | 多租户 REST + WebSocket JSON-RPC + `--features debug` `/ui` | [crates/chromia_manager/README.md](../../crates/chromia_manager/README.md) |
| **MCP 服务（`chromia-mcp`）** | AI Agent / LLM 工具服务 | [crates/chromia_mcp/README.md](../../crates/chromia_mcp/README.md) |
| **LLM 上下文索引** | 精简的机器可读项目索引 | [llms.txt](../../llms.txt) |

---

## 实践指南

| 指南 | 涵盖主题 |
|---|---|
| [guides/profiles.md](guides/profiles.md) | Chrome 160 / Firefox 135 / Safari 18 预设、贝叶斯指纹生成器、`FsProfileStore` 持久化、多标签浏览器上下文、代理与 `NO_PROXY`、GeoIP 对齐 |
| [guides/interactions-and-iframes.md](guides/interactions-and-iframes.md) | 多标签 `BrowserContext`、原生 V8 `evaluate_json`、流式 `Locator` 与防 ABA `ElementHandle`、零 `eval` 批量 `extract`、Σ-Λ 拟人交互以及同源/跨域 `<iframe>` 统一操作 |
| [guides/network-and-files.md](guides/network-and-files.md) | HTTP 捕获/拦截/Mock/`APIRequestContext`、单实例跨标签 `SubresourceCache`、WebSocket 旁路捕获、`<input type="file">` 上传与 `DownloadInterceptor` |
| [guides/challenges.md](guides/challenges.md) | `ChallengeVerdict`、实时 DOM 薄壳校准、诚实边界说明、可插拔 `ChallengeSolver` Trait |
| [guides/cdp.md](guides/cdp.md) | 兼容 Puppeteer/Playwright 的 `CdpServer`，以及 CDP、原生 SDK 与 `chromia-manager` 的选型建议 |
| [guides/debugging.md](guides/debugging.md) | `--features debug` 内置 Web 检查器 `/ui`、`/diagnostics` 与 `/preview`、`CHROMIA_DEBUG_NAV`、CLI 探针与结构化错误码 |
| [guides/stealth-faq.md](guides/stealth-faq.md) | 零 JS 原生 WebIDL 对比魔改 Chromium 的优势、真实能力与诚实边界 |

---

## 配置、隐身指纹与基准测试

- [reference/configuration.md](reference/configuration.md) — 环境变量参考（`CHROMIA_NAV_BUDGET_MS`、`CHROMIA_HOST_BUDGET_MS`、`CHROMIA_HEAP_MAX_MB`、`CHROMIA_PROXY`、追踪与性能剖析标志）
- [reference/stealth.md](reference/stealth.md) — `StealthProfile` 完整字段参考、贝叶斯生成器、代理隔离、Σ-Λ 行为模型与 `validate()` 一致性规则
- [reference/performance.md](reference/performance.md) — 内存、CPU 时间与速度，与 Chrome、Lightpanda、Obscura 对比
- [reference/benchmark.md](reference/benchmark.md) — 126 站点反爬语料库评测方法与历史干净环境实测结果、单实例跨标签 `SubresourceCache` 规格与复现方式

---

## 机器可读 API 规范

- **OpenAPI 3.1.0（REST 控制面 — 85 条路径 / 95 个操作）：**
  - 主入口：[api/openapi.yaml](../api/openapi.yaml)
  - 拆分路径与 Schema 文件：[api/openapi-paths-tabs.yaml](../api/openapi-paths-tabs.yaml)、[api/openapi-paths-locator.yaml](../api/openapi-paths-locator.yaml)、[api/openapi-schemas.yaml](../api/openapi-schemas.yaml)、[api/openapi-schemas-extended.yaml](../api/openapi-schemas-extended.yaml)、[api/openapi-schemas-locator.yaml](../api/openapi-schemas-locator.yaml)
- **WebSocket JSON-RPC 2.0 Schema（Draft 2020-12 — 68 个方法）：**
  - 主入口：[api/ws-schema.json](../api/ws-schema.json)
  - 共享定义与定位器/提取规范：[api/ws-schema-defs.json](../api/ws-schema-defs.json)、[api/ws-schema-locator.json](../api/ws-schema-locator.json)
- **协议参考**：[reference/protocol.md](reference/protocol.md)（CDP 与 Chromia 控制面协议）

---

## 引擎架构与子系统内部设计

| 子系统 | 技术参考 |
|---|---|
| **架构总览与工作区** | [architecture/overview.md](architecture/overview.md) |
| **网络栈与 TLS** | [architecture/networking.md](architecture/networking.md) |
| **JS 运行时与原生 WebIDL** | [architecture/js-runtime.md](architecture/js-runtime.md) |
| **事件循环与 SPA 加载器** | [architecture/event-loop.md](architecture/event-loop.md) |
| **Workers 与通信通道** | [architecture/workers.md](architecture/workers.md) |
| **内存、页面池与环形缓冲** | [architecture/memory.md](architecture/memory.md) |
| **DOM Arena 与表单** | [architecture/dom.md](architecture/dom.md) |
| **CSS 管线** | [architecture/css/parser.md](architecture/css/parser.md) · [architecture/css/selectors.md](architecture/css/selectors.md) · [architecture/css/values.md](architecture/css/values.md) · [architecture/css/cascade.md](architecture/css/cascade.md) |
| **布局引擎（`BudgetedLayoutTree`）** | [architecture/layout.md](architecture/layout.md) |
| **Canvas 2D 与 WebGL** | [architecture/canvas.md](architecture/canvas.md) |

---

## 项目治理与发布记录

- [README.md](../../README.md) · [README.zh-CN.md](../../README.zh-CN.md) — 项目总览（英文与简体中文）
- [CHANGELOG.md](../../CHANGELOG.md) — 版本变更记录（`0.3.4`、`0.3.3`、`0.3.2`、`0.3.1`、`0.3.0`、`0.2.2`、`0.2.1`、`0.2.0`、`0.1.x`）
- [SCOPE.md](../../SCOPE.md) — 适用范围与明确的非目标边界
- [CONTRIBUTING.md](../../CONTRIBUTING.md) — 贡献指南、DCO 签署与本地验证命令
- [SECURITY.md](../../SECURITY.md) — 安全漏洞报告策略
