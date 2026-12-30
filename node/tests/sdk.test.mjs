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
  Page,
  PRESETS,
  Profile,
  Tab,
  Verdict,
  VERSION,
  buildEvalJsonScript,
  evalJson,
  loadNativeBinding,
  normalizeUrlPattern,
  resolvePlatformTarget,
  toChromiaError,
  withCapture,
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
    'Profile',
    'Verdict',
    'ChromiaError',
    'PRESETS',
    'VERSION',
    'evalJson',
    'withCapture',
    'buildEvalJsonScript',
    'normalizeUrlPattern',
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
  assert.strictEqual(Profile, cjs.Profile);
  assert.strictEqual(Verdict, cjs.Verdict);
  assert.strictEqual(ChromiaError, cjs.ChromiaError);
  assert.ok(Array.isArray(PRESETS) && PRESETS.includes('chrome_160_macos'));
  assert.strictEqual(Verdict.PASS, 'pass');
});

test('native loader resolves platforms, local fallback, optional pkg, and diagnostics', () => {
  assert.equal(resolvePlatformTarget('darwin', 'arm64')?.pkgName, 'chromia-browser-darwin-arm64');
  assert.equal(resolvePlatformTarget('darwin', 'x64')?.pkgName, 'chromia-browser-darwin-x64');
  assert.equal(resolvePlatformTarget('win32', 'x64')?.pkgName, 'chromia-browser-win32-x64-msvc');
  assert.equal(resolvePlatformTarget('linux', 'x64')?.pkgName, 'chromia-browser-linux-x64-gnu');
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

  // 3. Falls back to platform optionalDependency package when local .node absent.
  const pkgCalls = [];
  const pkgRes = loadNativeBinding({
    platform: 'win32',
    arch: 'x64',
    env: {},
    baseDir: '/fake/node',
    existsSync: () => false,
    requireFn: (id) => {
      pkgCalls.push(id);
      return { source: 'pkg' };
    },
  });
  assert.equal(pkgRes.source, 'pkg');
  assert.deepEqual(pkgCalls, ['chromia-browser-win32-x64-msvc']);

  // 4. Missing Linux binary includes V8_FROM_SOURCE=1 guidance and typed code.
  assert.throws(
    () =>
      loadNativeBinding({
        platform: 'linux',
        arch: 'x64',
        env: {},
        existsSync: () => false,
        requireFn: () => {
          throw new Error('MODULE_NOT_FOUND');
        },
      }),
    (err) => err.code === 'ERR_CHROMIA_NATIVE_LOAD' && /V8_FROM_SOURCE=1/.test(err.message),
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

  const triples = ['darwin-arm64', 'darwin-x64', 'win32-x64-msvc'];
  for (const triple of triples) {
    const pkgPath = path.join(nodeDir, 'npm', triple, 'package.json');
    const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
    const expectedName = `chromia-browser-${triple}`;
    assert.equal(pkg.name, expectedName);
    assert.equal(pkg.version, rootVer, `${pkgPath} version mismatch`);
    assert.equal(pkg.license, 'SEE LICENSE IN LICENSE');
    assert.equal(pkg.main, `chromia-browser.${triple}.node`);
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
});
