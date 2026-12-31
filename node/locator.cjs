'use strict';

const { ChromiaError, toChromiaError, normalizeFrameTarget } = require('./sugar.cjs');

const INT32_MIN = -2147483648;
const INT32_MAX = 2147483647;
const ALLOWED_LOCATOR_OPTION_KEYS = new Set([
  'nth',
  'hasText',
  'has_text',
  'visibleOnly',
  'visible_only',
  'strict',
  'frame',
]);
const ALLOWED_FILTER_KEYS = new Set([
  'hasText',
  'has_text',
  'visibleOnly',
  'visible_only',
]);

function isPlainObject(val) {
  if (!val || typeof val !== 'object' || Array.isArray(val)) {
    return false;
  }
  const proto = Object.getPrototypeOf(val);
  return proto === Object.prototype || proto === null;
}

function readOptionalAlias(obj, camel, snake, label) {
  const hasCamel = obj[camel] !== undefined;
  const hasSnake = obj[snake] !== undefined;
  if (hasCamel && hasSnake) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      `${label} cannot specify both '${camel}' and '${snake}'`,
    );
  }
  return hasCamel ? obj[camel] : hasSnake ? obj[snake] : undefined;
}

async function wrapAsync(fn) {
  try {
    return await fn();
  } catch (err) {
    throw toChromiaError(err);
  }
}

function validateSelector(selector, label) {
  if (typeof selector !== 'string' || selector.trim().length === 0) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      `${label} must be a non-empty CSS selector string`,
    );
  }
  return selector.trim();
}

function validateNth(index) {
  if (!Number.isSafeInteger(index) || index < INT32_MIN || index > INT32_MAX) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      'locator nth index must be a 32-bit signed integer',
    );
  }
  return index;
}

function cloneStep(step) {
  const out = { selector: step.selector };
  if (step.nth !== undefined) {
    out.nth = step.nth;
  }
  if (step.has_text !== undefined) {
    out.has_text = step.has_text;
  }
  if (step.visible_only) {
    out.visible_only = true;
  }
  return out;
}

function cloneQuery(query) {
  const out = {
    steps: query.steps.map(cloneStep),
    strict: Boolean(query.strict),
  };
  if (query.frame !== undefined) {
    out.frame = structuredClone(query.frame);
  }
  return out;
}

function applyStepFilters(step, options, label) {
  const hasText = readOptionalAlias(options, 'hasText', 'has_text', label);
  if (hasText !== undefined) {
    if (hasText === null) {
      delete step.has_text;
    } else if (typeof hasText === 'string') {
      step.has_text = hasText;
    } else {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', `${label}.hasText must be a string or null`);
    }
  }
  const visibleOnly = readOptionalAlias(options, 'visibleOnly', 'visible_only', label);
  if (visibleOnly !== undefined) {
    if (typeof visibleOnly !== 'boolean') {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', `${label}.visibleOnly must be a boolean`);
    }
    if (visibleOnly) {
      step.visible_only = true;
    } else {
      delete step.visible_only;
    }
  }
}

function buildStep(selector, options, label) {
  const step = { selector: validateSelector(selector, `${label} selector`) };
  if (options === undefined || options === null) {
    return step;
  }
  if (!isPlainObject(options)) {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', `${label} options must be an object`);
  }
  for (const key of Object.keys(options)) {
    if (!ALLOWED_LOCATOR_OPTION_KEYS.has(key)) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        `unknown key ${JSON.stringify(key)} in ${label} options; expected nth, hasText, visibleOnly, strict, or frame`,
      );
    }
  }
  if (options.nth !== undefined && options.nth !== null) {
    step.nth = validateNth(options.nth);
  }
  applyStepFilters(step, options, label);
  return step;
}

function cloneRawHandle(raw) {
  const out = {
    id: raw.id,
    node_id: raw.node_id !== undefined ? raw.node_id : raw.nodeId,
    doc_epoch: raw.doc_epoch !== undefined ? raw.doc_epoch : raw.docEpoch,
  };
  if (raw.frame !== undefined && raw.frame !== null) {
    out.frame = structuredClone(raw.frame);
  }
  return out;
}

function toCamelFrameTarget(raw) {
  if (!raw || typeof raw !== 'object') {
    return null;
  }
  const out = {};
  const frameId = raw.frameId !== undefined ? raw.frameId : raw.frame_id;
  if (typeof frameId === 'string' && frameId.length > 0) {
    out.frameId = frameId;
  }
  if (typeof raw.name === 'string' && raw.name.length > 0) {
    out.name = raw.name;
  }
  if (typeof raw.selector === 'string' && raw.selector.length > 0) {
    out.selector = raw.selector;
  }
  const chain = raw.selectorChain !== undefined ? raw.selectorChain : raw.selector_chain;
  if (Array.isArray(chain) && chain.length > 0) {
    out.selectorChain = [...chain];
  }
  const urlSubstring = raw.urlSubstring !== undefined ? raw.urlSubstring : raw.url_substring;
  if (typeof urlSubstring === 'string' && urlSubstring.length > 0) {
    out.urlSubstring = urlSubstring;
  }
  if (typeof raw.index === 'number') {
    out.index = raw.index;
  }
  return Object.keys(out).length > 0 ? out : null;
}

/**
 * Short-lived ABA-proof and navigation-proof handle to a live DOM element.
 */
class ElementHandle {
  constructor(target, rawHandle) {
    if (!target || !target._native) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        'ElementHandle requires a valid Browser, Tab, Page, or Frame target',
      );
    }
    if (!isPlainObject(rawHandle)) {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'ElementHandle payload must be an object');
    }
    this._target = target;
    this._raw = cloneRawHandle(rawHandle);
  }

  get id() {
    return this._raw.id;
  }

  get nodeId() {
    return this._raw.node_id;
  }

  get docEpoch() {
    return this._raw.doc_epoch;
  }

  get frame() {
    return this._raw.frame ? toCamelFrameTarget(this._raw.frame) : null;
  }

  isValid() {
    return wrapAsync(() => this._target._native.handleIsValid(this._raw));
  }

  inspect() {
    return wrapAsync(() => this._target._native.handleInspect(this._raw));
  }

  async text() {
    const info = await this.inspect();
    return info.text;
  }

  async getAttribute(name) {
    if (typeof name !== 'string' || name.trim().length === 0) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        'attribute name must be a non-empty string',
      );
    }
    const attr = name.trim();
    const info = await this.inspect();
    const attrs = info && info.attributes ? info.attributes : {};
    if (Object.prototype.hasOwnProperty.call(attrs, attr)) {
      return attrs[attr];
    }
    const lower = attr.toLowerCase();
    if (Object.prototype.hasOwnProperty.call(attrs, lower)) {
      return attrs[lower];
    }
    return null;
  }

  async boundingBox() {
    const info = await this.inspect();
    return info.bounding_box ?? null;
  }

  async isVisible() {
    const info = await this.inspect();
    return Boolean(info.visible);
  }

  scrollIntoView() {
    return wrapAsync(() => this._target._native.handleScrollIntoView(this._raw));
  }

  click(options) {
    return wrapAsync(() => this._target._native.handleClick(this._raw, options));
  }

  hover(options) {
    return wrapAsync(() => this._target._native.handleHover(this._raw, options));
  }

  toJSON() {
    return cloneRawHandle(this._raw);
  }
}

/**
 * Stateless, immutable Playwright-style element locator backed natively by
 * Chromia's Rust/V8 DOM resolver and Σ-Λ driver.
 */
class Locator {
  constructor(target, query) {
    this._target = target;
    this._query = cloneQuery(query);
  }

  locator(subSelector, options) {
    const step = buildStep(subSelector, options, 'locator');
    const next = cloneQuery(this._query);
    next.steps.push(step);
    if (options && options.strict !== undefined) {
      if (typeof options.strict !== 'boolean') {
        throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'locator.strict must be a boolean');
      }
      next.strict = options.strict;
    }
    if (options && options.frame !== undefined && options.frame !== null) {
      next.frame = normalizeFrameTarget(options.frame);
    }
    return new Locator(this._target, next);
  }

  nth(index) {
    const idx = validateNth(index);
    const next = cloneQuery(this._query);
    next.steps[next.steps.length - 1].nth = idx;
    return new Locator(this._target, next);
  }

  first() {
    return this.nth(0);
  }

  last() {
    return this.nth(-1);
  }

  filter(options) {
    if (!isPlainObject(options)) {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'locator.filter options must be an object');
    }
    for (const key of Object.keys(options)) {
      if (!ALLOWED_FILTER_KEYS.has(key)) {
        throw new ChromiaError(
          'ERR_CHROMIA_INVALID_CONFIG',
          `unknown key ${JSON.stringify(key)} in locator.filter options; expected hasText or visibleOnly`,
        );
      }
    }
    const next = cloneQuery(this._query);
    applyStepFilters(next.steps[next.steps.length - 1], options, 'locator.filter');
    return new Locator(this._target, next);
  }

  strict(enabled = true) {
    if (typeof enabled !== 'boolean') {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'locator.strict(enabled) expects a boolean');
    }
    const next = cloneQuery(this._query);
    next.strict = enabled;
    return new Locator(this._target, next);
  }

  toQuery() {
    return cloneQuery(this._query);
  }

  toJSON() {
    return cloneQuery(this._query);
  }

  count() {
    return wrapAsync(() => this._target._native.locatorCount(this._query));
  }

  inspect() {
    return wrapAsync(() => this._target._native.locatorInspect(this._query));
  }

  text() {
    return wrapAsync(() => this._target._native.locatorText(this._query));
  }

  getAttribute(name) {
    if (typeof name !== 'string' || name.trim().length === 0) {
      return Promise.reject(
        new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'attribute name must be a non-empty string'),
      );
    }
    return wrapAsync(() => this._target._native.locatorGetAttribute(this._query, name));
  }

  boundingBox() {
    return wrapAsync(() => this._target._native.locatorBoundingBox(this._query));
  }

  isVisible() {
    return wrapAsync(() => this._target._native.locatorIsVisible(this._query));
  }

  scrollIntoView() {
    return wrapAsync(() => this._target._native.locatorScrollIntoView(this._query));
  }

  async elementHandle() {
    const raw = await wrapAsync(() => this._target._native.locatorResolveHandle(this._query));
    return new ElementHandle(this._target, raw);
  }

  click(options) {
    return wrapAsync(() => this._target._native.locatorClick(this._query, options));
  }

  hover(options) {
    return wrapAsync(() => this._target._native.locatorHover(this._query, options));
  }

  typeText(text, options) {
    return wrapAsync(() => this._target._native.locatorType(this._query, text, options));
  }

  press(key, options) {
    return wrapAsync(() => this._target._native.locatorPress(this._query, key, options));
  }

  selectOption(options) {
    return wrapAsync(() => this._target._native.locatorSelectOption(this._query, options));
  }

  waitFor(options) {
    return wrapAsync(() => this._target._native.locatorWaitFor(this._query, options));
  }
}

/**
 * Construct a root `Locator` bound to a `Browser`, `Tab`, `Page`, or `Frame`.
 */
function createLocator(target, selector, options) {
  const step = buildStep(selector, options, 'locator');
  let strict = false;
  let frame;
  if (options && options.strict !== undefined) {
    if (typeof options.strict !== 'boolean') {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'locator.strict must be a boolean');
    }
    strict = options.strict;
  }
  if (options && options.frame !== undefined && options.frame !== null) {
    frame = normalizeFrameTarget(options.frame);
  }
  const query = { steps: [step], strict };
  if (frame !== undefined) {
    query.frame = frame;
  }
  return new Locator(target, query);
}

module.exports = {
  Locator,
  ElementHandle,
  createLocator,
};
