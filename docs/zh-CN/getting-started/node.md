# 快速上手（Node.js & TypeScript）

> **语言**：[English](../../getting-started/node.md) | 简体中文

**Chromia** 官方原生 Node.js 扩展（`chromia-browser` `v0.3.4`，基于 `napi-rs`，要求 Node.js `>=18`）——提供完整 HTML5/CSS/DOM、BoringSSL TLS/HTTP2、V8 158（100% 原生 WebIDL）、多标签页 `SharedBrowserContext`、纯 Rust HTTP/WS/下载捕获、Σ-Λ 拟人交互以及统一 `iframe` 定位。无需 Chromium，也不依赖 CDP 驱动。

## 1. 安装

```bash
npm install chromia-browser
```

各平台预编译原生 `.node` 二进制会通过 `optionalDependencies` 自动匹配安装：

| 子包名称 | 目标平台 |
| --- | --- |
| `chromia-browser-darwin-arm64` | macOS Apple Silicon |
| `chromia-browser-darwin-x64` | macOS Intel |
| `chromia-browser-win32-x64-msvc` | Windows x64 MSVC |
| `chromia-browser-linux-x64-gnu` | Linux x86_64（glibc） |
| `chromia-browser-linux-arm64-gnu` | Linux ARM64（glibc） |

> **Linux 说明**：预编译 Linux 原生扩展面向 GNU glibc（`x86_64` 需 glibc 2.35+，`aarch64` 需 glibc 2.39+）。在 Alpine Linux（musl）环境下请使用基于 glibc 的容器，或通过 REST/WebSocket 连接 [`chromia-manager`](../../../crates/chromia_manager/README.md)。也可通过 `CHROMIA_NODE_NATIVE_PATH` 指定本地构建的 `.node` 文件。

## 2. ESM、CommonJS 与 TypeScript 快速上手

`chromia-browser` 提供完整的 CJS（`index.cjs`）、ESM（`index.mjs`）与 TypeScript 类型定义（`index.d.ts`）对等支持，并在 `Browser` 与 `Tab` 上实现 `Symbol.asyncDispose`（`await using`）：

```ts
// ESM / TypeScript
import { Browser, Profile, Verdict, ChromiaError } from 'chromia-browser';
// CommonJS 等价写法：
// const { Browser, Profile, Verdict, ChromiaError } = require('chromia-browser');

await using browser = await Browser.launch({
  profile: Profile.chrome160Macos,
  blockResourceTypes: ['image', 'media', 'font'],
});

const page = await browser.navigate('https://news.ycombinator.com', {
  waitForSelector: '.athing',
  waitForNetworkIdleMs: 400,
  timeoutMs: 15_000,
});

if (page.verdict === Verdict.PASS) {
  // 原生 V8 C++ v8::json::stringify 序列化（零 JS 包装、免疫被篡改的 JSON.stringify）
  const data = await page.evalJson<{ title: string; first: string | null }>(`({
    title: document.title,
    first: document.querySelector('.titleline > a')?.textContent ?? null,
  })`);
  console.log(data);
}
```

`page.html` 与 `page.text` 保存页面加载完成时的内容。不需要时使用选项 `includeHtml: false` 与 `includeText: false`，两者为空，长页面可节省 CPU 时间。

若运行环境尚未启用 Explicit Resource Management（`await using`），可使用 `try { ... } finally { await browser.close(); }` 释放实例。

## 3. 多标签页、Cookie 管理与持久化档案

同一 `Browser` 内的所有标签页共享 `CookieJar`、实时 `localStorage` + `StorageEvent`、`IndexedDB`、`BroadcastChannel`、`NetworkInterceptor`、`BandwidthMeter`、`DownloadInterceptor` 与单实例 `SubresourceCache`：

```ts
await using tab = await browser.newTab({ url: 'https://example.com/dashboard', name: 'dash' });
console.log(browser.tabs(), tab.info());

await browser.setCookie({ name: 'theme', value: 'dark', url: 'https://example.com' });
const jar = await browser.cookies('https://example.com');
console.log(jar.length, browser.cacheStats());

const snapshotJson = await browser.exportState();
// 启动时传入 { profileId, dataDir } 即可通过 browser.saveState() 持久化到磁盘
```

## 4. 原生 Σ-Λ 交互、流式 `Locator` / `ElementHandle`、批量 `extract` 与统一 `iframe` 定位

```ts
// 拟人化 Σ-Λ 交互（触发 isTrusted === true）
await page.hover('#menu-trigger');
await page.typeText('#email', 'alice@example.com', { clear: true });
await page.selectOption('#country', { label: 'Japan' });
await page.press('Control+Enter');
await page.waitFor({ selector: '#saved', timeoutMs: 5_000 });

// 无状态链式 Locator 与短生命周期防 ABA / 防导航陈旧的 ElementHandle
const buyLink = page.locator('.card').filter({ hasText: 'Pro', visibleOnly: true }).last().locator('a.buy').strict();
const count = await buyLink.count();
if (count === 1) {
  const handle = await buyLink.elementHandle();
  if (await handle.isValid()) {
    await handle.scrollIntoView();
    await handle.click();
  }
}

// 单次零 eval 批量结构化提取（支持嵌套列表与分页）
const catalog = await page.extract<{ sku: string | null; title: string; tags: { label: string }[] }[]>({
  baseSelector: '.card',
  limit: 20,
  fields: {
    sku: { kind: 'attr', attribute: 'data-sku' },
    title: { selector: '.title', kind: 'text' },
    tags: { selector: '.tag', kind: 'list', fields: { label: { kind: 'text' } } },
  },
});
console.log(catalog.matched_count, catalog.items);

// 同源、srcdoc、嵌套与跨域 <iframe> 统一操控
const list = await page.frames();
const pay = page.frame({ selectorChain: ['iframe#outer', 'iframe#checkout'] });
const total = await pay.evalJson<string>('document.querySelector(".total")?.textContent ?? ""');
await pay.locator('button.pay').strict().click();
```

`Frame` 完整暴露全部 DOM、结构化求值、批量提取、定位器与交互方法（`evaluate`、`evaluateJson`、`evalJson`、`extract`、`locator`、`queryText`、`queryHtml`、`click`、`typeText`、`scroll`、`waitFor`、`hover`、`press`、`selectOption`、`setInputFiles`），同时支持活跃标签页与指定 `Tab` 句柄。

## 5. HTTP/WS 捕获（`withCapture` / `withWsCapture`）、文件与免 V8 HTTP

```ts
// 无损、异常安全的 HTTP 响应捕获
const { responses } = await browser.withCapture(
  { glob: '*/api/feed*' },
  async () => {
    await browser.goto('https://example.com/feed', { waitForSelector: '.item' });
  },
  { contentTypes: ['application/json'] },
);

// 零 JS 注入的 WebSocket 旁路捕获
const { frames } = await browser.withWsCapture(
  { glob: '*/realtime*' },
  async () => {
    await browser.click('#connect-ws');
    await browser.waitForWsFrame({ direction: 'inbound', payloadPattern: 'ready', timeoutMs: 5_000 });
  },
  { direction: 'both' },
);

// 文件上传（本地路径、Buffer/Uint8Array/string 或 contentBase64；传 [] 清空）与下载捕获
await browser.setInputFiles('#avatar', [
  '/tmp/photo.png',
  { name: 'notes.txt', mimeType: 'text/plain', content: Buffer.from('hello') },
]);
await browser.click('#export-csv');
const dl = await browser.waitForDownload({ filenamePattern: { glob: '*.csv' }, timeoutMs: 10_000 });
const csvBytes = Buffer.from(dl.body_base64, 'base64');

// 免 V8 HTTP(S) 直连请求（复用 BoringSSL TLS/H2、代理与 CookieJar）
const apiResp = await browser.request('https://example.com/api/me');
console.log(apiResp.status, browser.bandwidthStats());
```

## 6. 身份预设与类型化错误码

`Profile` 提供 `chrome`、`chrome160Macos`、`chrome160Windows`、`chrome160Linux`、`chrome160{Ru,Cn,De,Jp}`、`firefox`、`firefox135{Macos,Windows,Linux}`、`iphone`、`iphone15ProSafari18`、`pixel`、`pixel9ProChrome160`，以及 `Profile.fromPreset(name)`、`Profile.fromFile(path)`、`Profile.presets()` 与 `Profile.info(name)`。

引擎错误统一抛出携带稳定 `err.code`（且已脱敏代理凭据）的 `ChromiaError`：

| 错误码 | 含义 |
| --- | --- |
| `ERR_CHROMIA_NAVIGATION_TIMEOUT` / `ERR_CHROMIA_EVALUATE_TIMEOUT` / `ERR_CHROMIA_WAIT_TIMEOUT` | 导航、JS 求值或等待条件超时 |
| `ERR_CHROMIA_ELEMENT_NOT_FOUND` / `ERR_CHROMIA_FRAME_NOT_FOUND` / `ERR_CHROMIA_TAB_NOT_FOUND` | 选择器、目标 iframe 或标签页 ID 未找到 |
| `ERR_CHROMIA_STRICT_MODE_VIOLATION` / `ERR_CHROMIA_STALE_ELEMENT` | 严格模式 `Locator` 命中多个元素，或 `ElementHandle` 已卸载/节点复用/跨导航失效 |
| `ERR_CHROMIA_INVALID_CONFIG` / `ERR_CHROMIA_NO_PAGE` / `ERR_CHROMIA_CLOSED` / `ERR_CHROMIA_CANCELLED` | 配置非法、未加载页面、实例已关闭或调用已取消 |
| `ERR_CHROMIA_NATIVE_LOAD` / `ERR_CHROMIA_ENGINE` | 原生 `.node` 加载失败或底层引擎错误 |

## 下一步阅读

- [`node/README.md`](../../../node/README.md)、[`node/index.d.ts`](../../../node/index.d.ts) 与 [`node/locator.d.ts`](../../../node/locator.d.ts) — 完整 TypeScript 类型定义
- [guides/network-and-files.md](../guides/network-and-files.md) — HTTP/WS 捕获、Mock、`SubresourceCache`、上传与下载
- [guides/interactions-and-iframes.md](../guides/interactions-and-iframes.md) — 多标签页、Σ-Λ 交互与统一 `iframe` 定位
- [guides/profiles.md](../guides/profiles.md) · [guides/stealth-faq.md](../guides/stealth-faq.md)
