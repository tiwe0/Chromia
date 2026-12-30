# 指南：挑战判定与可插拔求解器

> **语言**：[English](../../guides/challenges.md) | 简体中文

反爬网关经常在拦截页或挑战页上直接返回 HTTP `200 OK`，因此仅凭状态码无法判断是否拿到了真实内容。Chromia 会对每次渲染给出诚实的分类判定，并向嵌入方提供可插拔的 `ChallengeSolver` Trait。

## 1. 诚实渲染判定（`ChallengeVerdict`）

```rust
use chromia::{ChallengeVerdict, Page, stealth::presets};

let mut page = Page::navigate("https://example.com", presets::chrome_160_macos(), 5).await?;
let verdict = page.challenge_verdict();
println!("{} (challenge={})", verdict.as_str(), verdict.is_challenge());
```

| 判定值 | `as_str()` | `is_challenge()` | 含义 |
|---|---|:--:|---|
| `Pass` | `"pass"` | 否 | 真实内容已渲染，无挑战特征标记 |
| `ThinShell` | `"thin-shell"` | 否 | 已渲染但正文低于真实内容阈值（SPA 未水合引导壳） |
| `RenderIncomplete` | `"render-incomplete"` | 否 | 无挑战标记但页面过短或为空（重定向/空白壳） |
| `EdgeBlock` | `"edge-block"` | **是** | 存在挑战标记且正文较小 — 边缘拦截/拒绝页 |
| `SensorFail` | `"sensor-fail"` | **是** | 存在挑战标记且正文较大 — 厂商脚本运行并将遥测判为机器人 |
| `ChallengeIncomplete` | `"challenge-incomplete"` | **是** | 结构上存在挑战但未能完成清理（无通行凭证） |

### 实时 DOM 薄壳校准（`crates/chromia/src/page_verdict.rs`）

纯 HTML 静态分类（`chromia::engine_classify(&html)`）依赖体积与特征标记启发式，可能将 `https://example.com` 这类合法的极短静态页误判为 `ThinShell` 或 `RenderIncomplete`。

`Page::challenge_verdict()` 会在返回前结合实时 DOM 结构与运行时健康信号对 `ThinShell` / `RenderIncomplete` 进行校准：

- **要求干净的运行时状态**：`pending_scripts == 0`、无记录的脚本异常（`script_errors_snapshot().is_empty()`），且 JS Isolate 未被终止。
- **拒绝 SPA 空壳与 JS 门控**：若 `<noscript>` 包含“需要开启 JavaScript”文案、存在空的 SPA 挂载点（`#root`、`#app`、`#__next`、`#__nuxt`、`#svelte`、`data-reactroot`、`data-v-app`、`ng-app`）或可见文本含占位文案（`"loading..."`、`"unsupported browser"`），则绝不提升。
- **要求可见语义内容**：在剔除 `<script>`、`<style>`、`<noscript>`、`<template>` 与 `display: none` / `hidden` 节点后，语义标签（`h1`–`h6`、`p`、`article`、`main`、`section`、`pre`、`table`、`ul`/`ol`、`blockquote`、`dl`、`form`）内需具备可见文本：无脚本页面 `≥ 15` 个非空白字符；含脚本页面 `≥ 40` 个非空白字符且含正文块及标题（或 `≥ 80` 个非空白字符）。

反爬挑战类判定（`EdgeBlock`、`SensorFail`、`ChallengeIncomplete`）**绝不会**被薄壳校准提升为 `Pass`。

## 2. 诚实边界（不含厂商专属绕过代码）

Chromia 仅依靠从零构建的 BoringSSL TLS、一致指纹与 V8 158 引擎即可通过大量商业防护站点。开源仓库**不包含任何厂商专属绕过代码**：`Page::navigate` 默认注册空求解器列表，无法自清除的硬挑战会诚实返回 `ChallengeIncomplete`（参见 [SCOPE.md](../../../SCOPE.md) 与 [reference/benchmark.md](../reference/benchmark.md)）。

## 3. 扩展点：`ChallengeSolver`

嵌入方无需 fork 引擎，即可在自有 crate 中注册自定义求解器（`crates/chromia/src/challenge.rs`）：

```rust
use std::sync::Arc;
use chromia::{ChallengeKind, ChallengeSolver, Page, SolveOutcome, net};

struct MySolver;

#[async_trait::async_trait(?Send)]
impl ChallengeSolver for MySolver {
    fn name(&self) -> &'static str { "my-vendor" }

    // 可选：观察每个响应或向出站请求注入请求头。
    async fn observe_response(&self, _host: &str, _resp: &net::Response) {}
    fn prepare_request(&self, _host: &str, _headers: &mut Vec<(String, String)>) {}

    // 基于 (response, html) 的纯函数检测，无 I/O。
    fn detect(&self, _resp: &net::Response, html: &str) -> Option<ChallengeKind> {
        html.contains("my_marker").then(|| ChallengeKind::new("my-vendor", "type-a"))
    }

    // 使用实时 Page 与 HttpClient 推进求解并返回 SolveOutcome。
    async fn solve(
        &self,
        _page: &mut Page,
        _client: &net::HttpClient,
        _kind: ChallengeKind,
    ) -> SolveOutcome {
        SolveOutcome::Solved
    }
}

let solvers: Arc<[Arc<dyn ChallengeSolver>]> = Arc::from(vec![Arc::new(MySolver) as _]);
let mut page = Page::navigate_with_solvers(url, profile, 5, solvers).await?;
```

`ChallengeSolver` 本身须满足 `Send + Sync`（通过 `Arc` 跨运行时共享），而异步方法标记为 `?Send`，因为它们运行在引擎的单线程 `LocalSet` 上。

`SolveOutcome` 枚举：
- `NotApplicable` — 非该厂商挑战，引擎继续尝试下一个已注册求解器。
- `InProgress` — 已产生副作用，继续外层导航重试循环。
- `Solved` — 已获取通行凭证，引擎重新抓取目标 URL。
- `Unsolvable` — 停止重试并向上返回 `ChallengeIncomplete`。
