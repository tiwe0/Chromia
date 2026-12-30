# Multi-Tab Contexts, Σ-Λ Interactions & Unified `iframe` Targeting

> **Language**: English | [简体中文](../zh-CN/guides/INTERACTIONS_AND_IFRAMES.md)

Chromia runs browser automation without Chromium or CDP: every tab executes on
its own dedicated V8 thread inside a shared `SharedBrowserContext`, input
actions synthesize physically plausible Sigma-Lognormal (Σ-Λ) kinematics with
`isTrusted === true`, and `iframe` targeting unifies same-origin and
cross-origin frames behind a single API.

## 1. Tier B — Multi-Tab `SharedBrowserContext`

Every `InstanceHandle` / `Browser` owns one `SharedBrowserContext` supporting up
to `32` concurrent tabs by default (`DEFAULT_MAX_TABS = 32`, configurable
`1..=64` via `max_tabs`). Each tab runs its own 64 MiB V8 OS thread so heavy JS
in one tab never stalls another, while all tabs in the instance share:

- **Networking**: isolated `HttpClient` (`CookieJar` including `HttpOnly`
  cookies, BoringSSL connection pools, proxy), `NetworkInterceptor`,
  `BandwidthMeter`, C1 `SubresourceCache`, and `DownloadInterceptor`.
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
| `hover` *(Wave I)* | `selector`, `humanize`, `timeout_ms` | Moves pointer via Σ-Λ kinematics, dispatches `pointerover`/`pointerenter`/`mouseover`/`mouseenter`/`mousemove`, and updates live DOM/CSS `:hover` (`ElementData.hovered`) so CSS dropdowns (`:hover .menu`) reveal immediately (`HoverResult`). |
| `press` *(Wave I)* | `key` (DOM key, literal space `" "`, or chord like `"Control+A"` / `"Control+Shift+K"` / `"Meta+V"`), `selector?`, `modifiers?`, `repeat` (`1..=20`), `humanize`, `timeout_ms` | Fires trusted `keydown`/`keypress`/`keyup` with native default actions (e.g. `Control+A` select-all, `Enter` form submit, `Escape`, `Tab`) (`PressResult`). |
| `select_option` *(Wave I)* | `selector`, at least one of `values`, `labels`, `indices` (Python/Node also accept singular `value`/`label`/`index`), `timeout_ms` | Updates single or `<select multiple>` selection and dispatches trusted `input` + `change` events (`SelectOptionResult`). |

Set `humanize: false` for fast deterministic tests when realistic motion timing
is not required.

## 3. Wave IV — Unified Same-Origin & Cross-Origin `iframe` Targeting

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

Every DOM/eval/interaction operation supports targeting a frame:
- **Actions supported**: `evaluate`, `eval_json`/`evalJson`, `query_text`/`queryText`,
  `queryHtml` (Node), `click`, `type_text`/`type`, `scroll`, `wait_for`,
  `hover`, `press`, `select_option`, and `set_input_files`.
- **Rust**: `mgr.list_frames(id)` and `mgr.frame_*` / `mgr.tab_frame_*` (e.g.,
  `frame_click(id, FrameTarget::by_name("pay"), ClickOptions::new("#ok"))`).
- **Python**: `f = page.frame(name="pay")` → `f.hover(...)`, `f.eval_json(...)`,
  `f.set_input_files(...)` (and `af = await page.frame(...)` for `AsyncFrame`).
- **Node.js**: `const f = page.frame({ selectorChain: ['iframe#a', 'iframe#b'] })`
  → `await f.click('#ok')`, `await f.evalJson(...)`.
- **REST & WebSocket**: `GET .../frames`, `GET .../tabs/{tab_id}/frames`, WS
  `page.frames` / `tab.frames`, plus optional `"frame": { ... }` on all 10 page
  and tab action/eval/query routes and WS methods.
- **MCP**: `list_frames` tool plus optional `frame` object on `evaluate`,
  `click`, `type`, `scroll`, `wait_for`, `hover`, `press`, and `select_option`.

## See Also

- [NETWORK_AND_FILES.md](NETWORK_AND_FILES.md) — Wave A/C1/II/III network & file transfers
- [docs/openapi.yaml](../openapi.yaml) & [docs/ws-schema.json](../ws-schema.json) — REST & WebSocket schemas
- [getting-started-rust.md](../getting-started-rust.md) · [getting-started-python.md](../getting-started-python.md) · [getting-started-node.md](../getting-started-node.md)
