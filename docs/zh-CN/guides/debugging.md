# 指南：渲染调试、诊断快照与错误码

> **语言**：[English](../../guides/debugging.md) | 简体中文

当页面返回薄壳、空白、超时或被拦截时，可借助 Chromia 的按需调试能力与 CLI 探针，快速区分问题出在传输/TLS、SPA 水合、脚本异常还是反爬评分。

## 1. 生产环境零标准错误输出策略

默认生产构建的 `chromia` 与 `chromia-manager` 坚持**零冗余 stderr 输出**与**零 JS 全局变量泄漏**：

- 脚本错误、`fetch()`/`XMLHttpRequest` 日志以及 `document.cookie` 写入记录全部保存在纯 Rust `InternalPageState`（`OpState`）中，绝不污染 `window`/`globalThis`。
- 详细运行期追踪为**显式按需启用**，通过环境变量（[reference/configuration.md](../reference/configuration.md)）或编译期 `--features debug` 控制。

## 2. 内置调试 Web 检查器（`--features debug` `/ui`）

为 `chromia-manager` 开启 `--features debug` 即可启用内置 Debug Web Inspector UI 与结构化诊断接口（默认生产构建完全不编译，零额外开销）：

```bash
cargo run --release -p chromia_manager --features debug -- --bind 127.0.0.1:8787
# 在本地浏览器打开 http://127.0.0.1:8787/ui
```

仅在 `debug` feature 下编译的路由（`crates/chromia_manager/src/routes/debug.rs` 与 `debug_ui/`）：

- `GET /ui`（及 `/ui/assets/{file}`）：内嵌静态 Web 检查器页面（严格 CSP、零磁盘读取）。
- `GET /api/v1/instances/{id}/diagnostics?max_boxes=250`（及 `/tabs/{tab_id}/diagnostics`）：返回 `DiagnosticsSnapshot`，包含 `url`、`title`、`ready_state`、`verdict`、`is_challenge`、`console_logs`、`script_errors`、`fetch_log`、`cookie_writes`、`dom_stats`、`viewport` 及有界 `layout_boxes`（上限 `MAX_LAYOUT_BOXES = 500`，自动脱敏代理凭据）。
- `GET /api/v1/instances/{id}/preview`（及 `/tabs/{tab_id}/preview`）：返回净化后的沙箱 HTML（`sandbox_html`）与 `base_href` 用于实时预览。

在 Rust 中，开启 `chromia` 的 `debug` feature 后可直接调用 `page.diagnostics(max_boxes)` 获取同款 `DiagnosticsSnapshot`。

## 3. 环境变量追踪开关（`CHROMIA_DEBUG_NAV` 等）

仅在排查问题时开启（完整说明见 [reference/configuration.md](../reference/configuration.md)）：

| 变量 | 输出内容 |
|---|---|
| `CHROMIA_DEBUG_NAV=1` | 请求发送、预算/看门狗事件、挑战轮询与 Cookie 增量重试、挑战检测日志 |
| `CHROMIA_DEBUG_REDIRECTS=1` | 逐跳 HTTP 重定向解析 |
| `CHROMIA_DEBUG_CHILD_REALM=1` | 同源/子 `<iframe>` 领域执行诊断 |
| `CHROMIA_COOKIE_TRACE=1` | Cookie Jar 读写追踪 |
| `CHROMIA_CHALLENGE_TRACE=1` / `CHROMIA_SECCPT_TRACE=1` | 拦截挑战与 Akamai `sec-cpt` PoW 追踪 |
| `CHROMIA_BUILD_PROFILE=1` / `CHROMIA_WARM_PROFILE=1` / `CHROMIA_EVENT_LOOP_PROFILE=1` | 分阶段墙钟耗时剖析 |

## 4. 内置 CLI 探针示例（`crates/chromia/examples/`）

| 示例 | 用途 |
|---|---|
| `thin_probe` | 走完整 `Page::navigate` 路径并输出挂载点子节点计数、`document.readyState`、未决资源提示与 `document.body` 尾部（支持 `PROBE_JS`、`DUMP_BODY`） |
| `fetch_probe` | 不执行 JS 的原生 BoringSSL TLS + HTTP/2 请求 — 将网络/TLS 问题与 DOM/V8 渲染问题解耦 |
| `parse_probe` | 仅解析 HTML（无 JS）— 排查解析器与 DOM 结构 |
| `ja4_capture` | 打印当前 BoringSSL 发出的 TLS JA4 指纹 |
| `canvas_fp_probe` | 测量确定性 Canvas 2D 输出长度与 FNV-1a 哈希 |
| `nav_timed` | 输出导航分阶段耗时（抓取 / 引导 / 事件循环排空） |
| `classify_stdin` | 从标准输入读取 HTML 并输出 `chromia::engine_classify` 判定 |
| `sweep_metrics` | 批量运行语料库 JSON 并输出各站 `(tag, len, ms, rss)` |

```bash
# 分离网络层与渲染层问题：
cargo run --release -p chromia --example fetch_probe -- https://example.com

# 排查 SPA 薄壳渲染：
CHROMIA_DEBUG_NAV=1 PROBE_JS='document.querySelectorAll("*").length' \
  cargo run --release -p chromia --example thin_probe -- https://example.com chrome_160_macos
```

## 5. Rust 进程内检视

```rust
let mut page = chromia::Page::navigate(url, profile, 5).await?;
page.consume_and_print_logs(); // 打印捕获的 console.log/warn/error
println!("verdict : {}", page.challenge_verdict().as_str());
println!("ready   : {}", page.evaluate("document.readyState")?);
```

## 6. 结构化错误码（`HostError`、REST、Python 与 Node SDK）

| Rust `HostError` | REST 状态码与 `code` | Python 异常 | Node.js `err.code` | 含义 |
|---|---|---|---|---|
| `Timeout` | `504` `navigation_timeout` | `NavigationTimeoutError` | `ERR_CHROMIA_NAVIGATION_TIMEOUT` | 页面导航或 SPA 就绪等待超时 |
| `EvaluateTimeout` | `504` `evaluate_timeout` | `EvaluateTimeoutError` | `ERR_CHROMIA_EVALUATE_TIMEOUT` | `evaluate` / `evaluate_json` / `await_promise` 超过截止时间（`V8DeadlineWatcher`） |
| `WaitTimeout` | `504` `wait_timeout` | `WaitTimeoutError` | `ERR_CHROMIA_WAIT_TIMEOUT` | `wait_for`、`locator_wait_for`、`wait_for_response`、`wait_for_ws_frame` 或 `wait_for_download` 超时 |
| `ElementNotFound` / `Locator(NotFound)` | `404` `element_not_found` | `ElementNotFoundError` | `ERR_CHROMIA_ELEMENT_NOT_FOUND` | 选择器或定位器未匹配到任何可见/可操作元素 |
| `Locator(StrictModeViolation)` | `409` `strict_mode_violation` | `StrictModeError` | `ERR_CHROMIA_STRICT_MODE_VIOLATION` | 严格模式 `LocatorQuery` 命中了多个元素 |
| `Locator(StaleElement)` | `409` `stale_element` | `StaleElementError` | `ERR_CHROMIA_STALE_ELEMENT` | `ElementHandle` 已卸载、节点复用（ABA）或因刷新/导航失效 |
| `FrameNotFound` | `404` `frame_not_found` | `FrameNotFoundError` | `ERR_CHROMIA_FRAME_NOT_FOUND` | `FrameTarget` 未匹配或匹配歧义的 `<iframe>` |
| `TabNotFound` | `404` `tab_not_found` | `TabNotFoundError` | `ERR_CHROMIA_TAB_NOT_FOUND` | 标签 ID 不存在或已关闭 |
| `InvalidConfig` / `Locator(Invalid*)` / `Extract(Invalid*\|LimitExceeded\|MissingAttribute)` | `400` `invalid_config` | `ValueError`（`Locator`/`Extract`）/ `ChromiaError`（`InvalidConfig`） | `ERR_CHROMIA_INVALID_CONFIG` | 非法选择器、提取规格、定位器查询/参数或超出深度/数量上限 |
| `GeoProbe` | `502` `geo_probe_failed` | `ChromiaError` | `ERR_CHROMIA_ENGINE` | 启动 GeoIP 出口地址校准探测失败 |

判定标签解读见 [guides/challenges.md](challenges.md)，严格（`≥ 15 KB`）与宽松口径差异见 [reference/benchmark.md](../reference/benchmark.md)。
