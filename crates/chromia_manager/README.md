<p align="center">
  <img src="../../assets/logo.png" alt="Chromia" width="96" />
</p>

# `chromia_manager` (`v0.3.4`)

Versioned HTTP REST (`/api/v1`) + WebSocket JSON-RPC (`/ws` & `/ws/instances/{id}`)
multi-instance control plane for **Chromia**, covering persistent profiles,
Bayesian fingerprint generation, multi-tab browser contexts, HTTP network
capture/mocking/V8-free `request`, per-instance cross-tab `SubresourceCache`,
Σ-Λ humanized interactions, WebSocket bypass capture, base64 file uploads &
download stream capture, unified `iframe` targeting, and an opt-in Debug
Web Inspector (`/ui`).

Machine-readable wire contracts:
- **OpenAPI 3.1.0**: [`docs/api/openapi.yaml`](../../docs/api/openapi.yaml) (modularized with `openapi-paths-*.yaml` & `openapi-schemas*.yaml` — **85 paths / 95 operations**)
- **WebSocket JSON-RPC Schema (Draft 2020-12)**: [`docs/api/ws-schema.json`](../../docs/api/ws-schema.json) (**68 methods**)

## Configuration

CLI flags override environment variables.

| Environment Variable | CLI Flag | Default | Description |
| --- | --- | --- | --- |
| `CHROMIA_BIND` | `--bind <ADDR>` | `127.0.0.1:8787` | Socket address to listen on |
| `CHROMIA_DATA_DIR` | `--data-dir <PATH>` | `./.chromia_data` | Directory for persistent `FsProfileStore` profiles |
| `CHROMIA_MAX_INSTANCES` | `--max-instances <N>` | `16` | Maximum concurrent browser instances |
| `CHROMIA_API_TOKEN` | `--api-token <TOKEN>` | *(disabled)* | Optional constant-time Bearer token for `/api/v1/*` and `/ws*` |
| `CHROMIA_GEO_PROBE_URL` | `--geo-probe-url <URLS>` | *(engine defaults)* | Comma-separated GeoIP probe endpoint URL(s) |
| `CHROMIA_NAV_TIMEOUT_MS` | `--nav-timeout-ms <MS>` | `30000` | Default per-navigation timeout in ms (`1..=86400000`) |
| `CHROMIA_DEFAULT_PROXY` / `CHROMIA_PROXY` | `--default-proxy <URL>` | *(auto-detect)* | Explicit server-wide default proxy unless overridden or `direct: true` |
| `CHROMIA_NO_SYSTEM_PROXY=1` | `--no-system-proxy` | *(auto-detect)* | Disable ambient `HTTP(S)_PROXY`/`ALL_PROXY` and OS system proxy discovery |
| `RUST_LOG` | — | `chromia_manager=info,tower_http=info` | Tracing filter |

Launch the server:

```bash
CHROMIA_BIND=127.0.0.1:8787 \
CHROMIA_DATA_DIR=/var/lib/chromia \
CHROMIA_MAX_INSTANCES=16 \
CHROMIA_API_TOKEN=super-secret-token \
cargo run --release -p chromia_manager --bin chromia-manager
```

## Authentication & Error Format

When `--api-token` / `CHROMIA_API_TOKEN` is set:
- `GET /health` and static `/ui` shell assets remain public.
- All `/api/v1/*` and `/ws*` routes require constant-time verified
  `Authorization: Bearer <token>` (WebSockets also accept `?token=<percent-encoded-token>`).

All REST errors return a uniform credential-redacted JSON envelope:

```json
{
  "error": {
    "code": "frame_not_found",
    "message": "frame not found matching name='missing'"
  }
}
```

Common error codes: `unauthorized` (`401`), `not_found` / `element_not_found` /
`frame_not_found` (`404`), `already_exists` / `profile_in_use` / `no_page` /
`navigation_cancelled` (`409`), `invalid_fingerprint` (`422`),
`capacity_exceeded` / `too_many_tabs` (`429`), `filesystem_path_forbidden` /
`invalid_proxy` / `invalid_frame_target` (`400`), `geo_probe_failed` (`502`),
`navigation_timeout` / `evaluate_timeout` / `wait_timeout` (`504`).

## REST API Surface (`/api/v1` — 85 Paths / 95 Operations)

See [`docs/api/openapi.yaml`](../../docs/api/openapi.yaml) for full schemas and bounds.

| Area | Endpoints | Summary |
| --- | --- | --- |
| Health | `GET /health` | Server version, active/max instances, `debug_enabled`, redacted `default_proxy`. |
| Fingerprints | `POST /api/v1/fingerprints/generate` | Sample a validated Bayesian `StealthProfile` (`operating_systems`, `browsers`, `seed`). |
| Profiles | `POST\|GET /api/v1/profiles`, `GET\|PUT\|DELETE /api/v1/profiles/{id}`, `GET\|PUT /api/v1/profiles/{id}/state` | Persistent `FsProfileStore` CRUD and stored cookies / `localStorage` / `IndexedDB`. |
| Instances | `POST\|GET /api/v1/instances`, `GET\|DELETE /api/v1/instances/{id}` | Launch (`profile_id` or `generate`/`preset`/`fingerprint`, `proxy`, `direct`, `auto_calibrate_geo`, `max_tabs`, `network_rules`, `block_resource_types`, `disable_subresource_cache`), inspect, and destroy (`?save_state=true`). |
| Page & Frames | `GET .../frames`, `POST .../{navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files}` | Navigate (with SPA waits), enumerate iframes, run JS/Σ-Λ actions (all 10 accept optional `frame?: FrameTarget`), and inject base64 uploads. |
| Structured Eval, Extract & Locators | `POST .../{evaluate_json,extract,locator/{count,inspect,scroll_into_view,click,hover,type,press,select_option,wait_for,handle},handle/{valid,inspect,scroll_into_view,click,hover}}` *(and `/tabs/{tab_id}/...`)* | JSON results straight from V8, batch extraction, chained `LocatorQuery` inspection and actions, and `ElementHandle` operations (`409 strict_mode_violation` / `stale_element`). |
| Multi-Tab | `GET\|POST .../tabs`, `GET\|DELETE .../tabs/{tab_id}`, `GET .../tabs/{tab_id}/frames`, `POST .../tabs/{tab_id}/{activate,navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files}` | Full multi-tab, interaction, file upload, and iframe control inside `SharedBrowserContext`. |
| Network, WS & HTTP | `GET\|PUT .../network/rules`, `GET .../network/{captured,ws/captured,stats}`, `POST .../{wait_for_response,wait_for_ws_frame,request}`, `DELETE .../network/cache` | HTTP/WS capture rules & policies, race-free waiters, V8-free `APIRequestContext`, bandwidth & `SubresourceCache` stats/clear. |
| Downloads | `GET\|DELETE .../downloads`, `POST .../wait_for_download` | Query/drain (`filename_pattern`/`filename_glob`/`filename_regex`), clear, or await captured downloads (`32` entries / `32 MiB` ring). |
| Session State | `GET .../state`, `POST .../state/{save,import}` | Live cookies, `localStorage`, and `IndexedDB` export, persist, and import. |
| Debug (`--features debug`) | `GET /ui`, `GET .../{diagnostics,preview}`, `GET .../tabs/{tab_id}/{diagnostics,preview}` | Embedded zero-CDN Web Inspector, console/fetch/layout diagnostics, sanitized HTML preview. |

> **Upload Security Contract (`POST .../set_input_files`)**: Route HTTP body
> cap is `48 MiB` (`16` files max, `16 MiB`/file, `32 MiB` cumulative decoded).
> Remote callers **must** supply `{ name, mime_type?, content_base64 }`; passing
> `path`, `file_path`, or `filepath` is rejected with `400 Bad Request`
> (`filesystem_path_forbidden`).

### Quick `curl` Walkthrough

```bash
# 1. Create an instance (Chrome 160 preset, blocking images & fonts)
INST=$(curl -s -X POST http://127.0.0.1:8787/api/v1/instances \
  -H 'Content-Type: application/json' \
  -d '{"preset":"chrome_160_windows","block_resource_types":["image","font"]}' | jq -r .id)

# 2. Navigate with SPA hydration wait
curl -s -X POST "http://127.0.0.1:8787/api/v1/instances/${INST}/navigate" \
  -H 'Content-Type: application/json' \
  -d '{"url":"https://news.ycombinator.com","wait_for_selector":".athing","timeout_ms":20000}'

# 3. Evaluate JS (or pass "frame": {"name": "checkout"} to target an iframe)
curl -s -X POST "http://127.0.0.1:8787/api/v1/instances/${INST}/evaluate" \
  -H 'Content-Type: application/json' \
  -d '{"script":"Promise.resolve(document.title)","await_promise":true}'

# 4. Clean up
curl -s -X DELETE "http://127.0.0.1:8787/api/v1/instances/${INST}?save_state=false"
```

## WebSocket Control Protocol (`/ws` & `/ws/instances/{id}` — 68 Methods)

Connect to `GET /ws` (multiplexed; pass `params.instance_id` or alias `params.id`)
or `GET /ws/instances/{id}` (auto-binds `{id}`; unknown IDs return HTTP `404`
before upgrade). Limits: `4 MiB` max message, `1 MiB` max frame, UTF-8 JSON text
frames only (binary frames return `invalid_frame`). Formal schema:
[`docs/api/ws-schema.json`](../../docs/api/ws-schema.json).

Envelope:
`{"id":"req-1","method":"...","params":{...}}` → `{"id":"req-1","ok":true,"result":{...}}`
(or `"ok":false,"error":{"code":"...","message":"..."}}`).

| Namespace | Methods |
| --- | --- |
| System | `ping` |
| Instances | `instance.create`, `instance.list`, `instance.info`, `instance.destroy` |
| Active Page | `page.{navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files,frames}` |
| Structured Eval, Extract, Locators & Handles | `evaluate_json`, `extract`, `locator_{count,inspect,scroll_into_view,click,hover,type,press,select_option,wait_for,resolve_handle}`, `handle_{is_valid,inspect,scroll_into_view,click,hover}` *(each accepts an optional `tab_id`)* |
| Tabs | `tab.{list,create,info,activate,close,navigate,evaluate,query,click,type,scroll,wait_for,hover,press,select_option,set_input_files,frames}` |
| Network & HTTP | `network.{set_rules,get_rules,captured,wait_for_response,ws_captured,wait_for_ws_frame,stats,clear_cache}`, `http.request` |
| Downloads & State | `downloads.{list,clear,wait}`, `state.{export,save,import}` |
| Debug (`--features debug`) | `debug.diagnostics`, `tab.diagnostics` |

## Debug Inspector (`--features debug`)

Disabled by default (`GET /health` reports `"debug_enabled": false` and
`/ui`, `/diagnostics`, `/preview` return `404`). Enable explicitly for local
debugging:

```bash
cargo run -p chromia_manager --features debug --bin chromia-manager -- \
  --bind 127.0.0.1:8787 --data-dir ./.chromia_data
```

Open `http://127.0.0.1:8787/ui` to inspect live console logs, JS errors, fetch
waterfalls, bounded layout boxes (`max_boxes` `1..=500`, default `250`), and
server-sanitized HTML previews.

## License

Dual-licensed under **GNU AGPL v3.0 or later (`AGPL-3.0-or-later`)** and a
**Commercial / OEM License** (see [`LICENSE`](../../LICENSE),
[`COMMERCIAL_LICENSE.md`](../../COMMERCIAL_LICENSE.md), and
[`THIRD_PARTY_NOTICES.md`](../../THIRD_PARTY_NOTICES.md)).
