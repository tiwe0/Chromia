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
use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::state::DomState;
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

fn build_x_scale_virtualizer_html(rule_count: usize, tweet_count: usize) -> String {
    let mut css = String::with_capacity(rule_count * 64 + 2048);
    // Tailwind v4 preflight `:where(...)` / `:is(...)` + attribute selectors
    css.push_str(
        ":where(html, body, div, article, section, span, p, a, button) { box-sizing: border-box; margin: 0; }\n\
         :is(article, section) { display: flex; flex-direction: column; }\n\
         [hidden] { display: none; }\n\
         [data-testid=\"tweet\"] { width: 600px; padding: 12px; border-bottom: 1px solid #222; }\n\
         .tweet-card { display: flex; flex-direction: column; width: 600px; min-height: 110px; }\n\
         .tweet-row { display: flex; flex-direction: row; gap: 8px; }\n\
         .tweet-body { display: block; width: 520px; }\n\
         .tweet-actions { display: flex; gap: 16px; height: 24px; }\n\
         [data-collapsed=\"1\"] { display: none; }\n",
    );
    for i in 0..rule_count {
        match i % 5 {
            0 => css.push_str(&format!(
                ":where(.tw-v4-{i}, .tw-alt-{i}) {{ padding-left: {}px; color: #{:06x}; }}\n",
                i % 12,
                i & 0x00ff_ffff
            )),
            1 => css.push_str(&format!(
                ":is(.tw-w-{i}, .tw-h-{i}) {{ margin-top: {}px; }}\n",
                i % 8
            )),
            2 => css.push_str(&format!(
                "[data-slot=\"s-{i}\"] {{ padding-right: {}px; }}\n",
                i % 6
            )),
            _ => css.push_str(&format!(
                ".tw-u-{i} {{ color: #{:06x}; padding-top: {}px; }}\n",
                i & 0x00ff_ffff,
                i % 10
            )),
        }
    }

    // Each tweet card has ~11 elements -> 300 cards >= 3,300 DOM nodes
    let mut body = String::with_capacity(tweet_count * 420 + 256);
    body.push_str("<main id=\"timeline\">");
    for t in 0..tweet_count {
        let u = t % rule_count;
        body.push_str(&format!(
            "<div class=\"cell\" data-idx=\"{t}\" style=\"transform: translateY({}px);\">\
               <article class=\"tweet-card tw-u-{u}\" data-testid=\"tweet\">\
                 <div class=\"tweet-row\">\
                   <div class=\"avatar\"><span>A</span></div>\
                   <div class=\"tweet-body\">\
                     <header><span class=\"author\">User {t}</span><span class=\"handle\">@u{t}</span></header>\
                     <p class=\"text\">Post body number {t} with realistic timeline text.</p>\
                     <div class=\"tweet-actions\"><button>R</button><button>RT</button><button>L</button></div>\
                   </div>\
                 </div>\
               </article>\
             </div>",
            t * 120
        ));
    }
    body.push_str("</main>");
    format!("<!doctype html><html><head><style>{css}</style></head><body>{body}</body></html>")
}

#[test]
fn x_scale_spurious_invalidation_zero_rebuilds_and_fast_structural_rebuilds() {
    let html = build_x_scale_virtualizer_html(6_500, 300);
    let dom = parse_html(&html);
    assert!(
        dom.len() >= 3_000,
        "expected >= 3,000 DOM nodes, got {}",
        dom.len()
    );

    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_macos()),
            ..Default::default()
        },
    );

    let layout_gen = |rt: &mut BrowserJsRuntime| -> u64 {
        rt.op_state()
            .borrow()
            .borrow::<DomState>()
            .layout_engine
            .generation()
    };

    // Prime initial layout & compiled rule index once.
    let initial: Value = serde_json::from_str(
        &rt.execute_script(
            "JSON.stringify((() => {\
                const cell = document.querySelector('.cell');\
                const art = cell.querySelector('article');\
                const r = art.getBoundingClientRect();\
                return { w: r.width, h: r.height };\
            })())",
            None,
        )
        .expect("prime layout"),
    )
    .expect("parse initial");
    assert!(initial["w"].as_f64().unwrap() >= 599.0);
    assert!(initial["h"].as_f64().unwrap() >= 109.0);

    let gen_before = layout_gen(&mut rt);

    // Paint-only inline styles, non-referenced data/aria attrs, no-op classList ops,
    // and off-DOM mutations MUST trigger ZERO LayoutEngine invalidations.
    let noop_started = Instant::now();
    let noop_res: Value = serde_json::from_str(
        &rt.execute_script(
            "JSON.stringify((() => {\
                const cells = document.querySelectorAll('.cell');\
                const cell = cells[0];\
                const art = cell.querySelector('article');\
                for (let i = 0; i < 40; i++) {\
                    cells[i].style.transform = `translateY(${i * 120 + 700}px)`;\
                    cells[i].style.opacity = '0.85';\
                    cells[i].style.color = 'rgb(15, 20, 25)';\
                    cells[i].style.pointerEvents = 'auto';\
                    cells[i].style.zIndex = String(i);\
                    cells[i].style.willChange = 'transform';\
                }\
                cell.setAttribute('style', 'transform: translateY(1400px); opacity: 0.5;');\
                art.setAttribute('data-foo', 'bar');\
                art.setAttribute('aria-label', 'Timeline post');\
                art.removeAttribute('data-foo');\
                art.removeAttribute('data-never-set');\
                art.classList.add('tweet-card');\
                art.classList.remove('not-present');\
                art.classList.toggle('tweet-card', true);\
                art.classList.toggle('not-present', false);\
                art.classList.replace('tweet-card', 'tweet-card');\
                art.setAttribute('class', art.getAttribute('class'));\
                const off = document.createElement('div');\
                off.style.width = '300px';\
                off.classList.add('tweet-card');\
                off.setAttribute('hidden', '');\
                const t0 = performance.now();\
                const r = art.getBoundingClientRect();\
                const dt = performance.now() - t0;\
                return { w: r.width, h: r.height, dt };\
            })())",
            None,
        )
        .expect("noop mutations"),
    )
    .expect("parse noop");
    let noop_elapsed = noop_started.elapsed();
    let gen_after_noop = layout_gen(&mut rt);

    assert_eq!(
        gen_after_noop, gen_before,
        "paint-only styles, unrelated attrs, no-op classList, and off-DOM writes must NOT dirty layout"
    );
    assert!(
        noop_res["dt"].as_f64().unwrap() < 2.0 && noop_elapsed.as_millis() < 150,
        "cached gBCR after spurious mutations should be instant: dt={}ms total={:?}",
        noop_res["dt"],
        noop_elapsed
    );

    // Repeating an identical layout-affecting inline write must only dirty ONCE.
    rt.execute_script(
        "document.querySelector('article').style.width = '540px';",
        None,
    )
    .expect("set width");
    let gen_after_width = layout_gen(&mut rt);
    assert!(gen_after_width > gen_before);
    rt.execute_script(
        "document.querySelector('article').style.width = '540px';",
        None,
    )
    .expect("repeat width");
    assert_eq!(
        layout_gen(&mut rt),
        gen_after_width,
        "no-op layout style write must not re-dirty layout"
    );

    // Attribute selector present in CSS (`[data-collapsed="1"] { display: none; }`)
    // MUST still invalidate layout and collapse bounding rect height to 0.
    let gen_before_collapse = layout_gen(&mut rt);
    let collapse: Value = serde_json::from_str(
        &rt.execute_script(
            "JSON.stringify((() => {\
                const art = document.querySelectorAll('article')[1];\
                const hBefore = art.getBoundingClientRect().height;\
                art.setAttribute('data-collapsed', '1');\
                const hCollapsed = art.getBoundingClientRect().height;\
                art.removeAttribute('data-collapsed');\
                const hRestored = art.getBoundingClientRect().height;\
                return { hBefore, hCollapsed, hRestored };\
            })())",
            None,
        )
        .expect("collapse probe"),
    )
    .expect("parse collapse");
    assert!(
        layout_gen(&mut rt) >= gen_before_collapse + 2,
        "CSS-referenced attribute set+remove must invalidate layout both times"
    );
    assert!(collapse["hBefore"].as_f64().unwrap() > 100.0);
    assert_eq!(collapse["hCollapsed"].as_f64().unwrap(), 0.0);
    assert!(collapse["hRestored"].as_f64().unwrap() > 100.0);

    // Inline fallback duplicates, CSS `/* ... */` comments, and clearing an
    // empty `style=""` attribute via `cssText = ""` must all behave accurately.
    let inline_edges: Value = serde_json::from_str(
        &rt.execute_script(
            "JSON.stringify((() => {\
                const art = document.querySelectorAll('article')[2];\
                art.setAttribute('style', 'width: 120px; width: fit-content;');\
                const w1 = art.getBoundingClientRect().width;\
                art.setAttribute('style', 'width: 310px; width: fit-content;');\
                const w2 = art.getBoundingClientRect().width;\
                art.setAttribute('style', '/* hide */ display: none');\
                const hHidden = art.getBoundingClientRect().height;\
                art.removeAttribute('style');\
                const hShown = art.getBoundingClientRect().height;\
                art.setAttribute('style', '');\
                const hadEmpty = art.hasAttribute('style');\
                art.style.cssText = '';\
                const stillHasAfterClear = art.hasAttribute('style');\
                return { w1, w2, hHidden, hShown, hadEmpty, stillHasAfterClear };\
            })())",
            None,
        )
        .expect("inline edges probe"),
    )
    .expect("parse inline edges");
    assert_eq!(inline_edges["w1"].as_f64().unwrap(), 120.0);
    assert_eq!(inline_edges["w2"].as_f64().unwrap(), 310.0);
    assert_eq!(inline_edges["hHidden"].as_f64().unwrap(), 0.0);
    assert!(inline_edges["hShown"].as_f64().unwrap() > 100.0);
    assert_eq!(inline_edges["hadEmpty"], true);
    assert_eq!(inline_edges["stillHasAfterClear"], false);

    // 10x genuine structural DOM appends + full gBCR rebuilds on 3,300+ nodes & 6,500+ rules.
    let rebuild_started = Instant::now();
    let rebuilds: Value = serde_json::from_str(
        &rt.execute_script(
            "JSON.stringify((() => {\
                const main = document.getElementById('timeline');\
                let lastH = 0;\
                for (let i = 0; i < 10; i++) {\
                    const cell = document.createElement('div');\
                    cell.className = 'cell';\
                    cell.innerHTML = `<article class=\"tweet-card tw-u-${i}\" data-testid=\"tweet\"><p>New ${i}</p></article>`;\
                    main.appendChild(cell);\
                    lastH = cell.firstElementChild.getBoundingClientRect().height;\
                }\
                return { lastH, totalCells: main.children.length };\
            })())",
            None,
        )
        .expect("10x structural rebuild"),
    )
    .expect("parse rebuilds");
    let rebuild_elapsed = rebuild_started.elapsed();
    assert_eq!(rebuilds["totalCells"], 310);
    assert!(rebuilds["lastH"].as_f64().unwrap() >= 109.0);
    let budget_ms: u128 = if cfg!(debug_assertions) { 1_500 } else { 250 };
    assert!(
        rebuild_elapsed.as_millis() < budget_ms,
        "10x structural layout rebuilds on 3,300+ nodes & 6,500+ rules took {:?} (budget < {budget_ms}ms)",
        rebuild_elapsed
    );
}

#[test]
fn tailwind_v4_deep_tree_ancestor_mask_and_child_buckets_stay_fast() {
    // Models the exact Tailwind v4 + X.com selector stress pattern:
    // - 7x `.x-commerce :not(:where(.not-x-commerce, .not-x-commerce *))`
    // - 3x `[dir="rtl"] *`
    // - `[data-truncated-list="feed"] > :has([data-popup-open])`
    // - `:is(.*:flex-1 > *)` & `:where(.space-y-2 > :not(:last-child))`
    // - 3,000+ DOM nodes nested 16-20 levels deep with 10+ classes per node
    let mut css = String::with_capacity(64 * 1024);
    css.push_str(
        "html, body { margin: 0; }\n\
         .tw-flex-row { display: flex; flex-direction: row; width: 400px; }\n\
         :is(.\\*\\:flex-1 > *) { flex-grow: 1; }\n\
         :where(.space-y-2 > :not(:last-child)) { margin-bottom: 8px; }\n\
         [data-truncated-list=\"feed\"] > :has([data-popup-open]) { width: 222px; }\n\
         [data-truncated-list=\"feed\"] > :has(>[data-popup-open]) { width: 222px; }\n",
    );
    for _ in 0..7 {
        css.push_str(
            ".x-commerce :not(:where(.not-x-commerce, .not-x-commerce *)) { width: 142px; }\n",
        );
    }
    for _ in 0..3 {
        css.push_str("[dir=\"rtl\"] * { width: 133px; }\n");
    }
    for i in 0..1_200 {
        css.push_str(&format!(".r-tw-{i} {{ padding-top: {}px; }}\n", i % 6));
    }

    let mut body = String::with_capacity(320 * 1024);
    body.push_str("<div id=\"root\" dir=\"ltr\">");
    // 16-level deep Tailwind wrapper chain (10 classes/node = 160 ancestor classes)
    for d in 0..16 {
        let mut cls = String::new();
        for k in 0..10 {
            cls.push_str(&format!("r-tw-{} ", (d * 10 + k) % 1_200));
        }
        body.push_str(&format!("<div class=\"{cls}\" dir=\"ltr\">"));
    }
    // 320 deep multi-class feed rows (~10 nodes each => >= 3,200 nodes at depth 17-20)
    body.push_str("<main id=\"feed\">");
    for i in 0..320 {
        body.push_str(&format!(
            "<div class=\"r-tw-{} r-tw-{} r-tw-{} r-tw-{} r-tw-{} r-tw-{} r-tw-{} r-tw-{} r-tw-{} r-tw-{}\">\
               <div class=\"r-tw-1 r-tw-2 r-tw-3\"><span>Row {i}</span><span>Meta</span></div>\
               <div class=\"r-tw-4 r-tw-5\"><span>A</span><span>B</span></div>\
             </div>",
            i % 100,
            (i + 1) % 100,
            (i + 2) % 100,
            (i + 3) % 100,
            (i + 4) % 100,
            (i + 5) % 100,
            (i + 6) % 100,
            (i + 7) % 100,
            (i + 8) % 100,
            (i + 9) % 100,
        ));
    }
    body.push_str("</main>");
    // Targeted subtrees verifying exact positive/negative CSS semantics:
    body.push_str(
        "<div id=\"flex-wrap\" class=\"tw-flex-row *:flex-1\">\
           <div id=\"flex-a\" style=\"height: 20px;\"></div>\
           <div id=\"flex-b\" style=\"height: 20px;\"></div>\
         </div>\
         <div id=\"space-wrap\" class=\"space-y-2\" style=\"width: 200px;\">\
           <div id=\"sp-1\" style=\"height: 20px;\"></div>\
           <div id=\"sp-2\" style=\"height: 20px;\"></div>\
         </div>\
         <div data-truncated-list=\"feed\">\
           <div id=\"has-hit\" style=\"height: 20px;\"><span data-popup-open=\"1\"></span></div>\
           <div id=\"has-miss\" style=\"width: 100px; height: 20px;\"><span></span></div>\
         </div>\
         <div id=\"ltr-plain\" style=\"width: 300px; height: 10px;\"></div>\
         <div class=\"x-commerce\">\
           <div id=\"xcom-hit\" style=\"height: 10px;\"></div>\
           <div class=\"not-x-commerce\"><div id=\"xcom-excl\" style=\"width: 260px; height: 10px;\"></div></div>\
         </div>\
         <div dir=\"rtl\"><div id=\"rtl-hit\" style=\"height: 10px;\"></div></div>",
    );
    for _ in 0..16 {
        body.push_str("</div>");
    }
    body.push_str("</div>");

    let html =
        format!("<!doctype html><html><head><style>{css}</style></head><body>{body}</body></html>");
    let dom = parse_html(&html);
    assert!(
        dom.len() >= 3_000,
        "expected >= 3,000 DOM nodes, got {}",
        dom.len()
    );

    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_macos()),
            ..Default::default()
        },
    );

    let sem: Value = serde_json::from_str(
        &rt.execute_script(
            "JSON.stringify((() => ({\
                flexA: document.getElementById('flex-a').getBoundingClientRect().width,\
                flexB: document.getElementById('flex-b').getBoundingClientRect().width,\
                spGap: document.getElementById('sp-2').getBoundingClientRect().top\
                     - document.getElementById('sp-1').getBoundingClientRect().bottom,\
                hasHit: document.getElementById('has-hit').getBoundingClientRect().width,\
                hasMiss: document.getElementById('has-miss').getBoundingClientRect().width,\
                ltrPlain: document.getElementById('ltr-plain').getBoundingClientRect().width,\
                xcomHit: document.getElementById('xcom-hit').getBoundingClientRect().width,\
                xcomExcl: document.getElementById('xcom-excl').getBoundingClientRect().width,\
                rtlHit: document.getElementById('rtl-hit').getBoundingClientRect().width,\
            }))())",
            None,
        )
        .expect("semantic probe"),
    )
    .expect("parse semantic");

    assert!(
        (sem["flexA"].as_f64().unwrap() - 200.0).abs() < 1.0,
        "{sem}"
    );
    assert!(
        (sem["flexB"].as_f64().unwrap() - 200.0).abs() < 1.0,
        "{sem}"
    );
    assert!((sem["spGap"].as_f64().unwrap() - 8.0).abs() < 1.0, "{sem}");
    assert_eq!(sem["hasHit"].as_f64().unwrap(), 222.0, "{sem}");
    assert_eq!(sem["hasMiss"].as_f64().unwrap(), 100.0, "{sem}");
    assert_eq!(sem["ltrPlain"].as_f64().unwrap(), 300.0, "{sem}");
    assert_eq!(sem["xcomHit"].as_f64().unwrap(), 142.0, "{sem}");
    assert_eq!(sem["xcomExcl"].as_f64().unwrap(), 260.0, "{sem}");
    assert_eq!(sem["rtlHit"].as_f64().unwrap(), 133.0, "{sem}");

    // 10x structural appends + full layout rebuilds on 3,000+ deep Tailwind nodes.
    let started = Instant::now();
    rt.execute_script(
        "(() => {\
            const feed = document.getElementById('feed');\
            for (let i = 0; i < 10; i++) {\
                const d = document.createElement('div');\
                d.className = 'r-tw-1 r-tw-2 r-tw-3';\
                d.textContent = 'Appended ' + i;\
                feed.appendChild(d);\
                d.getBoundingClientRect();\
            }\
        })()",
        None,
    )
    .expect("10x deep tailwind rebuilds");
    let elapsed = started.elapsed();
    let budget_ms: u128 = if cfg!(debug_assertions) { 1_500 } else { 250 };
    assert!(
        elapsed.as_millis() < budget_ms,
        "10x deep Tailwind v4 rebuilds took {:?} (budget < {budget_ms}ms)",
        elapsed
    );
}
