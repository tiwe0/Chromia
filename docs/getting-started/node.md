# Getting Started (Node.js & TypeScript)

> **Language**: English | [简体中文](../zh-CN/getting-started/node.md)

Official native Node.js addon (`chromia-browser` `v0.3.4`, `napi-rs`, Node.js
`>=18`) for the Chromia stealth headless browser engine — real HTML5/CSS/DOM,
BoringSSL TLS/HTTP2, V8 158 (100% native WebIDL), multi-tab
`SharedBrowserContext`, pure-Rust HTTP/WS/download capture, Σ-Λ interactions,
and unified `iframe` targeting. No Chromium, no CDP driver.

## 1. Install

```bash
npm install chromia-browser
```

Platform-specific prebuilt `.node` binaries are installed automatically via
`optionalDependencies`:

| Package | Target |
| --- | --- |
| `chromia-browser-darwin-arm64` | macOS Apple Silicon |
| `chromia-browser-darwin-x64` | macOS Intel |
| `chromia-browser-win32-x64-msvc` | Windows x64 MSVC |
| `chromia-browser-linux-x64-gnu` | Linux x86_64 (glibc) |
| `chromia-browser-linux-arm64-gnu` | Linux ARM64 (glibc) |

> **Linux note**: Prebuilt Linux binaries target GNU glibc (`x86_64` glibc 2.35+,
> `aarch64` glibc 2.39+). On Alpine Linux (musl), use a glibc container or connect to
> [`chromia-manager`](../../crates/chromia_manager/README.md) over REST/WebSocket.
> To load a custom locally built binary, set `CHROMIA_NODE_NATIVE_PATH`.

## 2. ESM, CommonJS & TypeScript Quickstart

`chromia-browser` ships full CJS (`index.cjs`), ESM (`index.mjs`), and
TypeScript (`index.d.ts`) parity, plus `Symbol.asyncDispose` (`await using`) on
both `Browser` and `Tab`:

```ts
// ESM / TypeScript
import { Browser, Profile, Verdict, ChromiaError } from 'chromia-browser';
// CommonJS equivalent:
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
  // Native V8 C++ v8::json::stringify (zero JS wrapper, immune to tampered JSON.stringify)
  const data = await page.evalJson<{ title: string; first: string | null }>(`({
    title: document.title,
    first: document.querySelector('.titleline > a')?.textContent ?? null,
  })`);
  console.log(data);
}
```

`page.html` and `page.text` hold the page as it was after the load. If you do not
need them, the options `includeHtml: false` and `includeText: false` leave them
empty, which saves CPU time on long pages.

If your runtime does not enable Explicit Resource Management (`await using`),
use `try { ... } finally { await browser.close(); }`.

## 3. Multi-Tab, Cookies & Persistent Profiles

Tabs within a `Browser` share `CookieJar`, live `localStorage` + `StorageEvent`,
`IndexedDB`, `BroadcastChannel`, `NetworkInterceptor`, `BandwidthMeter`,
`DownloadInterceptor`, and the per-instance `SubresourceCache`:

```ts
await using tab = await browser.newTab({ url: 'https://example.com/dashboard', name: 'dash' });
console.log(browser.tabs(), tab.info());

await browser.setCookie({ name: 'theme', value: 'dark', url: 'https://example.com' });
const jar = await browser.cookies('https://example.com');
console.log(jar.length, browser.cacheStats());

const snapshotJson = await browser.exportState();
// Persist automatically when launched with { profileId, dataDir } via browser.saveState()
```

## 4. Native Σ-Λ Interactions, Fluent `Locator` / `ElementHandle`, Batch `extract` & `iframe` Targeting

```ts
// Trusted Σ-Λ interactions (isTrusted === true)
await page.hover('#menu-trigger');
await page.typeText('#email', 'alice@example.com', { clear: true });
await page.selectOption('#country', { label: 'Japan' });
await page.press('Control+Enter');
await page.waitFor({ selector: '#saved', timeoutMs: 5_000 });

// Stateless chainable Locator & short-lived ABA/navigation-proof ElementHandle
const buyLink = page.locator('.card').filter({ hasText: 'Pro', visibleOnly: true }).last().locator('a.buy').strict();
const count = await buyLink.count();
if (count === 1) {
  const handle = await buyLink.elementHandle();
  if (await handle.isValid()) {
    await handle.scrollIntoView();
    await handle.click();
  }
}

// Single-shot zero-eval batch extraction with nested lists & pagination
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

// Same-origin, srcdoc, nested & cross-origin <iframe> targeting
const list = await page.frames();
const pay = page.frame({ selectorChain: ['iframe#outer', 'iframe#checkout'] });
const total = await pay.evalJson<string>('document.querySelector(".total")?.textContent ?? ""');
await pay.locator('button.pay').strict().click();
```

`Frame` implements full DOM, structured evaluation, extraction, locator, and
action parity (`evaluate`, `evaluateJson`, `evalJson`, `extract`, `locator`,
`queryText`, `queryHtml`, `click`, `typeText`, `scroll`, `waitFor`, `hover`,
`press`, `selectOption`, `setInputFiles`) across both active-tab and tab-scoped
handles.

## 5. HTTP/WS Capture (`withCapture` / `withWsCapture`), Files & V8-Free HTTP

```ts
// Non-destructive, exception-safe HTTP capture
const { responses } = await browser.withCapture(
  { glob: '*/api/feed*' },
  async () => {
    await browser.goto('https://example.com/feed', { waitForSelector: '.item' });
  },
  { contentTypes: ['application/json'] },
);

// Zero-JS WebSocket bypass capture
const { frames } = await browser.withWsCapture(
  { glob: '*/realtime*' },
  async () => {
    await browser.click('#connect-ws');
    await browser.waitForWsFrame({ direction: 'inbound', payloadPattern: 'ready', timeoutMs: 5_000 });
  },
  { direction: 'both' },
);

// File upload (paths, Buffer/Uint8Array/string, or contentBase64; [] clears) & downloads
await browser.setInputFiles('#avatar', [
  '/tmp/photo.png',
  { name: 'notes.txt', mimeType: 'text/plain', content: Buffer.from('hello') },
]);
await browser.click('#export-csv');
const dl = await browser.waitForDownload({ filenamePattern: { glob: '*.csv' }, timeoutMs: 10_000 });
const csvBytes = Buffer.from(dl.body_base64, 'base64');

// V8-free HTTP(S) request reusing BoringSSL TLS/H2, proxy & CookieJar
const apiResp = await browser.request('https://example.com/api/me');
console.log(apiResp.status, browser.bandwidthStats());
```

## 6. Profiles & Typed Error Codes

`Profile` exposes `chrome`, `chrome160Macos`, `chrome160Windows`,
`chrome160Linux`, `chrome160{Ru,Cn,De,Jp}`, `firefox`, `firefox135{Macos,Windows,Linux}`,
`iphone`, `iphone15ProSafari18`, `pixel`, `pixel9ProChrome160`, plus
`Profile.fromPreset(name)`, `Profile.fromFile(path)`, `Profile.presets()`, and
`Profile.info(name)`.

Engine failures throw `ChromiaError` with a stable `err.code` (and redacted
proxy credentials):

| Code | Meaning |
| --- | --- |
| `ERR_CHROMIA_NAVIGATION_TIMEOUT` / `ERR_CHROMIA_EVALUATE_TIMEOUT` / `ERR_CHROMIA_WAIT_TIMEOUT` | Navigation, JS eval, or wait condition timed out |
| `ERR_CHROMIA_ELEMENT_NOT_FOUND` / `ERR_CHROMIA_FRAME_NOT_FOUND` / `ERR_CHROMIA_TAB_NOT_FOUND` | Selector, target iframe, or tab ID did not resolve |
| `ERR_CHROMIA_STRICT_MODE_VIOLATION` / `ERR_CHROMIA_STALE_ELEMENT` | Strict-mode `Locator` matched `> 1` elements, or `ElementHandle` was detached/recycled/navigated |
| `ERR_CHROMIA_INVALID_CONFIG` / `ERR_CHROMIA_NO_PAGE` / `ERR_CHROMIA_CLOSED` / `ERR_CHROMIA_CANCELLED` | Invalid options, missing page, closed browser, or cancelled call |
| `ERR_CHROMIA_NATIVE_LOAD` / `ERR_CHROMIA_ENGINE` | Native `.node` binary load failure or upstream engine error |

## Next Steps

- [`node/README.md`](../../node/README.md), [`node/index.d.ts`](../../node/index.d.ts), & [`node/locator.d.ts`](../../node/locator.d.ts) — complete TypeScript definitions
- [guides/network-and-files.md](../guides/network-and-files.md) — HTTP/WS capture, mocking, `SubresourceCache`, uploads & downloads
- [guides/interactions-and-iframes.md](../guides/interactions-and-iframes.md) — multi-tab, Σ-Λ actions & unified `iframe` targeting
- [guides/profiles.md](../guides/profiles.md) · [guides/stealth-faq.md](../guides/stealth-faq.md)
