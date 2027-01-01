# chromia-browser

Native Node.js bindings (`napi-rs`) for **Chromia** — a stealth headless browser engine written from scratch in Rust with its own BoringSSL TLS/HTTP2 stack, V8 JavaScript runtime, CSS/DOM engine, and native behavioral kinematics (no Chromium, no CDP).

## Installation

```bash
npm install chromia-browser
```

Prebuilt native `.node` binaries are distributed automatically via `optionalDependencies` for:
- **macOS Apple Silicon** (`chromia-browser-darwin-arm64`)
- **macOS Intel** (`chromia-browser-darwin-x64`)
- **Windows x64 MSVC** (`chromia-browser-win32-x64-msvc`)
- **Linux x86_64 glibc** (`chromia-browser-linux-x64-gnu`)
- **Linux ARM64 glibc** (`chromia-browser-linux-arm64-gnu`)

> **Linux note**: Prebuilt Linux binaries target GNU glibc (`x86_64` glibc 2.35+, `aarch64` glibc 2.39+). On Alpine Linux (musl), use a glibc container or connect to the `chromia-manager` HTTP/WebSocket daemon. You can also override the addon path via `CHROMIA_NODE_NATIVE_PATH`.

## Quickstart

```js
import { Browser, Profile, Verdict } from 'chromia-browser';

await using browser = await Browser.launch({
  profile: Profile.chrome160Macos,
  blockResourceTypes: ['image', 'media', 'font'],
});

const page = await browser.navigate('https://example.com', {
  waitForSelector: 'h1',
  timeoutMs: 15_000,
});

if (page.verdict === Verdict.PASS) {
  // Native V8 C++ v8::json::stringify (zero JS wrapper, immune to tampered JSON.stringify)
  const data = await page.evalJson(`({
    title: document.title,
    heading: document.querySelector('h1')?.textContent,
  })`);
  console.log(data);
}
```

## Fluent `Locator`, ABA-Proof `ElementHandle` & Zero-Eval Batch `extract`

```js
// Stateless chainable Locator (CSS scoping, negative nth, hasText, visibleOnly, strict mode)
const buyLink = page.locator('.card').filter({ hasText: 'Pro', visibleOnly: true }).last().locator('a.buy').strict();
console.log(await buyLink.count(), await buyLink.isVisible(), await buyLink.boundingBox());
const handle = await buyLink.elementHandle(); // short-lived ABA- & navigation-proof ElementHandle
if (await handle.isValid()) {
  await handle.scrollIntoView();
  await handle.click(); // native Σ-Λ click; throws ERR_CHROMIA_STALE_ELEMENT after nav/detach
}

// Single-shot zero-eval batch extraction with nested lists & pagination
const catalog = await page.extract({
  baseSelector: '.card',
  limit: 25,
  fields: {
    sku: { kind: 'attr', attribute: 'data-sku' },
    title: { selector: '.title', kind: 'text' },
    tags: { selector: '.tag', kind: 'list', fields: { label: { kind: 'text' } } },
  },
});
console.log(catalog.matched_count, catalog.items);
```

## Multi-Tab & Native Σ-Λ Interactions

```js
const tab = await browser.newTab({ url: 'https://example.com/form' });
await tab.hover('#menu-trigger');
await tab.typeText('#email', 'alice@example.com');
await tab.selectOption('#country', { value: 'jp' });
await tab.press('Control+Enter');
await tab.close();
```

## Network Capture (`withCapture`) & V8-Free `APIRequestContext`

```js
const { responses } = await browser.withCapture(
  { glob: '*/api/feed*' },
  async () => {
    await browser.goto('https://example.com/app', { waitForSelector: '.item' });
  },
  { contentTypes: ['application/json'] },
);

// Direct V8-free HTTP request sharing BoringSSL TLS/H2, proxy, and CookieJar
const apiResp = await browser.request('https://example.com/api/profile');
console.log(apiResp.status, JSON.parse(apiResp.body_text));

console.log('Bandwidth:', browser.bandwidthStats());
console.log('Subresource cache:', browser.cacheStats());
```

## WebSocket Capture (`withWsCapture`), File Uploads & Downloads, and `iframe` Targeting

```js
// Exception-safe WebSocket bypass capture (zero JS monkey-patching)
const { frames } = await browser.withWsCapture(
  { glob: '*/realtime*' },
  async () => {
    await browser.click('#connect-ws');
    await browser.waitForWsFrame({ direction: 'inbound', payloadPattern: 'ready', timeoutMs: 5_000 });
  },
  { direction: 'both' },
);

// File uploads (local path or in-memory Buffer/Uint8Array/string/base64) & downloads
await browser.setInputFiles('#avatar', [
  '/tmp/photo.png',
  { name: 'notes.txt', mimeType: 'text/plain', content: Buffer.from('hello') },
]);
await browser.click('#export-csv');
const download = await browser.waitForDownload({ filenamePattern: { glob: '*.csv' }, timeoutMs: 10_000 });
const csvBytes = Buffer.from(download.body_base64, 'base64');

// Unified same-origin, nested, srcdoc & cross-origin <iframe> targeting
const list = await browser.frames();
const checkout = browser.frame({ selectorChain: ['iframe#outer', 'iframe#checkout'] });
const total = await checkout.evalJson('document.querySelector(".total")?.textContent');
await checkout.click('button.pay');
```

## License & Third-Party Notices

Dual-licensed under the **GNU Affero General Public License v3.0 or later (`AGPL-3.0-or-later`)** — see [`LICENSE`](./LICENSE) — and a **Commercial / OEM License** — see [`COMMERCIAL_LICENSE.md`](./COMMERCIAL_LICENSE.md).
Third-party attribution and upstream `browser_oxide` MIT / Apache-2.0 notices are documented in [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md).
