import cjs from './index.cjs';

export const {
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
} = cjs;

export default cjs;
