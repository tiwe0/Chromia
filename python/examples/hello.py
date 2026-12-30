"""Minimal Chromia Python quickstart.

    maturin develop --release -m crates/chromia_py/Cargo.toml
    python python/examples/hello.py [url]
"""

from __future__ import annotations

import sys

from chromia import Browser, Profile, Verdict

url = sys.argv[1] if len(sys.argv) > 1 else "https://example.com"

with Browser(
    profile=Profile.chrome(),
    block_resource_types=["image", "media", "font"],
) as b:
    page = b.navigate(url, timeout_ms=30_000)
    print(f"url      : {page.url}")
    print(f"title    : {page.title}")
    print(f"bytes    : {len(page.html)}")
    print(f"verdict  : {page.verdict}")
    print(f"h1       : {page.query_text('h1')}")
    print(f"ua       : {page.evaluate('navigator.userAgent')}")
    print(f"async js : {page.evaluate('Promise.resolve(21 * 2)', await_promise=True)}")
    print(f"stats    : {b.bandwidth_stats()}")

    if page.verdict == Verdict.PASS:
        print("=> real content rendered")
    elif page.is_challenge:
        print("=> blocked by an anti-bot challenge")
    else:
        print(f"=> {page.verdict} (rendered, but a thin/SPA shell)")
