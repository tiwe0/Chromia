# 基准测试 — 反爬语料库渲染与子资源缓存

> **语言**：[English](../../reference/benchmark.md) | 简体中文

Chromia 从两个维度衡量真实表现：(1) 针对 **126 个商业防护站点语料库**（Cloudflare、Akamai、DataDome、PerimeterX、Kasada、Shape/F5、AWS WAF 等）的端到端渲染评测（由引擎内置 `chromia::engine_classify` 分类），以及 (2) **单实例跨标签子资源缓存**（`SubresourceCache`）。

**以下全部数据均来自不含任何厂商专属绕过代码的开源引擎本体**（参见 [SCOPE.md](../../../SCOPE.md) 与 [guides/challenges.md](../guides/challenges.md)）。

## 1. 反爬语料库评分标准

存在两种统计口径，结果通常相差约 4 个站点。正文主指标始终采用**严格口径**：

- **严格口径 — 实际渲染内容 `≥ 15 KB`。** 与评测套件中的 `ChallengeVerdict::Pass` 对齐，可过滤未完成水合（hydration）的 SPA 空壳。
- **宽松口径 — 仅凭 `L3-RENDERED` 标签（不限体积）。** 会高估约 10–15 个仅向任意 HTTP 客户端返回 2–13 KB 引导壳的 CSR SPA 站点（例如 `duolingo` 返回 13.5 KB 空壳，**不计为通过**）。

说明：在 `0.2.1` 中，`Page::challenge_verdict()` 进一步结合实时 DOM 结构与运行时状态对合法短静态页（如 `example.com`）进行校准（`crates/chromia/src/page_verdict.rs`），而批量扫库脚本为保持历史可比性仍以 `len >= 15000` 计分。像 `areyouheadless.com` 这样完整页面本身仅 3.6 KB 的站点属于严格口径假阴性，并非被拦截。

## 2. 历史 126 站点干净环境实测（2026-06-05，`deno_core 0.403` / V8 149）

Release 构建、同机器、同出口 IP、同小时完成。表中名称记录该次 2026-06-05 实测实际发出的身份；`0.2.1` 已升级至 **`deno_core 0.415` / V8 158** 并将主预设更新为 **Chrome 160**（`chrome_160_*`、`pixel_9_pro_chrome_160`），同时保留 `chrome_148_*` 兼容别名。

| 配置文件（2026-06-05 实测） | 通过数 / 126（`≥ 15 KB`） | 宽松 `L3` 标签 |
|---|--:|--:|
| `chrome_148_macos` | **115** | 119 |
| `firefox_135_macos` | **113** | 117 |
| `pixel_9_pro_chrome_148` | **114** | 117 |
| `iphone_15_pro_safari_18` | **118** | 121 |
| **四配置路由并集（best-of-4）** | **119** | 122 |

“路由并集”指按域名选择最合适的配置，这也是生产抓取管线的常规策略（`≥ 15 KB` 并集覆盖 **119/126**）。

### 6 个硬剩余站点（该次实测）

| 站点 | 防护类型 | 观测原因 |
|---|---|---|
| `canadagoose.com` | Kasada | 开源工具目前均无法从零稳定通过 Kasada（挑战超时） |
| `hyatt.com` | Kasada | 同上 |
| `realtor.com` | Kasada | 全部配置均停留在 `ScriptChallenge-CHL` 拦截页 |
| `etsy.com` | DataDome | 交互式 Device-Check / 人机验证（明确超出项目范围） |
| `duolingo.com` | CSR SPA | 渲染约 13.5 KB 引导壳，未完成客户端水合 |
| `wildberries.ru` | WBAAS | 该次运行落入约 1.8 KB 间歇性拦截页 |

同一批次中的配置分化 / Akamai 波动说明：

- **`adidas.com`** 通过路由通过（`chrome` 完整渲染 1.52 MB 商店页；其余配置在不利风控掷骰下收到 2.5 KB 拦截页）。
- **`homedepot.com`** 在可工作的 Akamai **sec-cpt** 掷骰下通过路由渲染约 1.1 MB（页面内 SHA-256 PoW 在 V8 上耗时约 131 s，落在默认 140 s `CHROMIA_SECCPT_BUDGET_MS` 预算内；复现时单站超时建议 ≥ 200 s）。`adidas` 与 `homedepot` 均受风控掷骰影响，路由并集 **118–119** 是中心趋势而非每次必现常量。

### 历史引擎迁移说明（`deno_core 0.403`）

此前迁移中定位并修复的三项问题在 `0.2.1` 中持续生效：(1) `op_fetch` 与 `op_timer_sleep` 使用 `async(deferred)` 而非 `async(lazy)`，保持异步收敛节奏；(2) `performance.memory` 按 100 KB 量化并在单页内保持稳定；(3) `document.currentScript` 将 `.src` 解析为绝对 URL，供 PoW 脚本定位自身。

## 3. 单实例跨标签 `SubresourceCache`（`0.2.1`）

在 `0.2.1` 中，每个浏览器实例的 `SharedBrowserContext` 内置有界内存 LRU 缓存（`crates/chromia/src/net/subresource_cache.rs`），用于缓存 `200 OK` 且带 `immutable` 或 `Cache-Control: max-age` 的静态子资源（`Script`、`Stylesheet`、`Font`、`Image`）：

| 参数 | 规格（`0.2.1`） |
|---|---|
| 单实例默认容量上限 | **64 MiB**（`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`） |
| 单实例最大条目数 | **4,096**（`MAX_SUBRESOURCE_CACHE_ENTRIES`） |
| 单条静态资源体积上限 | **4 MiB**（`MAX_SUBRESOURCE_CACHE_ENTRY_BYTES`） |
| 最大 TTL / `immutable` 默认值 | **24 小时**（`86,400 s`） |
| 命中复制开销 | **O(1)**（`bytes::Bytes::clone`，零网络 I/O） |
| 隔离边界 | 仅在同一实例的多标签间共享；**绝不**跨实例/跨配置共享 |

在离线多标签集成测试（`crates/chromia/tests/wave_a_network.rs` 与 `python/tests/test_sdk_alignment.py`）中，同一实例打开第二个标签访问携带 `Cache-Control: public, max-age=3600, immutable` 的 JS/CSS 资源时，**100%** 静态资源直接从内存命中（`0` 次重复回源、`hits > 0`、`bytes_used > 0`）；而独立的新 `Browser` 实例初始 `hits == 0` 并重新回源。可通过 `subresource_cache_stats()` / `GET /api/v1/instances/{id}/network/stats`（`subresource_cache` 字段）查看统计，或通过 `disable_subresource_cache: true` 按实例禁用。

## 4. 注意事项与复现命令

- **反爬响应具有波动性**：单次全量扫描仅因 WAF 风控掷骰即可波动 ±5 个站点；复现时应拉大同 IP 对同一厂商的请求间隔，避免令牌聚类引发误判。
- **随版本重新测量**：2026-06-05 表格代表当时的干净环境实测结果，并非永久承诺。
- **冷启动 vs 温池**：受保护站点评测必须使用**冷路径**（不设 `CHROMIA_SWEEP_POOL`），因为温 `PagePool` 会跳过挑战跟随循环。

```bash
# 使用当前 Chrome 160 主预设执行冷扫描：
cargo run --release -p chromia --example sweep_metrics -- chrome_160_macos corpus.json out.json

# 严格计分：统计 len >= 15000 的站点数量（而非仅看 L3-RENDERED 标签）。
```

`corpus.json` 为 `{ "cat", "name", "url" }` 对象数组。预算与堆限制调优详见 [reference/configuration.md](configuration.md)。
