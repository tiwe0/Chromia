# Multi-Tab Contexts, Σ-Λ Interactions & Unified `iframe` Targeting

> **Language**: English | [简体中文](../zh-CN/guides/interactions-and-iframes.md)

Chromia runs browser automation without Chromium or CDP: every tab executes on
its own dedicated V8 thread inside a shared `SharedBrowserContext`, input
actions synthesize physically plausible Sigma-Lognormal (Σ-Λ) kinematics with
`isTrusted === true`, and `iframe` targeting unifies same-origin and
cross-origin frames behind a single API.

## 1. Multi-Tab `SharedBrowserContext`

Every `InstanceHandle` / `Browser` owns one `SharedBrowserContext` supporting up
to `32` concurrent tabs by default (`DEFAULT_MAX_TABS = 32`, configurable
`1..=64` via `max_tabs`). Each tab runs its own 64 MiB V8 OS thread so heavy JS
in one tab never stalls another, while all tabs in the instance share:

- **Networking**: isolated `HttpClient` (`CookieJar` including `HttpOnly`
  cookies, BoringSSL connection pools, proxy), `NetworkInterceptor`,
  `BandwidthMeter`, per-instance `SubresourceCache`, and `DownloadInterceptor`.
- **Storage & Cross-Tab Messaging**: live `localStorage` mutations broadcasting
  `StorageEvent` across same-origin tabs, shared `IndexedDB`,
  `BroadcastChannel`, and `window.open()` / `window.opener` /
  `WindowProxy.postMessage()`.
- **Unified Persistence**: `export_state()` / `save_state()` / `import_state()`
  capture and restore cookies, `localStorage`, and `IndexedDB` atomically.
- **Deadlock-Free Concurrency**: Locks follow a strict total order
  (`L1 tabs → L2 localStorage → L3 IndexedDB map → L4 per-origin IdbState`) and
  are never held across `.await` or V8 execution.

### Multi-Tab Operations Across Surfaces

| Operation | Rust (`InstanceManager`) | Python (`Browser` / `AsyncBrowser`) | Node.js (`Browser`) | REST / WS |
| --- | --- | --- | --- | --- |
| Open tab | `create_tab(id, req)` | `new_tab(url, name=, activate=)` | `newTab({ url, name, activate })` | `POST .../tabs` · `tab.create` |
| List / inspect | `list_tabs` / `tab_info` | `tabs()` / `tab(id).info()` | `tabs()` / `tab(id).info()` | `GET .../tabs[/{tab_id}]` · `tab.{list,info}` |
| Switch active | `activate_tab(id, tab_id)` | `activate_tab(tab_id)` / `tab.activate()` | `switchTab(tabId)` / `tab.activate()` | `POST .../tabs/{tab_id}/activate` · `tab.activate` |
| Close tab | `close_tab(id, tab_id)` | `close_tab(tab_id)` / `tab.close()` | `closeTab(tabId)` / `tab.close()` | `DELETE .../tabs/{tab_id}` · `tab.close` |

## 2. Native Σ-Λ Humanized Interactions

All interactive actions execute natively in Rust/V8, dispatch genuine
`isTrusted === true` DOM events, integrate cleanly with React/Vue controlled
inputs, and guard JS event listeners with `V8ActionGuard` (`10s` per-action
deadline). Every `timeout_ms` is bounded to `1..=120_000` ms.

| Action | Key Parameters | Native Behavior & Result |
| --- | --- | --- |
| `click` | `selector`, `button` (`left`\|`middle`\|`right`), `click_count` (`1..=3`), `humanize` (default `true`), `timeout_ms` | Moves pointer along a Σ-Λ trajectory, fires trusted pointer/mouse/click events, follows link/form navigations (`ClickResult`). |
| `type_text` (`type`) | `selector`, `text` (max `64 KiB`), `clear`, `press_enter`, `humanize`, `wpm`, `timeout_ms` | Focuses input/textarea/contenteditable, dispatches realistic per-char keystrokes (or chunked trusted `InputEvent`s above 512 chars), optional Enter form submit (`TypeResult`). |
| `scroll` | `selector?` (default window), `delta_x`, `delta_y`, `to_top`, `to_bottom`, `humanize` | Inertia-curved multi-step `wheel` + `scroll` events on viewport or scrollable container (`ScrollResult`). |
| `wait_for` | At least one of `selector`, `function`, `network_idle_ms` (`1..=30_000`); `network_idle_max_inflight`, `timeout_ms` (default `15_000`) | Polls DOM selector, JS predicate, and/or SSE-tolerant network quiet window (`WaitForResult`). |
| `hover` | `selector`, `humanize`, `timeout_ms` | Moves pointer via Σ-Λ kinematics, dispatches `pointerover`/`pointerenter`/`mouseover`/`mouseenter`/`mousemove`, and updates live DOM/CSS `:hover` (`ElementData.hovered`) so CSS dropdowns (`:hover .menu`) reveal immediately (`HoverResult`). |
| `press` | `key` (DOM key, literal space `" "`, or chord like `"Control+A"` / `"Control+Shift+K"` / `"Meta+V"`), `selector?`, `modifiers?`, `repeat` (`1..=20`), `humanize`, `timeout_ms` | Fires trusted `keydown`/`keypress`/`keyup` with native default actions (e.g. `Control+A` select-all, `Enter` form submit, `Escape`, `Tab`) (`PressResult`). |
| `select_option` | `selector`, at least one of `values`, `labels`, `indices` (Python/Node also accept singular `value`/`label`/`index`), `timeout_ms` | Updates single or `<select multiple>` selection and dispatches trusted `input` + `change` events (`SelectOptionResult`). |

Set `humanize: false` for fast deterministic tests when realistic motion timing
is not required.

## 3. Unified Same-Origin & Cross-Origin `iframe` Targeting

Chromia runs two distinct iframe execution models under the hood and unifies
both behind a single targeting API:

- **Same-origin, `srcdoc`, `about:blank`, and arbitrarily nested frames**:
  Native child `v8::Context` realms inside the parent's V8 isolate via
  `iframe_realm::frame_bridge` (zero `v8::Global` strong roots, zero JS globals).
- **Cross-origin frames** (distinct scheme, host, or port): Isolated
  `ChildIframe` V8 runtimes managed in `Page::children`.

### Enumerating Frames (`FrameInfo`)

`list_frames` / `frames()` returns a DFS pre-order list of active `<iframe>`
elements, each with:
- `frame_id` — deterministic ID (`"frame-<node_id>"` or `"<parent>.<node_id>"` for nested frames)
- `index` — zero-based document-order index
- `name`, `id_attr`, `url`, `src`
- `same_origin` — `true` for same-origin/`srcdoc`/`about:blank`, `false` for `ChildIframe`
- `parent_frame_id`, `element_count`, and `rect: { x, y, width, height }` in parent CSS pixels

### Targeting Frames (`FrameTarget`)

Specify **at least one** criterion (multiple criteria combine with **AND**
semantics; `selector` and `selector_chain` are mutually exclusive):

| Field | Example | Meaning |
| --- | --- | --- |
| `frame_id` (`frameId`) | `"frame-12"` | Exact deterministic ID from `frames()` / `list_frames`. |
| `name` | `"checkout"` | Matches the iframe's HTML `name` attribute. |
| `selector` | `"iframe#pay"` | CSS selector matching a top-level iframe in the parent document. |
| `selector_chain` (`selectorChain`) | `["iframe#outer", "iframe#inner"]` | Traverses nested iframes in order (max `16` hops). |
| `url_substring` (`urlSubstring`) | `"/embed/card"` | Substring match on live `location.href` or `src`. |
| `index` | `0` | Zero-based document-order index from `frames()`. |

If no active iframe matches, Chromia returns `HostError::FrameNotFound` → HTTP
`404` (`code: "frame_not_found"`), Python `FrameNotFoundError`, Node.js
`ChromiaError` (`ERR_CHROMIA_FRAME_NOT_FOUND`), or MCP `frame_not_found`.

### Full Action Parity Inside Frames

Every DOM, structured-evaluation, extraction, locator, and interaction
operation supports targeting a frame:
- **Operations supported**: `evaluate`, `evaluate_json` / `eval_json` / `evalJson`,
  `extract`, `locator_*` (`count`, `inspect`, `text`, `get_attribute`,
  `bounding_box`, `is_visible`, `scroll_into_view`, `click`, `hover`, `type`,
  `press`, `select_option`, `wait_for`, `resolve_handle`), `handle_*`,
  `query_text`/`queryText`, `queryHtml` (Node), `click`, `type_text`/`type`,
  `scroll`, `wait_for`, `hover`, `press`, `select_option`, and
  `set_input_files`.
- **Rust**: `mgr.list_frames(id)`, `mgr.frame_*` / `mgr.tab_frame_*` (e.g.,
  `frame_click(id, FrameTarget::by_name("pay"), ClickOptions::new("#ok"))`),
  `evaluate_json_in_frame`, `LocatorQuery::in_frame(...)`, and
  `ExtractSpec { frame: Some(...), .. }`.
- **Python**: `f = page.frame(name="pay")` → `f.eval_json(...)`,
  `f.locator("button.pay").click()`, `f.extract(...)`, `f.hover(...)`,
  `f.set_input_files(...)` (and `af = await page.frame(...)` for `AsyncFrame`).
- **Node.js**: `const f = page.frame({ selectorChain: ['iframe#a', 'iframe#b'] })`
  → `await f.evalJson(...)`, `await f.locator('button.pay').click()`,
  `await f.extract(...)`.
- **REST & WebSocket**: `GET .../frames`, `GET .../tabs/{tab_id}/frames`, WS
  `page.frames` / `tab.frames`, plus optional `"frame": { ... }` across page,
  tab, `evaluate_json`, `extract`, `locator/*`, and `handle/*` routes and WS
  methods.
- **MCP**: `list_frames` tool plus optional `frame` object on `evaluate`,
  `evaluate_json`, `extract`, `locator_query`, `locator_action`, `click`,
  `type`, `scroll`, `wait_for`, `hover`, `press`, and `select_option`.

## 4. Native V8 `evaluate_json`

`Page::evaluate_json_with_options()` and `Page::evaluate_json_in_frame()`
serialize JavaScript completion values natively inside V8 C++ using
`v8::json::stringify` — with **zero** JS IIFE string wrappers and **zero**
non-standard globals on `globalThis`:

- **Tamper-Proof**: Completely bypasses page-side `window.JSON.stringify`
  monkey-patching or anti-bot getters on `JSON`.
- **Predictable Semantics**: Top-level `undefined`, functions, and symbols map
  to JSON `null` (`None` in Python / `null` in JS); `BigInt`, circular
  references, and thrown exceptions return a typed error. Wrap object literals
  in parentheses (`"({ title: document.title })"`).
- **Async & Frame Parity**: Supports `await_promise` + `timeout_ms`
  (`V8DeadlineWatcher` / `evaluate_timeout`) and seamless main-frame or
  same-origin/cross-origin `<iframe>` execution. Both Python `eval_json` and
  Node.js `evalJson` route directly to native `evaluate_json`.

## 5. Playwright-Style Stateless `Locator` & ABA-Proof `ElementHandle`

### Stateless `Locator` (`LocatorQuery`)

A `Locator` is an immutable, chainable query (`max 16 steps`) re-resolved
natively against the live DOM/CSSOM on every call (zero JS `eval`):

- **Chaining & Filtering**: `.locator(sub)` scopes descendants inside each
  parent match; `.nth(i)` supports negative indexing (`-1` = last, `.first` /
  `.last`); `.filter(has_text=..., visible_only=True)` narrows matches by
  visible text and computed visibility (`display`, `visibility`, `opacity`,
  `hidden`, ancestor chains across `ShadowRoot.host`, and positive bounding box).
- **Strict Mode**: `.strict(True)` enforces Playwright-style single-match
  semantics, returning `LocatorError::StrictModeViolation` → HTTP `409`
  (`strict_mode_violation`), Python `StrictModeError`, Node.js
  `ERR_CHROMIA_STRICT_MODE_VIOLATION`, or MCP `strict_mode_violation` if more
  than one element matches.
- **Inspection & Actions**:
  - Read/inspect: `count`, `inspect` (`ElementInfo`: `tag_name`, `text`,
    `raw_text`, `html`, `outer_html`, `value`, `attributes`, `visible`,
    `attached`, `enabled`, `checked`, `bounding_box`), `text`, `get_attribute`,
    `bounding_box`, `is_visible`, `scroll_into_view`.
  - Native Σ-Λ actions: `click`, `hover`, `type_text`/`type`, `press`,
    `select_option`, and `wait_for(state="attached"|"detached"|"visible"|"hidden")`.

### Short-Lived ABA-Proof & Navigation-Proof `ElementHandle`

Calling `resolve_handle` / `element_handle()` / `elementHandle()` pins a single
resolved element into a short-lived `ElementHandle` (`{ id, node_id, doc_epoch,
frame? }`) backed purely by private V8 identity slots (`v8::Private` + bounded
`v8::Map`, zero `v8::Global`, zero JS-visible properties):

- **4-Invariant Liveness**: Validates document epoch (detects navigation,
  reload, and DOM replacement), cached wrapper identity, ABA handle ID & tag
  name (detects arena `free_list` reuse), and `isConnected`.
- **Operations**: `is_valid` (returns `false` safely without throwing),
  `inspect`, `scroll_into_view`, `click`, and `hover` (plus Python/Node
  convenience getters `text`, `get_attribute`, `bounding_box`, `is_visible`).
  Operating on a detached, replaced, or navigated handle returns
  `LocatorError::StaleElement` → HTTP `409` (`stale_element`), Python
  `StaleElementError`, Node.js `ERR_CHROMIA_STALE_ELEMENT`, or MCP
  `stale_element`.

## 6. Single-Shot Zero-Eval Batch Extraction (`extract`)

`Page::extract(&ExtractSpec)` extracts structured JSON objects or multi-card
arrays in a single native Rust/V8 pass — **zero** JS `eval`, **zero** round-trip
selector loops, and **zero** leaked globals. Elements, attributes, and visible
texts are read from the document itself: scripts of the page do not notice it, and
cannot answer in its place. The other kinds ask the element, as a script would:

- **Top-Level Spec**: `base_selector?` (when set, returns an array of card
  objects in `items`; when omitted, returns a single object at document root),
  `offset` (default `0`), `limit?`, `frame?`, and `fields`.
- **13 `ExtractFieldKind` Variants**: `text` (default, what a person sees:
  parts that the page hides stay out), `raw_text`, `html`, `outer_html`, `attr`
  (requires `attribute`), `attrs`, `value`, `exists`, `count`, `visible`,
  `bounding_box`, `nested` (scoped child object), and `list` (scoped child
  object array). Scalar kinds also accept `all: true` + `limit`.
- **Hard Safety Caps**: Upfront validation enforces `MAX_EXTRACT_DEPTH = 8`,
  `MAX_EXTRACT_FIELDS = 128`, and `MAX_EXTRACT_ITEMS = 10,000`, plus a `10 s`
  `V8ActionGuard` deadline and per-item `HandleScope` cleanup. Output returns
  `{ items, matched_count, returned_count, truncated }`.

## See Also

- [guides/network-and-files.md](network-and-files.md) — HTTP/WebSocket capture, caching, uploads & downloads
- [docs/api/openapi.yaml](../api/openapi.yaml) & [docs/api/ws-schema.json](../api/ws-schema.json) — REST & WebSocket schemas
- [getting-started/rust.md](../getting-started/rust.md) · [getting-started/python.md](../getting-started/python.md) · [getting-started/node.md](../getting-started/node.md)
