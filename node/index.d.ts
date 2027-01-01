import type { ExtractResult, ExtractSpec, Locator, LocatorOptions } from './locator';
export * from './locator';

export type ChromiaErrorCode =
  | 'ERR_CHROMIA_NAVIGATION_TIMEOUT'
  | 'ERR_CHROMIA_EVALUATE_TIMEOUT'
  | 'ERR_CHROMIA_WAIT_TIMEOUT'
  | 'ERR_CHROMIA_ELEMENT_NOT_FOUND'
  | 'ERR_CHROMIA_STRICT_MODE_VIOLATION'
  | 'ERR_CHROMIA_STALE_ELEMENT'
  | 'ERR_CHROMIA_FRAME_NOT_FOUND'
  | 'ERR_CHROMIA_TAB_NOT_FOUND'
  | 'ERR_CHROMIA_INVALID_CONFIG'
  | 'ERR_CHROMIA_CLOSED'
  | 'ERR_CHROMIA_NO_PAGE'
  | 'ERR_CHROMIA_CANCELLED'
  | 'ERR_CHROMIA_NATIVE_LOAD'
  | 'ERR_CHROMIA_ENGINE';

export class ChromiaError extends Error {
  readonly code: ChromiaErrorCode;
  readonly cause?: unknown;
  constructor(code: ChromiaErrorCode | string, message: string, cause?: unknown);
}

export type VerdictValue =
  | 'pass'
  | 'thin-shell'
  | 'render-incomplete'
  | 'edge-block'
  | 'sensor-fail'
  | 'challenge-incomplete';

export const Verdict: Readonly<{
  PASS: 'pass';
  THIN_SHELL: 'thin-shell';
  RENDER_INCOMPLETE: 'render-incomplete';
  EDGE_BLOCK: 'edge-block';
  SENSOR_FAIL: 'sensor-fail';
  CHALLENGE_INCOMPLETE: 'challenge-incomplete';
}>;

export type ResourceType =
  | 'document'
  | 'script'
  | 'stylesheet'
  | 'image'
  | 'media'
  | 'font'
  | 'fetch'
  | 'xhr'
  | 'other';

export type MouseButton = 'left' | 'middle' | 'right';
export type KeyModifier = 'control' | 'ctrl' | 'shift' | 'alt' | 'option' | 'meta' | 'cmd' | 'command';
export type ApiHeaderMode = 'fetch' | 'navigate' | 'raw';
export type WsDirection = 'inbound' | 'outbound';
export type WsDirectionFilter = 'both' | 'inbound' | 'outbound';
export type WsOpcode = 'text' | 'binary' | 'close';

export type UrlPattern =
  | { substring: string }
  | { glob: string }
  | { regex: string };

export interface CaptureRule {
  id: string;
  url_pattern: UrlPattern;
  methods?: string[];
  content_types?: string[];
  max_body_bytes?: number;
  capture_request_headers?: boolean;
  capture_request_body?: boolean;
}

export interface MockResponseRule {
  id: string;
  url_pattern: UrlPattern;
  methods?: string[];
  status?: number;
  content_type?: string;
  headers?: Record<string, string>;
  body?: string;
  body_base64?: string;
}

export interface NetworkPolicy {
  block_resource_types?: ResourceType[];
  block_url_patterns?: UrlPattern[];
  allow_url_patterns?: UrlPattern[];
  mock_responses?: MockResponseRule[];
}

export interface WsCaptureRule {
  id: string;
  url_pattern: UrlPattern;
  direction?: WsDirectionFilter;
  payload_pattern?: UrlPattern;
  max_payload_bytes?: number;
  include_binary?: boolean;
}

export interface NetworkRulesConfig {
  capture_rules?: CaptureRule[];
  ws_capture_rules?: WsCaptureRule[];
  policy?: NetworkPolicy;
}

export interface CapturedWsFrame {
  seq: number;
  rule_id: string;
  tab_id: string;
  ws_id: number;
  url: string;
  direction: WsDirection;
  opcode: WsOpcode;
  payload_text?: string;
  payload_base64?: string;
  is_binary: boolean;
  payload_truncated: boolean;
  captured_at_ms: number;
}

export interface CapturedExchange {
  seq: number;
  rule_id: string;
  tab_id?: string;
  method: string;
  url: string;
  status: number;
  response_headers: Record<string, string>;
  body_text?: string;
  body_base64?: string;
  is_binary: boolean;
  body_truncated: boolean;
  request_headers?: Record<string, string>;
  request_body?: string;
  duration_ms: number;
  captured_at_ms: number;
}

export interface ApiResponse {
  url: string;
  status: number;
  headers: Record<string, string>;
  body_text?: string;
  body_base64?: string;
  is_binary: boolean;
  content_type?: string;
  duration_ms: number;
  bytes_rx: number;
  redirects: number;
}

export interface BandwidthSnapshot {
  bytes_tx: number;
  bytes_rx: number;
  requests_total: number;
  requests_blocked: number;
  requests_mocked: number;
  cache_hits: number;
}

export interface SubresourceCacheStats {
  entries: number;
  bytes_used: number;
  max_bytes: number;
  hits: number;
  misses: number;
  evictions: number;
}

export interface TabInfo {
  tab_id: string;
  url: string | null;
  title: string | null;
  verdict: string | null;
  name: string | null;
  opener_tab_id: string | null;
  active: boolean;
  closed: boolean;
  created_at: string;
}

export interface InstanceInfo {
  instance_id: string;
  profile_id: string | null;
  proxy: string | null;
  geo: Record<string, unknown> | null;
  timezone: string;
  language: string;
  languages: string[];
  user_agent: string;
  current_url: string | null;
  verdict: string | null;
  active_tab_id: string | null;
  tab_count: number;
  bandwidth?: BandwidthSnapshot;
  created_at: string;
}

export interface Cookie {
  name: string;
  value: string;
  domain: string;
  path: string;
  expires: number | null;
  secure: boolean;
  http_only: boolean;
  same_site: string | null;
  host_only: boolean;
}

export interface CookieInput {
  name: string;
  value: string;
  domain?: string;
  url?: string;
  path?: string;
  expires?: number;
  secure?: boolean;
  httpOnly?: boolean;
  sameSite?: string;
  hostOnly?: boolean;
}

export interface DeleteCookiesFilter {
  name?: string;
  domain?: string;
  path?: string;
}

export interface ProfileFileSpec {
  profilePath: string;
}

export interface ProfileInfo {
  preset: string;
  userAgent: string;
  platform: string;
  osName: string;
  timezone: string;
  language: string;
  languages: string[];
  tlsImpersonate: string;
}

export const Profile: Readonly<{
  chrome: 'chrome';
  chrome160Macos: 'chrome_160_macos';
  chrome160Windows: 'chrome_160_windows';
  chrome160Linux: 'chrome_160_linux';
  chrome160Ru: 'chrome_160_ru';
  chrome160Cn: 'chrome_160_cn';
  chrome160De: 'chrome_160_de';
  chrome160Jp: 'chrome_160_jp';
  firefox: 'firefox';
  firefox135Macos: 'firefox_135_macos';
  firefox135Windows: 'firefox_135_windows';
  firefox135Linux: 'firefox_135_linux';
  iphone: 'iphone';
  iphone15ProSafari18: 'iphone_15_pro_safari_18';
  pixel: 'pixel';
  pixel9ProChrome160: 'pixel_9_pro_chrome_160';
  fromPreset(name: string): string;
  fromFile(profilePath: string): ProfileFileSpec;
  presets(): string[];
  info(name: string): ProfileInfo;
}>;

export interface BrowserLaunchOptions {
  profile?: string | ProfileFileSpec;
  profilePath?: string;
  proxy?: string;
  alignGeo?: boolean;
  profileId?: string;
  dataDir?: string;
  maxTabs?: number;
  blockResourceTypes?: ResourceType[];
  networkRules?: NetworkRulesConfig;
  disableSubresourceCache?: boolean;
}

export interface NavigateOptions {
  maxIterations?: number;
  timeoutMs?: number;
  waitForSelector?: string;
  waitForFunction?: string;
  waitForNetworkIdleMs?: number;
  networkIdleMaxInflight?: number;
  /** Whether `page.html` holds the page (default), or nothing. */
  includeHtml?: boolean;
  /** Whether `page.text` holds the text of the page (default), or nothing. */
  includeText?: boolean;
}

export interface EvaluateOptions {
  awaitPromise?: boolean;
  timeoutMs?: number;
}

export interface ClickOptions {
  button?: MouseButton;
  clickCount?: number;
  humanize?: boolean;
  timeoutMs?: number;
}

export interface ClickResult {
  clicked: boolean;
  selector: string;
  x: number;
  y: number;
  tag_name: string;
  trajectory_points: number;
  duration_ms: number;
  navigated: boolean;
}

export interface TypeOptions {
  clear?: boolean;
  pressEnter?: boolean;
  humanize?: boolean;
  wpm?: number;
  timeoutMs?: number;
}

export interface TypeResult {
  typed_chars: number;
  selector: string;
  value_length: number;
  duration_ms: number;
  submitted: boolean;
}

export interface ScrollOptions {
  selector?: string;
  deltaX?: number;
  deltaY?: number;
  toTop?: boolean;
  toBottom?: boolean;
  humanize?: boolean;
}

export interface ScrollResult {
  scroll_x: number;
  scroll_y: number;
  max_scroll_y: number;
  steps: number;
  duration_ms: number;
}

export interface WaitForOptions {
  selector?: string;
  function?: string;
  networkIdleMs?: number;
  networkIdleMaxInflight?: number;
  timeoutMs?: number;
}

export interface WaitForResult {
  matched: boolean;
  elapsed_ms: number;
  reason: string;
}

export interface HoverOptions {
  humanize?: boolean;
  timeoutMs?: number;
}

export interface HoverResult {
  hovered: boolean;
  selector: string;
  x: number;
  y: number;
  tag_name: string;
  trajectory_points: number;
  duration_ms: number;
}

export interface PressOptions {
  selector?: string;
  modifiers?: KeyModifier[];
  repeat?: number;
  humanize?: boolean;
  timeoutMs?: number;
}

export interface PressResult {
  key: string;
  code: string;
  modifiers: string[];
  target_tag: string;
  repeat: number;
  duration_ms: number;
  submitted: boolean;
}

export interface SelectOptionOptions {
  value?: string;
  values?: string[];
  label?: string;
  labels?: string[];
  index?: number;
  indices?: number[];
  timeoutMs?: number;
}

export interface SelectOptionResult {
  selector: string;
  selected_values: string[];
  selected_labels: string[];
  selected_indices: number[];
}

export interface NewTabOptions extends NavigateOptions {
  url?: string;
  name?: string;
  activate?: boolean;
}

export interface CapturedQueryOptions {
  ruleId?: string;
  sinceSeq?: number;
  tabId?: string;
  drain?: boolean;
  limit?: number;
}

export interface WaitForResponseOptions {
  ruleId?: string;
  urlPattern?: string | UrlPattern;
  methods?: string[];
  status?: number;
  tabId?: string;
  sinceSeq?: number;
  timeoutMs?: number;
}

export interface WithCaptureOptions {
  ruleId?: string;
  methods?: string[];
  contentTypes?: string[];
  maxBodyBytes?: number;
  captureRequestHeaders?: boolean;
  captureRequestBody?: boolean;
}

export interface WithCaptureResult<T> {
  result: T;
  responses: CapturedExchange[];
}

export interface WsCapturedQueryOptions {
  ruleId?: string;
  sinceSeq?: number;
  tabId?: string;
  wsId?: number;
  direction?: WsDirectionFilter;
  drain?: boolean;
  limit?: number;
}

export interface WaitForWsFrameOptions {
  ruleId?: string;
  urlPattern?: string | UrlPattern;
  direction?: WsDirectionFilter;
  payloadPattern?: string | UrlPattern;
  tabId?: string;
  sinceSeq?: number;
  timeoutMs?: number;
}

export interface WithWsCaptureOptions {
  ruleId?: string;
  direction?: WsDirectionFilter;
  payloadPattern?: string | UrlPattern;
  maxPayloadBytes?: number;
  includeBinary?: boolean;
}

export interface WithWsCaptureResult<T> {
  result: T;
  frames: CapturedWsFrame[];
}

export type InputFileObject =
  | { name: string; mimeType?: string; content: Buffer | Uint8Array | string; contentBase64?: never }
  | { name: string; mimeType?: string; contentBase64: string; content?: never };

export type InputFile = string | InputFileObject;

export interface SetInputFilesOptions {
  timeoutMs?: number;
}

export interface SetInputFilesResult {
  selector: string;
  file_count: number;
  file_names: string[];
  total_bytes: number;
}

export interface CapturedDownload {
  seq: number;
  tab_id: string;
  url: string;
  suggested_filename: string;
  content_type?: string;
  status: number;
  size_bytes: number;
  body_base64: string;
  truncated: boolean;
  captured_at_ms: number;
}

export interface DownloadQueryOptions {
  tabId?: string;
  sinceSeq?: number;
  filenamePattern?: string | UrlPattern;
  drain?: boolean;
  limit?: number;
}

export interface WaitForDownloadOptions {
  tabId?: string;
  sinceSeq?: number;
  filenamePattern?: string | UrlPattern;
  urlPattern?: string | UrlPattern;
  timeoutMs?: number;
}

export interface FrameRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface FrameInfo {
  frame_id: string;
  index: number;
  name: string | null;
  id_attr: string | null;
  url: string;
  src: string | null;
  same_origin: boolean;
  parent_frame_id: string | null;
  element_count: number;
  rect: FrameRect;
}

export interface FrameTarget {
  frameId?: string;
  name?: string;
  selector?: string;
  selectorChain?: string[];
  urlSubstring?: string;
  index?: number;
}

export interface ApiRequestOptions {
  method?: string;
  headers?: Record<string, string>;
  body?: string;
  bodyBase64?: string;
  headerMode?: ApiHeaderMode;
  referer?: string;
  followRedirects?: boolean;
  timeoutMs?: number;
}

export interface PlatformTarget {
  readonly triple: string;
  readonly pkgName: string;
  readonly filename: string;
  readonly prebuilt: boolean;
}

export interface EvaluateTarget {
  evaluate(js: string, options?: EvaluateOptions): Promise<string>;
  evaluateJson?<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
}

export class Frame implements EvaluateTarget {
  evaluate(js: string, options?: EvaluateOptions): Promise<string>;
  evaluateJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  evalJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  locator(selector: string, options?: LocatorOptions): Locator;
  extract<T = unknown>(spec: ExtractSpec): Promise<ExtractResult<T>>;
  queryText(selector: string): Promise<string | null>;
  queryHtml(selector: string): Promise<string | null>;
  click(selector: string, options?: ClickOptions): Promise<ClickResult>;
  typeText(selector: string, text: string, options?: TypeOptions): Promise<TypeResult>;
  scroll(options?: ScrollOptions): Promise<ScrollResult>;
  waitFor(options?: WaitForOptions): Promise<WaitForResult>;
  hover(selector: string, options?: HoverOptions): Promise<HoverResult>;
  press(key: string, options?: PressOptions): Promise<PressResult>;
  selectOption(selector: string, options: SelectOptionOptions): Promise<SelectOptionResult>;
  setInputFiles(
    selector: string,
    files: InputFile | InputFile[],
    options?: SetInputFilesOptions,
  ): Promise<SetInputFilesResult>;
}

export class Page implements EvaluateTarget {
  readonly url: string;
  readonly title: string;
  readonly html: string;
  readonly text: string;
  readonly verdict: VerdictValue | string;
  readonly isChallenge: boolean;
  readonly tabId: string;

  content(): Promise<string>;
  evaluate(js: string, options?: EvaluateOptions): Promise<string>;
  evaluateJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  evalJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  locator(selector: string, options?: LocatorOptions): Locator;
  extract<T = unknown>(spec: ExtractSpec): Promise<ExtractResult<T>>;
  queryText(selector: string): Promise<string | null>;
  queryHtml(selector: string): Promise<string | null>;
  click(selector: string, options?: ClickOptions): Promise<ClickResult>;
  typeText(selector: string, text: string, options?: TypeOptions): Promise<TypeResult>;
  scroll(options?: ScrollOptions): Promise<ScrollResult>;
  waitFor(options?: WaitForOptions): Promise<WaitForResult>;
  hover(selector: string, options?: HoverOptions): Promise<HoverResult>;
  press(key: string, options?: PressOptions): Promise<PressResult>;
  selectOption(selector: string, options: SelectOptionOptions): Promise<SelectOptionResult>;
  setInputFiles(
    selector: string,
    files: InputFile | InputFile[],
    options?: SetInputFilesOptions,
  ): Promise<SetInputFilesResult>;
  frames(): Promise<FrameInfo[]>;
  frame(target: string | FrameTarget): Frame;
}

export class Tab implements EvaluateTarget, AsyncDisposable {
  readonly tabId: string;

  info(): TabInfo;
  navigate(url: string, options?: NavigateOptions): Promise<Page>;
  goto(url: string, options?: NavigateOptions): Promise<Page>;
  snapshot(): Promise<Page>;
  content(): Promise<string>;
  evaluate(js: string, options?: EvaluateOptions): Promise<string>;
  evaluateJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  evalJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  locator(selector: string, options?: LocatorOptions): Locator;
  extract<T = unknown>(spec: ExtractSpec): Promise<ExtractResult<T>>;
  queryText(selector: string): Promise<string | null>;
  queryHtml(selector: string): Promise<string | null>;
  click(selector: string, options?: ClickOptions): Promise<ClickResult>;
  typeText(selector: string, text: string, options?: TypeOptions): Promise<TypeResult>;
  scroll(options?: ScrollOptions): Promise<ScrollResult>;
  waitFor(options?: WaitForOptions): Promise<WaitForResult>;
  hover(selector: string, options?: HoverOptions): Promise<HoverResult>;
  press(key: string, options?: PressOptions): Promise<PressResult>;
  selectOption(selector: string, options: SelectOptionOptions): Promise<SelectOptionResult>;
  setInputFiles(
    selector: string,
    files: InputFile | InputFile[],
    options?: SetInputFilesOptions,
  ): Promise<SetInputFilesResult>;
  frames(): Promise<FrameInfo[]>;
  frame(target: string | FrameTarget): Frame;
  activate(): TabInfo;
  close(): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

export class Browser implements EvaluateTarget, AsyncDisposable {
  static launch(options?: BrowserLaunchOptions): Promise<Browser>;

  readonly instanceId: string;

  isClosed(): boolean;
  info(): InstanceInfo;
  navigate(url: string, options?: NavigateOptions): Promise<Page>;
  goto(url: string, options?: NavigateOptions): Promise<Page>;
  page(): Promise<Page>;
  content(): Promise<string>;
  evaluate(js: string, options?: EvaluateOptions): Promise<string>;
  evaluateJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  evalJson<T = unknown>(js: string, options?: EvaluateOptions): Promise<T>;
  locator(selector: string, options?: LocatorOptions): Locator;
  extract<T = unknown>(spec: ExtractSpec): Promise<ExtractResult<T>>;
  queryText(selector: string): Promise<string | null>;
  queryHtml(selector: string): Promise<string | null>;
  click(selector: string, options?: ClickOptions): Promise<ClickResult>;
  typeText(selector: string, text: string, options?: TypeOptions): Promise<TypeResult>;
  scroll(options?: ScrollOptions): Promise<ScrollResult>;
  waitFor(options?: WaitForOptions): Promise<WaitForResult>;
  hover(selector: string, options?: HoverOptions): Promise<HoverResult>;
  press(key: string, options?: PressOptions): Promise<PressResult>;
  selectOption(selector: string, options: SelectOptionOptions): Promise<SelectOptionResult>;
  setInputFiles(
    selector: string,
    files: InputFile | InputFile[],
    options?: SetInputFilesOptions,
  ): Promise<SetInputFilesResult>;
  frames(): Promise<FrameInfo[]>;
  frame(target: string | FrameTarget): Frame;

  newTab(options?: NewTabOptions): Promise<Tab>;
  tabs(): TabInfo[];
  tab(tabId: string): Tab;
  activeTab(): Tab;
  switchTab(tabId: string): TabInfo;
  closeTab(tabId: string): Promise<void>;

  cookies(url?: string): Promise<Cookie[]>;
  setCookie(cookie: CookieInput): Promise<void>;
  deleteCookies(filter?: DeleteCookiesFilter): Promise<number>;
  exportState(): Promise<string>;
  importState(stateJson: string): Promise<void>;
  saveState(): Promise<void>;

  setNetworkRules(rules: NetworkRulesConfig): void;
  clearNetworkRules(): void;
  networkRules(): NetworkRulesConfig;
  capturedResponses(options?: CapturedQueryOptions): CapturedExchange[];
  clearCapturedResponses(): void;
  waitForResponse(options?: WaitForResponseOptions): Promise<CapturedExchange>;
  withCapture<T>(
    pattern: string | UrlPattern,
    fn: () => Promise<T> | T,
    options?: WithCaptureOptions,
  ): Promise<WithCaptureResult<T>>;
  capturedWsFrames(options?: WsCapturedQueryOptions): CapturedWsFrame[];
  clearCapturedWsFrames(): void;
  waitForWsFrame(options?: WaitForWsFrameOptions): Promise<CapturedWsFrame>;
  withWsCapture<T>(
    pattern: string | UrlPattern,
    fn: () => Promise<T> | T,
    options?: WithWsCaptureOptions,
  ): Promise<WithWsCaptureResult<T>>;
  downloads(options?: DownloadQueryOptions): CapturedDownload[];
  clearDownloads(): number;
  waitForDownload(options?: WaitForDownloadOptions): Promise<CapturedDownload>;
  request(url: string, options?: ApiRequestOptions): Promise<ApiResponse>;
  bandwidthStats(): BandwidthSnapshot;
  resetBandwidthStats(): void;
  cacheStats(): SubresourceCacheStats | null;
  clearCache(): void;

  close(saveState?: boolean): Promise<void>;
  [Symbol.asyncDispose](): Promise<void>;
}

export const PRESETS: readonly string[];
export const VERSION: string;

export function evalJson<T = unknown>(
  target: EvaluateTarget,
  js: string,
  options?: EvaluateOptions,
): Promise<T>;

export function withCapture<T>(
  browser: Browser,
  pattern: string | UrlPattern,
  fn: () => Promise<T> | T,
  options?: WithCaptureOptions,
): Promise<WithCaptureResult<T>>;

export function withWsCapture<T>(
  browser: Browser,
  pattern: string | UrlPattern,
  fn: () => Promise<T> | T,
  options?: WithWsCaptureOptions,
): Promise<WithWsCaptureResult<T>>;

export function buildEvalJsonScript(js: string, options?: EvaluateOptions): string;
export function normalizeUrlPattern(pattern: string | UrlPattern): UrlPattern;
export function normalizeInputFiles(
  files: InputFile | InputFile[],
): Array<string | { name: string; mimeType?: string; contentBase64: string }>;
export function normalizeFrameTarget(target: string | FrameTarget): FrameTarget;
export function toChromiaError(err: unknown): ChromiaError;
export function resolvePlatformTarget(platform?: string, arch?: string): PlatformTarget | null;
export function loadNativeBinding(options?: {
  platform?: string;
  arch?: string;
  env?: Record<string, string | undefined>;
  baseDir?: string;
}): Record<string, unknown>;
