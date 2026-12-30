'use strict';

let captureSeq = 0;

const CODED_ERR_RE = /^\[(ERR_CHROMIA_[A-Z0-9_]+)\]\s*(.*)$/s;

/**
 * Typed Chromia runtime error carrying a machine-readable `code`.
 */
class ChromiaError extends Error {
  constructor(code, message, cause) {
    super(message);
    this.name = 'ChromiaError';
    this.code = code || 'ERR_CHROMIA_ENGINE';
    if (cause !== undefined) {
      this.cause = cause;
    }
  }
}

function toChromiaError(err) {
  if (err instanceof ChromiaError) {
    return err;
  }
  if (err && typeof err.code === 'string' && err.code.startsWith('ERR_CHROMIA_')) {
    return new ChromiaError(err.code, err.message || String(err), err);
  }
  const rawMsg = err && typeof err.message === 'string' ? err.message : String(err);
  const match = CODED_ERR_RE.exec(rawMsg);
  if (match) {
    return new ChromiaError(match[1], match[2], err);
  }
  return new ChromiaError('ERR_CHROMIA_ENGINE', rawMsg, err);
}

/**
 * Wrap a JavaScript expression in a zero-globalThis-leakage IIFE that returns
 * a JSON-serialized string (`undefined` normalized to `null`).
 */
function buildEvalJsonScript(js, options = {}) {
  if (typeof js !== 'string' || js.trim().length === 0) {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'js expression must be a non-empty string');
  }
  const awaitPromise = Boolean(options && options.awaitPromise);
  if (awaitPromise) {
    return `(async () => { const v = await (${js}); return JSON.stringify(v === undefined ? null : v); })()`;
  }
  return `(() => { const v = (${js}); return JSON.stringify(v === undefined ? null : v); })()`;
}

/**
 * Evaluate a JavaScript expression on a `Browser`, `Tab`, or `Page` and parse
 * the JSON result without polluting `globalThis`.
 */
async function evalJson(target, js, options = {}) {
  if (!target || typeof target.evaluate !== 'function') {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      'evalJson target must expose an async evaluate(js, options) method',
    );
  }
  const script = buildEvalJsonScript(js, options);
  const evalOpts = {
    awaitPromise: Boolean(options && options.awaitPromise),
  };
  if (options && options.timeoutMs !== undefined) {
    evalOpts.timeoutMs = options.timeoutMs;
  }
  const raw = await target.evaluate(script, evalOpts);
  if (raw === '' || raw === 'undefined') {
    return null;
  }
  try {
    return JSON.parse(raw);
  } catch (cause) {
    throw new ChromiaError(
      'ERR_CHROMIA_ENGINE',
      `evalJson failed to parse JSON output: ${cause.message}`,
      cause,
    );
  }
}

/**
 * Normalize a string or tagged `UrlPattern` object into the engine schema.
 */
function normalizeUrlPattern(pattern) {
  if (typeof pattern === 'string') {
    if (pattern.length === 0) {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'url pattern string cannot be empty');
    }
    return { substring: pattern };
  }
  if (pattern && typeof pattern === 'object' && !Array.isArray(pattern)) {
    const hasKey =
      typeof pattern.substring === 'string' ||
      typeof pattern.glob === 'string' ||
      typeof pattern.regex === 'string';
    if (hasKey) {
      return pattern;
    }
  }
  throw new ChromiaError(
    'ERR_CHROMIA_INVALID_CONFIG',
    'url pattern must be a non-empty string or an object with { substring }, { glob }, or { regex }',
  );
}

/**
 * Temporarily register a `CaptureRule` on `browser`, execute `fn()`, drain all
 * exchanges matched by that rule, and ALWAYS restore the previous network rules
 * in a `finally` block (non-destructive even when `fn()` throws).
 */
async function withCapture(browser, pattern, fn, options = {}) {
  if (!browser || typeof browser.networkRules !== 'function' || typeof browser.setNetworkRules !== 'function') {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'withCapture requires a Browser instance');
  }
  if (typeof fn !== 'function') {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'withCapture callback fn must be a function');
  }

  const urlPattern = normalizeUrlPattern(pattern);
  captureSeq += 1;
  const ruleId =
    options && typeof options.ruleId === 'string' && options.ruleId.trim().length > 0
      ? options.ruleId.trim()
      : `__with_capture_${Date.now()}_${captureSeq}`;

  const prevRules = browser.networkRules();
  const prevCaptureRules = Array.isArray(prevRules && prevRules.capture_rules)
    ? prevRules.capture_rules
    : [];
  const prevPolicy = prevRules && prevRules.policy && typeof prevRules.policy === 'object'
    ? prevRules.policy
    : {};

  const tempRule = {
    id: ruleId,
    url_pattern: urlPattern,
    methods: Array.isArray(options.methods) ? options.methods : [],
    content_types: Array.isArray(options.contentTypes) ? options.contentTypes : [],
    max_body_bytes:
      typeof options.maxBodyBytes === 'number' ? options.maxBodyBytes : 2 * 1024 * 1024,
    capture_request_headers: Boolean(options.captureRequestHeaders),
    capture_request_body: Boolean(options.captureRequestBody),
  };

  const mergedRules = {
    capture_rules: [...prevCaptureRules.filter((r) => r && r.id !== ruleId), tempRule],
    policy: prevPolicy,
  };

  browser.setNetworkRules(mergedRules);

  let result;
  let responses = [];
  let fnFailed = false;
  try {
    result = await fn();
    responses = browser.capturedResponses({ ruleId, drain: true });
  } catch (err) {
    fnFailed = true;
    throw err;
  } finally {
    try {
      if (typeof browser.isClosed !== 'function' || !browser.isClosed()) {
        browser.setNetworkRules(prevRules);
      }
    } catch (restoreErr) {
      if (!fnFailed) {
        throw restoreErr;
      }
    }
  }

  return { result, responses };
}

module.exports = {
  ChromiaError,
  toChromiaError,
  buildEvalJsonScript,
  evalJson,
  normalizeUrlPattern,
  withCapture,
};
