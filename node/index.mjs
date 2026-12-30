import cjs from './index.cjs';

export const {
  Browser,
  Tab,
  Page,
  Profile,
  Verdict,
  ChromiaError,
  PRESETS,
  VERSION,
  evalJson,
  withCapture,
  buildEvalJsonScript,
  normalizeUrlPattern,
  toChromiaError,
  loadNativeBinding,
  resolvePlatformTarget,
} = cjs;

export default cjs;
