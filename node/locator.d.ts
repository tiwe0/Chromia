import type {
  ClickOptions,
  ClickResult,
  FrameTarget,
  HoverOptions,
  HoverResult,
  KeyModifier,
  PressResult,
  SelectOptionOptions,
  SelectOptionResult,
  TypeOptions,
  TypeResult,
  WaitForResult,
} from './index';

export interface BoundingBox {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ElementInfo {
  tag_name: string;
  text: string;
  raw_text: string;
  html: string;
  outer_html: string;
  value: string | null;
  attributes: Record<string, string>;
  visible: boolean;
  attached: boolean;
  enabled: boolean;
  checked: boolean | null;
  bounding_box: BoundingBox | null;
}

export interface ScrollIntoViewResult {
  scrolled: boolean;
  bounding_box: BoundingBox | null;
}

export interface ElementHandleData {
  id: number;
  node_id: number;
  doc_epoch: number;
  frame?: FrameTarget | null;
}

export interface LocatorStep {
  selector: string;
  nth?: number;
  has_text?: string;
  visible_only?: boolean;
}

export interface LocatorQuery {
  steps: LocatorStep[];
  strict: boolean;
  frame?: FrameTarget;
}

export interface LocatorOptions {
  nth?: number;
  hasText?: string;
  visibleOnly?: boolean;
  strict?: boolean;
  frame?: string | FrameTarget;
}

export interface LocatorFilterOptions {
  hasText?: string | null;
  visibleOnly?: boolean;
}

export interface LocatorPressOptions {
  modifiers?: KeyModifier[];
  repeat?: number;
  humanize?: boolean;
  timeoutMs?: number;
}

export type LocatorWaitState = 'attached' | 'detached' | 'visible' | 'hidden';

export interface LocatorWaitOptions {
  state?: LocatorWaitState;
  timeoutMs?: number;
}

export type ExtractFieldKind =
  | 'text'
  | 'raw_text'
  | 'rawText'
  | 'html'
  | 'outer_html'
  | 'outerHtml'
  | 'attr'
  | 'attrs'
  | 'value'
  | 'exists'
  | 'count'
  | 'visible'
  | 'bounding_box'
  | 'boundingBox'
  | 'nested'
  | 'list';

export interface ExtractField {
  selector?: string;
  kind?: ExtractFieldKind;
  attribute?: string;
  all?: boolean;
  limit?: number;
  fields?: Record<string, ExtractField>;
}

export interface ExtractSpec {
  baseSelector?: string;
  base_selector?: string;
  offset?: number;
  limit?: number;
  frame?: string | FrameTarget;
  fields: Record<string, ExtractField>;
}

export interface ExtractResult<T = unknown> {
  items: T;
  matched_count: number;
  returned_count: number;
  truncated: boolean;
}

export class ElementHandle {
  readonly id: number;
  readonly nodeId: number;
  readonly docEpoch: number;
  readonly frame: FrameTarget | null;

  isValid(): Promise<boolean>;
  inspect(): Promise<ElementInfo>;
  text(): Promise<string>;
  getAttribute(name: string): Promise<string | null>;
  boundingBox(): Promise<BoundingBox | null>;
  isVisible(): Promise<boolean>;
  scrollIntoView(): Promise<ScrollIntoViewResult>;
  click(options?: ClickOptions): Promise<ClickResult>;
  hover(options?: HoverOptions): Promise<HoverResult>;
  toJSON(): ElementHandleData;
}

export class Locator {
  locator(subSelector: string, options?: LocatorOptions): Locator;
  nth(index: number): Locator;
  first(): Locator;
  last(): Locator;
  filter(options: LocatorFilterOptions): Locator;
  strict(enabled?: boolean): Locator;
  toQuery(): LocatorQuery;
  toJSON(): LocatorQuery;

  count(): Promise<number>;
  inspect(): Promise<ElementInfo>;
  text(): Promise<string>;
  getAttribute(name: string): Promise<string | null>;
  boundingBox(): Promise<BoundingBox | null>;
  isVisible(): Promise<boolean>;
  scrollIntoView(): Promise<ScrollIntoViewResult>;
  elementHandle(): Promise<ElementHandle>;

  click(options?: ClickOptions): Promise<ClickResult>;
  hover(options?: HoverOptions): Promise<HoverResult>;
  typeText(text: string, options?: TypeOptions): Promise<TypeResult>;
  press(key: string, options?: LocatorPressOptions): Promise<PressResult>;
  selectOption(options: SelectOptionOptions): Promise<SelectOptionResult>;
  waitFor(options?: LocatorWaitOptions): Promise<WaitForResult>;
}
