# `browser_oxide_server`

Standardized HTTP REST + WebSocket control plane for **BrowserOxide** multi-instance stealth browser management, designed for task schedulers, automation runners, and visual dashboards.

## Features

- **Persistent Fingerprint Profiles (`/api/v1/profiles`)**: Create, list, update, and delete isolated browser profiles backed by on-disk `FsProfileStore` persistence (cookies, `localStorage`, and `IndexedDB`).
- **Bayesian Fingerprint Generation (`/api/v1/fingerprints/generate`)**: Generate coherent cross-layer fingerprints (OS, browser, GPU/WebGL, screen geometry, client hints, TLS impersonation, deterministic canvas/audio seeds) via the built-in Bayesian network generator.
- **Multi-Instance Lifecycle & Page Control (`/api/v1/instances`)**: Launch concurrent isolated browser instances (dedicated V8 OS thread, isolated HTTP/TLS/SOCKS5 client, optional pre-launch IP geolocation auto-calibration), navigate pages, evaluate JavaScript, query CSS selectors, and import/export/save live session state.
- **WebSocket Control Protocol (`/ws` and `/ws/instances/{id}`)**: Low-latency multiplexed or instance-scoped JSON RPC over WebSocket.
- **Security & Operations**: Optional constant-time Bearer token authentication (`BROWSER_OXIDE_API_TOKEN`), automatic credential redaction in proxy URLs returned by APIs, uniform JSON error envelopes, CORS + tracing middleware, and graceful Ctrl-C/SIGTERM shutdown that persists & destroys active instances.

## Configuration

CLI flags override environment variables.

| Environment Variable | CLI Flag | Default | Description |
| --- | --- | --- | --- |
| `BROWSER_OXIDE_BIND` | `--bind <ADDR>` | `127.0.0.1:8787` | Socket address to listen on |
| `BROWSER_OXIDE_DATA_DIR` | `--data-dir <PATH>` | `./.browser_oxide_data` | Directory for persistent `FsProfileStore` profiles |
| `BROWSER_OXIDE_MAX_INSTANCES` | `--max-instances <N>` | `16` | Maximum concurrent browser instances |
| `BROWSER_OXIDE_API_TOKEN` | `--api-token <TOKEN>` | *(disabled)* | Optional Bearer auth token for `/api/v1/*` and `/ws*` |
| `BROWSER_OXIDE_GEO_PROBE_URL` | `--geo-probe-url <URLS>` | *(engine defaults)* | Comma-separated GeoIP probe endpoint URL(s) |
| `BROWSER_OXIDE_NAV_TIMEOUT_MS` | `--nav-timeout-ms <MS>` | `30000` | Default per-navigation timeout in milliseconds (`1..=86400000`) |
| `RUST_LOG` | — | `browser_oxide_server=info,tower_http=info` | Tracing filter |

Run the binary:

```bash
BROWSER_OXIDE_BIND=127.0.0.1:8787 \
BROWSER_OXIDE_DATA_DIR=/var/lib/browser_oxide \
BROWSER_OXIDE_MAX_INSTANCES=16 \
BROWSER_OXIDE_API_TOKEN=super-secret-token \
cargo run -p browser_oxide_server --bin browser-oxide-server
```

## Authentication

When `api_token` is configured:
- `GET /health` remains unauthenticated for liveness probes.
- All `/api/v1/*` and `/ws*` routes require `Authorization: Bearer <token>`.
- WebSocket routes (`/ws` and `/ws/instances/{id}`) also accept `?token=<token>` as a query parameter fallback for browser dashboard clients.

## Uniform Error Format

All REST errors (including malformed JSON bodies and unknown routes/resources) return:

```json
{
  "error": {
    "code": "not_found",
    "message": "instance 'inst-123' not found"
  }
}
```

## REST API Reference

### Health

- `GET /health` — Server liveness, version, active instance count, and configured capacity.

```bash
curl -s http://127.0.0.1:8787/health
```

### Fingerprints

- `POST /api/v1/fingerprints/generate` — Preview/generate a coherent Bayesian fingerprint without saving a profile.

```bash
curl -s -X POST http://127.0.0.1:8787/api/v1/fingerprints/generate \
  -H 'Content-Type: application/json' \
  -d '{
    "operating_systems": ["macOS"],
    "browsers": ["Chrome"],
    "seed": 42
  }'
```

### Profiles

- `POST /api/v1/profiles` — Create a persistent profile from Bayesian generator constraints (`generate`), a built-in preset name (`preset`), or an explicit `StealthProfile` (`fingerprint`), plus optional `proxy`, `auto_calibrate_geo`, `notes`, `tags`.
- `GET /api/v1/profiles` — List all saved profiles (proxy credentials redacted).
- `GET /api/v1/profiles/{id}` — Fetch a profile configuration.
- `PUT /api/v1/profiles/{id}` — Update profile metadata (`name`, `proxy`, `auto_calibrate_geo`, `notes`, `tags`, `fingerprint`). Send `"proxy": null` to clear an existing proxy.
- `DELETE /api/v1/profiles/{id}` — Delete a profile and its on-disk directory (returns `409 Conflict` if an active instance is currently bound to it).
- `GET /api/v1/profiles/{id}/state` — Export persisted state (`cookies`, `local_storage`, `indexed_db`).
- `PUT /api/v1/profiles/{id}/state` — Import/replace persisted state on disk.

```bash
# Create a profile via Bayesian generator
curl -s -X POST http://127.0.0.1:8787/api/v1/profiles \
  -H 'Content-Type: application/json' \
  -d '{
    "id": "acct-us-01",
    "name": "US Marketing Chrome",
    "generate": {
      "operating_systems": ["Windows"],
      "browsers": ["Chrome"],
      "seed": 1337
    },
    "proxy": "socks5://user:pass@127.0.0.1:1080",
    "auto_calibrate_geo": true,
    "tags": ["us", "prod"]
  }'

# List profiles
curl -s http://127.0.0.1:8787/api/v1/profiles

# Export persisted profile state
curl -s http://127.0.0.1:8787/api/v1/profiles/acct-us-01/state
```

### Instances

- `POST /api/v1/instances` — Launch an isolated browser instance bound to `profile_id` or from inline `generate` / `preset` / `fingerprint`, with optional per-instance `proxy`, `auto_calibrate_geo`, and `geo_probe_url`.
- `GET /api/v1/instances` — List active instances (including redacted proxy, calibrated `geo`/`timezone`/`language`, `current_url`, `verdict`).
- `GET /api/v1/instances/{id}` — Get status/info of one active instance.
- `POST /api/v1/instances/{id}/navigate` — Navigate to `{ "url": "...", "max_iterations": 5, "timeout_ms": 30000, "wait_for_selector"?, "wait_for_function"?, "wait_for_network_idle_ms"? }`:
  * `timeout_ms` (optional, defaults to `BROWSER_OXIDE_NAV_TIMEOUT_MS`): returns `504 Gateway Timeout` with `code: "navigation_timeout"` on timeout without head-of-line blocking subsequent commands.
  * `wait_for_selector` (optional non-empty CSS selector): waits until `document.querySelector(selector) !== null` before capturing the page snapshot.
  * `wait_for_function` (optional non-empty JS expression): polls until the expression evaluates truthy.
  * `wait_for_network_idle_ms` (optional, `1..=30000`): waits until in-flight fetches and dynamic scripts remain idle continuously for the specified quiet window.
  * Returns `{ url, title, html, text, verdict, is_challenge }`.
- `POST /api/v1/instances/{id}/evaluate` — Evaluate JavaScript `{ "script": "document.title" }`. Returns `{ result }`.
- `POST /api/v1/instances/{id}/query` — Query CSS selector `{ "selector": "h1" }`. Returns `{ text }`.
- `GET /api/v1/instances/{id}/state` — Export live state (`cookies`, `local_storage`, `indexed_db`) from the running instance.
- `POST /api/v1/instances/{id}/state/save` — Persist live state to the bound `ProfileStore` profile.
- `POST /api/v1/instances/{id}/state/import` — Import a `PersistedState` payload into the running instance.
- `DELETE /api/v1/instances/{id}?save_state=true` — Destroy an instance (`save_state` defaults to `true` when bound to a profile).

```bash
# Launch an instance bound to a profile
curl -s -X POST http://127.0.0.1:8787/api/v1/instances \
  -H 'Content-Type: application/json' \
  -d '{ "profile_id": "acct-us-01" }'

# Navigate (with optional per-request timeout_ms and SPA hydration wait conditions)
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/<INSTANCE_ID>/navigate \
  -H 'Content-Type: application/json' \
  -d '{ "url": "https://example.com", "max_iterations": 5, "timeout_ms": 25000, "wait_for_selector": "h1", "wait_for_network_idle_ms": 800 }'

# Evaluate JavaScript
curl -s -X POST http://127.0.0.1:8787/api/v1/instances/<INSTANCE_ID>/evaluate \
  -H 'Content-Type: application/json' \
  -d '{ "script": "Intl.DateTimeFormat().resolvedOptions().timeZone" }'

# Persist state and destroy instance
curl -s -X DELETE 'http://127.0.0.1:8787/api/v1/instances/<INSTANCE_ID>?save_state=true'
```

## WebSocket Control Protocol

Connect to either:
- `GET /ws` — Multiplexed control channel (pass `instance_id` inside `params` for instance-scoped methods).
- `GET /ws/instances/{id}` — Instance-scoped channel (`instance_id` defaults to `{id}`).

### Message Envelope

Request:

```json
{
  "id": "req-1",
  "method": "page.navigate",
  "params": {
    "instance_id": "inst-123",
    "url": "https://example.com",
    "max_iterations": 5
  }
}
```

Success response:

```json
{
  "id": "req-1",
  "ok": true,
  "result": {
    "url": "https://example.com/",
    "title": "Example Domain",
    "html": "...",
    "text": "...",
    "verdict": "pass",
    "is_challenge": false
  }
}
```

Error response:

```json
{
  "id": "req-1",
  "ok": false,
  "error": {
    "code": "not_found",
    "message": "instance 'inst-123' not found"
  }
}
```

### Supported WebSocket Methods

| Method | Key `params` fields | Result |
| --- | --- | --- |
| `ping` | *(none)* | `{ "pong": true, "version": "..." }` |
| `instance.create` | Same JSON schema as `POST /api/v1/instances` | `InstanceView` |
| `instance.list` | *(none)* | `{ "instances": [...], "total": N }` |
| `instance.info` | `instance_id` *(optional on `/ws/instances/{id}`)* | `InstanceView` |
| `page.navigate` | `instance_id`, `url`, `max_iterations` *(optional)*, `timeout_ms` *(optional)*, `wait_for_selector` *(optional)*, `wait_for_function` *(optional)*, `wait_for_network_idle_ms` *(optional)* | `{ url, title, html, text, verdict, is_challenge }` |
| `page.evaluate` | `instance_id`, `script` | `{ result }` |
| `page.query` | `instance_id`, `selector` | `{ text }` |
| `state.export` | `instance_id` | `PersistedState` (`cookies`, `local_storage`, `indexed_db`) |
| `state.save` | `instance_id` | `{ saved, instance_id, profile_id }` |
| `state.import` | `instance_id`, `state` *(or flat `cookies`/`local_storage`/`indexed_db`)* | `{ imported, instance_id }` |
| `instance.destroy` | `instance_id`, `save_state` *(optional, default `true`)* | `{ destroyed, instance_id, state_saved }` |
| `debug.diagnostics` *(requires `--features debug`)* | `instance_id`, `max_boxes` *(optional, `1..=500`, default `250`)* | `DiagnosticsSnapshot` |

## Debug Inspector (`--features debug`)

The embedded Debug Web Inspector and diagnostic/preview APIs are **off by default** so production builds ship with zero debug endpoints or UI assets (`GET /health` reports `"debug_enabled": false` and `/ui`, `/diagnostics`, `/preview` return `404`).

Build and launch with the `debug` feature enabled:

```bash
cargo run -p browser_oxide_server --features debug --bin browser-oxide-server -- \
  --bind 127.0.0.1:8787 \
  --data-dir ./.browser_oxide_data
```

Then open `http://127.0.0.1:8787/ui` in a browser.

### Debug Endpoints

- `GET /ui` (and `GET /ui/assets/{styles.css,app.js,inspector.js,preview.js}`) — Embedded zero-CDN developer console served with strict CSP (`script-src 'self'; style-src 'self'`) and `X-Content-Type-Options: nosniff`. Contains only static frontend shell code (no secrets or instance data); when `BROWSER_OXIDE_API_TOKEN` is configured, enter the Bearer token in the UI top bar.
- `GET /api/v1/instances/{id}/diagnostics?max_boxes=250` *(Bearer-protected)* — Returns live `DiagnosticsSnapshot` (`url`, `title`, `ready_state`, `verdict`, `is_challenge`, `console_logs`, `script_errors`, `fetch_log`, `cookie_writes`, `dom_stats`, `viewport`, and bounded `layout_boxes` clamped to `1..=500`). Returns `409 no_page` before the first navigation.
- `GET /api/v1/instances/{id}/preview` *(Bearer-protected)* — Returns `{ instance_id, url, title, base_href, html, sandbox_html }` where `sandbox_html` has `<script>`, `<meta http-equiv="refresh">`, pre-existing `<base>`, `on*` event handlers, `srcdoc`, and `javascript:`/`vbscript:`/`data:text/html` URLs stripped server-side and a properly escaped `<base href="...">` injected for safe `<iframe sandbox="allow-same-origin" srcdoc="...">` preview.

```bash
# Inspect live console logs, JS errors, fetch waterfall, and layout boxes
curl -s 'http://127.0.0.1:8787/api/v1/instances/<INSTANCE_ID>/diagnostics?max_boxes=250'

# Fetch raw + sanitized DOM preview
curl -s http://127.0.0.1:8787/api/v1/instances/<INSTANCE_ID>/preview
```
