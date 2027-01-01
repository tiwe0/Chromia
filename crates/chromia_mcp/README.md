# `chromia-mcp` (`v0.3.4`)

A **Model Context Protocol (MCP)** stdio JSON-RPC 2.0 server (`2024-11-05`) that
gives AI agents a real stealth headless browser backed by **Chromia** —
HTML5/CSS/DOM/Layout, V8 158 (100% native WebIDL), BoringSSL TLS/HTTP2, native
Σ-Λ humanized interactions, and unified same-origin & cross-origin `iframe`
targeting (no Chromium, no CDP).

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

## Tools (11 Total)

`chromia-mcp` maintains a live browser page across tool calls (`EngineHandle`),
so agents can navigate once and then chain `evaluate`, `list_frames`, `click`,
`type`, `scroll`, `wait_for`, `hover`, `press`, and `select_option` on the
loaded page — or pass `url` to navigate first.

| Tool | Required Args | Optional Args | Purpose |
| --- | --- | --- | --- |
| `fetch_page` | `url` | `profile`, `format` (`text` \| `html`) | Render URL and return visible text or HTML plus `ChallengeVerdict`. |
| `check_protection` | `url` | `profile` | Report whether a page is bot-walled (`verdict`, `is_challenge`, rendered bytes, title). |
| `evaluate` | `js` | `url`, `profile`, `await_promise`, `timeout_ms`, `frame` | Run JS in the active page (or target `iframe`), optionally awaiting a Promise. |
| `list_frames` | *(none)* | `url`, `profile` | Enumerate all active same-origin, nested, `srcdoc`, and cross-origin iframes (`frame_id`, `name`, `url`, `same_origin`, `rect`). |
| `click` | `selector` | `url`, `profile`, `button` (`left`\|`middle`\|`right`), `click_count` (`1..=3`), `humanize`, `timeout_ms`, `frame` | Click an element with native Σ-Λ mouse trajectories (`isTrusted === true`). |
| `type` | `selector`, `text` | `url`, `profile`, `clear`, `press_enter`, `humanize`, `wpm` (`15..=240`), `timeout_ms`, `frame` | Type text (`≤ 64 KiB`) with realistic keystroke cadence (React controlled-input compatible). |
| `scroll` | *(none)* | `url`, `profile`, `selector`, `delta_x`, `delta_y`, `to_top`, `to_bottom`, `humanize`, `frame` | Scroll the viewport or a scrollable container with inertia-curved wheel/scroll events. |
| `wait_for` | *(at least one condition)* | `url`, `profile`, `selector`, `function`, `network_idle_ms` (`1..=30000`), `network_idle_max_inflight`, `timeout_ms`, `frame` | Wait until a CSS selector appears, a JS predicate is truthy, and/or the network is idle. |
| `hover` | `selector` | `url`, `profile`, `humanize`, `timeout_ms`, `frame` | Move pointer over an element via Σ-Λ kinematics and update live DOM/CSS `:hover` state. |
| `press` | `key` | `selector`, `modifiers` (`control`\|`shift`\|`alt`\|`meta`), `repeat` (`1..=20`), `humanize`, `timeout_ms`, `url`, `profile`, `frame` | Press a key or shortcut chord (e.g. `Enter`, `Escape`, `Control+A`, `Control+Shift+K`, `Meta+V`). |
| `select_option` | `selector` *(+ `values`, `labels`, or `indices`)* | `values`, `labels`, `indices`, `timeout_ms`, `url`, `profile`, `frame` | Select `<option>` entries in a `<select>` element (fires trusted `input` & `change`). |

### Optional `frame` Parameter (Unified `iframe` Targeting)

All 8 eval/interaction tools (`evaluate`, `click`, `type`, `scroll`, `wait_for`,
`hover`, `press`, `select_option`) accept an optional `frame` object targeting
any same-origin, `srcdoc`, nested, or cross-origin `<iframe>`:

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
