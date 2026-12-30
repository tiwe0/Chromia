'use strict';

const fs = require('node:fs');
const path = require('node:path');

const PLATFORM_TARGETS = Object.freeze({
  'darwin:arm64': Object.freeze({
    triple: 'darwin-arm64',
    pkgName: 'chromia-browser-darwin-arm64',
    filename: 'chromia-browser.darwin-arm64.node',
    prebuilt: true,
  }),
  'darwin:x64': Object.freeze({
    triple: 'darwin-x64',
    pkgName: 'chromia-browser-darwin-x64',
    filename: 'chromia-browser.darwin-x64.node',
    prebuilt: true,
  }),
  'win32:x64': Object.freeze({
    triple: 'win32-x64-msvc',
    pkgName: 'chromia-browser-win32-x64-msvc',
    filename: 'chromia-browser.win32-x64-msvc.node',
    prebuilt: true,
  }),
  'linux:x64': Object.freeze({
    triple: 'linux-x64-gnu',
    pkgName: 'chromia-browser-linux-x64-gnu',
    filename: 'chromia-browser.linux-x64-gnu.node',
    prebuilt: false,
  }),
});

/**
 * Resolve platform target metadata for `(platform, arch)`.
 * Returns `null` when the host platform/architecture is unsupported.
 */
function resolvePlatformTarget(platform = process.platform, arch = process.arch) {
  return PLATFORM_TARGETS[`${platform}:${arch}`] || null;
}

/**
 * Load the native `chromia_node` `.node` addon using deterministic precedence:
 * 1. Explicit `CHROMIA_NODE_NATIVE_PATH` environment variable override.
 * 2. Local `./chromia-browser.<triple>.node` binary in the package directory.
 * 3. Platform optional-dependency package (`chromia-browser-<triple>`).
 */
function loadNativeBinding(opts = {}) {
  const platform = opts.platform ?? process.platform;
  const arch = opts.arch ?? process.arch;
  const env = opts.env ?? process.env;
  const baseDir = opts.baseDir ?? __dirname;
  const existsSync = opts.existsSync ?? fs.existsSync;
  const loader = opts.requireFn ?? require;

  const overridePath = env && typeof env.CHROMIA_NODE_NATIVE_PATH === 'string'
    ? env.CHROMIA_NODE_NATIVE_PATH.trim()
    : '';
  if (overridePath) {
    const resolved = path.resolve(overridePath);
    if (!existsSync(resolved)) {
      throw new Error(
        `CHROMIA_NODE_NATIVE_PATH points to a missing file: ${resolved}`,
      );
    }
    return loader(resolved);
  }

  const target = resolvePlatformTarget(platform, arch);
  if (!target) {
    throw new Error(
      `Unsupported platform for chromia-browser: ${platform}/${arch}. ` +
      'Prebuilt binaries are published for darwin/arm64, darwin/x64, and win32/x64. ' +
      'Set CHROMIA_NODE_NATIVE_PATH to a locally built .node addon to override.',
    );
  }

  const localPath = path.join(baseDir, target.filename);
  const errors = [];

  if (existsSync(localPath)) {
    try {
      return loader(localPath);
    } catch (err) {
      errors.push(`local binary (${localPath}): ${err && err.message ? err.message : String(err)}`);
    }
  }

  try {
    return loader(target.pkgName);
  } catch (err) {
    errors.push(`package ${target.pkgName}: ${err && err.message ? err.message : String(err)}`);
  }

  const linuxHint = platform === 'linux'
    ? ' Prebuilt Linux .node binaries are not published on npm yet because linking V8 into a Linux ELF cdylib requires building V8 from source (V8_FROM_SOURCE=1). Build crates/chromia_node locally with V8_FROM_SOURCE=1 or point CHROMIA_NODE_NATIVE_PATH at the built .node binary.'
    : ` Ensure optionalDependencies were not disabled (e.g. avoid --omit=optional) or install ${target.pkgName}.`;

  const loadErr = new Error(
    `Failed to load native binding for chromia-browser (${platform}/${arch}).${linuxHint} Attempts: ${errors.join('; ')}`,
  );
  loadErr.code = 'ERR_CHROMIA_NATIVE_LOAD';
  throw loadErr;
}

let cachedBinding = null;

function getNativeBinding() {
  if (!cachedBinding) {
    cachedBinding = loadNativeBinding();
  }
  return cachedBinding;
}

module.exports = {
  PLATFORM_TARGETS,
  resolvePlatformTarget,
  loadNativeBinding,
  getNativeBinding,
};
