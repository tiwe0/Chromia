# 指南：浏览器配置、持久化与多标签上下文

> **语言**：[English](../../guides/profiles.md) | 简体中文

**配置文件**（`chromia::stealth::StealthProfile`）统一定义 Chromia 在所有层级呈现的浏览器身份：BoringSSL TLS ClientHello 与 HTTP/2 指纹、请求头与 `Sec-CH-UA` Client Hints、`navigator`/`window` 属性、屏幕/GPU 目录、确定性 Canvas/Audio 种子以及时区与语言。

> 一致性是核心原则：内置预设会将 TLS、HTTP/2、请求头、GPU、屏幕与 JS 属性联动对齐，避免跨层矛盾。

## 1. 内置预设（`chromia::stealth::presets`）

主预设默认提供 **Chrome 160**（同时保留 `chrome_148_*` 与 `pixel_9_pro_chrome_148` 兼容别名）：

```rust
use chromia::stealth::presets;

// 桌面端 — Chrome 160（主预设）
presets::chrome_160_macos();    presets::chrome_160_windows();   presets::chrome_160_linux();
presets::chrome_160_ru();       presets::chrome_160_cn();
presets::chrome_160_de();       presets::chrome_160_jp();
presets::chrome_160_macos_sampled(); // 一致的 Apple Silicon M3 / M3 Pro / M3 Max 采样器

// 桌面端 — Firefox 135（真实 NSS ClientHello + 屏蔽 WebGL 厂商）
presets::firefox_135_macos();   presets::firefox_135_windows();  presets::firefox_135_linux();

// 移动端
presets::pixel_9_pro_chrome_160();  // Android 15 + Chrome 160
presets::iphone_15_pro_safari_18(); // iOS 18 + Safari 18

// 辅助函数
let de = presets::with_locale(
    presets::chrome_160_macos(),
    "de-DE",
    &["de-DE", "de", "en-US", "en"],
    "Europe/Berlin",
);
let rand_desktop = presets::random_desktop();
```

## 2. 概率贝叶斯指纹生成器

面对大规模并发场景需要各具差异又符合真实统计分布的身份时，可使用 `FingerprintGenerator::default_bayesian()`（或通过 `from_network_file` 加载外部 Apify/`veilus` JSON 网络）：

```rust
use chromia::stealth::generator::{FingerprintGenerator, GeneratorConstraints};

let gen = FingerprintGenerator::default_bayesian();
let fp = gen.generate(
    &GeneratorConstraints::default()
        .with_devices(["desktop"])
        .with_operating_systems(["macos", "windows"])
        .with_browsers(["chrome"])
        .with_locales(["en-US"])
        .with_seed(1337),
)?;
// 保证通过 StealthProfile::validate() 及跨层一致性检查。
let profile = fp.profile;
```

## 3. 自定义 YAML / JSON 配置文件

```rust
use chromia::stealth::StealthProfile;

// load_from_file 内部自动执行校验（支持 .yaml / .yml / .json）
let profile = StealthProfile::load_from_file("crates/chromia/profiles/chrome_160_macos.yaml")?;
```

完整 Schema 请参见 `crates/chromia/profiles/chrome_160_macos.yaml`，全部字段说明与校验规则见 [reference/stealth.md](../reference/stealth.md)。

## 4. 持久化配置（`FsProfileStore`）与多标签浏览器上下文共享

`chromia::profile_store::FsProfileStore` 实现了 **1 个配置 = 1 份固定指纹 + 磁盘持久化隔离状态**（`cookies`、`localStorage`、`IndexedDB`）模型，并采用原子落盘写入：

- 向 `InstanceManager`、`chromia-manager`、Python `Browser(profile_id=..., data_dir=...)` 或 Node.js `Browser.launch({ profileId, dataDir })` 传入 `profile_id` 与 `data_dir`。
- 再次以相同 `profile_id` 启动时，会自动恢复保存的 `StealthProfile` 与 `PersistedState`（并发重复打开会被 `HostError::ProfileInUse` 拦截）。
- 在同一运行实例内部，多标签 **`SharedBrowserContext`** 让全部标签（默认上限 `32`，最大 `64`）共享同一份 `StealthProfile`、`CookieJar`、实时 `localStorage` + `StorageEvent`、`IndexedDB`、`BroadcastChannel`、`SubresourceCache`（`64 MiB` LRU）以及 `HttpClient`/代理，而不同实例之间严格隔离。

## 5. 代理、`NO_PROXY` 与 GeoIP 对齐

支持协议：`http://`、`https://`、`socks5://` 与 `socks5h://`（SOCKS5 始终由远端解析域名，防止本地 DNS 泄漏）。

- **直接 `Page::navigate`（`ProxyConfig::resolve`）**：
  1. `CHROMIA_PROXY` 环境变量
  2. `StealthProfile.proxy`
  3. 环境变量 `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`（遵循 `NO_PROXY` / `no_proxy`）
  4. 操作系统系统代理（macOS `scutil --proxy`、Windows Internet Settings 及其绕过列表）
  *（设置 `CHROMIA_NO_SYSTEM_PROXY=1` 可跳过第 3–4 步。）*
- **隔离 `InstanceManager` 实例（`ProxyConfig::resolve_isolated`）**：仅使用显式传入的实例级 `proxy`（或 `profile.proxy`），绝不隐式读取 `CHROMIA_PROXY` 或环境/系统代理。
- **GeoIP 对齐**：开启 `auto_calibrate_geo`（Python `align_geo=True`、Node.js `alignGeo: true`）后，启动时通过 `chromia::net::geo_probe` 探测出口 IP，自动对齐 `timezone` 与 `language`/`languages`。

## 6. 跨配置路由策略

不同反爬租户对浏览器家族的评分存在差异，生产管线常按域名路由或按优先级回退：

```rust
use chromia::{ChallengeVerdict, Page, stealth::presets};

for make in [
    presets::chrome_160_macos,
    presets::iphone_15_pro_safari_18,
    presets::firefox_135_macos,
] {
    let mut page = Page::navigate(url, make(), 5).await?;
    if page.challenge_verdict() == ChallengeVerdict::Pass {
        return Ok(page);
    }
}
```

- 单个 `PagePool` 复用同一 Isolate 的配置；如需多配置并发，请为每种配置运行**独立的页面池**。
- 拉大同 IP 对同一反爬厂商的请求间隔，避免触发令牌聚类误判。
