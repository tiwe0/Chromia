# chromia-mcp

**An MCP (Model Context Protocol) server that gives an AI agent a stealth
headless browser.** Backed by Chromia — a real HTML/CSS/DOM/JS engine
with its own BoringSSL TLS stack and a native fingerprint (no Chromium, no CDP).

## Tools

| Tool | Does |
|---|---|
| `fetch_page` | Render a URL (real browser engine) → text/html + the honest challenge verdict |
| `evaluate` | Render a URL, then run JavaScript in the page and return the result |
| `check_protection` | Render a URL and report **"is this behind Akamai/DataDome/Kasada, and did a real render get through?"** (verdict + is_challenge + bytes) |

`check_protection` is the differentiator: a real-but-stealth engine tells the
agent whether a page is bot-walled — something a plain HTTP fetch can't.

## Install & wire up

```bash
cargo install --git https://github.com/yfedoseev/browser_oxide chromia_mcp
```

```json
{ "mcpServers": { "chromia": { "command": "chromia-mcp" } } }
```

Speaks JSON-RPC 2.0 over stdio (`initialize` / `tools/list` / `tools/call`).
Each tool takes `url` and an optional `profile` (`chrome` | `firefox` | `iphone`
| `pixel`, or an explicit preset such as `chrome_160_macos`, `chrome_160_windows`,
`pixel_9_pro_chrome_160`, or legacy `chrome_148_*` aliases). Licensed under `MITNC-1.1` (`LicenseRef-MITNC-1.1`; see root `LICENSE` and `THIRD_PARTY_NOTICES.md`).
