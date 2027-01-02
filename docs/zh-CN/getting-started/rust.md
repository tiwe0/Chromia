# 快速上手（Rust）

> **语言**：[English](../../getting-started/rust.md) | 简体中文

**Chromia**（`v0.3.4`）是一款使用 Rust（2024 edition，MSRV 1.91）从零构建的隐匿无头浏览器引擎：内置真实 HTML5/CSS/DOM/布局管线、V8 158.1.0（`deno_core 0.415`）100% 原生 Rust/V8 WebIDL（`crates/chromia/src/` 下 `0` 个 JS 补丁文件）、BoringSSL（`boring2 4.15`）TLS/HTTP2 线级仿真、多标签页 `SharedBrowserContext`、原生 Σ-Λ 拟人交互以及纯 Rust HTTP/WebSocket/下载捕获——底层无需 Chromium，也不依赖 CDP 驱动。

## 1. 添加依赖

整个浏览器引擎集中在单一 crate `chromia`（`crates/chromia`）中：

```toml
# Cargo.toml
[dependencies]
chromia = { git = "https://github.com/tiwe0/Chromia" }
tokio   = { version = "1", features = ["rt", "rt-multi-thread", "macros"] }
```

### 构建前置条件

- **Rust 1.91+**（Rust 2024 edition）、`clang` 或 `gcc`、`cmake` 以及 `libclang`/LLVM 头文件（供 `boring-sys2` / `bindgen` 使用）。
- **Linux**：需安装 `libfontconfig1-dev` 与 `libfreetype6-dev`（供 `skia-safe` 链接）。
- **首次构建**：`v8` 会下载约 130 MB 的预编译静态库并缓存于本地，后续可离线编译。
- **线程栈与测试并发**：`.cargo/config.toml` 已配置 `RUST_MIN_STACK=67108864`（64 MiB）以满足 V8 栈空间需求；运行测试请使用单线程（`cargo test -- --test-threads=1`）。

`chromia` 可选 Cargo 特性：

| 特性 | 默认状态 | 说明 |
| --- | --- | --- |
| `pointer-compression` | 开启 | V8 堆占用减少约三分之一，但同一进程的所有堆共享 4 GB（macOS、Linux x64）。 |
| `debug` | 关闭 | 启用 `Page::diagnostics` 以及有界控制台/请求/布局诊断快照（`DiagnosticsSnapshot`）。 |
| `webgl-render` | 关闭 | 链接 `glow` 与系统 `OSMesa` 软件 OpenGL，启用像素级 WebGL 渲染。 |
| `blocker` | 关闭 | 通过 Brave 的 `adblock` crate（MPL-2.0）启用可选广告/追踪器拦截。 |

## 2. 直接使用 `!Send` 的 `Page` + `LocalSet`

V8 Isolate 严格绑定单线程，因此 `Page` 与 `PagePool` 均为 `!Send`。请在单线程 Tokio 运行时配合 `LocalSet` 中调用：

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
            .unwrap();

        println!("title : {}", page.title());
        println!("bytes : {}", page.content().len());
        println!("ua    : {}", page.evaluate("navigator.userAgent").unwrap());

        match page.challenge_verdict() {
            ChallengeVerdict::Pass => println!("real content rendered"),
            v if v.is_challenge() => println!("blocked: {}", v.as_str()),
            v => println!("partial: {}", v.as_str()),
        }
    });
}
```

可直接运行仓库自带示例：

```bash
cargo run --release -p chromia --example getting_started -- https://example.com
```

### 核心 `Page` 方法

| 方法 | 说明 |
| --- | --- |
| `Page::navigate(url, profile, max_iter)` | 冷启动拟人化导航（`max_iter` 限制重定向/挑战重试次数，推荐 `5`）。 |
| `Page::navigate_pure(...)` | 非拟人化变体，适合确定性离线测试。 |
| `Page::from_html(html, Some(profile))` | 直接渲染本地 HTML 字符串，不发起网络请求。 |
| `page.url()` / `page.title()` / `page.content()` / `page.text_content()` | 获取当前 URL、`document.title`、`outerHTML` 与人看到的文本。 |
| `page.text_of(selector)` / `page.has_element(selector)` | CSS 选择器文本查询（`Option<String>`）与元素存在性检查。 |
| `page.evaluate(js)` / `page.evaluate_with_options(js, await_promise, timeout)` | 同步或等待 Promise 解析的页面 JS 执行。 |
| `page.evaluate_json(js)` / `page.evaluate_json_with_options(...)` / `evaluate_json_in_frame(...)` | 原生 V8 C++ `v8::json::stringify` 求值并返回 `serde_json::Value`（零 JS 包装、免疫被篡改的 `window.JSON.stringify`）。 |
| `page.extract(&ExtractSpec)` | 单次零 `eval` 批量结构化 DOM 提取（`base_selector`、`offset`/`limit`、13 种字段类型、上下文嵌套 `nested`/`list` 与 `iframe` 支持）。 |
| `page.locator_*(&LocatorQuery, ...)` / `page.handle_*(&ElementHandle, ...)` | 无状态 Playwright 风格链式定位器（`count`、`inspect`、`text`、`get_attribute`、`bounding_box`、`is_visible`、`scroll_into_view`、`strict` 模式、Σ-Λ 交互与 `wait_for`）及防 ABA/防导航陈旧的 `ElementHandle`。 |
| `page.challenge_verdict()` | 诚实渲染判定：`Pass`、`ThinShell`、`RenderIncomplete`、`EdgeBlock`、`SensorFail`、`ChallengeIncomplete`。 |

针对高吞吐常规网页（无 JS 挑战页），可使用 `chromia::PagePool::new(n)` 复用热启动 V8 Isolate；面对反爬挑战页请使用冷启动 `Page::navigate`。自定义挑战扩展点 `ChallengeSolver`（`Page::navigate_with_solvers`）见 [guides/challenges.md](../guides/challenges.md)。

## 3. 多实例与多标签页托管（`InstanceManager` — `Send + Sync`）

在并发异步服务（控制平面、爬虫池、工作队列）中，推荐使用 `chromia::host::InstanceManager`。该类型实现 `Clone + Send + Sync`：每个实例的每个标签页运行在独立 64 MiB V8 OS 线程上，拥有完全隔离的 `HttpClient`（独立 `CookieJar`、连接池、代理与可选出口 IP 地域校准）、共享的 `SharedBrowserContext`（Cookie、`localStorage`、`IndexedDB`、`SubresourceCache`、`NetworkInterceptor`、`DownloadInterceptor`）以及可选的 `FsProfileStore` 持久化档案。

```rust
use chromia::host::{
    ApiRequestOptions, ClickOptions, CreateInstanceRequest, CreateTabRequest,
    DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES, DownloadQuery, FrameTarget, HoverOptions,
    InstanceManager, NetworkRulesConfig, PressOptions, ResourceType, SelectOptionOptions,
    SetInputFilesOptions, UrlPattern, WsCaptureRule, WsDirectionFilter,
};
use chromia::{FsProfileStore, InputFilePayload};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let store = FsProfileStore::open("./.chromia_data")?;
    let mgr = InstanceManager::with_fs_store(16, store);

    let mut rules = NetworkRulesConfig::default();
    rules.ws_capture_rules.push(WsCaptureRule {
        id: "ws-feed".into(),
        url_pattern: UrlPattern::Glob("*/ws/*".into()),
        direction: WsDirectionFilter::Both,
        payload_pattern: None,
        max_payload_bytes: DEFAULT_WS_CAPTURE_MAX_PAYLOAD_BYTES,
        include_binary: false,
    });

    let info = mgr
        .create_instance(CreateInstanceRequest {
            profile: Some(chromia::stealth::presets::chrome_160_windows()),
            block_resource_types: vec![ResourceType::Image, ResourceType::Font],
            network_rules: Some(rules),
            ..Default::default()
        })
        .await?;
    let id = &info.instance_id;

    // 导航并打开第二个标签页（共享 CookieJar / localStorage / SubresourceCache）
    let snap = mgr.navigate(id, "https://example.com", 5).await?;
    println!("{} ({})", snap.title, snap.verdict);
    let tab2 = mgr
        .create_tab(id, CreateTabRequest { url: Some("https://example.com".into()), ..Default::default() })
        .await?;
    println!("opened tab {}", tab2.tab_id);

    // 原生 Σ-Λ 交互（触发 isTrusted === true）
    let _ = mgr.hover(id, HoverOptions::new("#menu")).await;
    let _ = mgr.click(id, ClickOptions::new("button.submit")).await;
    let _ = mgr.press(id, PressOptions::new("Enter")).await;
    let _ = mgr.select_option(id, SelectOptionOptions::by_value("#country", "jp")).await;

    // 原生文件上传注入与下载查询
    let upload = SetInputFilesOptions {
        selector: "#file-input".into(),
        files: vec![InputFilePayload::from_bytes("note.txt", Some("text/plain"), b"hello")],
        timeout_ms: None,
    };
    let _ = mgr.set_input_files(id, upload).await;
    let _downloads = mgr.get_downloads(id, &DownloadQuery::default()).await?;

    // 同源与跨域 iframe 统一操控
    let frames = mgr.list_frames(id).await?;
    if let Some(first) = frames.first() {
        let _ = mgr
            .frame_click(id, FrameTarget::by_frame_id(&first.frame_id), ClickOptions::new("button"))
            .await;
    }

    // 原生 V8 evaluate_json、无状态 Locator/ElementHandle 与零 eval 批量 extract
    let meta = mgr
        .evaluate_json_with_options(id, "({ title: document.title })", false, None)
        .await?;
    let link_q = chromia::host::LocatorQuery::new("a").first().strict(true);
    let _count = mgr.locator_count(id, link_q.clone()).await?;
    let _handle = mgr.locator_resolve_handle(id, link_q).await;
    let spec = chromia::host::ExtractSpec {
        base_selector: None,
        offset: 0,
        limit: None,
        frame: None,
        fields: [(
            "title".to_string(),
            chromia::host::ExtractField::text(Some("title")),
        )]
        .into_iter()
        .collect(),
    };
    let extracted = mgr.extract(id, spec).await?;
    println!("meta={meta} extracted={}", extracted.items);

    // 免 V8 直连 HTTP 请求（共享 TLS/H2、代理与 CookieJar）
    let api = mgr.api_request(id, ApiRequestOptions::get("https://example.com")).await?;
    println!("direct status={} cache={:?}", api.status, mgr.subresource_cache_stats(id).await?);

    mgr.destroy_instance(id, false).await?;
    Ok(())
}
```

## 4. 浏览器身份与许可证

`chromia::stealth::presets::*` 内置 Chrome 160（`chrome_160_{macos,windows,linux,ru,cn,de,jp}`、`pixel_9_pro_chrome_160`）、Firefox 135（`firefox_135_{macos,windows,linux}`）与 Safari iOS 18（`iphone_15_pro_safari_18`），并保留向后兼容的 `chrome_148_*` 别名。也可通过 `StealthProfile::load_from_file` 加载自定义 YAML/JSON（示例见 [`crates/chromia/profiles/chrome_160_macos.yaml`](../../../crates/chromia/profiles/chrome_160_macos.yaml)），或使用 `chromia::stealth::generator::FingerprintGenerator` 采样一致性指纹。

Chromia 采用 **GNU AGPL v3.0 或更高版本**（`AGPL-3.0-or-later`，见 [`LICENSE`](../../../LICENSE)）与 **商业 / OEM 许可**（见 [`COMMERCIAL_LICENSE.md`](../../../COMMERCIAL_LICENSE.md)）双重许可；上游 `browser_oxide` 的 MIT 与 Apache-2.0 声明保留于 [`THIRD_PARTY_NOTICES.md`](../../../THIRD_PARTY_NOTICES.md)。

## 下一步阅读

- [guides/network-and-files.md](../guides/network-and-files.md) — HTTP/WS 捕获、Mock、`APIRequestContext`、`SubresourceCache`、上传与下载
- [guides/interactions-and-iframes.md](../guides/interactions-and-iframes.md) — 多标签页 `SharedBrowserContext`、Σ-Λ 交互与统一 `iframe` 定位
- [guides/profiles.md](../guides/profiles.md) — 预设档案、贝叶斯生成器与持久化存储
- [guides/challenges.md](../guides/challenges.md) — 渲染判定体系与 `ChallengeSolver`
- [guides/stealth-faq.md](../guides/stealth-faq.md) — 隐匿能力与边界说明
- [guides/debugging.md](../guides/debugging.md) — `--features debug`、`/ui` 检查器与错误码
- [guides/cdp.md](../guides/cdp.md) — Puppeteer/Playwright CDP 兼容层
- [reference/benchmark.md](../reference/benchmark.md) — 实测通过率与缓存指标
