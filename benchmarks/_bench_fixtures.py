"""Deterministic local HTTP fixture server for Chromia benchmarks.

Serves reproducible, zero-network-jitter fixtures matching the v0.3.3 reference
baseline:
  - ``/blank``: minimal document for Scenario A cold-start timing
  - ``/b1``: static article (~221 DOM nodes, ~45 CSS rules)
  - ``/b2``: heavy Tailwind v4-style flex SPA (~3,151 DOM nodes, 3,009 CSS
    rules, depth 16) with ``window.__benchStep(i)`` virtualized feed churn
  - ``/b3``: 500 structured product cards for JS vs native ``/extract``
  - ``/tab_mix?id=N``: alternating B1/B2 pages for Scenario D scaling
"""

from __future__ import annotations

import http.server
import re
import threading
from typing import Any, Dict, List


def build_fixtures() -> Dict[str, bytes]:
    blank = b"<!doctype html><html><head><title>blank</title></head><body></body></html>"

    # B1: Static article (~221 DOM nodes, moderate CSS)
    b1_css = """
    * { box-sizing: border-box; }
    body { margin: 0; font-family: -apple-system, sans-serif; color: #111; background: #fafafa; line-height: 1.6; }
    header { background: #1e293b; color: #fff; padding: 16px 24px; display: flex; justify-content: space-between; }
    nav a { color: #cbd5e1; margin-right: 16px; text-decoration: none; }
    .layout { max-width: 1100px; margin: 24px auto; display: flex; gap: 24px; padding: 0 16px; }
    main { flex: 1; background: #fff; padding: 24px; border-radius: 8px; }
    aside { width: 280px; background: #fff; padding: 16px; border-radius: 8px; }
    article h1 { font-size: 28px; margin: 0 0 12px; }
    article h2 { font-size: 20px; margin: 20px 0 8px; }
    article p { margin: 0 0 12px; }
    .tag { display: inline-block; padding: 2px 8px; background: #e2e8f0; border-radius: 4px; margin-right: 6px; font-size: 12px; }
    .meta { color: #64748b; font-size: 14px; margin-bottom: 16px; }
    footer { text-align: center; padding: 24px; color: #64748b; font-size: 13px; }
    """ + "\n".join(
        f".art-util-{i} {{ padding: {i % 8}px; margin-bottom: {i % 6}px; }}" for i in range(32)
    )

    b1_sections = [
        (
            f'<section class="art-util-{s}"><h2>Section {s + 1}: Deterministic Browser Layout</h2>'
            f"<p>Paragraph {s + 1}A describes CSS cascade, Taffy flexbox layout, and DOM extraction throughput across modern browser engines.</p>"
            f"<p>Paragraph {s + 1}B measures steady-state memory, process overhead, and parsing latency with <strong>zero network jitter</strong>.</p>"
            f"<ul><li>Metric {s}-1: RSS and PSS</li><li>Metric {s}-2: CPU time</li><li>Metric {s}-3: Wall latency</li></ul></section>"
        )
        for s in range(18)
    ]
    b1_html = (
        "<!doctype html><html><head><meta charset='utf-8'><title>B1 Static Article Benchmark</title>"
        f"<style>{b1_css}</style></head><body>"
        "<header><div class='brand'>BenchNews</div><nav>"
        + "".join(f"<a href='/nav/{i}'>Topic {i}</a>" for i in range(8))
        + "</nav></header><div class='layout'><main><article>"
        "<h1>B1 Deterministic Static Article</h1>"
        "<div class='meta'><span>By Bench Author</span> &middot; <time>2026-12-31</time></div>"
        "<div class='tags'>"
        + "".join(f"<span class='tag'>tag-{i}</span>" for i in range(6))
        + "</div>"
        + "".join(b1_sections)
        + "</article></main><aside><h3>Related</h3><ul>"
        + "".join(f"<li><a href='/rel/{i}'>Related Link {i}</a></li>" for i in range(12))
        + "</ul></aside></div><footer>BenchNews</footer></body></html>"
    )

    # B2: Heavy SPA / Tailwind v4-style flex DOM (~3,151 nodes, 3,009 CSS rules, depth 16)
    b2_rules: List[str] = [
        "* { box-sizing: border-box; }",
        "html, body { margin: 0; padding: 0; height: 100%; font-family: -apple-system, sans-serif; }",
        ".flex { display: flex; } .flex-col { flex-direction: column; } .flex-row { flex-direction: row; }",
        ".items-center { align-items: center; } .justify-between { justify-content: space-between; }",
        ".gap-2 { gap: 8px; } .gap-3 { gap: 12px; } .p-3 { padding: 12px; } .p-4 { padding: 16px; }",
        ".w-full { width: 100%; } .min-w-0 { min-width: 0; } .flex-1 { flex: 1 1 0%; }",
        ".border-b { border-bottom: 1px solid #e5e7eb; } .rounded { border-radius: 8px; }",
        ".fixed-hdr { position: fixed; top: 0; left: 0; right: 0; height: 52px; background: #fff; z-index: 10; }",
        ".feed-wrap { padding-top: 60px; max-width: 680px; margin: 0 auto; }",
        ".card { display: flex; flex-direction: column; padding: 12px; border-bottom: 1px solid #e5e7eb; min-height: 120px; }",
        ".avatar { width: 40px; height: 40px; border-radius: 9999px; background: #cbd5e1; flex-shrink: 0; }",
        ".badge { display: inline-flex; padding: 2px 6px; font-size: 12px; border-radius: 4px; background: #f1f5f9; }",
    ]
    for k in range(7):
        b2_rules.append(
            f".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *)) {{ padding-top: {k}px; }}"
        )
    for k in range(3):
        b2_rules.append(f'[dir="rtl"] * {{ margin-right: {k}px; }}')
    b2_rules.append('[data-truncated-list="x"] > :has(>[data-popup-open]) { display: flex; }')
    b2_rules.append(
        r'.\[\&_:has\(iframe\,\[role\=button\]\)\]\:size-full\! :has(iframe, [role=button]) { width: 100%; height: 100%; }'
    )
    for k in range(12):
        b2_rules.append(f":is(.tw-c-{k} > *) {{ min-width: {k}px; }}")
        b2_rules.append(f":where(.space-y-{k} > :not(:last-child)) {{ margin-bottom: {k * 2}px; }}")

    idx = len(b2_rules)
    while len(b2_rules) < 3000:
        if idx % 7 == 0:
            b2_rules.append(f".grp-{idx} .ch-{idx} {{ display: flex; padding: {idx % 12}px; }}")
        elif idx % 5 == 0:
            b2_rules.append(f"[data-slot='s{idx}'] {{ min-height: {16 + (idx % 32)}px; }}")
        else:
            b2_rules.append(f".tw-u-{idx} {{ margin-top: {idx % 16}px; padding-left: {idx % 12}px; }}")
        idx += 1

    def make_card_html(cid: int) -> str:
        actions = "".join(
            f"<button class='badge tw-u-{a + 50}' data-act='{a}'><span>A{a}</span><span>{cid * 3 + a}</span></button>"
            for a in range(5)
        )
        tags = "".join(
            f"<span class='badge tw-u-{t + 80}'><span>#tag{t}</span></span>"
            for t in range(4)
        )
        meta = "".join(
            f"<span class='tw-u-{m + 100}'><em>m{m}</em></span>"
            for m in range(4)
        )
        return (
            f"<article class='card flex flex-col gap-2' data-card-id='{cid}'>"
            "<div class='flex flex-row gap-3 items-center'>"
            "<div class='avatar'><span>AV</span></div>"
            "<div class='flex flex-col flex-1 min-w-0'>"
            "<div class='flex flex-row justify-between items-center'>"
            f"<a href='/user/{cid}/status/{100000 + cid}' class='tw-u-120'><strong>User {cid}</strong><span>@u{cid}</span></a>"
            "<time class='tw-u-121'>2026-12-31</time></div>"
            f"<div class='flex flex-row gap-2'>{meta}</div>"
            "</div></div>"
            f"<div class='flex flex-col gap-2 p-3'><p class='tw-u-130'>Card {cid} content payload simulating a realistic SPA social feed item with nested flex containers.</p>"
            f"<div class='flex flex-row gap-2'>{tags}</div></div>"
            f"<div class='flex flex-row justify-between items-center'>{actions}</div>"
            "</article>"
        )

    open_nest = "".join(
        f"<div class='flex flex-col w-full min-w-0 tw-u-{20 + d}' data-depth='{d}'>" for d in range(11)
    )
    close_nest = "</div>" * 11
    cards_html = "".join(make_card_html(i) for i in range(68))

    b2_script = """
    window.__cardSeq = 1000;
    window.__makeCard = function(cid) {
        const art = document.createElement('article');
        art.className = 'card flex flex-col gap-2';
        art.setAttribute('data-card-id', String(cid));
        let acts = '';
        for (let a = 0; a < 5; a++) acts += `<button class="badge tw-u-${a+50}" data-act="${a}"><span>A${a}</span><span>${cid*3+a}</span></button>`;
        let tags = '';
        for (let t = 0; t < 4; t++) tags += `<span class="badge tw-u-${t+80}"><span>#tag${t}</span></span>`;
        let meta = '';
        for (let m = 0; m < 4; m++) meta += `<span class="tw-u-${m+100}"><em>m${m}</em></span>`;
        art.innerHTML =
            `<div class="flex flex-row gap-3 items-center"><div class="avatar"><span>AV</span></div>` +
            `<div class="flex flex-col flex-1 min-w-0"><div class="flex flex-row justify-between items-center">` +
            `<a href="/user/${cid}/status/${100000+cid}" class="tw-u-120"><strong>User ${cid}</strong><span>@u${cid}</span></a>` +
            `<time class="tw-u-121">2026-12-31</time></div><div class="flex flex-row gap-2">${meta}</div></div></div>` +
            `<div class="flex flex-col gap-2 p-3"><p class="tw-u-130">Card ${cid} virtualized feed update payload.</p>` +
            `<div class="flex flex-row gap-2">${tags}</div></div>` +
            `<div class="flex flex-row justify-between items-center">${acts}</div>`;
        return art;
    };
    window.__benchStep = function(i) {
        const feed = document.getElementById('feed');
        const first = feed.firstElementChild;
        if (first) feed.removeChild(first);
        const added = window.__makeCard(window.__cardSeq++);
        feed.appendChild(added);
        const arts = feed.children;
        let topSum = 0;
        for (let k = 0; k < Math.min(5, arts.length); k++) {
            topSum += arts[k].getBoundingClientRect().top;
        }
        return {
            step: i,
            cards: arts.length,
            topSum: Math.round(topSum),
            scrollY: Math.round(window.scrollY),
            scrollH: document.documentElement.scrollHeight
        };
    };
    """

    b2_html = (
        "<!doctype html><html><head><meta charset='utf-8'><title>B2 Heavy SPA Tailwind Benchmark</title>"
        f"<style>{''.join(b2_rules)}</style></head><body>"
        "<header class='fixed-hdr flex items-center justify-between p-4'><span>Feed</span><span>Bench</span></header>"
        f"<div class='feed-wrap'>{open_nest}<main id='feed' class='flex flex-col gap-2'>{cards_html}</main>{close_nest}</div>"
        f"<script>{b2_script}</script></body></html>"
    )

    # B3: 500 structured product cards
    b3_cards = "".join(
        f"<div class='product-card' data-sku='SKU-{i:04d}'>"
        f"<h3 class='title'>Widget Pro Model {i}</h3>"
        f"<span class='price'>${19 + (i % 200)}.99</span>"
        f"<span class='rating'>{4 + (i % 10) / 10:.1f}</span>"
        f"<a class='buy-link' href='/product/{i}'>Buy #{i}</a>"
        "</div>"
        for i in range(500)
    )
    b3_html = (
        "<!doctype html><html><head><meta charset='utf-8'><title>B3 Product Catalog 500</title>"
        "<style>.grid{display:flex;flex-wrap:wrap;gap:12px}.product-card{width:220px;padding:10px;border:1px solid #ddd}</style>"
        f"</head><body><div class='grid'>{b3_cards}</div></body></html>"
    )

    return {
        "/blank": blank,
        "/b1": b1_html.encode("utf-8"),
        "/b2": b2_html.encode("utf-8"),
        "/b3": b3_html.encode("utf-8"),
    }


class _HighBacklogThreadingHTTPServer(http.server.ThreadingHTTPServer):
    """Avoid Linux 1 s TCP SYN retransmit when 20+ concurrent tabs burst onto localhost."""

    request_queue_size = 128
    allow_reuse_address = True


class BenchHttpServer:
    """Thread-per-request local HTTP fixture server bound to 127.0.0.1:0."""

    def __init__(self) -> None:
        fixtures = build_fixtures()

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:
                path = self.path.split("?", 1)[0]
                if path == "/tab_mix":
                    m = re.search(r"id=(\d+)", self.path)
                    idx = int(m.group(1)) if m else 0
                    body = fixtures["/b1"] if (idx % 2 == 0) else fixtures["/b2"]
                else:
                    body = fixtures.get(path)
                if body is None:
                    self.send_response(404)
                    self.end_headers()
                    return
                self.send_response(200)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args: Any) -> None:
                pass

        self.srv = _HighBacklogThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = int(self.srv.server_address[1])
        self.base = f"http://127.0.0.1:{self.port}"
        self._thread = threading.Thread(target=self.srv.serve_forever, daemon=True)

    def start(self) -> None:
        self._thread.start()

    def stop(self) -> None:
        self.srv.shutdown()
        self.srv.server_close()
