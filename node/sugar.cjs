'use strict';

let captureSeq = 0;

const CODED_ERR_RE = /^\[(ERR_CHROMIA_[A-Z0-9_]+)\]\s*(.*)$/s;
const MAX_UPLOAD_FILES = 16;
const MAX_UPLOAD_FILE_BYTES = 16 * 1024 * 1024;
const ALLOWED_INPUT_FILE_KEYS = new Set([
  'name',
  'mimeType',
  'mime_type',
  'content',
  'contentBase64',
  'content_base64',
]);
const ALLOWED_FRAME_TARGET_KEYS = new Set([
  'frameId',
  'frame_id',
  'name',
  'selector',
  'selectorChain',
  'selector_chain',
  'urlSubstring',
  'url_substring',
  'index',
]);
const VALID_WS_DIRECTIONS = new Set(['both', 'inbound', 'outbound']);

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
 * Evaluate a JavaScript expression on a `Browser`, `Tab`, `Page`, or `Frame`
 * and return the structured JSON value without polluting `globalThis`.
 *
 * Uses Chromia's native V8 `v8::json::stringify` path (`evaluateJson`) when
 * available (immune to tampered `window.JSON.stringify`), falling back to the
 * legacy IIFE wrapper only for custom mock targets without `evaluateJson`.
 */
async function evalJson(target, js, options = {}) {
  if (typeof js !== 'string' || js.trim().length === 0) {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'js expression must be a non-empty string');
  }
  const hasNativeEvalJson =
    target &&
    typeof target.evaluateJson === 'function' &&
    (!target._native || typeof target._native.evaluateJson === 'function');
  if (hasNativeEvalJson) {
    try {
      return await target.evaluateJson(js, options);
    } catch (err) {
      throw toChromiaError(err);
    }
  }
  if (!target || typeof target.evaluate !== 'function') {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      'evalJson target must expose an async evaluateJson(js, options) or evaluate(js, options) method',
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
  const prevWsCaptureRules = Array.isArray(prevRules && prevRules.ws_capture_rules)
    ? prevRules.ws_capture_rules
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
    ws_capture_rules: prevWsCaptureRules,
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

/**
 * Temporarily register a `WsCaptureRule` on `browser`, execute `fn()`, drain
 * all WebSocket frames matched by that rule, and ALWAYS restore the previous
 * network rules in a `finally` block (non-destructive even when `fn()` throws).
 */
async function withWsCapture(browser, pattern, fn, options = {}) {
  if (
    !browser ||
    typeof browser.networkRules !== 'function' ||
    typeof browser.setNetworkRules !== 'function' ||
    typeof browser.capturedWsFrames !== 'function'
  ) {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'withWsCapture requires a Browser instance');
  }
  if (typeof fn !== 'function') {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'withWsCapture callback fn must be a function');
  }

  const urlPattern = normalizeUrlPattern(pattern);
  const rawDir = options && options.direction !== undefined ? String(options.direction).trim().toLowerCase() : 'both';
  if (!VALID_WS_DIRECTIONS.has(rawDir)) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      `invalid WebSocket direction ${JSON.stringify(options.direction)}: expected 'both', 'inbound', or 'outbound'`,
    );
  }
  const payloadPattern =
    options && options.payloadPattern !== undefined && options.payloadPattern !== null
      ? normalizeUrlPattern(options.payloadPattern)
      : undefined;
  let maxPayloadBytes = 1024 * 1024;
  if (options && options.maxPayloadBytes !== undefined) {
    if (!Number.isSafeInteger(options.maxPayloadBytes) || options.maxPayloadBytes <= 0) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        'withWsCapture maxPayloadBytes must be a positive safe integer',
      );
    }
    maxPayloadBytes = options.maxPayloadBytes;
  }

  captureSeq += 1;
  const ruleId =
    options && typeof options.ruleId === 'string' && options.ruleId.trim().length > 0
      ? options.ruleId.trim()
      : `__with_ws_capture_${Date.now()}_${captureSeq}`;

  const prevRules = browser.networkRules();
  const prevCaptureRules = Array.isArray(prevRules && prevRules.capture_rules)
    ? prevRules.capture_rules
    : [];
  const prevWsCaptureRules = Array.isArray(prevRules && prevRules.ws_capture_rules)
    ? prevRules.ws_capture_rules
    : [];
  const prevPolicy = prevRules && prevRules.policy && typeof prevRules.policy === 'object'
    ? prevRules.policy
    : {};

  const tempRule = {
    id: ruleId,
    url_pattern: urlPattern,
    direction: rawDir,
    ...(payloadPattern !== undefined ? { payload_pattern: payloadPattern } : {}),
    max_payload_bytes: maxPayloadBytes,
    include_binary: Boolean(options && options.includeBinary),
  };

  const mergedRules = {
    capture_rules: prevCaptureRules,
    ws_capture_rules: [...prevWsCaptureRules.filter((r) => r && r.id !== ruleId), tempRule],
    policy: prevPolicy,
  };

  browser.setNetworkRules(mergedRules);

  let result;
  let frames = [];
  let fnFailed = false;
  try {
    result = await fn();
    frames = browser.capturedWsFrames({ ruleId, drain: true });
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

  return { result, frames };
}

function isPlainObject(val) {
  if (!val || typeof val !== 'object' || Array.isArray(val)) {
    return false;
  }
  if (Buffer.isBuffer(val) || ArrayBuffer.isView(val)) {
    return false;
  }
  const proto = Object.getPrototypeOf(val);
  return proto === Object.prototype || proto === null;
}

function readOptionalAlias(obj, camel, snake, label) {
  const hasCamel = obj[camel] !== undefined && obj[camel] !== null;
  const hasSnake = obj[snake] !== undefined && obj[snake] !== null;
  if (hasCamel && hasSnake) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      `${label} cannot specify both '${camel}' and '${snake}'`,
    );
  }
  return hasCamel ? obj[camel] : hasSnake ? obj[snake] : undefined;
}

function normalizeSingleInputFile(entry) {
  if (typeof entry === 'string') {
    if (entry.trim().length === 0) {
      throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', 'file path must not be empty');
    }
    return entry;
  }
  if (!isPlainObject(entry)) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      "each file entry must be a path string or an object with 'name' and 'content' or 'contentBase64'",
    );
  }

  for (const key of Object.keys(entry)) {
    if (!ALLOWED_INPUT_FILE_KEYS.has(key)) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        `unknown key ${JSON.stringify(key)} in file object; expected 'name', optional 'mimeType', and either 'content' or 'contentBase64' (pass a string directly for a local file path)`,
      );
    }
  }

  if (typeof entry.name !== 'string' || entry.name.trim().length === 0) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      "file object 'name' must be a non-empty string",
    );
  }

  const mimeType = readOptionalAlias(entry, 'mimeType', 'mime_type', 'file object');
  if (mimeType !== undefined && typeof mimeType !== 'string') {
    throw new ChromiaError('ERR_CHROMIA_INVALID_CONFIG', "file object 'mimeType' must be a string");
  }

  const hasContent = entry.content !== undefined && entry.content !== null;
  const rawB64 = readOptionalAlias(entry, 'contentBase64', 'content_base64', 'file object');
  const hasB64 = rawB64 !== undefined;

  if (hasContent && hasB64) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      "file object cannot specify both 'content' and 'contentBase64'",
    );
  }
  if (!hasContent && !hasB64) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      "file object must specify either 'content' (Buffer/Uint8Array/string) or 'contentBase64' (string)",
    );
  }

  let contentBase64;
  if (hasContent) {
    let buf;
    if (Buffer.isBuffer(entry.content)) {
      buf = entry.content;
    } else if (entry.content instanceof Uint8Array) {
      buf = Buffer.from(entry.content.buffer, entry.content.byteOffset, entry.content.byteLength);
    } else if (typeof entry.content === 'string') {
      buf = Buffer.from(entry.content, 'utf8');
    } else {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        "file object 'content' must be a Buffer, Uint8Array, or string",
      );
    }
    if (buf.byteLength > MAX_UPLOAD_FILE_BYTES) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        `file '${entry.name}' exceeds maximum size of ${MAX_UPLOAD_FILE_BYTES} bytes`,
      );
    }
    contentBase64 = buf.toString('base64');
  } else {
    if (typeof rawB64 !== 'string') {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        "file object 'contentBase64' must be a string",
      );
    }
    contentBase64 = rawB64;
  }

  const out = { name: entry.name, contentBase64 };
  if (mimeType !== undefined) {
    out.mimeType = mimeType;
  }
  return out;
}

/**
 * Validate and normalize `setInputFiles(selector, files, options)` payloads.
 *
 * Accepts a single entry or an array (empty array clears `<input type="file">`)
 * where each entry is either:
 * - a local file path string (resolved client-side in Rust `spawn_blocking`), or
 * - `{ name, mimeType?, content?: Buffer | Uint8Array | string, contentBase64?: string }`.
 */
function normalizeInputFiles(files) {
  if (files === undefined || files === null) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      'files must be a file path string, a file object, or an array of paths/objects',
    );
  }
  const list = Array.isArray(files) ? files : [files];
  if (list.length > MAX_UPLOAD_FILES) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      `too many files: ${list.length} exceeds maximum of ${MAX_UPLOAD_FILES}`,
    );
  }
  return list.map(normalizeSingleInputFile);
}

/**
 * Validate and normalize a `FrameTarget` argument accepting either a CSS
 * selector string shorthand or a structured `{ frameId, name, selector,
 * selectorChain, urlSubstring, index }` object.
 */
function normalizeFrameTarget(target) {
  if (typeof target === 'string') {
    const trimmed = target.trim();
    if (trimmed.length === 0) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        'frame.selector must be a non-empty string',
      );
    }
    return { selector: trimmed };
  }
  if (!isPlainObject(target)) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      'frame target must be a CSS selector string or a FrameTarget object',
    );
  }
  for (const key of Object.keys(target)) {
    if (!ALLOWED_FRAME_TARGET_KEYS.has(key)) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        `unknown key ${JSON.stringify(key)} in frame target; expected frameId, name, selector, selectorChain, urlSubstring, or index`,
      );
    }
  }

  const out = {};
  const frameId = readOptionalAlias(target, 'frameId', 'frame_id', 'frame target');
  const urlSubstring = readOptionalAlias(target, 'urlSubstring', 'url_substring', 'frame target');
  const selectorChain = readOptionalAlias(target, 'selectorChain', 'selector_chain', 'frame target');

  const stringFields = [
    ['frameId', frameId],
    ['name', target.name],
    ['selector', target.selector],
    ['urlSubstring', urlSubstring],
  ];
  for (const [field, raw] of stringFields) {
    if (raw === undefined || raw === null) {
      continue;
    }
    if (typeof raw !== 'string' || raw.trim().length === 0) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        `frame.${field} must be a non-empty string`,
      );
    }
    out[field] = raw.trim();
  }

  if (selectorChain !== undefined) {
    if (!Array.isArray(selectorChain)) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        'frame.selectorChain must be an array of CSS selector strings',
      );
    }
    const cleanChain = [];
    for (const seg of selectorChain) {
      if (typeof seg !== 'string' || seg.trim().length === 0) {
        throw new ChromiaError(
          'ERR_CHROMIA_INVALID_CONFIG',
          'frame.selectorChain entries must be non-empty strings',
        );
      }
      cleanChain.push(seg.trim());
    }
    if (cleanChain.length > 0) {
      out.selectorChain = cleanChain;
    }
  }

  if (target.index !== undefined && target.index !== null) {
    if (!Number.isSafeInteger(target.index) || target.index < 0) {
      throw new ChromiaError(
        'ERR_CHROMIA_INVALID_CONFIG',
        'frame.index must be a non-negative integer',
      );
    }
    out.index = target.index;
  }

  if (Object.keys(out).length === 0) {
    throw new ChromiaError(
      'ERR_CHROMIA_INVALID_CONFIG',
      'frame target requires at least one of frameId, name, selector, selectorChain, urlSubstring, or index',
    );
  }
  return out;
}

module.exports = {
  ChromiaError,
  toChromiaError,
  buildEvalJsonScript,
  evalJson,
  normalizeUrlPattern,
  withCapture,
  withWsCapture,
  normalizeInputFiles,
  normalizeFrameTarget,
};
