# 指南：隐身能力 FAQ — 什么是原生的，什么不是

> **语言**：[English](../../guides/stealth-faq.md) | 简体中文

Chromia 的核心判断在于：当指纹特征是专用 Rust 浏览器引擎的**原生属性**，而非在 Chromium 或 Firefox 之上打补丁伪装时，身份才最具一致性。本 FAQ 诚实说明 `0.2.1` 的技术边界。

## 为什么选择原生 Rust/V8，而不是魔改 Chrome / Firefox？

- **Chrome + CDP（Puppeteer / Playwright / stealth 插件）**：本质上是在掩盖一个为远程调试而设计的浏览器所暴露的操纵痕迹（`navigator.webdriver`、`cdc_*` 变量、`Runtime.enable` 副作用、CDP WebSocket 时序）。Chromia 不内嵌 Chromium，也不依赖 CDP 驱动。
- **零 JS、100% 原生 WebIDL（`crates/chromia/src/` 下共 `0` 个 `.js` 文件）**：全部浏览器 API 直接在 Rust/V8 中绑定，保留原生 `Function.prototype.toString` 格式，且**零全局对象泄漏**（不定义 `window.__scriptErrors`、`window.__cookieWrites` 或 `Symbol.for(...)`）。内部遥测完全存放在纯 Rust `OpState` 中。
- **单一数据源一致性**：BoringSSL TLS/JA4、HTTP/2 `SETTINGS`/伪头顺序、`Sec-CH-UA` Client Hints、`navigator`、WebGL、Canvas 2D 与 Σ-Λ 拟人化事件全部由同一份经校验的 `StealthProfile` 驱动。

## `0.2.1` 中哪些能力是真实实现的？

- **TLS 与 HTTP/2**：自有 BoringSSL 栈（`boring2` 4.15，支持 `pq-experimental` X25519+MLKEM768 与证书压缩）+ 线级精确 HTTP/2（`http2` 0.5），还原 Chrome 147–160、Firefox 135 与 iOS Safari 18 帧指纹，并支持单飞（single-flight）H2 连接合并。
- **JavaScript 与 WASM**：完整 V8 158（`deno_core` 0.415），支持 JIT、ES2024+、WebAssembly、`Worker`/`SharedWorker`/`ServiceWorker`/`BroadcastChannel`、W3C MSE（`MediaSource`/`SourceBuffer`）以及同源/跨源统一 `<iframe>` 领域。
- **HTML、CSS 与布局**：`html5ever`、自研 CSS 解析/选择器/值/级联模块以及基于 `taffy` 0.12 的 `BudgetedLayoutTree`（含真实 `:hover` 伪类状态）。
- **Canvas 2D**：基于 **`skia-safe` 0.99**（配合 `rustybuzz` / `fontdb` 文本整形与确定性配置噪声种子）的真实光栅化渲染，绝非占位实现。
- **拟人化交互**：原生 Rust Σ-Λ 鼠标运动学、CMU+Buffalo 双字母组击键动力学，直接派发 `isTrusted === true` 事件（`click`、`type_text`、`scroll`、`hover`、`press`、`select_option`）。

## 哪些能力**未实现**（请如实评估集成边界）

- **默认不启用 GPU WebGL 光栅化**：默认构建下 WebGL 依据配置的 `GpuProfile` 目录响应参数、扩展与着色器精度查询，不启动 GPU 渲染管线。仓库提供可选 Cargo feature `webgl-render`（`glow`，`crates/chromia/src/canvas/webgl_render.rs`）用于离屏渲染，但强依赖复杂真实 GPU 着色器输出的站点仍是已知边界。
- **预设默认关闭 HTTP/3（`allow_http3: false`）**：引擎已接入 `quinn` + `h3`，但原生 `quinn-proto` 的随机传输参数比干净回退 HTTP/2 更容易暴露特征。
- **无真实音频播放**：`AudioContext` / `OfflineAudioContext` 实现确定性音频指纹处理，不输出物理扬声器声音。
- **不含厂商专属绕过代码**：Kasada、DataDome 交互式 Device-Check 等强人机挑战明确不在项目范围内（详见 [guides/challenges.md](challenges.md) 与 [SCOPE.md](../../../SCOPE.md)）。
- **无整页像素截图合成器**：Chromia 面向 DOM/文本、网络抓包、结构化 API 与 Canvas 2D 提取，而非整页像素截图（可视化排查请使用 `--features debug` 的 `/preview`）。
- **Service Worker** 仅在会话内存中存活，不跨重启持久化。

## 为什么整体一致性胜过单项技巧

孤立地“强化”某一层反而可能适得其反。早期 Firefox 配置曾将 Firefox UA 搭配 Chrome TLS 握手，某 Akamai 租户反而因分类器置信度不足将其放行；在对齐为真实 Firefox NSS ClientHello 后，该单一站点更严格了，但全局一致性更健康，且通过跨配置路由（[guides/profiles.md](profiles.md)）依旧可以稳定渲染。结论：优化**整体身份**，而非单一维度。

## 许可证说明（`AGPL-3.0-or-later` / 商业 OEM 双重许可）

Chromia 采用 **GNU AGPL v3.0 或更高版本**（`AGPL-3.0-or-later`，详见 [LICENSE](../../../LICENSE)）与 **商业 / OEM 许可**（详见 [COMMERCIAL_LICENSE.md](../../../COMMERCIAL_LICENSE.md)）双重许可，并在 [THIRD_PARTY_NOTICES.md](../../../THIRD_PARTY_NOTICES.md) 中完整保留上游 `browser_oxide` 的 MIT / Apache-2.0 声明。第三方依赖继续严格保持宽松开源许可（由 CI 中的 `deny.toml` 强制校验）。

## 实用建议

- **控制同 IP 同厂商请求频率**，避免令牌聚类引发误判拦截。
- **受保护站点请使用冷路径 `Page::navigate`**；温 `PagePool` 会跳过挑战跟随循环（适合普通高吞吐页面，不适合反爬墙）。
- **信任 `challenge_verdict()` 而非 HTTP `200`** — 详见 [guides/challenges.md](challenges.md)。
