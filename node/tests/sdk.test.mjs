import assert from 'node:assert/strict';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import vm from 'node:vm';

import esmDefault, {
  Browser,
  ChromiaError,
  Frame,
  Page,
  PRESETS,
  Profile,
  Tab,
  Verdict,
  VERSION,
  buildEvalJsonScript,
  evalJson,
  loadNativeBinding,
  normalizeFrameTarget,
  normalizeInputFiles,
  normalizeUrlPattern,
  resolvePlatformTarget,
  toChromiaError,
  withCapture,
  withWsCapture,
} from '../index.mjs';

const require = createRequire(import.meta.url);
const cjs = require('../index.cjs');

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const nodeDir = path.resolve(__dirname, '..');
const repoRoot = path.resolve(nodeDir, '..');

test('CJS and ESM exports stay in 1:1 parity', () => {
  const expectedKeys = [
    'Browser',
    'Tab',
    'Page',
    'Frame',
    'Profile',
    'Verdict',
    'ChromiaError',
    'PRESETS',
    'VERSION',
    'evalJson',
    'withCapture',
    'withWsCapture',
    'buildEvalJsonScript',
    'normalizeUrlPattern',
    'normalizeInputFiles',
    'normalizeFrameTarget',
    'toChromiaError',
    'loadNativeBinding',
    'resolvePlatformTarget',
  ];
  for (const key of expectedKeys) {
    assert.ok(key in cjs, `CJS missing export: ${key}`);
    assert.ok(key in esmDefault, `ESM default missing export: ${key}`);
    assert.strictEqual(cjs[key], esmDefault[key], `CJS/ESM identity mismatch for ${key}`);
  }
  assert.strictEqual(Browser, cjs.Browser);
  assert.strictEqual(Tab, cjs.Tab);
  assert.strictEqual(Page, cjs.Page);
  assert.strictEqual(Frame, cjs.Frame);
  assert.strictEqual(Profile, cjs.Profile);
  assert.strictEqual(Verdict, cjs.Verdict);
  assert.strictEqual(ChromiaError, cjs.ChromiaError);
  assert.ok(Array.isArray(PRESETS) && PRESETS.includes('chrome_160_macos'));
  assert.strictEqual(Verdict.PASS, 'pass');
});

test('native loader resolves platforms, local fallback, optional pkg, and diagnostics', () => {
  for (const [p, a, pkg] of [
    ['darwin', 'arm64', 'chromia-browser-darwin-arm64'],
    ['darwin', 'x64', 'chromia-browser-darwin-x64'],
    ['win32', 'x64', 'chromia-browser-win32-x64-msvc'],
    ['linux', 'x64', 'chromia-browser-linux-x64-gnu'],
    ['linux', 'arm64', 'chromia-browser-linux-arm64-gnu'],
  ]) {
    const t = resolvePlatformTarget(p, a);
    assert.equal(t?.pkgName, pkg);
    assert.equal(t?.prebuilt, true);
  }
  assert.equal(resolvePlatformTarget('freebsd', 'x64'), null);

  // 1. CHROMIA_NODE_NATIVE_PATH override wins when present.
  const calls = [];
  const fakeBinding = { ok: 'override' };
  const loadedOverride = loadNativeBinding({
    platform: 'linux',
    arch: 'x64',
    env: { CHROMIA_NODE_NATIVE_PATH: '/tmp/custom-chromia.node' },
    existsSync: (p) => p === path.resolve('/tmp/custom-chromia.node'),
    requireFn: (id) => {
      calls.push(id);
      return fakeBinding;
    },
  });
  assert.strictEqual(loadedOverride, fakeBinding);
  assert.deepEqual(calls, [path.resolve('/tmp/custom-chromia.node')]);

  // Missing CHROMIA_NODE_NATIVE_PATH fails fast with clear path error.
  assert.throws(
    () =>
      loadNativeBinding({
        env: { CHROMIA_NODE_NATIVE_PATH: '/tmp/nonexistent-chromia.node' },
        existsSync: () => false,
      }),
    /CHROMIA_NODE_NATIVE_PATH/,
  );

  // 2. Local .node file takes precedence over npm optionalDependency package.
  const localCalls = [];
  const localRes = loadNativeBinding({
    platform: 'darwin',
    arch: 'arm64',
    env: {},
    baseDir: '/fake/node',
    existsSync: (p) => p === path.join('/fake/node', 'chromia-browser.darwin-arm64.node'),
    requireFn: (id) => {
      localCalls.push(id);
      return { source: 'local' };
    },
  });
  assert.equal(localRes.source, 'local');
  assert.deepEqual(localCalls, [path.join('/fake/node', 'chromia-browser.darwin-arm64.node')]);

  // 3. Falls back to platform optionalDependency package across Windows & Linux x64/arm64.
  for (const [plat, arch, pkg] of [
    ['win32', 'x64', 'chromia-browser-win32-x64-msvc'],
    ['linux', 'x64', 'chromia-browser-linux-x64-gnu'],
    ['linux', 'arm64', 'chromia-browser-linux-arm64-gnu'],
  ]) {
    const pkgCalls = [];
    const pkgRes = loadNativeBinding({
      platform: plat, arch, env: {}, baseDir: '/fake/node', existsSync: () => false,
      requireFn: (id) => { pkgCalls.push(id); return { source: 'pkg' }; },
    });
    assert.equal(pkgRes.source, 'pkg');
    assert.deepEqual(pkgCalls, [pkg]);
  }

  // 4. Missing Linux glibc binary hints optionalDependencies; Alpine musl reports glibc-only clearly.
  assert.throws(
    () => loadNativeBinding({
      platform: 'linux', arch: 'x64', env: {}, existsSync: () => false,
      report: { header: { glibcVersionRuntime: '2.35' } },
      requireFn: () => { throw new Error('MODULE_NOT_FOUND'); },
    }),
    (err) => err.code === 'ERR_CHROMIA_NATIVE_LOAD' && /chromia-browser-linux-x64-gnu/.test(err.message) && !/V8_FROM_SOURCE/.test(err.message),
  );
  assert.throws(
    () => loadNativeBinding({
      platform: 'linux', arch: 'arm64', env: {}, existsSync: () => false,
      report: { header: {} },
      requireFn: () => { throw new Error('MODULE_NOT_FOUND'); },
    }),
    (err) => err.code === 'ERR_CHROMIA_NATIVE_LOAD' && /glibc/i.test(err.message) && /musl/i.test(err.message),
  );

  // 5. Unsupported platform fails clearly.
  assert.throws(
    () => loadNativeBinding({ platform: 'sunos', arch: 'sparc', env: {} }),
    /Unsupported platform/,
  );
});

test('evalJson executes cleanly in real V8 with zero globalThis leakage', async () => {
  const ctx = vm.createContext({
    answer: 42,
    asyncFetch: () => Promise.resolve({ items: ['a', 'b'], ok: true }),
  });
  const keysBefore = vm.runInContext('Reflect.ownKeys(globalThis)', ctx);

  const mockTarget = {
    async evaluate(script, opts) {
      const val = vm.runInContext(script, ctx);
      return opts && opts.awaitPromise ? await val : val;
    },
  };

  const obj = await evalJson(mockTarget, '{ n: answer, nested: [true, "hi"] }');
  assert.deepEqual(obj, { n: 42, nested: [true, 'hi'] });

  const undefVal = await evalJson(mockTarget, 'undefined');
  assert.strictEqual(undefVal, null);

  const asyncObj = await evalJson(mockTarget, 'asyncFetch()', { awaitPromise: true });
  assert.deepEqual(asyncObj, { items: ['a', 'b'], ok: true });

  const keysAfter = vm.runInContext('Reflect.ownKeys(globalThis)', ctx);
  assert.deepEqual(keysAfter, keysBefore, 'evalJson must not leak any keys onto globalThis');

  // Empty expression rejected cleanly.
  assert.throws(() => buildEvalJsonScript('   '), (err) => err.code === 'ERR_CHROMIA_INVALID_CONFIG');
});

test('withCapture merges rules non-destructively and restores rules even on throw', async () => {
  const initialRules = {
    capture_rules: [
      { id: 'existing-rule', url_pattern: { substring: '/keep' }, methods: ['GET'] },
    ],
    ws_capture_rules: [
      { id: 'existing-ws', url_pattern: { substring: '/ws/keep' }, direction: 'both' },
    ],
    policy: { block_resource_types: ['image'] },
  };
  let currentRules = structuredClone(initialRules);
  let capturedPool = [];

  const mockBrowser = {
    isClosed: () => false,
    networkRules: () => structuredClone(currentRules),
    setNetworkRules(next) {
      currentRules = structuredClone(next);
    },
    capturedResponses(opts) {
      const matched = capturedPool.filter((r) => !opts?.ruleId || r.rule_id === opts.ruleId);
      if (opts?.drain) {
        capturedPool = capturedPool.filter((r) => opts?.ruleId && r.rule_id !== opts.ruleId);
      }
      return matched;
    },
  };

  // Normal path: existing rule + policy preserved, temporary rule added & drained, then restored.
  const { result, responses } = await withCapture(
    mockBrowser,
    { glob: '*/api/feed*' },
    async () => {
      assert.equal(currentRules.capture_rules.length, 2);
      assert.deepEqual(currentRules.ws_capture_rules, initialRules.ws_capture_rules);
      assert.deepEqual(currentRules.policy, initialRules.policy);
      const tempId = currentRules.capture_rules[1].id;
      capturedPool.push({ seq: 1, rule_id: tempId, status: 200, body_text: '{"ok":true}' });
      return 'done';
    },
    { methods: ['GET'], contentTypes: ['application/json'] },
  );
  assert.equal(result, 'done');
  assert.equal(responses.length, 1);
  assert.equal(responses[0].body_text, '{"ok":true}');
  assert.deepEqual(currentRules, initialRules, 'previous rules must be restored after withCapture');

  // Throw path: user error propagates intact and previous rules are STILL restored.
  const boom = new Error('navigation boom');
  await assert.rejects(
    () =>
      withCapture(mockBrowser, '/api/fail', async () => {
        assert.equal(currentRules.capture_rules.length, 2);
        throw boom;
      }),
    (err) => err === boom,
  );
  assert.deepEqual(currentRules, initialRules, 'previous rules must be restored when callback throws');

  // Browser.prototype.withCapture preserves custom user error instances verbatim and restores rules.
  class CustomDomainError extends Error {
    constructor(msg) {
      super(msg);
      this.name = 'CustomDomainError';
    }
  }
  let rulesState = structuredClone(initialRules);
  let pool = [];
  const wrappedBrowser = new Browser({
    isClosed: () => false,
    networkRules: () => structuredClone(rulesState),
    setNetworkRules(next) {
      rulesState = structuredClone(next);
    },
    capturedResponses(opts) {
      const matched = pool.filter((r) => !opts?.ruleId || r.rule_id === opts.ruleId);
      if (opts?.drain) {
        pool = pool.filter((r) => opts?.ruleId && r.rule_id !== opts.ruleId);
      }
      return matched;
    },
  });
  const domainErr = new CustomDomainError('domain-specific failure');
  await assert.rejects(
    () =>
      wrappedBrowser.withCapture('/api/domain', async () => {
        assert.equal(rulesState.capture_rules.length, 2);
        throw domainErr;
      }),
    (err) => err === domainErr && err instanceof CustomDomainError && !(err instanceof ChromiaError),
  );
  assert.deepEqual(
    rulesState,
    initialRules,
    'Browser.prototype.withCapture must restore rules after user error',
  );
  await assert.rejects(
    () => wrappedBrowser.withCapture('', async () => 'x'),
    (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_INVALID_CONFIG',
  );

  assert.deepEqual(normalizeUrlPattern('/api/v1'), { substring: '/api/v1' });
  assert.deepEqual(normalizeUrlPattern({ regex: '/v\\d+/' }), { regex: '/v\\d+/' });
  assert.throws(() => normalizeUrlPattern(''), (err) => err.code === 'ERR_CHROMIA_INVALID_CONFIG');
});

test('Browser/Tab/Page wrappers decode ChromiaError codes and support AsyncDisposable', async () => {
  const err = toChromiaError(new Error('[ERR_CHROMIA_WAIT_TIMEOUT] timed out after 1000ms'));
  assert.ok(err instanceof ChromiaError);
  assert.equal(err.code, 'ERR_CHROMIA_WAIT_TIMEOUT');
  assert.equal(err.message, 'timed out after 1000ms');

  let closedCount = 0;
  let tabClosedCount = 0;
  const fakeNativePage = {
    url: 'https://example.com',
    title: 'Example',
    html: '<h1>Hi</h1>',
    text: 'Hi',
    verdict: 'pass',
    isChallenge: false,
    tabId: 'tab-1',
    async evaluate(script) {
      return vm.runInNewContext(script);
    },
    async click() {
      throw new Error('[ERR_CHROMIA_ELEMENT_NOT_FOUND] selector #missing not found');
    },
  };
  const fakeNativeTab = {
    tabId: 'tab-2',
    info: () => ({ tab_id: 'tab-2', active: true }),
    async navigate() {
      return fakeNativePage;
    },
    async close() {
      tabClosedCount += 1;
    },
  };
  const fakeNativeBrowser = {
    instanceId: 'inst-mock',
    isClosed: () => closedCount > 0,
    async navigate() {
      return fakeNativePage;
    },
    async newTab() {
      return fakeNativeTab;
    },
    async close() {
      closedCount += 1;
    },
  };

  const browser = await Browser.launch(
    { profile: Profile.fromFile('/tmp/custom.yaml') },
    {
      NativeBrowser: {
        async launch(opts) {
          assert.equal(opts.profilePath, '/tmp/custom.yaml');
          assert.equal(opts.profile, undefined);
          return fakeNativeBrowser;
        },
      },
    },
  );

  const page = await browser.navigate('https://example.com');
  assert.equal(page.url, 'https://example.com');
  assert.equal(page.verdict, Verdict.PASS);
  assert.deepEqual(await page.evalJson('[1, 2, 3]'), [1, 2, 3]);

  await assert.rejects(
    () => page.click('#missing'),
    (e) => e instanceof ChromiaError && e.code === 'ERR_CHROMIA_ELEMENT_NOT_FOUND',
  );

  const tab = await browser.newTab({ url: 'https://example.com' });
  assert.equal(tab.tabId, 'tab-2');
  if (Symbol.asyncDispose) {
    await tab[Symbol.asyncDispose]();
    await browser[Symbol.asyncDispose]();
    assert.equal(tabClosedCount, 1);
    assert.equal(closedCount, 1);
  }
});

test('version parity holds across Cargo.toml, chromia_node, node/package.json, and npm/*', () => {
  const rootCargo = fs.readFileSync(path.join(repoRoot, 'Cargo.toml'), 'utf8');
  const nodeCargo = fs.readFileSync(
    path.join(repoRoot, 'crates', 'chromia_node', 'Cargo.toml'),
    'utf8',
  );
  const rootVer = rootCargo.match(/^\s*version\s*=\s*"([^"]+)"/m)?.[1];
  const nodeCargoVer = nodeCargo.match(/^\s*version\s*=\s*"([^"]+)"/m)?.[1];
  const mainPkg = JSON.parse(fs.readFileSync(path.join(nodeDir, 'package.json'), 'utf8'));

  assert.ok(rootVer, 'root Cargo.toml must declare workspace version');
  assert.equal(nodeCargoVer, rootVer, 'crates/chromia_node/Cargo.toml version mismatch');
  assert.equal(mainPkg.version, rootVer, 'node/package.json version mismatch');
  assert.equal(VERSION, rootVer, 'node/index.cjs VERSION mismatch');
  assert.equal(mainPkg.name, 'chromia-browser');
  assert.equal(mainPkg.license, 'SEE LICENSE IN LICENSE');

  const triples = ['darwin-arm64', 'darwin-x64', 'win32-x64-msvc', 'linux-x64-gnu', 'linux-arm64-gnu'];
  for (const triple of triples) {
    const pkgPath = path.join(nodeDir, 'npm', triple, 'package.json');
    const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
    const expectedName = `chromia-browser-${triple}`;
    assert.equal(pkg.name, expectedName);
    assert.equal(pkg.version, rootVer, `${pkgPath} version mismatch`);
    assert.equal(pkg.license, 'SEE LICENSE IN LICENSE');
    assert.equal(pkg.main, `chromia-browser.${triple}.node`);
    if (triple.startsWith('linux-')) {
      assert.deepEqual(pkg.libc, ['glibc'], `${pkgPath} must declare libc: ["glibc"]`);
    }
    assert.equal(
      mainPkg.optionalDependencies[expectedName],
      rootVer,
      `optionalDependencies[${expectedName}] version mismatch`,
    );
  }
});

test('index.d.ts declares all public classes, helpers, and Wave A / C1 / Wave I APIs', () => {
  const dts = fs.readFileSync(path.join(nodeDir, 'index.d.ts'), 'utf8');
  const requiredTokens = [
    'export class Browser',
    'export class Tab',
    'export class Page',
    'export class ChromiaError',
    'export const Profile:',
    'export const Verdict:',
    'export function evalJson',
    'export function withCapture',
    'Symbol.asyncDispose',
    'navigate(',
    'goto(',
    'evalJson<',
    'queryText(',
    'queryHtml(',
    'click(',
    'typeText(',
    'scroll(',
    'waitFor(',
    'hover(',
    'press(',
    'selectOption(',
    'newTab(',
    'switchTab(',
    'closeTab(',
    'cookies(',
    'setCookie(',
    'deleteCookies(',
    'setNetworkRules(',
    'clearNetworkRules(',
    'capturedResponses(',
    'clearCapturedResponses(',
    'waitForResponse(',
    'request(',
    'bandwidthStats(',
    'resetBandwidthStats(',
    'cacheStats(',
    'clearCache(',
    'content_type?: string;',
    'bytes_rx: number;',
    'tab_id?: string;',
    'body_text?: string;',
    'request_headers?: Record<string, string>;',
  ];
  for (const token of requiredTokens) {
    assert.ok(dts.includes(token), `index.d.ts missing declaration token: ${token}`);
  }
  assert.ok(!dts.includes('status_text: string;'), 'ApiResponse must not declare nonexistent status_text');
  assert.ok(!dts.includes('set_cookies: string[];'), 'ApiResponse must not declare nonexistent set_cookies');

  // Wave II–IV declarations & 1:1 Rust schema fields.
  const wave234Tokens = [
    'ERR_CHROMIA_FRAME_NOT_FOUND',
    'ws_capture_rules?: WsCaptureRule[];',
    'export interface WsCaptureRule',
    'export interface CapturedWsFrame',
    'export interface WsCapturedQueryOptions',
    'export interface WaitForWsFrameOptions',
    'export interface WithWsCaptureOptions',
    'export interface WithWsCaptureResult<T>',
    'export type InputFileObject =',
    'export interface SetInputFilesResult',
    'export interface CapturedDownload',
    'export interface DownloadQueryOptions',
    'export interface WaitForDownloadOptions',
    'export interface FrameRect',
    'export interface FrameInfo',
    'export interface FrameTarget',
    'export class Frame',
    'capturedWsFrames(',
    'clearCapturedWsFrames(',
    'waitForWsFrame(',
    'withWsCapture<',
    'setInputFiles(',
    'downloads(',
    'clearDownloads(',
    'waitForDownload(',
    'frames(): Promise<FrameInfo[]>;',
    'frame(target: string | FrameTarget): Frame;',
    'payload_text?: string;',
    'payload_base64?: string;',
    'suggested_filename: string;',
    'size_bytes: number;',
    'file_count: number;',
    'file_names: string[];',
    'total_bytes: number;',
    'parent_frame_id: string | null;',
    'same_origin: boolean;',
  ];
  for (const token of wave234Tokens) {
    assert.ok(dts.includes(token), `index.d.ts missing Wave II–IV token: ${token}`);
  }
});

test('withWsCapture preserves rules, drains frames, and propagates custom user errors verbatim', async () => {
  const initialRules = {
    capture_rules: [{ id: 'http-keep', url_pattern: { substring: '/api' } }],
    ws_capture_rules: [{ id: 'ws-keep', url_pattern: { substring: '/keep' }, direction: 'both' }],
    policy: { block_resource_types: ['font'] },
  };
  let rulesState = structuredClone(initialRules);
  let wsPool = [];

  class CustomWsDomainError extends Error {
    constructor(msg) {
      super(msg);
      this.name = 'CustomWsDomainError';
    }
  }

  const browser = new Browser({
    isClosed: () => false,
    networkRules: () => structuredClone(rulesState),
    setNetworkRules(next) {
      rulesState = structuredClone(next);
    },
    capturedWsFrames(opts) {
      const matched = wsPool.filter((f) => !opts?.ruleId || f.rule_id === opts.ruleId);
      if (opts?.drain) {
        wsPool = wsPool.filter((f) => opts?.ruleId && f.rule_id !== opts.ruleId);
      }
      return matched;
    },
    clearCapturedWsFrames() {
      wsPool = [];
    },
    async waitForWsFrame(opts) {
      return {
        seq: 9,
        rule_id: opts?.ruleId || '__wait_for_ws_frame__',
        tab_id: 'tab-1',
        ws_id: 1,
        url: 'wss://example.com/rt',
        direction: 'inbound',
        opcode: 'text',
        payload_text: 'ready',
        is_binary: false,
        payload_truncated: false,
        captured_at_ms: 1700000000000,
      };
    },
  });

  // Normal path: existing HTTP + WS rules + policy preserved, temp WS rule drained, then restored.
  const { result, frames } = await browser.withWsCapture(
    { glob: '*/realtime*' },
    async () => {
      assert.equal(rulesState.capture_rules.length, 1);
      assert.equal(rulesState.ws_capture_rules.length, 2);
      assert.deepEqual(rulesState.policy, initialRules.policy);
      const tempRule = rulesState.ws_capture_rules[1];
      assert.equal(tempRule.direction, 'inbound');
      assert.deepEqual(tempRule.payload_pattern, { substring: 'tick' });
      assert.equal(tempRule.include_binary, true);
      wsPool.push({ seq: 1, rule_id: tempRule.id, direction: 'inbound', payload_text: 'tick:1' });
      return 'ok';
    },
    { direction: 'inbound', payloadPattern: 'tick', includeBinary: true, maxPayloadBytes: 4096 },
  );
  assert.equal(result, 'ok');
  assert.equal(frames.length, 1);
  assert.equal(frames[0].payload_text, 'tick:1');
  assert.deepEqual(rulesState, initialRules);

  // User error propagates verbatim (NOT wrapped in ChromiaError) and previous rules are restored.
  const customErr = new CustomWsDomainError('ws callback failure');
  await assert.rejects(
    () =>
      browser.withWsCapture('/realtime', async () => {
        assert.equal(rulesState.ws_capture_rules.length, 2);
        throw customErr;
      }),
    (err) => err === customErr && err instanceof CustomWsDomainError && !(err instanceof ChromiaError),
  );
  assert.deepEqual(rulesState, initialRules);

  // Standalone withWsCapture + invalid direction / empty pattern validation.
  await assert.rejects(
    () => withWsCapture(browser, '/rt', async () => 'x', { direction: 'sideways' }),
    (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_INVALID_CONFIG',
  );
  await assert.rejects(
    () => browser.withWsCapture('', async () => 'x'),
    (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_INVALID_CONFIG',
  );

  const awaited = await browser.waitForWsFrame({ direction: 'inbound', payloadPattern: 'ready' });
  assert.equal(awaited.payload_text, 'ready');
  browser.clearCapturedWsFrames();
  assert.deepEqual(browser.capturedWsFrames(), []);
});

test('normalizeInputFiles and Wave III upload/download wrappers validate and delegate cleanly', async () => {
  // Single path, empty clear, Buffer / Uint8Array / UTF-8 string / contentBase64.
  assert.deepEqual(normalizeInputFiles('/tmp/a.txt'), ['/tmp/a.txt']);
  assert.deepEqual(normalizeInputFiles([]), []);
  const norm = normalizeInputFiles([
    '/tmp/local.pdf',
    { name: 'buf.bin', mimeType: 'application/octet-stream', content: Buffer.from([1, 2, 3]) },
    { name: 'u8.txt', content: new Uint8Array([104, 105]) },
    { name: 'str.txt', content: 'hello' },
    { name: 'b64.txt', mimeType: 'text/plain', contentBase64: 'd29ybGQ=' },
  ]);
  assert.deepEqual(norm, [
    '/tmp/local.pdf',
    { name: 'buf.bin', mimeType: 'application/octet-stream', contentBase64: 'AQID' },
    { name: 'u8.txt', contentBase64: 'aGk=' },
    { name: 'str.txt', contentBase64: 'aGVsbG8=' },
    { name: 'b64.txt', mimeType: 'text/plain', contentBase64: 'd29ybGQ=' },
  ]);

  // Reject conflicting, missing, or unknown keys cleanly.
  const badInputs = [
    '',
    null,
    { name: 'missing-content.txt' },
    { name: 'both.txt', content: 'a', contentBase64: 'YQ==' },
    { name: 'unknown.txt', contentBase64: 'YQ==', path: '/etc/passwd' },
    { name: 'dup-mime.txt', mimeType: 'text/plain', mime_type: 'text/plain', content: 'x' },
    { name: '', content: 'x' },
    { name: 'bad-content.txt', content: 12345 },
    Array.from({ length: 17 }, (_, i) => `/tmp/f${i}.txt`),
  ];
  for (const bad of badInputs) {
    assert.throws(
      () => normalizeInputFiles(bad),
      (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_INVALID_CONFIG',
      `expected ERR_CHROMIA_INVALID_CONFIG for ${JSON.stringify(bad)}`,
    );
  }

  let receivedFiles = null;
  let clearedCount = 0;
  const fakeNativeBrowser = {
    async setInputFiles(selector, files, opts) {
      receivedFiles = { selector, files, opts };
      return { selector, file_count: files.length, file_names: ['u8.txt'], total_bytes: 2 };
    },
    downloads: (opts) => [
      {
        seq: 1,
        tab_id: opts?.tabId || 'tab-1',
        url: 'https://example.com/report.csv',
        suggested_filename: 'report.csv',
        content_type: 'text/csv',
        status: 200,
        size_bytes: 5,
        body_base64: 'YSxiCg==',
        truncated: false,
        captured_at_ms: 1700000000000,
      },
    ],
    clearDownloads: () => {
      clearedCount += 1;
      return 1;
    },
    async waitForDownload() {
      return {
        seq: 2,
        tab_id: 'tab-1',
        url: 'https://example.com/out.pdf',
        suggested_filename: 'out.pdf',
        status: 200,
        size_bytes: 4,
        body_base64: 'JVBERg==',
        truncated: false,
        captured_at_ms: 1700000000001,
      };
    },
  };
  const browser = new Browser(fakeNativeBrowser);
  const res = await browser.setInputFiles('#up', { name: 'u8.txt', content: new Uint8Array([104, 105]) });
  assert.equal(res.file_count, 1);
  assert.deepEqual(receivedFiles.files, [{ name: 'u8.txt', contentBase64: 'aGk=' }]);
  await assert.rejects(
    () => browser.setInputFiles('#up', { name: 'x', content: 'a', contentBase64: 'YQ==' }),
    (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_INVALID_CONFIG',
  );
  assert.equal(browser.downloads({ drain: true })[0].suggested_filename, 'report.csv');
  assert.equal(browser.clearDownloads(), 1);
  assert.equal(clearedCount, 1);
  assert.equal((await browser.waitForDownload({ timeoutMs: 1000 })).suggested_filename, 'out.pdf');
});

test('Wave IV Frame wrapper, frames()/frame(), evalJson, and ERR_CHROMIA_FRAME_NOT_FOUND work end-to-end', async () => {
  assert.deepEqual(normalizeFrameTarget('iframe#pay'), { selector: 'iframe#pay' });
  assert.deepEqual(normalizeFrameTarget({ selectorChain: ['iframe#a', 'iframe#b'], index: 0 }), {
    selectorChain: ['iframe#a', 'iframe#b'],
    index: 0,
  });
  for (const badTarget of ['', {}, { unknown: 'x' }, { frameId: 'a', frame_id: 'b' }, { index: -1 }]) {
    assert.throws(
      () => normalizeFrameTarget(badTarget),
      (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_INVALID_CONFIG',
    );
  }

  const seenTargets = [];
  const fakeNativeFrame = {
    async evaluate(script) {
      return vm.runInNewContext(script);
    },
    async queryText(sel) {
      return `text:${sel}`;
    },
    async queryHtml(sel) {
      return `<span>${sel}</span>`;
    },
    async click(sel) {
      if (sel === '#missing-frame') {
        throw new Error('[ERR_CHROMIA_FRAME_NOT_FOUND] iframe matching selector "#gone" not found');
      }
      return { clicked: true, selector: sel };
    },
    async setInputFiles(sel, files) {
      return { selector: sel, file_count: files.length, file_names: ['f.txt'], total_bytes: 3 };
    },
  };
  const fakeHost = {
    async frames() {
      return [
        {
          frame_id: 'frame-5',
          index: 0,
          name: 'checkout',
          id_attr: 'pay',
          url: 'https://pay.example.com',
          src: 'https://pay.example.com',
          same_origin: false,
          parent_frame_id: null,
          element_count: 12,
          rect: { x: 0, y: 0, width: 400, height: 300 },
        },
      ];
    },
    frame(target) {
      seenTargets.push(target);
      return fakeNativeFrame;
    },
    async setInputFiles(sel, files) {
      return { selector: sel, file_count: files.length, file_names: [], total_bytes: 0 };
    },
  };

  for (const wrapper of [new Browser(fakeHost), new Tab(fakeHost), new Page(fakeHost)]) {
    const list = await wrapper.frames();
    assert.equal(list[0].frame_id, 'frame-5');
    const f = wrapper.frame('iframe#pay');
    assert.ok(f instanceof Frame);
    assert.deepEqual(await f.evalJson('({ ok: true, n: 7 })'), { ok: true, n: 7 });
    assert.equal(await f.queryText('.total'), 'text:.total');
    assert.equal(await f.queryHtml('.total'), '<span>.total</span>');
    const up = await f.setInputFiles('#doc', { name: 'f.txt', content: 'abc' });
    assert.equal(up.file_count, 1);
    await assert.rejects(
      () => f.click('#missing-frame'),
      (err) => err instanceof ChromiaError && err.code === 'ERR_CHROMIA_FRAME_NOT_FOUND',
    );
  }
  assert.equal(seenTargets.length, 3);
  assert.deepEqual(seenTargets[0], { selector: 'iframe#pay' });
});
