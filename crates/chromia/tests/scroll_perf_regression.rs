//! Performance & correctness regression tests for post-scroll layout geometry:
//! 1. O(1) `LayoutEngine::is_in_fixed_subtree` lookup in `getBoundingClientRect`
//!    and `scrollIntoView` (eliminates O(depth × rules) JS `getComputedStyle`
//!    ancestor scans when `scrollY > 0`).
//! 2. Property-first rule filtering & specificity pruning in CSSOM
//!    `stylesheet_value_for_node` (`getComputedStyle(el).prop` on 5,000-rule SPAs).
//! 3. `scrollHeight` on `height: 100%` SPA roots overflowing past the viewport
//!    (`max_scroll_y > 0` for `Page::scroll`).
//! 4. `position: fixed` element + nested descendant invariance at `scrollY > 0`.

use std::time::Instant;

use chromia::Page;
use chromia::host::ScrollOptions;
use chromia::stealth::presets::chrome_160_macos;
use serde_json::Value;

fn build_heavy_spa_html(rule_count: usize, nesting_depth: usize, card_count: usize) -> String {
    let mut css = String::with_capacity(rule_count * 48 + 512);
    css.push_str(
        "html, body { margin: 0; height: 100%; }\n\
         #fixed-header { position: fixed; top: 12px; left: 10px; width: 240px; height: 40px; }\n\
         #fixed-badge { display: block; width: 80px; height: 20px; }\n\
         .card { display: flex; width: 600px; height: 120px; margin-bottom: 12px; }\n",
    );
    for i in 0..rule_count {
        css.push_str(&format!(
            ".tw-u-{i} {{ color: #{:06x}; padding-left: {}px; }}\n",
            i & 0x00ff_ffff,
            i % 16
        ));
    }

    let mut body = String::with_capacity(card_count * 128 + nesting_depth * 64 + 256);
    body.push_str(
        "<header id=\"fixed-header\"><div class=\"inner\"><span id=\"fixed-badge\">Pinned</span></div></header>",
    );
    for d in 0..nesting_depth {
        body.push_str(&format!("<div class=\"wrap d-{d}\">"));
    }
    for c in 0..card_count {
        body.push_str(&format!(
            "<article class=\"card tw-u-{}\" data-idx=\"{c}\"><div class=\"body\">Card {c}</div></article>",
            c % rule_count
        ));
    }
    for _ in 0..nesting_depth {
        body.push_str("</div>");
    }

    format!("<!doctype html><html><head><style>{css}</style></head><body>{body}</body></html>")
}

#[tokio::test]
async fn heavy_spa_scroll_and_get_bounding_client_rect_stay_fast_and_fixed_invariant() {
    let html = build_heavy_spa_html(5_000, 30, 50);
    let mut page =
        Page::from_html_with_url(&html, "https://spa.test/feed", Some(chrome_160_macos()))
            .await
            .expect("build heavy SPA page");

    // Register an IntersectionObserver over all 50 deeply nested cards to mimic
    // a real React virtualizer calling getBoundingClientRect() on scroll.
    let init: Value = page
        .evaluate_json(
            r#"(() => {
                window.__ioHits = 0;
                const io = new IntersectionObserver((entries) => {
                    window.__ioHits += entries.length;
                });
                const cards = Array.from(document.querySelectorAll('article.card'));
                for (const c of cards) io.observe(c);
                window.addEventListener('scroll', () => {
                    for (let i = 0; i < 20; i++) {
                        cards[i].getBoundingClientRect();
                    }
                });
                return {
                    cards: cards.length,
                    docScrollH: document.documentElement.scrollHeight,
                    bodyScrollH: document.body.scrollHeight,
                    innerH: window.innerHeight,
                    fixedTop0: document.getElementById('fixed-header').getBoundingClientRect().top,
                    badgeTop0: document.getElementById('fixed-badge').getBoundingClientRect().top,
                    card0Top0: cards[0].getBoundingClientRect().top,
                };
            })()"#,
        )
        .expect("init probe");

    assert_eq!(init["cards"], 50);
    let inner_h = init["innerH"].as_f64().unwrap();
    let doc_scroll_h = init["docScrollH"].as_f64().unwrap();
    assert!(
        doc_scroll_h > inner_h * 4.0,
        "height: 100% SPA root must report full overflowing scrollHeight (> 4x viewport), got {doc_scroll_h} vs innerH {inner_h}"
    );
    assert!((init["fixedTop0"].as_f64().unwrap() - 12.0).abs() < 2.0);
    assert!((init["badgeTop0"].as_f64().unwrap() - 12.0).abs() < 2.0);

    // Native scroll() to scrollY = 700 must complete well under 500ms even with
    // scroll listeners + 5,000 CSS rules + 30-level deep tree + IntersectionObserver.
    let scroll_started = Instant::now();
    let scroll_res = page
        .scroll(&ScrollOptions {
            delta_y: 700.0,
            humanize: false,
            ..Default::default()
        })
        .await
        .expect("native scroll");
    let scroll_elapsed = scroll_started.elapsed();
    assert!(
        scroll_res.scroll_y >= 699.0,
        "expected scroll_y >= 700, got {scroll_res:?}"
    );
    assert!(
        scroll_res.max_scroll_y > 3000.0,
        "expected max_scroll_y > 3000 on overflowing height:100% SPA, got {scroll_res:?}"
    );
    assert!(
        scroll_elapsed.as_millis() < 500,
        "native scroll took {:?} (expected < 500ms)",
        scroll_elapsed
    );

    // 100x getBoundingClientRect() + 50x getComputedStyle().position at scrollY = 700
    // must complete well under 500ms AND keep position:fixed + descendant pinned.
    let rect_started = Instant::now();
    let post: Value = page
        .evaluate_json(
            r#"(() => {
                const cards = document.querySelectorAll('article.card');
                const fixedHdr = document.getElementById('fixed-header');
                const fixedBadge = document.getElementById('fixed-badge');
                let sum = 0;
                for (let i = 0; i < 100; i++) {
                    sum += cards[i % cards.length].getBoundingClientRect().top;
                }
                let posMatches = 0;
                for (let i = 0; i < 50; i++) {
                    if (getComputedStyle(cards[i]).position === 'static') posMatches++;
                }
                return {
                    scrollY: window.scrollY,
                    sumFinite: Number.isFinite(sum),
                    posMatches,
                    fixedTop: fixedHdr.getBoundingClientRect().top,
                    badgeTop: fixedBadge.getBoundingClientRect().top,
                    card0Top: cards[0].getBoundingClientRect().top,
                    fixedPos: getComputedStyle(fixedHdr).position,
                };
            })()"#,
        )
        .expect("post-scroll probe");
    let rect_elapsed = rect_started.elapsed();

    assert!(
        rect_elapsed.as_millis() < 500,
        "100x getBoundingClientRect + 50x getComputedStyle at scrollY=700 took {:?} (expected < 500ms)",
        rect_elapsed
    );
    assert_eq!(post["sumFinite"], true);
    assert_eq!(post["posMatches"], 50);
    assert_eq!(post["fixedPos"], "fixed");
    assert!(
        (post["fixedTop"].as_f64().unwrap() - 12.0).abs() < 2.0,
        "position:fixed element shifted after scroll: {post}"
    );
    assert!(
        (post["badgeTop"].as_f64().unwrap() - 12.0).abs() < 2.0,
        "descendant of position:fixed shifted after scroll: {post}"
    );
    let expected_card0_top = init["card0Top0"].as_f64().unwrap() - 700.0;
    assert!(
        (post["card0Top"].as_f64().unwrap() - expected_card0_top).abs() < 2.0,
        "normal card top did not shift by -scrollY: expected {expected_card0_top}, got {post}"
    );

    // Mutate an unrelated DOM node (dirtying layout, NOT stylesheets) and confirm
    // cached CSS rules are reused without re-parsing 5,000 rules.
    let mut_started = Instant::now();
    let after_mut: Value = page
        .evaluate_json(
            r#"(() => {
                const c0 = document.querySelector('article.card');
                c0.setAttribute('data-seen', '1');
                const top = c0.getBoundingClientRect().top;
                const pos = getComputedStyle(c0).position;
                return { top, pos };
            })()"#,
        )
        .expect("post-mutation probe");
    let mut_elapsed = mut_started.elapsed();
    assert_eq!(after_mut["pos"], "static");
    assert!(
        mut_elapsed.as_millis() < 500,
        "post-DOM-mutation rect + computedStyle took {:?} (expected < 500ms)",
        mut_elapsed
    );
}

#[tokio::test]
async fn scroll_height_clips_overflow_hidden_descendants_and_propagates_body_scroll() {
    // 1. An `overflow: hidden` inner box must report its full internal
    //    `scrollHeight`/`scrollWidth` on itself without bleeding into
    //    `document.documentElement.scrollHeight`/`scrollWidth`, while an
    //    `overflow-x: hidden` container clips X independently of Y.
    let clipped_html = r#"<!doctype html>
<html>
<head>
  <style>
    html, body { margin: 0; }
    #clip-both { width: 200px; height: 120px; overflow: hidden; }
    #clip-both-inner { width: 3000px; height: 5000px; }
    #clip-x { width: 300px; overflow-x: hidden; }
    #clip-x-inner { width: 4000px; height: 180px; }
  </style>
</head>
<body>
  <div id="clip-both"><div id="clip-both-inner"></div></div>
  <div id="clip-x"><div id="clip-x-inner"></div></div>
</body>
</html>"#;

    let mut clipped_page =
        Page::from_html_with_url(clipped_html, "https://clip.test/", Some(chrome_160_macos()))
            .await
            .expect("clipped page");

    let c: Value = clipped_page
        .evaluate_json(
            r#"(() => ({
                innerH: window.innerHeight,
                innerW: window.innerWidth,
                docScrollH: document.documentElement.scrollHeight,
                docScrollW: document.documentElement.scrollWidth,
                clipBothH: document.getElementById('clip-both').scrollHeight,
                clipBothW: document.getElementById('clip-both').scrollWidth,
                clipXW: document.getElementById('clip-x').scrollWidth,
            }))()"#,
        )
        .expect("clipped probe");

    let inner_h = c["innerH"].as_f64().unwrap();
    let inner_w = c["innerW"].as_f64().unwrap();
    assert!(
        c["clipBothH"].as_f64().unwrap() >= 5000.0,
        "clipped element's own scrollHeight must reflect its 5000px child: {c}"
    );
    assert!(
        c["clipBothW"].as_f64().unwrap() >= 3000.0,
        "clipped element's own scrollWidth must reflect its 3000px child: {c}"
    );
    assert!(
        c["clipXW"].as_f64().unwrap() >= 4000.0,
        "overflow-x:hidden element's own scrollWidth must reflect its 4000px child: {c}"
    );
    assert!(
        c["docScrollH"].as_f64().unwrap() <= inner_h + 2.0,
        "overflow:hidden child must NOT inflate documentElement.scrollHeight: {c}"
    );
    assert!(
        c["docScrollW"].as_f64().unwrap() <= inner_w + 2.0,
        "overflow-x:hidden child must NOT inflate documentElement.scrollWidth: {c}"
    );

    // 2. CSS Overflow §3: `<body style="height: 100%; overflow-y: scroll">`
    //    propagates overflow to the viewport (`<html>`) rather than trapping it.
    let body_scroll_html = r#"<!doctype html>
<html>
<head>
  <style>
    html { margin: 0; height: 100%; }
    body { margin: 0; height: 100%; overflow-y: scroll; }
    #tall { height: 2600px; width: 400px; }
  </style>
</head>
<body>
  <div id="tall">Tall Body Content</div>
</body>
</html>"#;

    let mut body_page = Page::from_html_with_url(
        body_scroll_html,
        "https://body-scroll.test/",
        Some(chrome_160_macos()),
    )
    .await
    .expect("body scroll page");

    let b: Value = body_page
        .evaluate_json(
            r#"(() => ({
                docScrollH: document.documentElement.scrollHeight,
                bodyScrollH: document.body.scrollHeight,
            }))()"#,
        )
        .expect("body scroll probe");

    assert!(
        b["docScrollH"].as_f64().unwrap() >= 2600.0,
        "body overflow-y:scroll must propagate scrollHeight to documentElement: {b}"
    );
    assert!(
        b["bodyScrollH"].as_f64().unwrap() >= 2600.0,
        "body scrollHeight must reflect tall content: {b}"
    );
}
