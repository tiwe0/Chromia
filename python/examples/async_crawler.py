"""Asyncio crawler example demonstrating Wave A + C1 capabilities in Python.

Showcases:
- `AsyncBrowser` with `block_resource_types=["image", "media", "font"]`
- Zero-JS-leak `set_network_rules` JSON capture + concurrent `wait_for_response`
- V8-free hybrid `request()` reusing the live BoringSSL TLS/H2 + CookieJar session
- Cross-tab immutable `SubresourceCache` metrics (`subresource_cache_stats`)

Run after `maturin develop --release -m crates/chromia_py/Cargo.toml`:
    python python/examples/async_crawler.py
"""

from __future__ import annotations

import asyncio
import json
import sys

from chromia import AsyncBrowser, Profile


async def crawl(target_url: str, api_url: str) -> None:
    async with AsyncBrowser(
        profile=Profile.chrome_160_windows(),
        block_resource_types=["image", "media", "font"],
    ) as browser:
        # 1. Install a pure-Rust JSON response capture rule (zero JS footprint).
        await browser.set_network_rules(
            {
                "capture_rules": [
                    {
                        "id": "json-api",
                        "url_pattern": {"substring": "/api/"},
                        "content_types": ["application/json"],
                    }
                ],
                "policy": {
                    "block_resource_types": ["image", "media", "font"],
                },
            }
        )

        # 2. Navigate Tab 1 and warm the per-instance immutable subresource cache.
        page = await browser.navigate(target_url, timeout_ms=30_000)
        print(f"[tab-1] title={page.title!r} verdict={page.verdict!r} len={len(page.html)}")

        # 3. Open Tab 2 in the same BrowserContext (reuses cookies + SubresourceCache).
        tab2 = await browser.new_tab(target_url, timeout_ms=30_000)
        print(f"[tab-2] id={tab2.tab_id} cache={await browser.subresource_cache_stats()}")

        # 4. Run a fast V8-free API request reusing the exact TLS/proxy/CookieJar.
        api_resp = await browser.request(api_url, timeout_ms=15_000)
        print(f"[api]   status={api_resp['status']} duration_ms={api_resp['duration_ms']}")
        if api_resp.get("body_text"):
            parsed = json.loads(api_resp["body_text"])
            print(f"[api]   keys={list(parsed.keys())[:6]}")

        # 5. Inspect captured exchanges & cumulative bandwidth savings.
        captured = await browser.captured_responses(rule_id="json-api", drain=True)
        print(f"[cap]   captured={len(captured)} stats={await browser.bandwidth_stats()}")


def main() -> None:
    target = sys.argv[1] if len(sys.argv) > 1 else "https://crates.io/crates/tokio"
    api = sys.argv[2] if len(sys.argv) > 2 else "https://crates.io/api/v1/crates/tokio"
    asyncio.run(crawl(target, api))


if __name__ == "__main__":
    main()
