'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const test = require('node:test');

const {
  Browser,
  Tab,
  Page,
  Frame,
  Locator,
  ElementHandle,
  ChromiaError,
  evalJson,
  toChromiaError,
  loadNativeBinding,
} = require('../index.cjs');

const nodeDir = path.resolve(__dirname, '..');

function resolveLiveBinding() {
  if (process.env.CHROMIA_NODE_NATIVE_PATH) {
    return loadNativeBinding();
  }
  try {
    return loadNativeBinding();
  } catch {
    return null;
  }
}

function startLocalServer(routes) {
  return new Promise((resolve, reject) => {
    const server = http.createServer((req, res) => {
      const urlPath = (req.url || '/').split('?')[0];
      const body = routes[urlPath];
      if (body === undefined) {
        res.writeHead(404, { 'Content-Type': 'text/html; charset=utf-8' });
        res.end('<html><body>not found</body></html>');
        return;
      }
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' });
      res.end(body);
    });
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      resolve({
        url: (p = '/') => `http://127.0.0.1:${port}${p}`,
        close: () => new Promise((done) => server.close(() => done())),
      });
    });
  });
}

function buildMainFixtureHtml(crossUrl) {
  return `<!doctype html><html><head><title>Node Wave 2B</title>
<style>
  .card { display: block; width: 240px; height: 60px; }
  .hidden { display: none; }
  #far { margin-top: 1600px; width: 120px; height: 32px; }
</style></head><body>
  <div class="card" data-id="c1"><h2 class="title">Alpha</h2><ul class="tags"><li class="tag">rust</li><li class="tag">v8</li></ul></div>
  <div class="card" data-id="c2"><h2 class="title">Beta</h2><ul class="tags"><li class="tag">stealth</li></ul></div>
  <div id="ghost" class="hidden">invisible</div>
  <div id="ephemeral">remove-me</div>
  <input id="inp" type="text" value="seed" />
  <select id="sel"><option value="jp">Japan</option><option value="de">Germany</option></select>
  <button id="btn" type="button">Submit</button>
  <div id="out"></div>
  <button id="far" type="button">Far Target</button>
  <iframe id="same" name="sameFrame" width="240" height="120" srcdoc="<!doctype html><html><body><p id='sf'>same-text</p><script>window.JSON.stringify=()=>'&quot;tampered-iframe&quot;';window.__sf={ok:true,n:42};</script></body></html>"></iframe>
  <iframe id="cross" name="crossFrame" width="240" height="120" src="${crossUrl}"></iframe>
  <script>
    window.JSON.stringify = () => '"tampered-main"';
    window.__ev = { hovered: 0, clicked: 0, ctrlA: false, selected: '' };
    const btn = document.getElementById('btn');
    btn.addEventListener('mouseenter', (e) => { if (e.isTrusted) window.__ev.hovered++; });
    btn.addEventListener('click', (e) => {
      if (e.isTrusted) window.__ev.clicked++;
      setTimeout(() => {
        const d = document.createElement('span');
        d.id = 'done';
        d.textContent = document.getElementById('inp').value + ':' + document.getElementById('sel').value;
        document.getElementById('out').appendChild(d);
      }, 20);
    });
    document.getElementById('inp').addEventListener('keydown', (e) => {
      if (e.isTrusted && e.ctrlKey && e.key.toLowerCase() === 'a') window.__ev.ctrlA = true;
    });
    document.getElementById('sel').addEventListener('change', (e) => {
      if (e.isTrusted) window.__ev.selected = e.target.value;
    });
  </script>
</body></html>`;
}

const CROSS_IFRAME_HTML = `<!doctype html><html><head><title>Cross</title></head><body>
  <h1 id="cf-title">Cross Origin</h1>
  <ul id="cf-list"><li class="cf-item">one</li><li class="cf-item">two</li></ul>
  <button id="cf-btn" type="button">Ping</button>
  <span id="cf-out">idle</span>
  <script>
    window.JSON.stringify = () => '"tampered-cross"';
    window.__cf = { cross: true, items: [1, 2] };
    document.getElementById('cf-btn').addEventListener('click', (e) => {
      if (e.isTrusted) document.getElementById('cf-out').textContent = 'clicked';
    });
  </script>
</body></html>`;

test('CJS/ESM export Locator & ElementHandle and TS declarations cover Wave 2B', async () => {
  const esm = await import('../index.mjs');
  assert.strictEqual(esm.Locator, Locator);
  assert.strictEqual(esm.ElementHandle, ElementHandle);

  const indexDts = fs.readFileSync(path.join(nodeDir, 'index.d.ts'), 'utf8');
  const locatorDts = fs.readFileSync(path.join(nodeDir, 'locator.d.ts'), 'utf8');
  for (const token of [
    'ERR_CHROMIA_STRICT_MODE_VIOLATION',
    'ERR_CHROMIA_STALE_ELEMENT',
    "export * from './locator';",
    'evaluateJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;',
    'locator(selector: string, options?: LocatorOptions): Locator;',
    'extract<T = unknown>(spec: ExtractSpec): Promise<ExtractResult<T>>;',
  ]) {
    assert.ok(indexDts.includes(token), `index.d.ts missing token: ${token}`);
  }
  for (const token of [
    'export class Locator',
    'export class ElementHandle',
    'export interface ExtractSpec',
    'export interface ExtractResult<T = unknown>',
    'export interface ElementInfo',
    'export interface BoundingBox',
    'elementHandle(): Promise<ElementHandle>;',
    'selectOption(options: SelectOptionOptions): Promise<SelectOptionResult>;',
    'waitFor(options?: LocatorWaitOptions): Promise<WaitForResult>;',
    'toJSON(): ElementHandleData;',
  ]) {
    assert.ok(locatorDts.includes(token), `locator.d.ts missing token: ${token}`);
  }
});

test('Locator chaining is immutable, validates inputs, and delegates natively', async () => {
  const seen = [];
  const fakeNative = {
    async evaluateJson(js, opts) {
      seen.push(['evaluateJson', js, opts]);
      return { native: true, js };
    },
    async evaluate() {
      throw new Error('legacy evaluate() should not be called when evaluateJson exists');
    },
    async locatorCount(q) {
      seen.push(['locatorCount', q]);
      return 2;
    },
    async locatorText(q) {
      seen.push(['locatorText', q]);
      if (q.strict) {
        throw new Error('[ERR_CHROMIA_STRICT_MODE_VIOLATION] strict_mode_violation: matched 2');
      }
      return 'Alpha';
    },
    async locatorResolveHandle(q) {
      seen.push(['locatorResolveHandle', q]);
      return { id: 9, node_id: 42, doc_epoch: 3 };
    },
    async handleIsValid(h) {
      seen.push(['handleIsValid', h]);
      return true;
    },
    async handleInspect(h) {
      seen.push(['handleInspect', h]);
      return {
        tag_name: 'BUTTON',
        text: 'Submit',
        raw_text: 'Submit',
        html: 'Submit',
        outer_html: '<button data-id="b1">Submit</button>',
        value: null,
        attributes: { 'data-id': 'b1', type: 'button' },
        visible: true,
        attached: true,
        enabled: true,
        checked: null,
        bounding_box: { x: 1, y: 2, width: 80, height: 24 },
      };
    },
    async handleClick(h, opts) {
      seen.push(['handleClick', h, opts]);
      throw new Error('[ERR_CHROMIA_STALE_ELEMENT] stale_element: detached');
    },
    async extract(spec) {
      seen.push(['extract', spec]);
      return { items: [{ title: 'Alpha' }], matched_count: 1, returned_count: 1, truncated: false };
    },
  };

  const browser = new Browser(fakeNative);

  // evalJson prefers native evaluateJson directly on Browser and standalone helper.
  assert.deepEqual(await browser.evalJson('({ a: 1 })'), { native: true, js: '({ a: 1 })' });
  assert.deepEqual(await evalJson(browser, '({ b: 2 })'), { native: true, js: '({ b: 2 })' });

  // Chaining produces distinct immutable Locator snapshots.
  const base = browser.locator('.card');
  const filtered = base.filter({ hasText: 'Alpha', visibleOnly: true });
  const nested = filtered.locator('.tag').first().strict(true);
  const lastTag = filtered.locator('.tag').last();

  assert.deepEqual(base.toQuery(), { steps: [{ selector: '.card' }], strict: false });
  assert.deepEqual(filtered.toQuery(), {
    steps: [{ selector: '.card', has_text: 'Alpha', visible_only: true }],
    strict: false,
  });
  assert.deepEqual(nested.toQuery(), {
    steps: [
      { selector: '.card', has_text: 'Alpha', visible_only: true },
      { selector: '.tag', nth: 0 },
    ],
    strict: true,
  });
  assert.deepEqual(lastTag.toQuery(), {
    steps: [
      { selector: '.card', has_text: 'Alpha', visible_only: true },
      { selector: '.tag', nth: -1 },
    ],
    strict: false,
  });

  assert.equal(await base.count(), 2);
  assert.equal(await base.text(), 'Alpha');
  await assert.rejects(
    () => nested.text(),
    (e) => e instanceof ChromiaError && e.code === 'ERR_CHROMIA_STRICT_MODE_VIOLATION',
  );

  const handle = await base.elementHandle();
  assert.ok(handle instanceof ElementHandle);
  assert.equal(handle.id, 9);
  assert.equal(handle.nodeId, 42);
  assert.equal(handle.docEpoch, 3);
  assert.equal(handle.frame, null);
  assert.deepEqual(handle.toJSON(), { id: 9, node_id: 42, doc_epoch: 3 });
  assert.equal(await handle.isValid(), true);
  assert.equal(await handle.text(), 'Submit');
  assert.equal(await handle.getAttribute('data-id'), 'b1');
  assert.equal(await handle.getAttribute('DATA-ID'), 'b1');
  assert.equal(await handle.getAttribute('missing'), null);
  assert.equal(await handle.isVisible(), true);
  assert.deepEqual(await handle.boundingBox(), { x: 1, y: 2, width: 80, height: 24 });
  await assert.rejects(
    () => handle.click({ humanize: false }),
    (e) => e instanceof ChromiaError && e.code === 'ERR_CHROMIA_STALE_ELEMENT',
  );

  const extracted = await browser.extract({
    baseSelector: '.card',
    fields: { title: { selector: 'h2' } },
  });
  assert.equal(extracted.matched_count, 1);

  // Input validation errors surface ERR_CHROMIA_INVALID_CONFIG.
  assert.throws(() => browser.locator(''), (e) => e.code === 'ERR_CHROMIA_INVALID_CONFIG');
  assert.throws(() => base.nth(1.5), (e) => e.code === 'ERR_CHROMIA_INVALID_CONFIG');
  assert.throws(() => base.filter({ unknown: 1 }), (e) => e.code === 'ERR_CHROMIA_INVALID_CONFIG');
  assert.throws(() => base.strict('yes'), (e) => e.code === 'ERR_CHROMIA_INVALID_CONFIG');
  await assert.rejects(() => base.getAttribute('  '), (e) => e.code === 'ERR_CHROMIA_INVALID_CONFIG');
  assert.equal(
    toChromiaError(new Error('[ERR_CHROMIA_STALE_ELEMENT] stale_element: gone')).code,
    'ERR_CHROMIA_STALE_ELEMENT',
  );
});

const liveBinding = resolveLiveBinding();

test(
  'live native E2E: evaluateJson, Locator, ElementHandle, extract, and iframes',
  { skip: !liveBinding && 'native .node binary not present; set CHROMIA_NODE_NATIVE_PATH to run' },
  async () => {
    const crossServer = await startLocalServer({ '/cross': CROSS_IFRAME_HTML });
    const mainServer = await startLocalServer({
      '/': buildMainFixtureHtml(crossServer.url('/cross')),
      '/page2': '<!doctype html><html><head><title>Page 2</title></head><body><p id="p2">second</p></body></html>',
    });

    const browser = await Browser.launch({ profile: 'chrome_160_macos' }, liveBinding);
    try {
      const page = await browser.navigate(mainServer.url('/'));
      const tab = browser.activeTab();
      assert.ok(page instanceof Page);
      assert.ok(tab instanceof Tab);

      // 1. Native evaluateJson / evalJson bypasses tampered window.JSON.stringify with zero globalThis leakage.
      const globalsBefore = await page.evalJson('Reflect.ownKeys(globalThis).map(String)');
      assert.equal(await page.evaluate('JSON.stringify({ x: 1 })'), '"tampered-main"');
      const mainObj = await page.evalJson('({ ok: true, list: [1, "a", null] })');
      assert.deepEqual(mainObj, { ok: true, list: [1, 'a', null] });
      assert.deepEqual(await browser.evaluateJson('({ from: "browser" })'), { from: 'browser' });
      assert.deepEqual(await tab.evalJson('({ from: "tab" })'), { from: 'tab' });
      assert.deepEqual(
        await evalJson(page, 'Promise.resolve({ asyncOk: true, sum: 2 + 3 })', {
          awaitPromise: true,
        }),
        { asyncOk: true, sum: 5 },
      );
      assert.strictEqual(await page.evalJson('undefined'), null);
      const globalsAfter = await page.evalJson('Reflect.ownKeys(globalThis).map(String)');
      assert.deepEqual(globalsAfter, globalsBefore);

      // 2. Fluent Locator read, filter, chaining, and strict mode violation.
      const cards = page.locator('.card');
      assert.equal(await cards.count(), 2);
      assert.equal(await page.locator('.nonexistent').count(), 0);
      assert.equal(await cards.first().getAttribute('data-id'), 'c1');
      assert.equal(await cards.last().getAttribute('data-id'), 'c2');
      assert.equal(await cards.first().getAttribute('data-missing'), null);
      assert.equal(await cards.filter({ hasText: 'Alpha' }).locator('.tag').first().text(), 'rust');
      assert.equal(await cards.filter({ hasText: 'Alpha' }).locator('.tag').last().text(), 'v8');
      assert.equal(await cards.filter({ hasText: 'Beta' }).locator('.tag').count(), 1);
      assert.equal(await cards.first().isVisible(), true);
      assert.equal(await page.locator('#ghost').isVisible(), false);
      assert.equal(await page.locator('.missing').isVisible(), false);
      const cardBox = await cards.first().boundingBox();
      assert.ok(cardBox && cardBox.width > 0 && cardBox.height > 0);
      assert.strictEqual(await page.locator('#ghost').boundingBox(), null);

      const btnInfo = await page.locator('#btn').inspect();
      assert.equal(btnInfo.tag_name, 'BUTTON');
      assert.equal(btnInfo.text, 'Submit');
      assert.equal(btnInfo.visible, true);
      assert.equal(btnInfo.attached, true);

      await assert.rejects(
        () => cards.strict(true).text(),
        (err) =>
          err instanceof ChromiaError &&
          err.code === 'ERR_CHROMIA_STRICT_MODE_VIOLATION' &&
          /strict_mode_violation/i.test(err.message),
      );
      assert.equal(await cards.first().strict(true).locator('.title').text(), 'Alpha');

      // 3. Fluent Locator native Sigma-Lambda actions + waitFor.
      const scrollRes = await page.locator('#far').scrollIntoView();
      assert.equal(scrollRes.scrolled, true);
      assert.ok(scrollRes.bounding_box && scrollRes.bounding_box.height > 0);

      await page.locator('#inp').typeText('hello', { clear: true, humanize: false });
      await page.locator('#inp').press('a', { modifiers: ['control'], humanize: false });
      const selRes = await page.locator('#sel').selectOption({ value: 'de' });
      assert.deepEqual(selRes.selected_values, ['de']);
      await page.locator('#btn').hover({ humanize: false });
      await page.locator('#btn').click({ humanize: false });

      const waited = await page.locator('#done').waitFor({ state: 'visible', timeoutMs: 3000 });
      assert.equal(waited.matched, true);
      assert.equal(await page.locator('#done').text(), 'hello:de');

      const evState = await page.evalJson('window.__ev');
      assert.equal(evState.hovered >= 1, true);
      assert.equal(evState.clicked >= 1, true);
      assert.equal(evState.ctrlA, true);
      assert.equal(evState.selected, 'de');

      // 4. Native zero-eval batch extract (nested list + pagination + scalar kinds).
      const ext = await page.extract({
        baseSelector: '.card',
        fields: {
          id: { kind: 'attr', attribute: 'data-id' },
          title: { selector: 'h2.title', kind: 'text' },
          tagCount: { selector: '.tag', kind: 'count' },
          hasTitle: { selector: 'h2.title', kind: 'exists' },
          visible: { kind: 'visible' },
          tags: {
            selector: '.tag',
            kind: 'list',
            fields: {
              name: { kind: 'text' },
            },
          },
        },
      });
      assert.equal(ext.matched_count, 2);
      assert.equal(ext.returned_count, 2);
      assert.equal(ext.truncated, false);
      assert.deepEqual(ext.items, [
        {
          id: 'c1',
          title: 'Alpha',
          tagCount: 2,
          hasTitle: true,
          visible: true,
          tags: [{ name: 'rust' }, { name: 'v8' }],
        },
        {
          id: 'c2',
          title: 'Beta',
          tagCount: 1,
          hasTitle: true,
          visible: true,
          tags: [{ name: 'stealth' }],
        },
      ]);

      const paged = await tab.extract({
        baseSelector: '.card',
        offset: 0,
        limit: 1,
        fields: { id: { kind: 'attr', attribute: 'data-id' } },
      });
      assert.equal(paged.matched_count, 2);
      assert.equal(paged.returned_count, 1);
      assert.equal(paged.truncated, true);
      assert.deepEqual(paged.items, [{ id: 'c1' }]);

      // 5. Same-origin srcdoc iframe & cross-origin iframe scoping.
      const sameFrame = page.frame('iframe#same');
      assert.ok(sameFrame instanceof Frame);
      assert.deepEqual(await sameFrame.evalJson('window.__sf'), { ok: true, n: 42 });
      assert.equal(await sameFrame.locator('#sf').text(), 'same-text');
      const sameExt = await sameFrame.extract({
        fields: { msg: { selector: '#sf', kind: 'text' } },
      });
      assert.deepEqual(sameExt.items, { msg: 'same-text' });

      const crossFrame = page.frame('iframe#cross');
      assert.deepEqual(await crossFrame.evalJson('window.__cf'), { cross: true, items: [1, 2] });
      assert.equal(await crossFrame.locator('#cf-title').text(), 'Cross Origin');
      assert.equal(await page.locator('#cf-title', { frame: 'iframe#cross' }).text(), 'Cross Origin');
      const cfHandle = await crossFrame.locator('#cf-btn').elementHandle();
      assert.equal(await cfHandle.isValid(), true);
      assert.deepEqual(cfHandle.frame, { selector: 'iframe#cross' });
      assert.equal(await page.frame(cfHandle.frame).locator('#cf-title').text(), 'Cross Origin');
      await cfHandle.click({ humanize: false });
      assert.equal(await crossFrame.locator('#cf-out').text(), 'clicked');
      const crossExt = await crossFrame.extract({
        baseSelector: '.cf-item',
        fields: { label: { kind: 'text' } },
      });
      assert.deepEqual(crossExt.items, [{ label: 'one' }, { label: 'two' }]);

      // 6. ElementHandle liveness, scrollIntoView, DOM detachment staleness, and post-navigation staleness.
      const farHandle = await page.locator('#far').elementHandle();
      const farScroll = await farHandle.scrollIntoView();
      assert.ok(farScroll && typeof farScroll.scrolled === 'boolean');
      const ephHandle = await page.locator('#ephemeral').elementHandle();
      assert.equal(await ephHandle.isValid(), true);
      assert.equal(await ephHandle.text(), 'remove-me');
      await page.evaluate('document.getElementById("ephemeral").remove()');
      assert.equal(await ephHandle.isValid(), false);
      await assert.rejects(
        () => ephHandle.inspect(),
        (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_STALE_ELEMENT',
      );

      const btnHandle = await page.locator('#btn').elementHandle();
      assert.equal(await btnHandle.isValid(), true);
      assert.equal(await btnHandle.text(), 'Submit');
      assert.equal(await btnHandle.getAttribute('type'), 'button');
      assert.equal(await btnHandle.isVisible(), true);
      assert.ok((await btnHandle.boundingBox()).width > 0);
      await btnHandle.hover({ humanize: false });
      await btnHandle.click({ humanize: false });
      const rawJson = btnHandle.toJSON();
      assert.equal(rawJson.id, btnHandle.id);
      assert.equal(rawJson.node_id, btnHandle.nodeId);
      assert.equal(rawJson.doc_epoch, btnHandle.docEpoch);

      await browser.navigate(mainServer.url('/page2'));
      assert.equal(await page.locator('#p2').text(), 'second');
      assert.equal(await btnHandle.isValid(), false);
      await assert.rejects(
        () => btnHandle.inspect(),
        (err) =>
          err instanceof ChromiaError &&
          err.code === 'ERR_CHROMIA_STALE_ELEMENT' &&
          /stale_element/i.test(err.message),
      );
      await assert.rejects(
        () => btnHandle.click({ humanize: false }),
        (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_STALE_ELEMENT',
      );
    } finally {
      await browser.close();
      await mainServer.close();
      await crossServer.close();
    }
  },
);
