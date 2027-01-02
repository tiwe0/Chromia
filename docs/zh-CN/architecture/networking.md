# 网络栈（`crates/chromia/src/net/`）

> **语言**：[English](../../architecture/networking.md) | 简体中文

Chromia 在 `crates/chromia/src/net/` 中从零实现了端到端的 HTTP/TLS/QUIC/WebSocket 网络栈，**不依赖高层第三方 HTTP 客户端封装**。从 TLS ClientHello 扩展顺序到 HTTP/2 SETTINGS 帧及请求头顺序，全部由当前生效的 `StealthProfile` 精确控制。

---

## 模块结构

```text
crates/chromia/src/net/
├── mod.rs                # HttpClient 统一门面、重定向引擎、共享与隔离客户端
├── tls/                  # BoringSSL ClientHello 构建器（JA4、后量子密钥共享、证书压缩）
├── tcp.rs                # Happy Eyeballs TCP 连接与 DNS 缓存
├── h1_client.rs          # 基于 httparse 的自研 HTTP/1.1 客户端
├── h1_body.rs            # 响应体：逐段读取，占用的内存以实际到达的数据为限
├── h2_client.rs          # 基于 `http2` 的自研 HTTP/2 客户端（Chrome/Firefox SETTINGS 与优先级）
├── h2_retry.rs           # 失效连接池 H2 流的安全重试逻辑
├── live_answer.rs        # 边到达边读取的响应，例如事件流
├── pool.rs               # 单飞（single-flight）H2 连接池 + 单调代际（generation）淘汰
├── quic.rs / h3_request.rs / alt_svc.rs # QUIC + HTTP/3（`quinn` + `h3`）与 Alt-Svc 缓存
├── headers/              # 浏览器一致的请求头模板 + 学习型 Accept-CH 提示
├── cookies/              # 自研 RFC 6265 CookieJar + PersistedCookie 导出/导入
├── compression.rs        # gzip（`zlib-rs`）、deflate、brotli、zstd 解压
├── proxy/                # HTTP CONNECT、SOCKS5/5h、环境变量/系统代理与 NO_PROXY 绕过
├── geo_probe/            # 出口 IP GeoIP 校准（时区/语言自动对齐）
├── policy.rs             # NetworkPolicy（拦截 / Mock / 请求头注入 / 资源类型过滤）
├── url_regex.rs          # 线性时间 Thompson NFA URL 正则引擎（防 ReDoS）
├── capture.rs / capture_types.rs # HTTP 响应捕获环形缓冲与 wait_for_response
├── intercept_hooks.rs    # 统一 Policy → SubresourceCache → Network 分发钩子
├── subresource_cache.rs  # 单实例跨标签不可变 O(1) LRU SubresourceCache
├── meter.rs              # 单上下文 BandwidthMeter（按资源类型统计线路与解码字节）
├── api_request.rs        # 无 V8 的 APIRequestContext（`HttpClient::send_api_request`）
├── ws_capture.rs         # WebSocket 旁路帧捕获环形缓冲与 URL 拦截
├── download.rs           # DownloadInterceptor 与 wait_for_download
├── csp.rs                # Content-Security-Policy 解析与执行
└── blocker.rs            # 可选 `--features blocker`（`adblock`）过滤钩子
```

---

## 传输层与指纹仿真

### TLS（`boring2 4.15` + `tokio-boring2`）

- 使用 Cloudflare 维护的 BoringSSL 分支，并在 `crates/chromia/Cargo.toml` 中开启 `pq-experimental`（ML-KEM / X25519 混合密钥共享）与 `cert-compression`（Brotli 证书压缩）。
- 按 `StealthProfile` 匹配目标浏览器 JA4 签名（Chrome 160 主预设、Chrome 148 兼容别名、Firefox 135 及移动端预设），涵盖 ALPN 协商（`h2`、`http/1.1`）、GREASE、签名算法与扩展顺序。

### HTTP/2（`http2 0.5`）与单飞连接池（`net/pool.rs`）

- `h2_client.rs` 使用支持底层帧定制的 `http2` crate（`features = ["unstable"]`），精确控制 `SettingsOrder`、伪首部顺序 `PseudoOrder`（`:method, :authority, :scheme, :path`）、连接级 `WINDOW_UPDATE` 与流优先级帧。
- 已按真实 Chrome 抓包逐字节验证的 H2 线路指纹（`h2_client.rs`）：
  - Akamai H2 指纹串：`1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p`
  - 客户端 SETTINGS 帧仅发送上述四项（Chrome 不在客户端 SETTINGS 中发送 `MAX_CONCURRENT_STREAMS` 与 `MAX_FRAME_SIZE`）。
- **单飞 H2 连接合并（`net/pool.rs`）**：
  - 按 `(host, port)` 索引，空闲超时 `300s`（`IDLE_TIMEOUT`）。
  - 当数十个并发子资源（例如动态加载的 Webpack JS 分块）同时访问冷主机时，仅由一个 leader 持有 `ConnectLeaderGuard` 执行 TCP+TLS+H2 握手，其余并发等待者通过 `tokio::sync::Notify` 合并复用同一多路连接（最多 `MAX_WAITER_ROUNDS = 4` 轮）。
  - 若 leader Future 被取消或 panic，`ConnectLeaderGuard` 的 `Drop` 会自动清理在途槽并唤醒等待者，杜绝死锁。
  - **代际守卫淘汰**：每个池化连接携带单调递增的 `generation: u64`。旧连接出错或后台驱动退出时仅通过 `evict_if_generation` 淘汰其所观察到的那一代连接，绝不会误删新建立的替代连接。

### HTTP/1.1（`h1_client.rs`）与 HTTP/3（`quic.rs`、`h3_request.rs`、`alt_svc.rs`）

- **HTTP/1.1**：当 ALPN 协商为 `http/1.1` 或纯明文 HTTP 时，走基于 `httparse` 的自研客户端。
- **HTTP/3**：基于纯 Rust `quinn 0.11` + `h3 0.0.8` + `h3-quinn 0.0.10` + `rustls 0.23`（`ring`），由 `StealthProfile.allow_http3`（默认 `false`）与 `Alt-Svc` 缓存驱动。

---

## 代理与多实例隔离模型（`net/proxy/`）

支持协议：
- `http://[user[:pass]@]host:port`（HTTP/1.1 `CONNECT` 隧道，内部 TLS 握手保持原样）
- `https://[user[:pass]@]host:port`
- `socks5://[user[:pass]@]host:port` 与 `socks5h://...`（RFC 1928/1929，始终使用 `ATYP=0x03` 远端域名解析，杜绝本地 DNS 泄漏）

共享默认客户端与隔离实例客户端严格分层：

- **默认/共享客户端（`ProxyConfig::resolve`）**：
  1. `CHROMIA_PROXY` 环境变量
  2. 当前配置的 `StealthProfile.proxy`
  3. 标准环境变量（`HTTPS_PROXY`、`HTTP_PROXY`、`ALL_PROXY` 及小写形式）与 `NO_PROXY` / `no_proxy` 绕过规则
  4. 操作系统代理设置（macOS `scutil --proxy`、Windows Internet Settings 注册表及其例外列表）
  - 设置 `CHROMIA_NO_SYSTEM_PROXY=1`（或 `true`/`yes`/`on`）可跳过第 3–4 步。
- **隔离实例客户端（`ProxyConfig::resolve_isolated`）**：
  - **仅**读取显式实例级 `proxy_override` → `StealthProfile.proxy`，绝不读取全局环境变量或系统代理，确保多实例间零代理串扰。

---

## 请求管线：策略 → 缓存 → 网络

所有页面导航、子资源、`fetch()`、XHR 及 `APIRequestContext` 请求均遵循 `net/intercept_hooks.rs` 中严格的优先级顺序：

```text
  请求
    │
    ├─► 1. NetworkPolicy（拦截 / Mock / 请求头注入）
    │        ├─ Block → 立即失败（0 线路字节）
    │        └─ Mock  → 返回合成响应（仍对 CaptureRing 可见）
    │
    ├─► 2. SubresourceCache（单实例跨标签不可变 O(1) LRU 缓存）
    │        └─ 命中（GET/HEAD 不可变或 max-age 子资源、校验 Vary、无 Set-Cookie）→ 直接返回缓存
    │
    └─► 3. 传输层（H2 连接池 / H1 / H3 + CookieJar + 解压）
             ├─► BandwidthMeter（按 ResourceType 统计线路与解码字节）
             ├─► CaptureRing（HTTP 响应捕获 + wait_for_response 等待者）
             └─► DownloadInterceptor（附件与非内联二进制下载捕获）
```

### 核心子系统与硬上限

| 子系统 | 模块 | 核心机制与硬上限 |
|---|---|---|
| **URL 正则引擎** | `net/url_regex.rs` | 纯 Rust 线性时间 Thompson NFA（防 ReDoS 回溯）：最大模式长度 `512` 字符、`256` NFA 状态、重复次数上限 `32`、分组嵌套深度上限 `32` |
| **HTTP 策略与捕获** | `net/policy.rs`、`net/capture.rs`、`net/capture_types.rs` | 支持拦截/Mock/头注入；`CaptureRing` 上限 `128` 条 / 总计 `32 MiB`（单响应默认 `2 MiB`、硬顶 `16 MiB`、最多 `64` 条规则）；`wait_for_response` 超时默认 `15s` / 上限 `120s` |
| **跨标签 SubresourceCache** | `net/subresource_cache.rs` | 同一 `BrowserContext` 内跨标签共享的 O(1) 侵入式 LRU：总计 **`64 MiB`**（`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`）、单条 **`4 MiB`**、最多 **`4,096`** 条、最大 TTL `86,400s`；遵循 `Cache-Control` 与 `Vary`，跳过含 `Set-Cookie` 的响应 |
| **BandwidthMeter** | `net/meter.rs` | 轻量级计数器，全局及按 `ResourceType` 统计请求数、拦截数、缓存命中数、线路字节与解码字节 |
| **WebSocket 捕获** | `net/ws_capture.rs` | 纯 Rust 零 JS 痕迹拦截 `ws://` / `wss://`：支持 URL 拦截 + `WsCaptureRing`（`256` 帧、总计 `16 MiB`、单帧默认 `1 MiB` / 硬顶 `8 MiB`、最多 `64` 条规则）+ `wait_for_ws_frame`（`15s` / `120s`） |
| **下载拦截器** | `net/download.rs` | 捕获 `Content-Disposition: attachment`、`<a download>`（含 `data:`/`blob:`）及二进制下载至 FIFO 队列（最多 `32` 条、单文件 `16 MiB`、总计 `32 MiB`）+ `wait_for_download`（`15s` / `120s`） |
| **APIRequestContext** | `net/api_request.rs` | 直连 `HttpClient::send_api_request`，**无需启动 V8** 即可复用实例的 BoringSSL TLS/H2 指纹、代理、`CookieJar`、`NetworkInterceptor` 与 `BandwidthMeter`（请求体上限 `16 MiB`、响应体上限 `32 MiB`、最多 `10` 次重定向、超时 `30s`/`120s`；自动剥离跨源 `proxy-authorization` 与 HTTPS→HTTP 降级 `referer`） |

---

## 模块集成点

- **多标签 `BrowserContext`（`tab_context/`）**：同一实例内的所有标签页共享一个 `HttpClient`、`CookieJar`、`SubresourceCache`、`NetworkInterceptor`、`BandwidthMeter`、`WsCaptureRing` 与 `DownloadInterceptor`。
- **JS 运行时（`js_runtime/extensions/`）**：页面脚本发出的所有请求都经由其自身运行时状态中的客户端（`fetch_ext::FetchState`），带有所属会话的 TLS 指纹、代理、Cookie 与拦截规则。iframe、模块与 Worker 同样如此，多个页面共用一个线程时也不例外。WebSocket（`websocket_ext`）目前只共用拦截规则：它**绕过代理直接连接**，也不带 Cookie。
- **持久化配置（`profile_store/`）**：`CookieJar::{export_cookies, import_cookies}` 与 `localStorage`、`IndexedDB` 一同原子化落盘。
