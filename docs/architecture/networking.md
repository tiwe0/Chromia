# Networking Stack (`crates/chromia/src/net/`)

> **Language**: English | [简体中文](../zh-CN/architecture/networking.md)

Chromia implements its own end-to-end HTTP/TLS/QUIC/WebSocket stack directly inside `crates/chromia/src/net/` — **no third-party high-level HTTP client wrappers**. Every wire detail from TLS ClientHello extensions through HTTP/2 SETTINGS and header ordering is controlled directly by the active `StealthProfile`.

---

## Module Layout

```text
crates/chromia/src/net/
├── mod.rs                # HttpClient facade, redirect engine, shared & isolated clients
├── tls/                  # BoringSSL ClientHello builder (JA4, PQ keyshare, cert compression)
├── tcp.rs                # Happy Eyeballs TCP connect + cached DNS resolver
├── h1_client.rs          # Custom HTTP/1.1 client over httparse
├── h1_body.rs            # Bodies of its answers, piece by piece and only as large as what arrives
├── h2_client.rs          # Custom HTTP/2 client over `http2` (Chrome/Firefox SETTINGS & priority)
├── h2_retry.rs           # Safe retry logic on stale pooled H2 streams
├── live_answer.rs        # Answers that are read while they arrive, as event streams are
├── pool.rs               # Single-flight H2 connection pool + monotonic generation eviction
├── quic.rs / h3_request.rs / alt_svc.rs # QUIC + HTTP/3 (`quinn` + `h3`) & Alt-Svc cache
├── headers/              # Browser-ordered header templates + learned Accept-CH hints
├── cookies/              # In-house RFC 6265 CookieJar + PersistedCookie export/import
├── compression.rs        # gzip (`zlib-rs`), deflate, brotli, zstd decoding
├── proxy/                # HTTP CONNECT, SOCKS5/5h, ambient env/OS proxy, NO_PROXY bypass
├── geo_probe/            # Exit-IP GeoIP calibration (timezone/locale alignment)
├── policy.rs             # NetworkPolicy (block / mock / header inject / resource types)
├── url_regex.rs          # Linear-time Thompson NFA URL matcher (ReDoS-proof)
├── capture.rs / capture_types.rs # HTTP response capture ring + wait_for_response
├── intercept_hooks.rs    # Unified Policy → SubresourceCache → Network dispatch hooks
├── subresource_cache.rs  # Per-instance cross-tab immutable O(1) LRU SubresourceCache
├── meter.rs              # Per-context BandwidthMeter (wire & decoded bytes, by resource type)
├── api_request.rs        # V8-free APIRequestContext (`HttpClient::send_api_request`)
├── ws_capture.rs         # WebSocket bypass capture ring + URL blocking
├── download.rs           # DownloadInterceptor + wait_for_download
├── csp.rs                # Content-Security-Policy parser & enforcement
└── blocker.rs            # Optional `--features blocker` (`adblock`) filter hook
```

---

## Transport & Fingerprint Layer

### TLS (`boring2 4.15` + `tokio-boring2`)

- Uses Cloudflare's BoringSSL fork with `pq-experimental` (ML-KEM / X25519 hybrid keyshare) and `cert-compression` (Brotli certificate compression) enabled in `crates/chromia/Cargo.toml`.
- Matches target browser JA4 signatures per `StealthProfile` (Chrome 160 primary presets, legacy Chrome 148 aliases, Firefox 135, mobile profiles), including ALPN negotiation (`h2`, `http/1.1`), GREASE values, signature algorithms, and extension ordering.

### HTTP/2 (`http2 0.5`) & Single-Flight Pool (`net/pool.rs`)

- `h2_client.rs` uses the `http2` fork of `h2` (`features = ["unstable"]`) to emit exact `SettingsOrder`, `PseudoOrder` (`:method, :authority, :scheme, :path`), connection `WINDOW_UPDATE`, and stream priority frames.
- Verified Chrome wire fingerprint (`h2_client.rs`):
  - Akamai H2 string: `1:65536;2:0;4:6291456;6:262144|15663105|0|m,a,s,p`
  - Only those four client SETTINGS are sent (Chrome omits `MAX_CONCURRENT_STREAMS` and `MAX_FRAME_SIZE` from its client SETTINGS frame).
- **Single-flight H2 connect coalescing (`net/pool.rs`)**:
  - Keyed by `(host, port)` with a `300s` idle timeout (`IDLE_TIMEOUT`).
  - When dozens of subresources (e.g. parallel dynamic webpack chunks) hit a cold origin simultaneously, one leader holds `ConnectLeaderGuard` and performs the TCP+TLS+H2 handshake while all concurrent waiters coalesce via `tokio::sync::Notify` (bounded to `MAX_WAITER_ROUNDS = 4`).
  - Dropping `ConnectLeaderGuard` on cancellation/panic removes the in-flight slot and wakes waiters so no deadlock can occur.
  - **Generation-guarded eviction**: Every pooled connection carries a monotonic `generation: u64`. Exiting H2 driver tasks or stale errors call `evict_if_generation`, preventing a late failure from evicting a newly established replacement connection.

### HTTP/1.1 (`h1_client.rs`) & HTTP/3 (`quic.rs`, `h3_request.rs`, `alt_svc.rs`)

- **HTTP/1.1**: Handled natively over `httparse` when ALPN negotiates `http/1.1` or when speaking plain HTTP.
- **HTTP/3**: Pure-Rust QUIC via `quinn 0.11` + `h3 0.0.8` + `h3-quinn 0.0.10` + `rustls 0.23` (`ring`), gated by `StealthProfile.allow_http3` (default `false`) and `Alt-Svc` caching.

---

## Proxy & Isolation Model (`net/proxy/`)

Supported proxy schemes:
- `http://[user[:pass]@]host:port` (HTTP/1.1 `CONNECT` tunnel; TLS runs unmodified inside the tunnel)
- `https://[user[:pass]@]host:port`
- `socks5://[user[:pass]@]host:port` and `socks5h://...` (RFC 1928/1929 with remote `ATYP=0x03` hostname resolution so local DNS never leaks)

Proxy selection strictly separates shared defaults from isolated multi-instance contexts:

- **Default/shared client (`ProxyConfig::resolve`)**:
  1. `CHROMIA_PROXY` env var
  2. `StealthProfile.proxy`
  3. Standard env vars (`HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY`, lowercase equivalents) with `NO_PROXY` / `no_proxy` bypass evaluation
  4. OS system proxy (`scutil --proxy` on macOS, Internet Settings registry on Windows), including OS bypass exceptions
  - Steps 3–4 are disabled when `CHROMIA_NO_SYSTEM_PROXY=1` (or `true`/`yes`/`on`).
- **Isolated instance client (`ProxyConfig::resolve_isolated`)**:
  - Reads **only** explicit per-instance `proxy_override` → `StealthProfile.proxy`. Never reads ambient env vars or OS system proxies, guaranteeing zero cross-instance proxy bleed.

---

## Request Pipeline: Policy → Cache → Network

Every navigation, subresource, `fetch()`, XHR, and `APIRequestContext` request flows through a strict precedence order in `net/intercept_hooks.rs`:

```text
  Request
    │
    ├─► 1. NetworkPolicy (block / mock / request header injection)
    │        ├─ Block → fail immediately (0 wire bytes)
    │        └─ Mock  → synthetic response (still visible to CaptureRing)
    │
    ├─► 2. SubresourceCache (per-instance cross-tab immutable O(1) LRU)
    │        └─ Hit (GET/HEAD immutable/max-age subresource, Vary-checked, no Set-Cookie) → return cached
    │
    └─► 3. Transport (H2 pool / H1 / H3 + CookieJar + Compression)
             ├─► BandwidthMeter (wire & decoded bytes by ResourceType)
             ├─► CaptureRing (HTTP response capture + wait_for_response waiters)
             └─► DownloadInterceptor (attachment / non-inline binary captures)
```

### Key Subsystems & Bounds

| Subsystem | Module | Key Mechanics & Hard Bounds |
|---|---|---|
| **URL Regex Engine** | `net/url_regex.rs` | Pure-Rust linear-time Thompson NFA (zero ReDoS backtracking): max pattern `512` chars, `256` NFA states, `32` repeat count, `32` group depth |
| **HTTP Policy & Capture** | `net/policy.rs`, `net/capture.rs`, `net/capture_types.rs` | Block/mock/header-inject rules; `CaptureRing` holds up to `128` entries / `32 MiB` total (`2 MiB` default, `16 MiB` hard per-body cap, `64` rules); `wait_for_response` (`15s` default / `120s` max timeout) |
| **Cross-Tab SubresourceCache** | `net/subresource_cache.rs` | O(1) intrusive LRU shared across tabs in a `BrowserContext`: `64 MiB` total (`DEFAULT_SUBRESOURCE_CACHE_MAX_BYTES`), `4 MiB` max entry, `4,096` max entries, `86,400s` max TTL; honors `Cache-Control`, `Vary`, and skips responses with `Set-Cookie` |
| **BandwidthMeter** | `net/meter.rs` | Lock-light counters tracking request count, blocked count, cache hits, wire bytes, and decoded bytes globally and per `ResourceType` |
| **WebSocket Capture** | `net/ws_capture.rs` | Intercepts `ws://` / `wss://` in Rust with zero JS footprint: URL blocking + `WsCaptureRing` (`256` entries, `16 MiB` total, `1 MiB` default / `8 MiB` hard per-frame cap, `64` rules) + `wait_for_ws_frame` (`15s` / `120s`) |
| **Download Interceptor** | `net/download.rs` | Captures `Content-Disposition: attachment`, `<a download>` (incl. `data:`/`blob:` URLs), and binary downloads into a FIFO ring (`32` max entries, `16 MiB`/file, `32 MiB` total) + `wait_for_download` (`15s` / `120s`) |
| **APIRequestContext** | `net/api_request.rs` | Direct `HttpClient::send_api_request` reusing BoringSSL TLS/H2, proxy, `CookieJar`, `NetworkInterceptor`, and `BandwidthMeter` **without spinning up V8** (`16 MiB` max req body, `32 MiB` max resp body, `10` redirects, `30s` / `120s` timeout; strips cross-origin `proxy-authorization` and HTTPS→HTTP `referer`) |

---

## Integration Points

- **Multi-tab `BrowserContext` (`tab_context/`)**: Tabs in the same instance share one `HttpClient`, `CookieJar`, `SubresourceCache`, `NetworkInterceptor`, `BandwidthMeter`, `WsCaptureRing`, and `DownloadInterceptor`.
- **JS Runtime (`js_runtime/extensions/`)**: Whatever the scripts of a page ask for goes through the client in the state of their own runtime (`fetch_ext::FetchState`), with the TLS fingerprint, proxy, cookies, and interception rules of its session. This holds for frames, modules and workers too, and for pages that share a thread. WebSockets (`websocket_ext`) only share the interception rules so far: they **connect directly, past the proxy**, and without cookies.
- **Persistent Profiles (`profile_store/`)**: `CookieJar::{export_cookies, import_cookies}` serializes full RFC 6265 cookie state to disk alongside `localStorage` and `IndexedDB`.
