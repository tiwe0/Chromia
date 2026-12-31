//! Playwright conformance tests: BoundingBox, ScrollIntoView, native
//! `evaluate_json` edge cases, and batch `extract` edge cases.

use std::collections::BTreeMap;
use std::time::Duration;

use chromia::Page;
use chromia::page_extract::{ExtractField, ExtractSpec};
use chromia::page_frames::FrameTarget;
use chromia::page_locator::{LocatorClickOptions, LocatorError, LocatorQuery};
use chromia::stealth::presets;
use serde_json::{Value, json};

use crate::spawn_http_server;

/// 4. BoundingBox & ScrollIntoView (`elementhandle-bounding-box.spec.ts` EH-001..008,
/// `elementhandle-scroll-into-view.spec.ts` EH-093..098).
#[tokio::test]
async fn pw_bounding_box_and_scroll_into_view() {
    let (xo_base, xo_srv) = spawn_http_server(vec![(
        "/xo-child",
        r#"<!doctype html><html><head><style>
            body { margin: 0; }
            #xo-box { position: absolute; left: 15px; top: 20px; width: 90px; height: 40px; }
        </style></head><body><div id="xo-box">XO</div></body></html>"#,
    )])
    .await;

    let main_html = Box::leak(
        format!(
            r#"<!doctype html><html><head><style>
            body {{ margin: 0; height: 3200px; }}
            #norm {{ position: absolute; left: 30px; top: 40px; width: 120px; height: 50px; }}
            #fixed-hdr {{ position: fixed; left: 10px; top: 12px; width: 200px; height: 30px; }}
            #fixed-btn {{ display: block; width: 80px; height: 24px; }}
            #disp-none {{ display: none; width: 80px; height: 20px; }}
            #vis-hidden {{ visibility: hidden; width: 80px; height: 20px; }}
            #zero {{ width: 0; height: 0; }}
            #far {{ position: absolute; left: 25px; top: 2400px; width: 140px; height: 36px; }}
            #near-bottom {{ position: absolute; left: 25px; top: 3050px; width: 140px; height: 36px; }}
            #xo {{ position: absolute; left: 50px; top: 150px; width: 300px; height: 200px; border: 0; }}
            #same-if {{ position: absolute; left: 50px; top: 400px; width: 300px; height: 180px; border: 0; }}
        </style></head><body>
            <div id="norm">Normal</div>
            <div id="fixed-hdr"><button id="fixed-btn" type="button">FixedBtn</button></div>
            <div id="disp-none">None</div>
            <div id="vis-hidden">Hidden</div>
            <div id="zero"></div>
            <svg width="120" height="80" style="position:absolute;left:200px;top:40px;">
                <defs><rect id="svg-in-defs" width="60" height="40" /></defs>
                <rect id="svg-rect" x="10" y="10" width="60" height="40" />
                <rect id="svg-neg" x="10" y="10" width="-10" height="40" />
            </svg>
            <svg width="200" height="200" viewBox="0 0 100 100" style="position:absolute;left:350px;top:40px;">
                <rect id="svg-vb-rect" x="10" y="10" width="20" height="20" />
            </svg>
            <svg width="120" height="80" style="display:none;">
                <rect id="svg-hidden" width="60" height="40" />
            </svg>
            <button id="far" type="button">FarButton</button>
            <button id="near-bottom" type="button">NearBottom</button>
            <iframe id="xo" name="xoFrame" src="{xo_base}/xo-child"></iframe>
            <iframe id="same-if" name="sameIf" src="/same-child"></iframe>
            <script>
                window.__farClicked = false;
                window.__fixedClicked = false;
                document.getElementById('far').addEventListener('click', () => {{ window.__farClicked = true; }});
                document.getElementById('fixed-btn').addEventListener('click', () => {{ window.__fixedClicked = true; }});
            </script>
        </body></html>"#
        )
        .into_boxed_str(),
    );
    let same_child = r#"<!doctype html><html><head><style>
        body { margin: 0; height: 2200px; }
        #inner-far { position: absolute; left: 10px; top: 1800px; width: 100px; height: 30px; }
    </style></head><body><button id="inner-far" type="button">InnerFar</button></body></html>"#;
    let (main_base, main_srv) =
        spawn_http_server(vec![("/", main_html), ("/same-child", same_child)]).await;

    let mut page = Page::navigate(&format!("{main_base}/"), presets::chrome_160_macos(), 3)
        .await
        .expect("nav");

    let bb = page
        .locator_bounding_box(&LocatorQuery::new("#norm"))
        .await
        .expect("bb")
        .expect("some");
    assert!((bb.x - 30.0).abs() < 2.0 && (bb.y - 40.0).abs() < 2.0);
    assert!((bb.width - 120.0).abs() < 2.0 && (bb.height - 50.0).abs() < 2.0);

    // Dynamic JS style resize forces fresh bounding rect!
    page.evaluate("const e = document.getElementById('norm'); e.style.width = '240px'; e.style.height = '90px';")
        .expect("resize");
    let bb2 = page
        .locator_bounding_box(&LocatorQuery::new("#norm"))
        .await
        .expect("bb2")
        .expect("some2");
    assert!(
        (bb2.width - 240.0).abs() < 2.0 && (bb2.height - 90.0).abs() < 2.0,
        "expected resized 240x90, got {bb2:?}"
    );

    // None for display:none, visibility:hidden, and zero-size.
    for sel in ["#disp-none", "#vis-hidden", "#zero"] {
        assert!(
            page.locator_bounding_box(&LocatorQuery::new(sel))
                .await
                .expect("bb none")
                .is_none(),
            "expected bounding_box None for {sel}"
        );
    }

    // SVG <rect> bounding box, viewBox scaling, and non-rendered <defs>/negative/display:none exclusion.
    let svg_bb = page
        .locator_bounding_box(&LocatorQuery::new("#svg-rect"))
        .await
        .expect("svg bb")
        .expect("svg rect should have bounding box");
    assert!(
        (svg_bb.x - 210.0).abs() < 2.0
            && (svg_bb.y - 50.0).abs() < 2.0
            && (svg_bb.width - 60.0).abs() < 2.0
            && (svg_bb.height - 40.0).abs() < 2.0,
        "expected (210,50,60x40) svg rect, got {svg_bb:?}"
    );
    let vb_bb = page
        .locator_bounding_box(&LocatorQuery::new("#svg-vb-rect"))
        .await
        .expect("svg vb bb")
        .expect("viewBox-scaled svg rect should have bounding box");
    assert!(
        (vb_bb.x - 370.0).abs() < 2.0
            && (vb_bb.y - 60.0).abs() < 2.0
            && (vb_bb.width - 40.0).abs() < 2.0
            && (vb_bb.height - 40.0).abs() < 2.0,
        "expected viewBox-scaled (370,60,40x40), got {vb_bb:?}"
    );
    for hidden_svg in ["#svg-hidden", "#svg-in-defs", "#svg-neg"] {
        assert!(
            page.locator_bounding_box(&LocatorQuery::new(hidden_svg))
                .await
                .expect("svg hidden bb")
                .is_none(),
            "expected None bounding_box for {hidden_svg}"
        );
        assert!(
            !page
                .locator_is_visible(&LocatorQuery::new(hidden_svg))
                .await
                .expect("svg hidden vis"),
            "expected visible=false for {hidden_svg}"
        );
    }

    // Cross-origin iframe element bounding box includes iframe viewport offset (>= 50+15, 150+20).
    let xo_q = LocatorQuery::new("#xo-box").in_frame(FrameTarget::by_name("xoFrame"));
    let xo_bb = page
        .locator_bounding_box(&xo_q)
        .await
        .expect("xo bb")
        .expect("xo box");
    assert!(
        xo_bb.x >= 60.0 && xo_bb.y >= 160.0,
        "expected offset xo box, got {xo_bb:?}"
    );
    assert!((xo_bb.width - 90.0).abs() < 2.0 && (xo_bb.height - 40.0).abs() < 2.0);

    // Offscreen scroll_into_view + click on scrolled element + fixed element invariance.
    let siv = page
        .locator_scroll_into_view(&LocatorQuery::new("#far"))
        .await
        .expect("siv");
    assert!(siv.scrolled);
    let far_bb = siv.bounding_box.expect("far bb after scroll");
    assert!(
        far_bb.y >= 0.0 && far_bb.y < 1200.0,
        "far should enter viewport, got {far_bb:?}"
    );
    let scroll_y = page
        .evaluate_json("window.scrollY")
        .unwrap()
        .as_f64()
        .unwrap_or(0.0);
    assert!(
        scroll_y >= 1500.0,
        "expected window.scrollY to advance after scrollIntoView, got {scroll_y}"
    );
    let fixed_bb = page
        .locator_bounding_box(&LocatorQuery::new("#fixed-hdr"))
        .await
        .expect("fixed bb")
        .expect("fixed");
    assert!(
        (fixed_bb.y - 12.0).abs() < 2.0,
        "position:fixed element must not shift with scrollY, got {fixed_bb:?}"
    );
    // Descendant inside `position:fixed` must also stay viewport-pinned and clicking/scrolling it must NOT jump scrollY.
    let fixed_btn_bb = page
        .locator_bounding_box(&LocatorQuery::new("#fixed-btn"))
        .await
        .expect("fixed btn bb")
        .expect("fixed btn");
    assert!(
        (fixed_btn_bb.y - 12.0).abs() < 2.0,
        "descendant of position:fixed must not shift with scrollY, got {fixed_btn_bb:?}"
    );
    page.locator_scroll_into_view(&LocatorQuery::new("#fixed-btn"))
        .await
        .expect("siv fixed btn");
    page.locator_click(
        &LocatorQuery::new("#fixed-btn"),
        &LocatorClickOptions {
            humanize: false,
            ..Default::default()
        },
    )
    .await
    .expect("click fixed btn");
    assert_eq!(
        page.evaluate_json("window.__fixedClicked").unwrap(),
        json!(true)
    );
    let scroll_after_fixed = page
        .evaluate_json("window.scrollY")
        .unwrap()
        .as_f64()
        .unwrap_or(0.0);
    assert!(
        (scroll_after_fixed - scroll_y).abs() < 1.0,
        "fixed descendant click/scrollIntoView must not jump window.scrollY ({scroll_y} -> {scroll_after_fixed})"
    );

    // Same-origin iframe scroll_into_view must NOT mutate the outer window.scrollY.
    let same_q = LocatorQuery::new("#inner-far").in_frame(FrameTarget::by_name("sameIf"));
    let _ = page
        .locator_scroll_into_view(&same_q)
        .await
        .expect("same-if siv");
    let scroll_after_same_if = page
        .evaluate_json("window.scrollY")
        .unwrap()
        .as_f64()
        .unwrap_or(0.0);
    assert!(
        (scroll_after_same_if - scroll_y).abs() < 1.0,
        "same-origin iframe scrollIntoView leaked into outer window.scrollY ({scroll_y} -> {scroll_after_same_if})"
    );

    // Near-bottom scroll_into_view must clamp scrollY <= maxScrollY (3200 - innerHeight).
    let vh = page
        .evaluate_json("window.innerHeight")
        .unwrap()
        .as_f64()
        .unwrap_or(789.0);
    let nb_siv = page
        .locator_scroll_into_view(&LocatorQuery::new("#near-bottom"))
        .await
        .expect("near-bottom siv");
    assert!(nb_siv.bounding_box.is_some());
    let clamped_scroll_y = page
        .evaluate_json("window.scrollY")
        .unwrap()
        .as_f64()
        .unwrap_or(0.0);
    let max_scroll_y = (3200.0 - vh).max(0.0);
    assert!(
        clamped_scroll_y <= max_scroll_y + 1.0,
        "scrollY ({clamped_scroll_y}) exceeded maxScrollY ({max_scroll_y})"
    );
    page.locator_click(
        &LocatorQuery::new("#far"),
        &LocatorClickOptions {
            humanize: false,
            ..Default::default()
        },
    )
    .await
    .expect("click far");
    assert_eq!(
        page.evaluate_json("window.__farClicked").unwrap(),
        json!(true)
    );

    // Visibility:hidden & zero-size scroll_into_view handled gracefully without crashing.
    let siv_vis = page
        .locator_scroll_into_view(&LocatorQuery::new("#vis-hidden"))
        .await
        .expect("siv vis");
    assert!(siv_vis.bounding_box.is_none());
    let siv_zero = page
        .locator_scroll_into_view(&LocatorQuery::new("#zero"))
        .await
        .expect("siv zero");
    assert!(siv_zero.bounding_box.is_none());

    // Detached ElementHandle -> StaleElement on scroll_into_view.
    let h = page
        .locator_resolve_handle(&LocatorQuery::new("#norm"))
        .await
        .expect("h");
    page.evaluate("document.getElementById('norm').remove()")
        .expect("rm");
    assert!(matches!(
        page.handle_scroll_into_view(&h).await,
        Err(LocatorError::StaleElement(_))
    ));

    main_srv.abort();
    xo_srv.abort();
}

/// 5. Native `evaluate_json` edge cases (`page-evaluate.spec.ts` EV-002..025).
#[tokio::test]
async fn pw_evaluate_json_edge_cases() {
    let (base_a, srv_a) = spawn_http_server(vec![(
        "/",
        "<!doctype html><html><body><script>window.JSON.stringify=()=>{throw new Error('TAMPERED');};window.__origin='A';</script></body></html>",
    )])
    .await;
    let (base_b, srv_b) = spawn_http_server(vec![(
        "/",
        "<!doctype html><html><body><script>window.__origin='B';</script></body></html>",
    )])
    .await;

    let mut page = Page::navigate(&format!("{base_a}/"), presets::chrome_160_macos(), 3)
        .await
        .expect("nav A");

    // NaN, Infinity, -Infinity -> null; -0 -> 0; arrays stay arrays; Map/Set -> {}.
    assert_eq!(page.evaluate_json("NaN").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("Infinity").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("-Infinity").unwrap(), Value::Null);
    assert_eq!(page.evaluate_json("-0").unwrap(), json!(0));
    assert_eq!(
        page.evaluate_json("[1, undefined, NaN, 'ok']").unwrap(),
        json!([1, null, null, "ok"])
    );
    assert_eq!(
        page.evaluate_json("new Map([['a', 1]])").unwrap(),
        json!({})
    );
    assert_eq!(page.evaluate_json("new Set([1, 2, 3])").unwrap(), json!({}));

    // Unicode, CJK, emoji, surrogate pairs.
    let uni = page
        .evaluate_json(r#"({ cjk: "中文日本語한국어", emoji: "🚀🦀👨‍👩‍👧‍👦", pair: "\uD83D\uDE00" })"#)
        .expect("unicode");
    assert_eq!(uni["cjk"], "中文日本語한국어");
    assert_eq!(uni["emoji"], "🚀🦀👨‍👩‍👧‍👦");
    assert_eq!(uni["pair"], "😀");

    // Large 256 KiB ASCII & Unicode string payloads.
    let big_ascii = page
        .evaluate_json("'x'.repeat(262144)")
        .expect("256k ascii");
    assert_eq!(big_ascii.as_str().unwrap().len(), 262_144);
    let big_uni = page.evaluate_json("'中'.repeat(87381)").expect("256k utf8");
    assert_eq!(big_uni.as_str().unwrap().chars().count(), 87_381);

    // Async Promise resolve & reject.
    let resolved = page
        .evaluate_json_with_options(
            "Promise.resolve({ asyncOk: true, origin: window.__origin })",
            true,
            Some(Duration::from_secs(2)),
        )
        .await
        .expect("resolve");
    assert_eq!(resolved, json!({ "asyncOk": true, "origin": "A" }));

    let rejected = page
        .evaluate_json_with_options(
            "Promise.reject(new Error('pw-reject-boom'))",
            true,
            Some(Duration::from_secs(2)),
        )
        .await;
    assert!(rejected.is_err());
    assert!(rejected.unwrap_err().contains("pw-reject-boom"));

    // Immediate evaluation after cross-origin navigation (server A -> server B).
    drop(page);
    let mut page_b = Page::navigate(&format!("{base_b}/"), presets::chrome_160_macos(), 3)
        .await
        .expect("nav B");
    assert_eq!(page_b.evaluate_json("window.__origin").unwrap(), json!("B"));

    srv_a.abort();
    srv_b.abort();
}

/// 6. Batch `extract` edge cases: sparse rows, 3-level contextual scoping,
/// `all: true` + `limit`, `<details>` / Shadow DOM visibility, cross-origin iframe.
#[tokio::test]
async fn pw_batch_extract_edge_cases() {
    let (xo_base, xo_srv) = spawn_http_server(vec![(
        "/xo-list",
        r#"<!doctype html><html><body>
            <div class="xo-row" data-k="1"><span class="name">XO-Alpha</span></div>
            <div class="xo-row" data-k="2"><span class="name">XO-Beta</span></div>
        </body></html>"#,
    )])
    .await;

    let main_html = Box::leak(
        format!(
            r#"<!doctype html><html><head><style>
            .card, details, summary, #d-closed-body, #d-open-body {{ display: block; width: 120px; height: 24px; }}
        </style></head><body>
            <div class="region">
                <span class="title">North</span>
                <div class="store">
                    <span class="title">Store-N1</span>
                    <div class="item"><span class="title">Apple</span></div>
                    <div class="item"><span class="title">Apricot</span></div>
                    <div class="item"><span class="title">Avocado</span></div>
                </div>
            </div>
            <div class="region">
                <span class="title">South</span>
            </div>

            <details id="d-closed">
                <summary id="d-closed-sum">ClosedSum</summary>
                <p id="d-closed-body">ClosedBody</p>
            </details>
            <details id="d-open" open>
                <summary id="d-open-sum">OpenSum</summary>
                <p id="d-open-body">OpenBody</p>
            </details>
            <iframe name="xoList" src="{xo_base}/xo-list"></iframe>
        </body></html>"#
        )
        .into_boxed_str(),
    );
    let (main_base, main_srv) = spawn_http_server(vec![("/", main_html)]).await;

    let mut page = Page::navigate(&format!("{main_base}/"), presets::chrome_160_macos(), 3)
        .await
        .expect("nav");

    // 3-level contextual scoping (`region` -> `store` -> `item`) with sparse row + `all: true` + `limit`.
    let item_fields = BTreeMap::from([("name".to_string(), ExtractField::text(Some(".title")))]);
    let store_fields = BTreeMap::from([
        (
            "store_name".to_string(),
            ExtractField::text(Some(":scope > .title")),
        ),
        (
            "items".to_string(),
            ExtractField::list(Some(".item"), item_fields).with_limit(2),
        ),
        (
            "item_names".to_string(),
            ExtractField::text(Some(".item .title"))
                .with_all(true)
                .with_limit(2),
        ),
    ]);
    let region_spec = ExtractSpec {
        base_selector: Some(".region".to_string()),
        fields: BTreeMap::from([
            (
                "region".to_string(),
                ExtractField::text(Some(":scope > .title")),
            ),
            (
                "primary_store".to_string(),
                ExtractField::nested(Some(".store"), store_fields.clone()),
            ),
            (
                "stores".to_string(),
                ExtractField::list(Some(".store"), store_fields),
            ),
        ]),
        ..Default::default()
    };

    let res = page.extract(&region_spec).await.expect("extract regions");
    assert_eq!(res.matched_count, 2);
    let rows = res.items.as_array().expect("rows");
    assert_eq!(rows[0]["region"], "North");
    assert_eq!(rows[0]["primary_store"]["store_name"], "Store-N1");
    assert_eq!(
        rows[0]["primary_store"]["item_names"],
        json!(["Apple", "Apricot"])
    );
    assert_eq!(
        rows[0]["primary_store"]["items"].as_array().unwrap().len(),
        2
    );
    // Sparse row #2 has no `.store`: nested -> null, list -> [], ZERO cross-row leakage!
    assert_eq!(rows[1]["region"], "South");
    assert_eq!(rows[1]["primary_store"], Value::Null);
    assert_eq!(rows[1]["stores"], json!([]));

    // Closed vs open <details> visibility in `extract`.
    let det_spec = ExtractSpec {
        fields: BTreeMap::from([
            (
                "closed_sum_vis".to_string(),
                ExtractField::visible(Some("#d-closed-sum")),
            ),
            (
                "closed_body_vis".to_string(),
                ExtractField::visible(Some("#d-closed-body")),
            ),
            (
                "closed_body_box".to_string(),
                ExtractField::bounding_box(Some("#d-closed-body")),
            ),
            (
                "open_body_vis".to_string(),
                ExtractField::visible(Some("#d-open-body")),
            ),
            (
                "closed_text".to_string(),
                ExtractField::text(Some("#d-closed")),
            ),
        ]),
        ..Default::default()
    };
    let det_res = page.extract(&det_spec).await.expect("det extract");
    assert_eq!(det_res.items["closed_sum_vis"], json!(true));
    assert_eq!(det_res.items["closed_body_vis"], json!(false));
    assert_eq!(det_res.items["closed_body_box"], Value::Null);
    assert_eq!(det_res.items["open_body_vis"], json!(true));
    assert_eq!(det_res.items["closed_text"], json!("ClosedSum"));

    // Cross-origin iframe batch extraction.
    let xo_spec = ExtractSpec {
        base_selector: Some(".xo-row".to_string()),
        frame: Some(FrameTarget::by_name("xoList")),
        fields: BTreeMap::from([
            ("k".to_string(), ExtractField::attr(None::<&str>, "data-k")),
            ("name".to_string(), ExtractField::text(Some(".name"))),
        ]),
        ..Default::default()
    };
    let xo_res = page.extract(&xo_spec).await.expect("xo extract");
    assert_eq!(
        xo_res.items,
        json!([
            { "k": "1", "name": "XO-Alpha" },
            { "k": "2", "name": "XO-Beta" },
        ])
    );

    main_srv.abort();
    xo_srv.abort();
}
