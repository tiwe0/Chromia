# `chromia-mcp` (`v0.3.4`)

A server for the **Model Context Protocol (MCP)**, protocol version `2024-11-05`,
over standard input and output. It gives an agent a browser to open pages, read
them, click, type, wait and extract data, also in frames. It needs no Chrome.

## Install & Configure

```bash
cargo install --git https://github.com/tiwe0/Chromia chromia_mcp
```

Or build from a local checkout:

```bash
cargo build --release -p chromia_mcp
```

Wire `chromia-mcp` into Claude Desktop, Claude Code, Cursor, or any MCP client:

```json
{
  "mcpServers": {
    "chromia": {
      "command": "chromia-mcp"
    }
  }
}
```

## Tools (16)

The server keeps its page between calls: navigate once, then go on with other
tools, or pass `url` to navigate first.

| Tool | Required Args | Key Optional Args | Summary |
| --- | --- | --- | --- |
| `fetch_page` | `url` | `profile`, `format` (`text` \| `html`) | Render URL and return visible text or HTML plus `ChallengeVerdict`. |
| `evaluate` | `js` | `url`, `profile`, `await_promise`, `timeout_ms`, `frame` | Evaluate JS in the active page or iframe (optionally navigating first and awaiting Promises). |
| `evaluate_json` | `script` | `url`, `profile`, `await_promise`, `timeout_ms`, `frame` | Evaluate JS and return its value as JSON. A page that changes `JSON.stringify` cannot change the result. |
| `extract` | `fields` | `url`, `profile`, `base_selector`, `offset`, `limit`, `frame` | Read many elements in one call, with attributes, nested objects and lists, and pagination. |
| `locator_query` | `query`, `op` | `url`, `profile`, `attribute`, `frame` | Run `count`, `inspect`, `text`, `attribute`, `bounding_box`, `is_visible`, or `resolve_handle` on a flat or chained `LocatorQuery` (supports `strict` mode). |
| `locator_action` | `query`, `action` | `url`, `profile`, `frame`, action params (`button`, `click_count`, `text`, `clear`, `press_enter`, `wpm`, `key`, `modifiers`, `repeat`, `values`, `labels`, `indices`, `state`, `humanize`, `timeout_ms`) | Execute `click`, `hover`, `type`, `press`, `select_option`, `scroll_into_view`, or `wait_for` on a locator. |
| `handle_op` | `handle`, `op` | `button`, `click_count`, `humanize`, `timeout_ms` | Validate (`is_valid`), `inspect`, `scroll_into_view`, `click`, or `hover` an `ElementHandle`. The error is `stale_element` if the element is gone. |
| `list_frames` | *(none)* | `url`, `profile` | Enumerate all active iframes (same-origin, `srcdoc`, nested, cross-origin) with deterministic `frame_id`s. |
| `check_protection` | `url` | `profile` | Report `verdict`, `is_challenge`, `rendered_bytes`, and `title`. |
| `click` | `selector` | `url`, `profile`, `button`, `click_count`, `humanize`, `timeout_ms`, `frame` | Move the mouse to an element like a person and click it, with trusted events. |
| `type` | `selector`, `text` | `url`, `profile`, `clear`, `press_enter`, `humanize`, `wpm`, `timeout_ms`, `frame` | Type text with native keystroke timings (`≤ 64 KiB`). |
| `scroll` | *(none)* | `url`, `profile`, `selector`, `delta_x`, `delta_y`, `to_top`, `to_bottom`, `humanize`, `frame` | Scroll window or container with inertia-curved wheel/scroll events. |
| `wait_for` | *(at least one condition)* | `url`, `profile`, `selector`, `function`, `network_idle_ms`, `network_idle_max_inflight`, `timeout_ms`, `frame` | Wait for DOM selector, JS predicate, and/or network idle. |
| `hover` | `selector` | `url`, `profile`, `humanize`, `timeout_ms`, `frame` | Move the mouse over an element like a person. |
| `press` | `key` | `url`, `profile`, `selector`, `modifiers`, `repeat`, `humanize`, `timeout_ms`, `frame` | Press a DOM key or shortcut chord (e.g. `Control+A`, `Enter`) with trusted `KeyboardEvent`s. |
| `select_option` | `selector` | `url`, `profile`, `values`, `labels`, `indices`, `timeout_ms`, `frame` | Select `<option>`(s) inside a `<select>` by value, visible label, or index. |

### Optional `frame` Parameter (Unified `iframe` Targeting)

The tools with `frame` in the table accept an optional object targeting any
same-origin, `srcdoc`, nested, or cross-origin `<iframe>`:

```json
{
  "frame": {
    "frame_id": "frame-12",
    "name": "checkout",
    "selector": "iframe#pay",
    "selector_chain": ["iframe#outer", "iframe#inner"],
    "url_substring": "/embed/pay",
    "index": 0
  }
}
```

Specify at least one criterion (`selector` and `selector_chain` are mutually
exclusive; multiple fields use AND semantics).

### Browser Profiles (`profile` argument)

Accepts shorthand aliases (`chrome` default = Chrome 160 macOS, `firefox`,
`iphone`, `pixel`) or explicit presets: `chrome_160_macos`, `chrome_160_windows`,
`chrome_160_linux`, `chrome_160_ru`, `chrome_160_cn`, `chrome_160_de`,
`chrome_160_jp`, `pixel_9_pro_chrome_160`, `firefox_135_{macos,windows,linux}`,
`iphone_15_pro_safari_18` (legacy `chrome_148_*` aliases are also accepted).

## License

Dual-licensed under **GNU AGPL v3.0 or later (`AGPL-3.0-or-later`)** and a
**Commercial / OEM License** (see [`LICENSE`](../../LICENSE),
[`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md), and
[`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md)).
