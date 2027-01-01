'use strict';

const { getNativeBinding, loadNativeBinding, resolvePlatformTarget } = require('./native.cjs');
const { Locator, ElementHandle, createLocator } = require('./locator.cjs');
const {
  ChromiaError,
  toChromiaError,
  buildEvalJsonScript,
  evalJson,
  normalizeUrlPattern,
  withCapture,
  withWsCapture,
  normalizeInputFiles,
  normalizeFrameTarget,
} = require('./sugar.cjs');

const VERSION = '0.3.3';

const PRESETS = Object.freeze([
  'chrome',
  'chrome_160_macos',
  'chrome_160_windows',
  'chrome_160_linux',
  'chrome_160_ru',
  'chrome_160_cn',
  'chrome_160_de',
  'chrome_160_jp',
  'firefox',
  'firefox_135_macos',
  'firefox_135_windows',
  'firefox_135_linux',
  'iphone',
  'iphone_15_pro_safari_18',
  'pixel',
  'pixel_9_pro_chrome_160',
]);

const Verdict = Object.freeze({
  PASS: 'pass',
  THIN_SHELL: 'thin-shell',
  RENDER_INCOMPLETE: 'render-incomplete',
  EDGE_BLOCK: 'edge-block',
  SENSOR_FAIL: 'sensor-fail',
  CHALLENGE_INCOMPLETE: 'challenge-incomplete',
});

const Profile = Object.freeze({
  chrome: 'chrome',
  chrome160Macos: 'chrome_160_macos',
  chrome160Windows: 'chrome_160_windows',
  chrome160Linux: 'chrome_160_linux',
  chrome160Ru: 'chrome_160_ru',
  chrome160Cn: 'chrome_160_cn',
  chrome160De: 'chrome_160_de',
  chrome160Jp: 'chrome_160_jp',
  firefox: 'firefox',
  firefox135Macos: 'firefox_135_macos',
  firefox135Windows: 'firefox_135_windows',
  firefox135Linux: 'firefox_135_linux',
  iphone: 'iphone',
  iphone15ProSafari18: 'iphone_15_pro_safari_18',
  pixel: 'pixel',
  pixel9ProChrome160: 'pixel_9_pro_chrome_160',
  fromPreset(name) {
    return String(name);
  },
  fromFile(profilePath) {
    return { profilePath: String(profilePath) };
  },
  presets() {
    return [...PRESETS];
  },
  info(name) {
    return wrapSync(() => getNativeBinding().resolvePresetInfo(String(name)));
  },
});

function wrapSync(fn) {
  try {
    return fn();
  } catch (err) {
    throw toChromiaError(err);
  }
}

async function wrapAsync(promiseOrFn) {
  try {
    return await (typeof promiseOrFn === 'function' ? promiseOrFn() : promiseOrFn);
  } catch (err) {
    throw toChromiaError(err);
  }
}

function normalizeLaunchOptions(options) {
  if (!options) {
    return undefined;
  }
  const out = { ...options };
  if (out.profile && typeof out.profile === 'object') {
    if (typeof out.profile.profilePath === 'string' && !out.profilePath) {
      out.profilePath = out.profile.profilePath;
    }
    delete out.profile;
  }
  return out;
}

class Frame {
  constructor(nativeFrame) {
    this._native = nativeFrame;
  }

  evaluate(js, options) {
    return wrapAsync(() => this._native.evaluate(js, options));
  }

  evaluateJson(js, options) {
    return wrapAsync(() => this._native.evaluateJson(js, options));
  }

  evalJson(js, options) {
    if (typeof this._native.evaluateJson === 'function') {
      return this.evaluateJson(js, options);
    }
    return wrapAsync(() => evalJson(this, js, options));
  }

  locator(selector, options) {
    return createLocator(this, selector, options);
  }

  extract(spec) {
    return wrapAsync(() => this._native.extract(spec));
  }

  queryText(selector) {
    return wrapAsync(() => this._native.queryText(selector));
  }

  queryHtml(selector) {
    return wrapAsync(() => this._native.queryHtml(selector));
  }

  click(selector, options) {
    return wrapAsync(() => this._native.click(selector, options));
  }

  typeText(selector, text, options) {
    return wrapAsync(() => this._native.typeText(selector, text, options));
  }

  scroll(options) {
    return wrapAsync(() => this._native.scroll(options));
  }

  waitFor(options) {
    return wrapAsync(() => this._native.waitFor(options));
  }

  hover(selector, options) {
    return wrapAsync(() => this._native.hover(selector, options));
  }

  press(key, options) {
    return wrapAsync(() => this._native.press(key, options));
  }

  selectOption(selector, options) {
    return wrapAsync(() => this._native.selectOption(selector, options));
  }

  setInputFiles(selector, files, options) {
    return wrapAsync(() => this._native.setInputFiles(selector, normalizeInputFiles(files), options));
  }
}

class Page {
  constructor(nativePage) {
    this._native = nativePage;
  }

  get url() {
    return this._native.url;
  }

  get title() {
    return this._native.title;
  }

  get html() {
    return this._native.html;
  }

  get text() {
    return this._native.text;
  }

  get verdict() {
    return this._native.verdict;
  }

  get isChallenge() {
    return this._native.isChallenge;
  }

  get tabId() {
    return this._native.tabId;
  }

  content() {
    return wrapAsync(() => this._native.content());
  }

  evaluate(js, options) {
    return wrapAsync(() => this._native.evaluate(js, options));
  }

  evaluateJson(js, options) {
    return wrapAsync(() => this._native.evaluateJson(js, options));
  }

  evalJson(js, options) {
    if (typeof this._native.evaluateJson === 'function') {
      return this.evaluateJson(js, options);
    }
    return wrapAsync(() => evalJson(this, js, options));
  }

  locator(selector, options) {
    return createLocator(this, selector, options);
  }

  extract(spec) {
    return wrapAsync(() => this._native.extract(spec));
  }

  queryText(selector) {
    return wrapAsync(() => this._native.queryText(selector));
  }

  queryHtml(selector) {
    return wrapAsync(() => this._native.queryHtml(selector));
  }

  click(selector, options) {
    return wrapAsync(() => this._native.click(selector, options));
  }

  typeText(selector, text, options) {
    return wrapAsync(() => this._native.typeText(selector, text, options));
  }

  scroll(options) {
    return wrapAsync(() => this._native.scroll(options));
  }

  waitFor(options) {
    return wrapAsync(() => this._native.waitFor(options));
  }

  hover(selector, options) {
    return wrapAsync(() => this._native.hover(selector, options));
  }

  press(key, options) {
    return wrapAsync(() => this._native.press(key, options));
  }

  selectOption(selector, options) {
    return wrapAsync(() => this._native.selectOption(selector, options));
  }

  setInputFiles(selector, files, options) {
    return wrapAsync(() => this._native.setInputFiles(selector, normalizeInputFiles(files), options));
  }

  frames() {
    return wrapAsync(() => this._native.frames());
  }

  frame(target) {
    return new Frame(wrapSync(() => this._native.frame(normalizeFrameTarget(target))));
  }
}

class Tab {
  constructor(nativeTab) {
    this._native = nativeTab;
  }

  get tabId() {
    return this._native.tabId;
  }

  info() {
    return wrapSync(() => this._native.info());
  }

  async navigate(url, options) {
    const p = await wrapAsync(() => this._native.navigate(url, options));
    return new Page(p);
  }

  async goto(url, options) {
    const p = await wrapAsync(() => this._native.goto(url, options));
    return new Page(p);
  }

  async snapshot() {
    const p = await wrapAsync(() => this._native.snapshot());
    return new Page(p);
  }

  content() {
    return wrapAsync(() => this._native.content());
  }

  evaluate(js, options) {
    return wrapAsync(() => this._native.evaluate(js, options));
  }

  evaluateJson(js, options) {
    return wrapAsync(() => this._native.evaluateJson(js, options));
  }

  evalJson(js, options) {
    if (typeof this._native.evaluateJson === 'function') {
      return this.evaluateJson(js, options);
    }
    return wrapAsync(() => evalJson(this, js, options));
  }

  locator(selector, options) {
    return createLocator(this, selector, options);
  }

  extract(spec) {
    return wrapAsync(() => this._native.extract(spec));
  }

  queryText(selector) {
    return wrapAsync(() => this._native.queryText(selector));
  }

  queryHtml(selector) {
    return wrapAsync(() => this._native.queryHtml(selector));
  }

  click(selector, options) {
    return wrapAsync(() => this._native.click(selector, options));
  }

  typeText(selector, text, options) {
    return wrapAsync(() => this._native.typeText(selector, text, options));
  }

  scroll(options) {
    return wrapAsync(() => this._native.scroll(options));
  }

  waitFor(options) {
    return wrapAsync(() => this._native.waitFor(options));
  }

  hover(selector, options) {
    return wrapAsync(() => this._native.hover(selector, options));
  }

  press(key, options) {
    return wrapAsync(() => this._native.press(key, options));
  }

  selectOption(selector, options) {
    return wrapAsync(() => this._native.selectOption(selector, options));
  }

  setInputFiles(selector, files, options) {
    return wrapAsync(() => this._native.setInputFiles(selector, normalizeInputFiles(files), options));
  }

  frames() {
    return wrapAsync(() => this._native.frames());
  }

  frame(target) {
    return new Frame(wrapSync(() => this._native.frame(normalizeFrameTarget(target))));
  }

  activate() {
    return wrapSync(() => this._native.activate());
  }

  close() {
    return wrapAsync(() => this._native.close());
  }
}

class Browser {
  constructor(nativeBrowser) {
    this._native = nativeBrowser;
  }

  static async launch(options, bindingOverride) {
    const native = bindingOverride || getNativeBinding();
    const norm = normalizeLaunchOptions(options);
    const inst = await wrapAsync(() => native.NativeBrowser.launch(norm));
    return new Browser(inst);
  }

  get instanceId() {
    return this._native.instanceId;
  }

  isClosed() {
    return this._native.isClosed();
  }

  info() {
    return wrapSync(() => this._native.info());
  }

  async navigate(url, options) {
    const p = await wrapAsync(() => this._native.navigate(url, options));
    return new Page(p);
  }

  async goto(url, options) {
    const p = await wrapAsync(() => this._native.goto(url, options));
    return new Page(p);
  }

  async page() {
    const p = await wrapAsync(() => this._native.page());
    return new Page(p);
  }

  content() {
    return wrapAsync(() => this._native.content());
  }

  evaluate(js, options) {
    return wrapAsync(() => this._native.evaluate(js, options));
  }

  evaluateJson(js, options) {
    return wrapAsync(() => this._native.evaluateJson(js, options));
  }

  evalJson(js, options) {
    if (typeof this._native.evaluateJson === 'function') {
      return this.evaluateJson(js, options);
    }
    return wrapAsync(() => evalJson(this, js, options));
  }

  locator(selector, options) {
    return createLocator(this, selector, options);
  }

  extract(spec) {
    return wrapAsync(() => this._native.extract(spec));
  }

  queryText(selector) {
    return wrapAsync(() => this._native.queryText(selector));
  }

  queryHtml(selector) {
    return wrapAsync(() => this._native.queryHtml(selector));
  }

  click(selector, options) {
    return wrapAsync(() => this._native.click(selector, options));
  }

  typeText(selector, text, options) {
    return wrapAsync(() => this._native.typeText(selector, text, options));
  }

  scroll(options) {
    return wrapAsync(() => this._native.scroll(options));
  }

  waitFor(options) {
    return wrapAsync(() => this._native.waitFor(options));
  }

  hover(selector, options) {
    return wrapAsync(() => this._native.hover(selector, options));
  }

  press(key, options) {
    return wrapAsync(() => this._native.press(key, options));
  }

  selectOption(selector, options) {
    return wrapAsync(() => this._native.selectOption(selector, options));
  }

  setInputFiles(selector, files, options) {
    return wrapAsync(() => this._native.setInputFiles(selector, normalizeInputFiles(files), options));
  }

  frames() {
    return wrapAsync(() => this._native.frames());
  }

  frame(target) {
    return new Frame(wrapSync(() => this._native.frame(normalizeFrameTarget(target))));
  }

  async newTab(options) {
    const t = await wrapAsync(() => this._native.newTab(options));
    return new Tab(t);
  }

  tabs() {
    return wrapSync(() => this._native.tabs());
  }

  tab(tabId) {
    return new Tab(wrapSync(() => this._native.tab(tabId)));
  }

  activeTab() {
    return new Tab(wrapSync(() => this._native.activeTab()));
  }

  switchTab(tabId) {
    return wrapSync(() => this._native.switchTab(tabId));
  }

  closeTab(tabId) {
    return wrapAsync(() => this._native.closeTab(tabId));
  }

  cookies(url) {
    return wrapAsync(() => this._native.cookies(url));
  }

  setCookie(cookie) {
    return wrapAsync(() => this._native.setCookie(cookie));
  }

  deleteCookies(filter) {
    return wrapAsync(() => this._native.deleteCookies(filter));
  }

  exportState() {
    return wrapAsync(() => this._native.exportState());
  }

  importState(stateJson) {
    return wrapAsync(() => this._native.importState(stateJson));
  }

  saveState() {
    return wrapAsync(() => this._native.saveState());
  }

  setNetworkRules(rules) {
    return wrapSync(() => this._native.setNetworkRules(rules));
  }

  clearNetworkRules() {
    return wrapSync(() => this._native.clearNetworkRules());
  }

  networkRules() {
    return wrapSync(() => this._native.networkRules());
  }

  capturedResponses(options) {
    return wrapSync(() => this._native.capturedResponses(options));
  }

  clearCapturedResponses() {
    return wrapSync(() => this._native.clearCapturedResponses());
  }

  waitForResponse(options) {
    return wrapAsync(() => this._native.waitForResponse(options));
  }

  withCapture(pattern, fn, options) {
    return withCapture(this, pattern, fn, options);
  }

  capturedWsFrames(options) {
    return wrapSync(() => this._native.capturedWsFrames(options));
  }

  clearCapturedWsFrames() {
    return wrapSync(() => this._native.clearCapturedWsFrames());
  }

  waitForWsFrame(options) {
    return wrapAsync(() => this._native.waitForWsFrame(options));
  }

  withWsCapture(pattern, fn, options) {
    return withWsCapture(this, pattern, fn, options);
  }

  downloads(options) {
    return wrapSync(() => this._native.downloads(options));
  }

  clearDownloads() {
    return wrapSync(() => this._native.clearDownloads());
  }

  waitForDownload(options) {
    return wrapAsync(() => this._native.waitForDownload(options));
  }

  request(url, options) {
    return wrapAsync(() => this._native.request(url, options));
  }

  bandwidthStats() {
    return wrapSync(() => this._native.bandwidthStats());
  }

  resetBandwidthStats() {
    return wrapSync(() => this._native.resetBandwidthStats());
  }

  cacheStats() {
    return wrapSync(() => this._native.cacheStats());
  }

  clearCache() {
    return wrapSync(() => this._native.clearCache());
  }

  close(saveState) {
    return wrapAsync(() => this._native.close(saveState));
  }
}

if (typeof Symbol !== 'undefined' && Symbol.asyncDispose) {
  Browser.prototype[Symbol.asyncDispose] = async function asyncDisposeBrowser() {
    await this.close();
  };
  Tab.prototype[Symbol.asyncDispose] = async function asyncDisposeTab() {
    await this.close();
  };
}

module.exports = {
  Browser,
  Tab,
  Page,
  Frame,
  Locator,
  ElementHandle,
  Profile,
  Verdict,
  ChromiaError,
  PRESETS,
  VERSION,
  evalJson,
  withCapture,
  withWsCapture,
  buildEvalJsonScript,
  normalizeUrlPattern,
  normalizeInputFiles,
  normalizeFrameTarget,
  toChromiaError,
  loadNativeBinding,
  resolvePlatformTarget,
};
