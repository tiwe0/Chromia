<p align="center">
  <img src="assets/logo.png" alt="Chromia" width="140" />
</p>

<h1 align="center">Chromia</h1>

<p align="center">
  <strong>基于 Rust 原生内核的隐身无头浏览器引擎 —— 原生 V8 WebIDL、持久化指纹环境与多实例控制平面</strong>
</p>

<p align="center">
  <a href="README.md">English</a> · <a href="README.zh-CN.md"><strong>简体中文</strong></a>
</p>

<p align="center">
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg" alt="License: MIT OR Apache-2.0" /></a>
  <img src="https://img.shields.io/badge/built%20with-Rust%201.91+-orange.svg" alt="Rust" />
  <img src="https://img.shields.io/badge/V8-158%20(deno__core%200.415)-blue.svg" alt="V8 158" />
  <img src="https://img.shields.io/badge/identity-Chrome%20160-4285F4.svg" alt="Chrome 160" />
  <img src="https://img.shields.io/badge/Native%20WebIDL-509+-brightgreen.svg" alt="Native WebIDL: 509+" />
  <img src="https://img.shields.io/badge/bindings-Rust%20%C2%B7%20Python%20%C2%B7%20MCP%20%C2%B7%20REST%2FWS-informational.svg" alt="Bindings: Rust · Python · MCP · REST/WS" />
</p>

---

**Chromia** 是一款使用 Rust 从零构建的隐身无头浏览器引擎，集成了 Arena 内存布局的 DOM/CSS/Layout 引擎、BoringSSL TLS/JA4 指纹模拟、搭载 **509+ 原生 Rust/V8 WebIDL 接口** 的 V8 158 运行时、持久化指纹环境，以及多实例 HTTP REST / WebSocket 控制平面 —— **底层无 Chromium 进程，无 Chrome DevTools Protocol (CDP) 驱动痕迹**。

> **当前状态：pre-1.0，源码编译使用。** 尚未发布至 crates.io 或 PyPI，请通过 Cargo 与 `maturin develop` 从源码构建。采用 **MIT OR Apache-2.0** 双许可协议。

## 核心能力

- **V8 158（`deno_core` 0.415）**：完整支持 ES2025/2026（含原生 `Temporal`）、WebAssembly、JIT 与 V8 启动快照。
- **509+ 原生 Rust/V8 WebIDL 接口**：全部采用真实 `v8::FunctionTemplate` + `v8::Signature` 实现（原生 `[native code]`、严格 receiver 品牌校验、无 GC 环的 `v8::Private` 插槽、零 JS 闭包），覆盖 DOM/HTML/Forms/SVG/MathML/XML/CustomElements、Canvas 2D（`tiny-skia`）、WebGL 1/2、WebGPU、Fonts/Media/WebRTC、WebCrypto、Streams、Fetch/XHR/WebSocket/SSE/BroadcastChannel、原生 Rust `OpState` `IndexedDB`、`CacheStorage`、`Window`/`Screen`/`VisualViewport`/TrustedTypes/PaymentRequest、完整 `Navigator`/`WorkerNavigator` 生态、原生 `Intl`/`Date` 时区与语言包装、`Worker`/`SharedWorker`/`ServiceWorker*`，以及原生 V8 `v8::Context` iframe 隔离域。
  - 与本地真实 `/usr/bin/google-chrome` 148 差分对比：**Window 表面覆盖率 97.3%（934/960）**、**Worker 表面覆盖率 95.6%（285/298）**；在最终零 JS 的 Wave 10 之前，整个引擎仅余 **3 个小型 JS 引导文件（共 895 行）**。
- **Chrome 160 全栈一致性**：基于 BoringSSL（`boring2`）的 TLS/JA4 ClientHello、HTTP/1.1 + HTTP/2（HTTP/3 已接入但默认关闭，因上游 `quinn-proto` 会随机打乱传输参数顺序）、确定性 Chromium GREASE Client Hints（`Sec-CH-UA*`）实现 **HTTP ↔ Window ↔ Worker 三层字节级一致**，内置 `chrome_160_{macos,windows,linux}`、`firefox_135_{macos,windows,linux}`、`pixel_9_pro_chrome_160` 与 `iphone_15_pro_safari_18` 预设（并支持 YAML/JSON 自定义加载）。
- **持久化指纹环境与贝叶斯指纹生成器**：`ProfileConfig` 与 `FsProfileStore` 跨会话持久化 Cookies、`localStorage` 与原生 Rust `OpState` `IndexedDB`；`FingerprintGenerator` 基于贝叶斯网络生成跨层自洽的操作系统、浏览器、GPU/WebGL、屏幕几何、地区语言及确定性 Canvas/Audio 种子。
- **多实例隔离、代理与 GeoIP 自动对齐**：`chromia::host::InstanceManager` 与 `EngineHandle` 为每线程 `!Send` V8 隔离区提供 `Send + Sync` 桥接，支持按实例独立的 SOCKS5/HTTP 代理（自动脱敏凭据）及启动前 GeoIP 时区/语言自动校准。
- **`chromia-server` 控制平面与可选 Debug Web Inspector**：基于 `axum` 的版本化 `/api/v1` REST API 与 `/ws`、`/ws/instances/{id}` JSON-RPC WebSocket 协议，支持可选 Bearer Token 鉴权（`CHROMIA_API_TOKEN`），并提供按需编译的 `--features debug` 零 CDN 嵌入式调试台（`/ui`），实时查看控制台日志、JS 异常、请求瀑布、存储、布局盒模型与净化后的 DOM 预览。
- **CDP 兼容接口与 MCP 服务**：内置 Puppeteer/Playwright 兼容 CDP WebSocket 服务（`chromia::protocol::CdpServer`）以及面向 AI Agent 的 Model Context Protocol 服务（`chromia-mcp`）。

## 工作区架构

Chromia 由 **4 个 Crate** 构成（3 个位于主 Cargo Workspace，1 个独立 PyO3 Workspace）：

| Crate / 路径 | 二进制 / 包名 | 职责 |
|---|---|---|
| [`crates/chromia`](crates/chromia) | `chromia`（lib） | 核心无头浏览器引擎：HTML5 解析器（`html5ever`）、Arena DOM / Shadow DOM / 原生 iframe 域、CSS Syntax L3 / Selectors L4 / Cascade、`taffy` 布局、Canvas 2D（`tiny-skia`）、V8 158 + 509+ 原生 WebIDL 接口、BoringSSL 隐身 HTTP/2、`FsProfileStore`、贝叶斯 `FingerprintGenerator`、`EngineHandle`/`InstanceManager`、`PagePool` 与 `CdpServer`。 |
| [`crates/chromia_server`](crates/chromia_server) | `chromia-server` | 基于 `axum` 的 HTTP REST（`/api/v1/*`）与 WebSocket（`/ws`、`/ws/instances/{id}`）多实例控制平面，以及可选 `--features debug` 嵌入式调试台（`/ui`）。详见 [`crates/chromia_server/README.md`](crates/chromia_server/README.md)。 |
| [`crates/chromia_mcp`](crates/chromia_mcp) | `chromia-mcp` | 面向 AI Agent 的 Model Context Protocol 服务，提供 `fetch_page`、`evaluate` 与 `check_protection` 工具。 |
| [`crates/chromia_py`](crates/chromia_py) + [`python/chromia`](python/chromia) | `chromia`（Python） | 独立 PyO3 工作区（通过 `maturin develop` 构建），暴露 `Browser`、`Page`、`Profile` 与 `Verdict`，导航期间自动释放 GIL。 |

## 快速开始

### 1. Rust 库（`chromia`）

由于 V8 Isolate 绑定单线程（`!Send`），请在单线程 Tokio 运行时 + `LocalSet` 中使用 `Page`（若需跨线程 `Send + Sync` 句柄，请使用 `chromia::host::EngineHandle` 或 `InstanceManager`）：

```rust
use chromia::{ChallengeVerdict, Page};

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();

    local.block_on(&rt, async {
        let profile = chromia::stealth::presets::chrome_160_macos();
        let mut page = Page::navigate("https://example.com", profile, 5)
            .await
            .expect("navigation failed");

        println!("title   : {}", page.title());
        println!("ua      : {}", page.evaluate("navigator.userAgent").unwrap());
        println!("verdict : {}", page.challenge_verdict().as_str());

        if page.challenge_verdict() == ChallengeVerdict::Pass {
            println!("rendered {} bytes", page.content().len());
        }
    });
}
```

运行内置示例：

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

从 YAML/JSON 加载自定义指纹配置并持久化到本地环境存储：

```rust
use chromia::stealth::StealthProfile;
use chromia::{FsProfileStore, ProfileConfig, ProfileStorageBackend};

let profile = StealthProfile::load_from_file("crates/chromia/profiles/chrome_160_macos.yaml")?;
profile.validate().map_err(|errs| errs.join("; "))?;

let store = FsProfileStore::open("./.chromia_data")?;
let cfg = ProfileConfig::from_stealth_profile("macOS Chrome 160", profile);
store.create(&cfg)?;
```

### 2. 多实例控制平面与 Debug Web Inspector（`chromia-server`）

```bash
# 生产构建（默认不含调试接口与前端资源，/health 返回 debug_enabled: false）
cargo run --release -p chromia_server --bin chromia-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.chromia_data

# 开发调试构建（启用嵌入式调试台 http://127.0.0.1:8787/ui）
cargo run --release -p chromia_server --features debug --bin chromia-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.chromia_data
```

完整 REST、WebSocket 与 Debug Inspector 接口文档请参阅 [`crates/chromia_server/README.md`](crates/chromia_server/README.md)。

### 3. Python 绑定（源码构建）

```bash
# 在当前虚拟环境中通过 maturin 编译安装
maturin develop --release -m crates/chromia_py/Cargo.toml
```

```python
from chromia import Browser, Profile, Verdict

with Browser(profile=Profile.chrome()) as browser:
    page = browser.navigate("https://example.com")
    print(page.title, len(page.html), page.verdict)
    if page.verdict == Verdict.PASS:
        print(page.evaluate("navigator.userAgent"))
```

### 4. MCP 服务（AI Agent 接入，`chromia-mcp`）

```bash
cargo build --release -p chromia_mcp --bin chromia-mcp
```

```json
{
  "mcpServers": {
    "chromia": {
      "command": "/path/to/target/release/chromia-mcp"
    }
  }
}
```

### 5. CDP 兼容服务（Puppeteer / Playwright 直连）

```rust
use chromia::protocol::CdpServer;

let server = CdpServer::start_navigable(9222)?;
// 使用 Puppeteer 或 Playwright 连接 ws://127.0.0.1:9222
```

## 真实站点验证与基准说明

### 真实站点实测（当前 Chromia 引擎）

以下真实目标站点均已在 release / debug 构建下实测验证：

| 目标站点 | 验证内容 |
|---|---|
| `crates.io/crates/tokio` | 完整 Ember SPA 水合、动态 DOM 渲染与 API 请求 |
| `x.com/rustlang` | 复杂 SPA 引导、多域 JS 执行与动态页面渲染 |
| **CreepJS** | **22/22** 核心隐身与原型链完整性检测（原生 `[native code]`、iframe 纯净度、UA-CH） |
| **Pixelscan** | Chrome 160 浏览器 / TLS / 时区 / 硬件指纹一致性 |
| **Sannysoft** | **10/10** 经典自动化检测项（`webdriver`、plugins、languages、WebGL、permissions） |
| **BrowserLeaks** | JS / Canvas / WebGL / WebGPU / Fonts / 时区 / Client Hints 一致性 |
| **`tls.peet.ws`** | BoringSSL Chrome 160 TLS/JA4 与 HTTP/2 指纹对齐 |

### 上游历史语料库与内存基准

本仓库同时保留了上游项目的历史 126 站点反爬语料库与内存占用对比文档（单进程 Rust 对比多进程无头 Chrome，单页峰值 RSS 轻约 13×–21×，零定制绕过代码下多配置路由通过率 118/126；Kasada 仍为开源通用难点）。详细历史测试口径与说明请参阅 [`docs/BENCHMARK.md`](docs/BENCHMARK.md) 与 [`docs/MEMORY.md`](docs/MEMORY.md)。

## 构建与测试

```bash
# V8 Isolate 绑定线程，运行 Cargo 测试时请始终附带 --test-threads=1
cargo test --workspace -- --test-threads=1
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p chromia -p chromia_server --all-targets --features debug -- -D warnings
cargo fmt --all -- --check
```

## 文档导航

| 文档 | 说明 |
|---|---|
| [`docs/getting-started-rust.md`](docs/getting-started-rust.md) | Rust 快速上手、页面导航、裁决结果与 `PagePool` |
| [`docs/getting-started-python.md`](docs/getting-started-python.md) | Python 绑定（`Browser`/`Page`/`Profile`/`Verdict`） |
| [`crates/chromia_server/README.md`](crates/chromia_server/README.md) | REST API、WebSocket JSON-RPC 与 `--features debug` 调试台 |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | 引擎内部架构与模块说明 |
| [`docs/STEALTH.md`](docs/STEALTH.md) | `StealthProfile` 字段定义、YAML/JSON 加载与一致性校验 |
| [`docs/CONFIGURATION.md`](docs/CONFIGURATION.md) | 环境变量、超时、CSP 与运行参数调优 |
| [`docs/guides/PROFILES.md`](docs/guides/PROFILES.md) | 内置浏览器预设与自定义身份配置 |
| [`docs/guides/CHALLENGES.md`](docs/guides/CHALLENGES.md) | `ChallengeVerdict` 语义与 `ChallengeSolver` 扩展接口 |
| [`docs/guides/CDP.md`](docs/guides/CDP.md) | Puppeteer / Playwright 兼容 CDP 服务指南 |
| [`docs/BENCHMARK.md`](docs/BENCHMARK.md) 与 [`docs/MEMORY.md`](docs/MEMORY.md) | 上游历史语料库通过率与内存占用基准 |

## 项目来源、致谢与引用

Chromia 基于并深度扩展了 Yury Fedoseev 创建的开源 Rust 浏览器引擎 [`yfedoseev/browser_oxide`](https://github.com/yfedoseev/browser_oxide)（采用 **MIT OR Apache-2.0** 双许可），在其基础上引入了 509+ 原生 Rust/V8 WebIDL 接口、原生 V8 iframe 隔离域、Chrome 160 全栈一致性对齐、`FsProfileStore`（`IndexedDB`/Cookies/`localStorage`）持久化环境、贝叶斯指纹生成器、多实例代理与 GeoIP 自动对齐，以及 `chromia-server` REST/WebSocket 控制平面与嵌入式 Debug Web Inspector。

如果在科研或项目中使用了 Chromia，请同时引用以下两个项目：

```bibtex
@software{chromia,
  title  = {Chromia: A Rust-Native Stealth Headless Browser Engine with Native V8 WebIDL, Persistent Fingerprint Profiles, and Control Plane},
  author = {Ivory},
  year   = {2026},
  url    = {https://github.com/tiwe0/Chromia}
}

@software{browser_oxide,
  title  = {browser_oxide: A From-Scratch Stealth Headless Browser Engine in Rust},
  author = {Yury Fedoseev},
  year   = {2026},
  url    = {https://github.com/yfedoseev/browser_oxide}
}
```

## 开源许可

本项目采用以下任一许可协议（可任选其一）：

- Apache License, Version 2.0（[LICENSE-APACHE](LICENSE-APACHE)）
- MIT License（[LICENSE-MIT](LICENSE-MIT)）

请自觉遵守目标网站的服务条款、`robots.txt` 规范及请求频率限制。
