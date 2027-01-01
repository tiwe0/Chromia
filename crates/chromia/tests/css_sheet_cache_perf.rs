//! Track N2 tests: per-stylesheet bounded LRU cache (`layout::sheet_cache`),
//! document-order `@media` / `@layer` / `@supports` / `@property` evaluation,
//! compiled bucketed `getComputedStyle` / `getPropertyValue` fast-path,
//! shorthand expansion, and complete computed-style cache invalidation.

use chromia::Page;
use chromia::layout::rule_index::global_sheet_cache_stats;
use chromia::stealth::presets::chrome_160_windows;
use std::time::Instant;

fn large_unique_stylesheet(prefix: &str, rule_count: usize) -> String {
    let mut css = String::with_capacity(rule_count * 48);
    for i in 0..rule_count {
        css.push_str(&format!(
            ".{prefix}-c{i} {{ color: rgb({}, {}, {}); margin-top: {}px; }}\n",
            i % 255,
            (i * 3) % 255,
            (i * 7) % 255,
            (i % 20) + 1
        ));
    }
    css.push_str(&format!(
        ".{prefix}-hit {{ color: rgb(12, 34, 56); padding: 4px 8px; }}\n"
    ));
    css
}

/// Unchanged large stylesheets must hit the content-addressed LRU cache when a
/// sibling `<style>` is appended/edited AND across separate pages/tabs.
#[tokio::test]
async fn per_stylesheet_cache_reuses_unchanged_sheets_across_mutations_and_pages() {
    let big_css = large_unique_stylesheet("n2reuse", 1500);
    let html = format!(
        r#"<!doctype html><html><head><style id="big">{big_css}</style></head>
<body><div id="t" class="n2reuse-hit">hello</div></body></html>"#
    );

    let before = global_sheet_cache_stats();
    let mut page1 = Page::from_html_with_url(&html, "https://cache1.example/", None)
        .await
        .expect("build page1");
    assert_eq!(
        page1
            .evaluate("getComputedStyle(document.getElementById('t')).color")
            .unwrap(),
        "rgb(12, 34, 56)"
    );
    let after_p1 = global_sheet_cache_stats();
    // Cold page1 parsed `big_css` ONCE (`update_cached_rules`), then
    // `ensure_doc_rules` reused it from the cache instead of re-parsing!
    assert!(
        after_p1.hits > before.hits,
        "ensure_doc_rules must hit sheet cache warmed by init: before={before:?} after={after_p1:?}"
    );

    // Inject 4 dynamic `<style>` blocks: `big_css` must NOT re-parse on any of them.
    let misses_before_dyn = after_p1.misses;
    let hits_before_dyn = after_p1.hits;
    let dyn_colors = page1
        .evaluate(
            r#"JSON.stringify((() => {
                const out = [];
                for (let i = 0; i < 4; i++) {
                    const s = document.createElement('style');
                    s.textContent = `#t { opacity: 0.${i + 2}; } /* n2-dyn-unique-${i} */`;
                    document.head.appendChild(s);
                    out.push([
                        getComputedStyle(document.getElementById('t')).color,
                        getComputedStyle(document.getElementById('t')).opacity,
                    ]);
                }
                return out;
            })())"#,
        )
        .unwrap();
    assert_eq!(
        dyn_colors,
        r#"[["rgb(12, 34, 56)","0.2"],["rgb(12, 34, 56)","0.3"],["rgb(12, 34, 56)","0.4"],["rgb(12, 34, 56)","0.5"]]"#
    );
    let after_dyn = global_sheet_cache_stats();
    // Only the 4 brand-new tiny `<style>` blocks missed; `big_css` + prior dyn
    // blocks hit on every refresh (at least 1+2+3+4 = 10 hits).
    assert_eq!(
        after_dyn.misses - misses_before_dyn,
        4,
        "only the 4 newly injected <style> blocks should miss: before={after_p1:?} after={after_dyn:?}"
    );
    assert!(
        after_dyn.hits - hits_before_dyn >= 10,
        "unchanged sheets must hit cache on every style_epoch bump: before={after_p1:?} after={after_dyn:?}"
    );

    // A second page with the exact same `big_css` must incur 0 new misses.
    let misses_before_p2 = after_dyn.misses;
    let hits_before_p2 = after_dyn.hits;
    let mut page2 = Page::from_html_with_url(&html, "https://cache2.example/", None)
        .await
        .expect("build page2");
    assert_eq!(
        page2
            .evaluate("getComputedStyle(document.getElementById('t')).paddingLeft")
            .unwrap(),
        "8px"
    );
    let after_p2 = global_sheet_cache_stats();
    assert_eq!(
        after_p2.misses, misses_before_p2,
        "second page sharing identical stylesheet must have 0 cache misses"
    );
    assert!(
        after_p2.hits > hits_before_p2,
        "second page must hit cached ParsedStylesheet"
    );
}

/// Identical `<style>` text appearing twice or moved in DOM order must share
/// the cached `Arc<ParsedStylesheet>` while reflecting exact live DOM order.
#[tokio::test]
async fn duplicate_and_reordered_style_tags_preserve_exact_document_source_order() {
    let html = r#"<!doctype html><html><head>
        <style id="s1">.dup-box { color: rgb(200, 10, 10); } /* dup-order-test */</style>
        <style id="s2">.dup-box { color: rgb(10, 10, 200); } /* mid-order-test */</style>
        <style id="s3">.dup-box { color: rgb(200, 10, 10); } /* dup-order-test */</style>
    </head><body><div id="el" class="dup-box">order</div></body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://dup.example/", None)
        .await
        .expect("build dup page");

    let res = page
        .evaluate(
            r#"JSON.stringify((() => {
                const el = document.getElementById('el');
                const s2 = document.getElementById('s2');
                const initial = getComputedStyle(el).color;
                // Move `s2` after `s3` -> blue must now win.
                document.head.appendChild(s2);
                const afterMove = getComputedStyle(el).color;
                // Remove `s2` -> red (`s3`) wins again.
                s2.remove();
                const afterRemove = getComputedStyle(el).color;
                return { initial, afterMove, afterRemove };
            })())"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&res).unwrap();
    assert_eq!(v["initial"], "rgb(200, 10, 10)");
    assert_eq!(v["afterMove"], "rgb(10, 10, 200)");
    assert_eq!(v["afterRemove"], "rgb(200, 10, 10)");
}

/// Same cached stylesheet evaluated across different `MediaEnv` viewports and
/// `prefers-color-scheme` values must re-evaluate `@media` without re-parsing.
#[tokio::test]
async fn media_queries_re_evaluate_across_profiles_while_reusing_cached_sheet() {
    let shared_css = r#"
        .mq-box { color: rgb(1, 2, 3); width: 900px; background-color: white; }
        @media (max-width: 600px) {
            .mq-box { color: rgb(220, 20, 60); width: 320px; }
        }
        @media (prefers-color-scheme: dark) {
            .mq-box { background-color: rgb(18, 18, 18); }
        }
        /* n2-media-env-unique */
    "#;
    let html = format!(
        r#"<!doctype html><html><head><style>{shared_css}</style></head>
<body><div id="m" class="mq-box">mq</div></body></html>"#
    );

    let mut desktop = chrome_160_windows();
    desktop.inner_width = 1440;
    desktop.inner_height = 900;
    desktop.prefers_color_scheme = "light".to_string();

    let mut page_desktop =
        Page::from_html_with_url(&html, "https://mq-desktop.example/", Some(desktop))
            .await
            .expect("desktop page");
    let d_json: serde_json::Value = serde_json::from_str(
        &page_desktop
            .evaluate(
                r#"JSON.stringify({
                    color: getComputedStyle(document.getElementById('m')).color,
                    width: getComputedStyle(document.getElementById('m')).width,
                    bg: getComputedStyle(document.getElementById('m')).backgroundColor,
                })"#,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(d_json["color"], "rgb(1, 2, 3)");
    assert_eq!(d_json["width"], "900px");
    assert_eq!(d_json["bg"], "white");

    let stats_before_mobile = global_sheet_cache_stats();
    let mut mobile_dark = chrome_160_windows();
    mobile_dark.inner_width = 390;
    mobile_dark.inner_height = 844;
    mobile_dark.prefers_color_scheme = "dark".to_string();

    let mut page_mobile =
        Page::from_html_with_url(&html, "https://mq-mobile.example/", Some(mobile_dark))
            .await
            .expect("mobile page");
    let m_json: serde_json::Value = serde_json::from_str(
        &page_mobile
            .evaluate(
                r#"JSON.stringify({
                    color: getComputedStyle(document.getElementById('m')).color,
                    width: getComputedStyle(document.getElementById('m')).width,
                    bg: getComputedStyle(document.getElementById('m')).backgroundColor,
                })"#,
            )
            .unwrap(),
    )
    .unwrap();
    let stats_after_mobile = global_sheet_cache_stats();
    assert_eq!(m_json["color"], "rgb(220, 20, 60)");
    assert_eq!(m_json["width"], "320px");
    assert_eq!(m_json["bg"], "rgb(18, 18, 18)");
    assert_eq!(
        stats_after_mobile.misses, stats_before_mobile.misses,
        "mobile/dark profile must reuse cached ParsedStylesheet with 0 re-parse misses"
    );
    assert!(stats_after_mobile.hits > stats_before_mobile.hits);
}

/// Full CSS Cascading Level 5 semantics: `@layer` order, nested sub-layers,
/// `!important` layer reversal, specificity, source order, and inline styles.
#[tokio::test]
async fn cascade_level5_layers_important_inline_and_nested_sublayers() {
    let html = r#"<!doctype html><html><head><style>
        @layer reset, base, utilities;
        @layer utilities {
            .btn { color: green; background-color: yellow; }
            #imp-box { color: orange !important; }
        }
        @layer reset {
            #hi-spec.btn { color: red; }
            .imp { color: navy !important; }
        }
        .unlayered { background-color: cyan; }
        #imp-box { color: lime !important; }

        @layer outer {
            .sub { color: teal; border-top-color: teal !important; }
            @layer inner {
                .sub { color: magenta; border-top-color: purple !important; }
            }
        }
    </style></head><body>
        <div id="hi-spec" class="btn unlayered">a</div>
        <div id="imp-box" class="imp" style="color: gray">b</div>
        <div id="imp-inline" class="imp" style="color: gold !important">c</div>
        <div id="sub-el" class="sub">d</div>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://cascade5.example/", None)
        .await
        .expect("cascade5 page");
    let raw = page
        .evaluate(
            r#"JSON.stringify({
                // utilities beats reset despite lower specificity (#hi-spec.btn vs .btn)
                btnColor: getComputedStyle(document.getElementById('hi-spec')).color,
                // unlayered beats layered for normal decls
                btnBg: getComputedStyle(document.getElementById('hi-spec')).backgroundColor,
                // !important reverses layers: reset (navy) > utilities (orange) > unlayered (lime) > inline normal (gray)
                impColor: getComputedStyle(document.getElementById('imp-box')).color,
                // inline !important beats layered !important
                impInlineColor: getComputedStyle(document.getElementById('imp-inline')).color,
                // nested @layer inner < outer for normal -> teal wins; reversed for !important -> purple wins
                subColor: getComputedStyle(document.getElementById('sub-el')).color,
                subBorderColor: getComputedStyle(document.getElementById('sub-el')).borderTopColor,
            })"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["btnColor"], "green", "{v:#}");
    assert_eq!(v["btnBg"], "cyan", "{v:#}");
    assert_eq!(v["impColor"], "navy", "{v:#}");
    assert_eq!(v["impInlineColor"], "gold", "{v:#}");
    assert_eq!(v["subColor"], "teal", "{v:#}");
    assert_eq!(v["subBorderColor"], "purple", "{v:#}");
}

/// Shorthands, longhand overrides, `!important` longhands, CSS-wide keywords,
/// `::before`/`::after` pseudo-elements, and `@property` / `CSS.registerProperty`.
#[tokio::test]
async fn shorthands_keywords_pseudos_and_custom_properties_work_via_compiled_index() {
    let html = r#"<!doctype html><html><head><style>
        @property --no-inh {
            syntax: "<length>";
            inherits: false;
            initial-value: 7px;
        }
        #parent {
            color: crimson;
            border-top-width: 9px;
            --no-inh: 42px;
            --yes-inh: hello;
        }
        #child {
            margin: 10px 20px;
            margin-top: 30px;
            padding-left: 14px !important;
            padding: 4px;
            border: 2px solid blue;
            overflow: hidden auto;
            gap: 6px 12px;
            inset: 1px 2px 3px 4px;
            background: rgb(11, 22, 33);
            flex: 2 0 100px;
            border-top-width: inherit;
        }
        #reset-color { color: initial; }
        #child::before { content: "hi"; display: block; color: olive !important; }
        #child::before { color: black; }
        #child::after { content: "bye"; }
    </style></head><body>
        <div id="parent">
            <div id="child"><span id="reset-color">x</span></div>
        </div>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://shorthand.example/", None)
        .await
        .expect("shorthand page");
    let raw = page
        .evaluate(
            r#"JSON.stringify((() => {
                const c = document.getElementById('child');
                const cs = getComputedStyle(c);
                const before = getComputedStyle(c, '::before');
                const after = getComputedStyle(c, '::after');
                const rc = getComputedStyle(document.getElementById('reset-color'));

                const noInh = cs.getPropertyValue('--no-inh');
                const yesInh = cs.getPropertyValue('--yes-inh');
                CSS.registerProperty({ name: '--late-reg', syntax: '<color>', inherits: false, initialValue: 'rebeccapurple' });
                const lateReg = cs.getPropertyValue('--late-reg');
                return {
                    margin: cs.margin,
                    mt: cs.marginTop, mr: cs.marginRight, mb: cs.marginBottom, ml: cs.marginLeft,
                    pt: cs.paddingTop, pl: cs.paddingLeft,
                    btw: cs.borderTopWidth, bts: cs.borderTopStyle, btc: cs.borderTopColor,
                    ox: cs.overflowX, oy: cs.overflowY,
                    rg: cs.rowGap, cg: cs.columnGap,
                    top: cs.top, right: cs.right, bottom: cs.bottom, left: cs.left,
                    bg: cs.backgroundColor,
                    fg: cs.flexGrow, fs: cs.flexShrink, fb: cs.flexBasis,
                    color: cs.color,
                    resetColor: rc.color,
                    beforeContent: before.content, beforeDisplay: before.display, beforeColor: before.color,
                    afterContent: after.content, afterColor: after.color,
                    noInh, yesInh, lateReg,
                };
            })())"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["margin"], "30px 20px 10px", "{v:#}");
    assert_eq!(v["mt"], "30px");
    assert_eq!(v["mr"], "20px");
    assert_eq!(v["mb"], "10px");
    assert_eq!(v["ml"], "20px");
    assert_eq!(v["pt"], "4px");
    assert_eq!(
        v["pl"], "14px",
        "!important longhand must survive later shorthand"
    );
    assert_eq!(
        v["btw"], "9px",
        "border-top-width: inherit must inherit from #parent"
    );
    assert_eq!(v["bts"], "solid");
    assert_eq!(v["btc"], "blue");
    assert_eq!(v["ox"], "hidden");
    assert_eq!(v["oy"], "auto");
    assert_eq!(v["rg"], "6px");
    assert_eq!(v["cg"], "12px");
    assert_eq!(v["top"], "1px");
    assert_eq!(v["right"], "2px");
    assert_eq!(v["bottom"], "3px");
    assert_eq!(v["left"], "4px");
    assert_eq!(v["bg"], "rgb(11, 22, 33)");
    assert_eq!(v["fg"], "2");
    assert_eq!(v["fs"], "0");
    assert_eq!(v["fb"], "100px");
    assert_eq!(v["color"], "crimson");
    assert_ne!(
        v["resetColor"], "crimson",
        "color: initial must stop inheritance"
    );
    assert_eq!(v["beforeContent"], "\"hi\"");
    assert_eq!(v["beforeDisplay"], "block");
    assert_eq!(v["beforeColor"], "olive");
    assert_eq!(v["afterContent"], "\"bye\"");
    assert_eq!(
        v["afterColor"], "crimson",
        "::after must inherit color from originating element"
    );
    assert_eq!(v["noInh"], "7px");
    assert_eq!(v["yesInh"], "hello");
    assert_eq!(v["lateReg"], "rebeccapurple");
}

/// Inline paint-only style mutations, paint-only attribute mutations, class
/// mutations, detached element edits, and `adoptedStyleSheets` changes must
/// immediately invalidate cached computed styles for both self & descendants.
#[tokio::test]
async fn computed_style_cache_invalidates_on_paint_only_inline_attr_descendant_and_adopted() {
    let html = r#"<!doctype html><html><head><style>
        #p { color: rgb(1, 1, 1); }
        #p[data-theme="dark"] { color: rgb(120, 40, 200); }
        #p.hi { color: rgb(20, 180, 90); }
        .det[data-tone="warm"] { color: coral; }
        .det.hi-det .det-child { color: indigo; }
    </style></head><body>
        <div id="p"><div id="c"><span id="gc">leaf</span></div></div>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://inv.example/", None)
        .await
        .expect("invalidation page");
    let raw = page
        .evaluate(
            r#"JSON.stringify((() => {
                const p = document.getElementById('p');
                const gc = document.getElementById('gc');
                const c0 = getComputedStyle(gc).color;

                // 1. Paint-only inline mutation on ancestor invalidates descendant!
                p.style.color = 'rgb(10, 20, 30)';
                const c1 = getComputedStyle(gc).color;
                p.style.removeProperty('color');
                const c2 = getComputedStyle(gc).color;

                // 2. Paint-only attribute mutation on ancestor invalidates descendant!
                p.setAttribute('data-theme', 'dark');
                const c3 = getComputedStyle(gc).color;
                p.removeAttribute('data-theme');
                const c4 = getComputedStyle(gc).color;

                // 3. Class mutation on ancestor invalidates descendant!
                p.classList.add('hi');
                const c5 = getComputedStyle(gc).color;

                // 4. Detached element inline, attr, and classList (incl. descendant selector) never serve stale cache!
                const det = document.createElement('div');
                det.className = 'det';
                const detChild = document.createElement('span');
                detChild.className = 'det-child';
                det.appendChild(detChild);
                const d0 = getComputedStyle(det).color;
                det.setAttribute('data-tone', 'warm');
                const d1 = getComputedStyle(det).color;
                det.style.color = 'teal';
                const d2 = getComputedStyle(det).color;
                const d3Before = getComputedStyle(detChild).color;
                det.classList.add('hi-det');
                const d3After = getComputedStyle(detChild).color;

                // 5. adoptedStyleSheets replaceSync + disabled toggle invalidate cache!
                const sheet = new CSSStyleSheet();
                sheet.replaceSync('#p.hi { color: rgb(99, 88, 77); }');
                document.adoptedStyleSheets = [sheet];
                const a1 = getComputedStyle(gc).color;
                sheet.replaceSync('#p.hi { color: rgb(77, 66, 55); }');
                const a2 = getComputedStyle(gc).color;
                sheet.disabled = true;
                const a3 = getComputedStyle(gc).color;

                return { c0, c1, c2, c3, c4, c5, d0, d1, d2, d3Before, d3After, a1, a2, a3 };
            })())"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["c0"], "rgb(1, 1, 1)", "{v:#}");
    assert_eq!(v["c1"], "rgb(10, 20, 30)", "{v:#}");
    assert_eq!(v["c2"], "rgb(1, 1, 1)", "{v:#}");
    assert_eq!(v["c3"], "rgb(120, 40, 200)", "{v:#}");
    assert_eq!(v["c4"], "rgb(1, 1, 1)", "{v:#}");
    assert_eq!(v["c5"], "rgb(20, 180, 90)", "{v:#}");
    assert_ne!(v["d0"], "coral");
    assert_eq!(v["d1"], "coral", "{v:#}");
    assert_eq!(v["d2"], "teal", "{v:#}");
    assert_eq!(v["d3Before"], "teal", "{v:#}");
    assert_eq!(v["d3After"], "indigo", "{v:#}");
    assert_eq!(v["a1"], "rgb(99, 88, 77)", "{v:#}");
    assert_eq!(v["a2"], "rgb(77, 66, 55)", "{v:#}");
    assert_eq!(v["a3"], "rgb(20, 180, 90)", "{v:#}");
}

/// 5,000-rule stylesheet + 300 `getComputedStyle` property lookups across nested
/// nodes + 5 dynamic `<style>` injections must stay fast with compiled bucketing.
#[tokio::test]
async fn compiled_get_computed_style_fast_path_scales_on_5000_rules() {
    let big_css = large_unique_stylesheet("n2perf5k", 5000);
    let html = format!(
        r#"<!doctype html><html><head><style>{big_css}</style></head>
<body>
  <div id="wrap" class="n2perf5k-hit">
    <div id="mid" class="n2perf5k-c42">
      <span id="leaf" class="n2perf5k-c4999">fast</span>
    </div>
  </div>
</body></html>"#
    );

    let mut page = Page::from_html_with_url(&html, "https://perf5k.example/", None)
        .await
        .expect("build 5k page");

    let t0 = Instant::now();
    let res = page
        .evaluate(
            r#"JSON.stringify((() => {
                const leaf = document.getElementById('leaf');
                const mid = document.getElementById('mid');
                const wrap = document.getElementById('wrap');
                let ok = 0;
                const props = ['color', 'margin-top', 'padding-left', 'display', 'font-size', 'visibility'];
                for (let round = 0; round < 50; round++) {
                    for (const p of props) {
                        if (getComputedStyle(leaf).getPropertyValue(p).length > 0) ok++;
                    }
                }
                for (let i = 0; i < 5; i++) {
                    const s = document.createElement('style');
                    s.textContent = `#mid { padding-top: ${i + 1}px; } /* perf5k-dyn-${i} */`;
                    document.head.appendChild(s);
                    if (getComputedStyle(mid).paddingTop === `${i + 1}px`) ok++;
                }
                return { ok, wrapColor: getComputedStyle(wrap).color, leafMargin: getComputedStyle(leaf).marginTop };
            })())"#,
        )
        .unwrap();
    let elapsed = t0.elapsed();
    let v: serde_json::Value = serde_json::from_str(&res).unwrap();
    assert_eq!(v["ok"], 305, "{v:#}");
    assert_eq!(v["wrapColor"], "rgb(12, 34, 56)");
    assert_eq!(v["leafMargin"], "20px");
    assert!(
        elapsed.as_secs() < 5,
        "300 getComputedStyle lookups + 5 dynamic <style> updates on 5000 rules took too long: {elapsed:?}"
    );
}

/// Regression tests for Round-1 review items #1–#5:
/// 1. Interleaved `<style>` + `<link rel="stylesheet">` + `<style>` DOM order
/// 2. `inherit` on non-inherited properties stops at undeclared parent (no grandparent leak)
/// 3. Shared `@layer` tree across document sheets & `adoptedStyleSheets`
/// 4. Multi-token `background:` shorthand `<color>` extraction & reset
/// 5. `@layer` layout `getBoundingClientRect().width` parity & >256-deep ancestor bloom
#[tokio::test]
async fn round2_interleaved_link_order_inherit_barrier_adopted_layers_bg_and_layout() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (ct, body) = match path {
                "/pre.css" => ("text/css", ".x { color: rgb(1, 2, 3); }"),
                "/mid.css" => ("text/css", ".x { color: rgb(255, 0, 0); }"),
                "/post.css" => ("text/css", ".y { color: rgb(9, 8, 7); }"),
                _ => (
                    "text/html",
                    r#"<!doctype html><html><head>
                        <link rel="stylesheet" href="/pre.css">
                        <style id="s1">.x { color: rgb(10, 10, 10); }</style>
                        <link rel="stylesheet" href="/mid.css">
                        <style id="s2">.x { color: rgb(0, 128, 0); } .y { color: rgb(5, 5, 5); }</style>
                        <link rel="stylesheet" href="/post.css">
                    </head><body><div id="t" class="x">hi</div></body></html>"#,
                ),
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    // #1: Interleaved <link> + <style> + <link> + <style> + <link>
    let mut nav_page = Page::navigate(&format!("http://{addr}/"), chrome_160_windows(), 5)
        .await
        .expect("navigate interleaved");
    let nav_res = nav_page
        .evaluate(
            r#"JSON.stringify((() => {
                const t = document.getElementById('t');
                const s1 = document.getElementById('s1');
                const s2 = document.getElementById('s2');
                // s2 comes after /mid.css -> rgb(0, 128, 0); /post.css comes after s2 for .y -> rgb(9, 8, 7)
                const initialX = getComputedStyle(t).color;
                t.className = 'y';
                const initialY = getComputedStyle(t).color;
                t.className = 'x';
                // Removing s2 exposes /mid.css (beats s1)
                s2.remove();
                const afterRemoveS2 = getComputedStyle(t).color;
                // Moving s1 after /mid.css (end of head) makes s1 beat /mid.css
                document.head.appendChild(s1);
                const afterMoveS1 = getComputedStyle(t).color;
                // Dynamic <style> appended after /post.css beats /post.css
                const dyn = document.createElement('style');
                dyn.textContent = '.y { color: rgb(44, 55, 66); }';
                document.head.appendChild(dyn);
                t.className = 'y';
                const afterDynY = getComputedStyle(t).color;
                return { initialX, initialY, afterRemoveS2, afterMoveS1, afterDynY };
            })())"#,
        )
        .unwrap();
    let nv: serde_json::Value = serde_json::from_str(&nav_res).unwrap();
    assert_eq!(nv["initialX"], "rgb(0, 128, 0)", "{nv:#}");
    assert_eq!(nv["initialY"], "rgb(9, 8, 7)", "{nv:#}");
    assert_eq!(nv["afterRemoveS2"], "rgb(255, 0, 0)", "{nv:#}");
    assert_eq!(nv["afterMoveS1"], "rgb(10, 10, 10)", "{nv:#}");
    assert_eq!(nv["afterDynY"], "rgb(44, 55, 66)", "{nv:#}");
    let _ = server.await;

    // #2, #3, #4, #5 in a single offline document
    let html = r#"<!doctype html><html><head><style>
        @property --no-inh { syntax: "<length>"; inherits: false; initial-value: 7px; }
        @layer a, b;
        @layer a { #ad-sub { color: teal; } }
        @layer b {
            #ad-c { color: green; }
            #ad-a { color: green; }
            #ad-imp { color: green !important; }
        }
        @layer lay_reset, lay_util;
        @layer lay_reset {
            #lay-box.u { width: 500px; height: 40px; }
            #lay-imp.u { width: 320px !important; height: 40px; }
        }
        @layer lay_util {
            .u { width: 200px; }
            #lay-imp.u { width: 120px !important; }
        }
        #gp { margin-top: 15px; border-top-width: 9px; background-color: rgb(1, 2, 3); --no-inh: 42px; }
        #p2 { border-top-width: inherit; }
        #c { margin-top: inherit; border-top-width: inherit; background-color: inherit; --no-inh: inherit; }
        #c2 { border-top-width: inherit; }
        #p::before { content: "x"; margin-top: inherit; border-top-width: inherit; }
        .bg-multi { background-color: red; background: #112233 url(/bg.png) no-repeat center / cover; }
        .bg-reset { background-color: red; background: url(/bg.png) no-repeat; }
        .bg-grad { background-color: red; background: linear-gradient(red, blue); }
        .bg-layers { background-color: red; background: linear-gradient(red, blue), url(/a.png) no-repeat teal; }
        .deep-anc .deep-leaf { color: magenta; }
    </style></head><body>
        <div id="gp">
            <div id="p"><div id="c"></div></div>
            <div id="p2"><div id="c2"></div></div>
        </div>
        <div id="ad-c"></div><div id="ad-a"></div><div id="ad-imp"></div><div id="ad-sub"></div>
        <div id="bg1" class="bg-multi"></div>
        <div id="bg2" class="bg-reset"></div>
        <div id="bg3" class="bg-grad"></div>
        <div id="bg4" class="bg-layers"></div>
        <div id="lay-box" class="u"></div>
        <div id="lay-imp" class="u"></div>
        <div id="deep-root" class="deep-anc"></div>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://r2.example/", None)
        .await
        .expect("r2 page");
    let raw = page
        .evaluate(
            r#"JSON.stringify((() => {
                // #3: unified LayerTree between document & adoptedStyleSheets
                const s = new CSSStyleSheet();
                s.replaceSync(`
                    @layer c { #ad-c { color: blue; } }
                    @layer a { #ad-a { color: red; } #ad-imp { color: orange !important; } }
                    @layer a.sub { #ad-sub { color: purple; } }
                `);
                document.adoptedStyleSheets = [s];

                // #5b: 300-deep DOM (> 256)
                let cur = document.getElementById('deep-root');
                for (let i = 0; i < 300; i++) {
                    const d = document.createElement('div');
                    cur.appendChild(d);
                    cur = d;
                }
                const leaf = document.createElement('span');
                leaf.className = 'deep-leaf';
                cur.appendChild(leaf);

                const cCs = getComputedStyle(document.getElementById('c'));
                return {
                    // #2: non-inherited `inherit` stops at undeclared #p (does not leak #gp)
                    cMt: cCs.marginTop,
                    cBtw: cCs.borderTopWidth,
                    cBg: cCs.backgroundColor,
                    cNoInh: cCs.getPropertyValue('--no-inh'),
                    // chained inherit #c2 -> #p2 -> #gp still reaches 9px
                    c2Btw: getComputedStyle(document.getElementById('c2')).borderTopWidth,
                    pBeforeMt: getComputedStyle(document.getElementById('p'), '::before').marginTop,
                    pBeforeBtw: getComputedStyle(document.getElementById('p'), '::before').borderTopWidth,
                    // #3: shared LayerTree
                    adC: getComputedStyle(document.getElementById('ad-c')).color,
                    adA: getComputedStyle(document.getElementById('ad-a')).color,
                    adImp: getComputedStyle(document.getElementById('ad-imp')).color,
                    adSub: getComputedStyle(document.getElementById('ad-sub')).color,
                    // #4: background shorthand
                    bg1: getComputedStyle(document.getElementById('bg1')).backgroundColor,
                    bg2: getComputedStyle(document.getElementById('bg2')).backgroundColor,
                    bg3: getComputedStyle(document.getElementById('bg3')).backgroundColor,
                    bg4: getComputedStyle(document.getElementById('bg4')).backgroundColor,
                    // #5a: @layer layout width matches getComputedStyle width
                    layCssW: getComputedStyle(document.getElementById('lay-box')).width,
                    layRectW: Math.round(document.getElementById('lay-box').getBoundingClientRect().width),
                    layImpCssW: getComputedStyle(document.getElementById('lay-imp')).width,
                    layImpRectW: Math.round(document.getElementById('lay-imp').getBoundingClientRect().width),
                    // #5b: >256-deep ancestor bloom
                    deepColor: getComputedStyle(leaf).color,
                };
            })())"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["cMt"], "0px", "{v:#}");
    assert_eq!(v["cBtw"], "", "{v:#}");
    assert_eq!(v["cBg"], "rgba(0, 0, 0, 0)", "{v:#}");
    assert_eq!(v["cNoInh"], "7px", "{v:#}");
    assert_eq!(v["c2Btw"], "9px", "{v:#}");
    assert_eq!(v["pBeforeMt"], "0px", "{v:#}");
    assert_eq!(v["pBeforeBtw"], "", "{v:#}");
    assert_eq!(v["adC"], "blue", "{v:#}");
    assert_eq!(v["adA"], "green", "{v:#}");
    assert_eq!(v["adImp"], "orange", "{v:#}");
    assert_eq!(v["adSub"], "teal", "{v:#}");
    assert_eq!(v["bg1"], "#112233", "{v:#}");
    assert_eq!(v["bg2"], "transparent", "{v:#}");
    assert_eq!(v["bg3"], "transparent", "{v:#}");
    assert_eq!(v["bg4"], "teal", "{v:#}");
    assert_eq!(v["layCssW"], "200px", "{v:#}");
    assert_eq!(v["layRectW"], 200, "{v:#}");
    assert_eq!(v["layImpCssW"], "320px", "{v:#}");
    assert_eq!(v["layImpRectW"], 320, "{v:#}");
    assert_eq!(v["deepColor"], "magenta", "{v:#}");
}
