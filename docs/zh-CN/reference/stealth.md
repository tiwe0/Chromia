# 隐身配置文件、指纹生成与行为拟人化

> **语言**：[English](../../reference/stealth.md) | 简体中文

`StealthProfile`（`chromia::stealth::StealthProfile`）定义了 Chromia 在所有层级上一致呈现的浏览器身份：BoringSSL TLS/JA4 ClientHello、HTTP/2 `SETTINGS` 与请求头顺序、`Sec-CH-UA` Client Hints、User-Agent、`navigator`/屏幕/GPU 表面、WebGL 参数、语言/时区以及确定性 Canvas/Audio 噪声种子。

- **配置结构体**：`crates/chromia/src/stealth/profile.rs`
- **YAML/JSON 加载器**：`crates/chromia/src/stealth/config.rs`
- **内置预设与采样器**：`crates/chromia/src/stealth/presets/`（`chrome.rs`、`firefox.rs`、`mobile.rs`、`samplers.rs`）
- **贝叶斯指纹生成器**：`crates/chromia/src/stealth/generator/`
- **完整 YAML 示例**：`crates/chromia/profiles/chrome_160_macos.yaml`
- **Σ-Λ 行为引擎**：`crates/chromia/src/stealth/behavior.rs` 与 `crates/chromia/src/stealth/humanize/`

> 所有加载器均会强制执行一致性校验（`StealthProfile::validate()`），并拒绝自相矛盾的身份组合（例如 macOS User-Agent 搭配 `platform: "Win32"`，或在 Windows 上声明 Apple GPU）。指纹不一致本身就是极强的自动化特征。

## 1. 零足迹生产级隐身（`0.2.1`）

Chromia 采用**零 JS、100% 原生 Rust/V8 WebIDL** 引擎实现（`crates/chromia/src/` 下共 `0` 个 `.js` 文件）：

- **零全局对象泄漏**：绝不向页面注入 `window.__scriptErrors`、`window.__cookieWrites`、`globalThis.__jsCookies`、`Symbol.for(...)` 注册表或 `navigator.webdriver`。内部页面遥测全部存放在 `deno_core::OpState` 的纯 Rust `InternalPageState` 中。
- **原生受信任事件**：所有拟人化交互均在 Rust/V8 内部直接标记 `isTrusted === true`，不向页面暴露任何可被检测的伪造函数。
- **无 Chromium / 无 CDP 驱动**：不存在 `cdc_*` 变量、`Runtime.enable` 副作用或魔改 Chromium 痕迹。

## 2. 获取一致配置文件的四种方式

### 内置预设（`chromia::stealth::presets`）

桌面端与 Android Chrome 主预设均面向 **Chrome 160**（同时保留 `chrome_148_*` 与 `pixel_9_pro_chrome_148` 兼容别名）：

```rust
use chromia::{Page, stealth::presets};

let profile = presets::chrome_160_macos();
let page = Page::navigate_stealth("https://example.com", profile).await?;
```

| 构造函数 | 浏览器身份 |
|---|---|
| `chrome_160_windows` / `_macos` / `_linux` | Chrome 160 桌面端（`tls_impersonate: "chrome_160"`） |
| `chrome_160_ru` / `_cn` / `_de` / `_jp` | Chrome 160 桌面端（区域语言与时区） |
| `chrome_160_macos_sampled` | 一致的 Apple Silicon M3 / M3 Pro / M3 Max 硬件采样器 |
| `firefox_135_windows` / `_macos` / `_linux` | Firefox 135 桌面端（NSS TLS ClientHello、屏蔽 WebGL 厂商） |
| `pixel_9_pro_chrome_160` | Android 15 + Chrome 160（`tls_impersonate: "chrome_160_android"`） |
| `iphone_15_pro_safari_18` | iOS 18 + Safari 18（iPhone 15 Pro） |
| `random_desktop` | 随机 Chrome 160 桌面预设并刷新 Canvas/Audio 种子 |
| `with_locale(base, lang, langs, tz)` | 一致地覆盖 `language`、`languages` 与 `timezone` |

### 概率贝叶斯指纹生成器

`FingerprintGenerator::default_bayesian()` 从内置贝叶斯网络 DAG 中采样具有统计相关性的浏览器、操作系统、设备、GPU、屏幕、硬件和语言组合（同时通过 `from_network_file` / `from_network_json` 兼容 Apify/`veilus` `fingerprint-generator` JSON 网络格式），并在返回前完成跨层一致性校验：

```rust
use chromia::stealth::generator::{FingerprintGenerator, GeneratorConstraints};

let gen = FingerprintGenerator::default_bayesian();
let fp = gen.generate(
    &GeneratorConstraints::default()
        .with_operating_systems(["macos", "windows"])
        .with_browsers(["chrome"])
        .with_locales(["en-US"])
        .with_seed(42),
)?;
assert!(fp.profile.validate().is_ok());
```

### 在 Rust 中克隆并微调预设

```rust
use chromia::stealth::presets;

let mut profile = presets::chrome_160_macos();
profile.timezone = "America/Los_Angeles".into();
profile.language = "en-US".into();
profile.languages = vec!["en-US".into(), "en".into()];
profile.validate()?;
```

### 从 YAML / JSON 加载（无需重新编译）

`StealthProfile::load_from_file`（`.yaml` / `.yml` / `.json`）、`from_yaml_str` 与 `from_json_str` 会自动执行校验，并在发现不一致时返回 `ConfigError::Invalid(Vec<String>)` 列出所有违规项。可通过 `profile.to_yaml_string()?` 导出预设，或直接参考 `crates/chromia/profiles/chrome_160_macos.yaml`。

## 3. 按实例隔离的代理与 GeoIP 对齐

Chromia 严格区分进程共享客户端与多实例隔离浏览器（`InstanceManager`）：

- **直接调用 `Page::navigate`（`ProxyConfig::resolve`）**：优先级为 `CHROMIA_PROXY` > `profile.proxy` > 环境变量 `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`（遵循 `NO_PROXY`） > 操作系统代理（macOS `scutil`、Windows 注册表）。设置 `CHROMIA_NO_SYSTEM_PROXY=1` 可跳过环境变量与系统代理自动探测。
- **隔离实例（`ProxyConfig::resolve_isolated`）**：仅使用显式传入的 `CreateInstanceRequest.proxy` 或 `profile.proxy`，绝不读取 `CHROMIA_PROXY`、`HTTP(S)_PROXY` 或系统代理，彻底杜绝跨租户串流；API 返回与错误信息会自动脱敏代理凭据。
- **GeoIP 自动校准（`chromia::net::geo_probe`）**：启动时启用 `auto_calibrate_geo`（Python `align_geo=True` / Node.js `alignGeo: true`）后，实例会通过自身隔离的 `HttpClient` 探测出口 IP，并在首次导航前自动对齐 `timezone`、`language` 与 `languages`。

## 4. Σ-Λ 行为引擎与受信任交互

原生拟人化输入子系统（`crates/chromia/src/stealth/behavior.rs` 与 `humanize/`）直接在 Rust 中合成逼真且 `isTrusted === true` 的指针、鼠标、键盘、输入、下拉选择与滚轮事件：

- **鼠标运动学**：基于 Plamondon Sigma-Lognormal 多脉冲速度分解模型，以 8 ms（125 Hz）采样率遵循菲茨定律（Fitts's Law）并保持末端平滑减速。
- **击键动力学**：采用 CMU+Buffalo 双字母组（bigram）调制的按键停留与间隔时序（`keystroke_timings`），并兼容 React/Vue 受控输入框的值同步。
- **滚动模拟**：支持触控板 60 Hz 指数动量衰减或鼠标滚轮 100 px 离散刻度（对数正态间隔，`wheel_burst`）。
- **交互动作（`Page`、`InstanceHandle`、REST/WS、Python 与 Node SDK）**：`click`、`type_text`、`scroll`、`wait_for`、`hover`（实时更新 DOM/CSS `:hover` 祖先链并派发 `mouseenter`/`mouseover`/`mouseleave`）、`press`（支持 `Control+A`、`Shift+Tab` 等组合键、命名按键与重复次数）以及 `select_option`（按值/标签/索引选择并派发 `input` + `change`）。
- **确定性种子**：设置 `CHROMIA_BEHAVIOR_SEED` 可复现测试轨迹与时序；`BehaviorProfile::rng_for(stream_id)` 为每个调用点派生独立的确定性 `ChaCha20Rng` 流。

## 5. 字段参考（`StealthProfile`）

标有 **（可选）** 的字段拥有 serde 默认值，可在 YAML/JSON 中省略。

### 身份与 Client Hints
| 字段 | 类型 | 说明 |
|---|---|---|
| `user_agent` | `String` | 必须包含 `<major>.0.0.0`（Chrome UA 缩减格式）或 `<major>.0`（Firefox 格式）。 |
| `browser_name`, `browser_version` | `String` | 如 `"Chrome"`、`"160.0.8195.45"`（用于 `Sec-CH-UA-Full-Version-List`）。 |
| `os_name`, `os_version`, `platform` | `String` | 必须一致（`Windows`→`Win32`、`macOS`→`MacIntel`、`Linux`→`Linux*`）。 |
| `vendor`, `vendor_sub`, `product_sub`, `app_version` | `String` | 对应 `navigator.vendor`（Firefox 为 `""`）、`productSub`、`appVersion`。 |
| `cpu_architecture`, `cpu_bitness` | `String` **（可选）** | `"x86"`/`"arm"`（`arm` 仅限 macOS/Android/ChromeOS）；`"64"`/`"32"`。 |
| `platform_version`, `ua_model`, `ua_wow64` | **（可选）** | Linux Chrome 必须为空 `platform_version`；非空 `ua_model` 需触控设备。 |
| `device_class` | `DeviceClass` **（可选）** | `Desktop`、`MobileAndroid` 或 `MobileIOS`（驱动 TLS 曲线与 `Sec-CH-UA-Mobile`）。 |

### 屏幕、硬件、GPU 与区域设置
| 字段 | 类型 | 说明 |
|---|---|---|
| `screen_{width,height,avail_width,avail_height,avail_top,color_depth}` | `u32` | 非零尺寸；校验 `inner_width <= screen_width <= outer_width` 合理性。 |
| `inner_{width,height}`, `outer_{width,height}`, `device_pixel_ratio` | `u32` / `f64` | 视口、窗口外框尺寸与 DPR（`1.0`、`2.0`、`3.0`）。 |
| `cpu_cores`, `device_memory`, `max_touch_points` | `u8` | `cpu_cores` 1–128、`device_memory` 1–64；桌面宽屏 + 精细指针拒绝 touch > 0。 |
| `webgl_vendor`, `webgl_renderer`, `gpu_profile` **（可选）** | `String` / `GpuProfile` | 厂商须与渲染器匹配；Apple GPU 仅允许在 macOS 上使用。详见 `stealth/gpu.rs`。 |
| `language`, `languages`, `timezone` | `String` / `Vec<String>` | 主 `language` 必须包含在 `languages` 中；合法 IANA 时区名。 |

### 网络、媒体与引擎行为
| 字段 | 类型 | 说明 |
|---|---|---|
| `tls_impersonate` | `String` | BoringSSL 内部 ClientHello 配置标签（如 `"chrome_160"`、`"firefox_135"`）。 |
| `allow_http3` | `bool` **（可选，默认 `false`）** | 预设默认关闭；原生 `quinn` 传输参数与真实 Chrome 存在指纹差异。 |
| `proxy` | `Option<String>` **（可选）** | `http://`、`https://`、`socks5://` 或 `socks5h://` 出口代理。 |
| `connection_effective_type`, `connection_rtt`, `connection_downlink` | `String`/`u32`/`f64` | `navigator.connection` 遥测字段。 |
| `canvas_seed`, `audio_seed` | `u64` | 确定性的 Canvas 2D / AudioContext 噪声种子。 |
| `prefers_color_scheme`, `pointer_type`, `hover_capability`, `color_gamut` **（可选）** | `String` | macOS/iOS 为 `"p3"`，其余平台为 `"srgb"`。 |
| `pdf_viewer_enabled`, `plugins_count`, `mime_types_count`, `media_devices` **（可选）** | — | 插件/MIME 计数及 `enumerateDevices` 虚拟设备列表。 |
| `has_platform_authenticator`, `conditional_mediation` **（可选）** | `bool` | WebAuthn UVPA 与条件中介能力标记。 |
| `enforce_csp` | `bool` **（可选，默认 `true`）** | 强制执行页面 CSP（运行时可通过 `CHROMIA_CSP_BYPASS=1` 覆盖）。 |

## 6. 一致性规则（`validate()`）与错误类型

`StealthProfile::validate()` 强制检查 8 项不变量：(1) `user_agent` 包含缩减主版本号，(2) OS 与 `platform` 一致，(3) 触控与桌面精细指针不冲突，(4) GPU 厂商/渲染器/OS 一致，(5) 非零屏幕与窗口尺寸合法，(6) CPU/内存范围合法，(7) `language ∈ languages`，(8) Client Hints（`cpu_architecture`、`cpu_bitness`、`ua_wow64`、Linux 空 `platform_version`、移动端 `ua_model`）合法。

`ConfigError` 枚举（`crates/chromia/src/stealth/config.rs`）：`Io`、`UnknownFormat`、`Yaml`、`Json`、`Invalid(Vec<String>)`。
