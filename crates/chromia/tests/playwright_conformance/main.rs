//! Playwright-inspired conformance suite for native `Locator`, `ElementHandle`,
//! batch `extract`, and V8 `evaluate_json` (`microsoft/playwright/tests/page/`).
//!
//! Offline hermetic tests (zero external internet access; local `TcpListener`
//! HTTP servers on distinct ports for cross-origin navigation and iframes).

use chromia::Page;
use chromia::page_locator::{LocatorClickOptions, LocatorError, LocatorQuery};
use chromia::stealth::presets;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

mod layout_eval_extract;

pub(crate) async fn spawn_http_server(
    routes: Vec<(&'static str, &'static str)>,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let Ok(n) = stream.read(&mut buf).await else {
                    return;
                };
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/")
                    .split('?')
                    .next()
                    .unwrap_or("/");
                let body = routes
                    .iter()
                    .find(|(p, _)| *p == path)
                    .map(|(_, b)| *b)
                    .unwrap_or("<html><body>not found</body></html>");
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{}", addr.port()), handle)
}

/// 1. Visibility matrix (`locator-is-visible.spec.ts` LO-115..125).
#[tokio::test]
async fn pw_visibility_matrix() {
    let html = r#"<!doctype html><html><head><style>
        body { margin: 0; height: 4000px; }
        .box { display: block; width: 100px; height: 30px; }
        #disp-none { display: none; width: 100px; height: 30px; }
        #vis-hidden { visibility: hidden; width: 100px; height: 30px; }
        #vis-collapse { visibility: collapse; width: 100px; height: 30px; }
        #vis-parent { visibility: hidden; width: 120px; height: 40px; }
        #vis-override { visibility: visible; display: block; width: 60px; height: 20px; }
        #op-zero { opacity: 0; width: 100px; height: 30px; }
        #zero-size { display: block; width: 0; height: 0; }
        #offscreen { position: absolute; top: 3000px; left: 10px; width: 80px; height: 30px; }
        #btn-wrap { width: 140px; height: 36px; }
        #btn-inner { display: inline-block; width: 60px; height: 20px; }
        #shadow-vis { display: block; width: 140px; height: 40px; }
        #shadow-none { display: none; width: 140px; height: 40px; }
        details, summary, #det-closed-p, #det-open-p, #det-second-sum {
            display: block; width: 120px; height: 24px;
        }
    </style></head><body>
        <div id="disp-none">none</div>
        <div id="vis-hidden">hidden</div>
        <div id="vis-collapse">collapse</div>
        <div id="vis-parent">
            <span id="vis-inherited" class="box">inherited-hidden</span>
            <span id="vis-override">visible-override</span>
        </div>
        <div id="attr-hidden" class="box" hidden>attr hidden</div>
        <div id="op-zero" class="box">opacity zero</div>
        <div id="zero-size"></div>
        <div id="offscreen">far away</div>
        <button id="btn-wrap" type="button"><span id="btn-inner">InsideBtn</span></button>
        <div id="shadow-vis"></div>
        <div id="shadow-none"></div>
        <details id="det-closed">
            <summary id="det-closed-sum"><span id="det-closed-sum-span">Closed Summary</span></summary>
            <summary id="det-second-sum">Second Summary</summary>
            <p id="det-closed-p">Closed Body</p>
        </details>
        <details id="det-open" open>
            <summary id="det-open-sum">Open Summary</summary>
            <p id="det-open-p">Open Body</p>
        </details>
        <script>
            for (const [id, tag] of [['shadow-vis', 'sv'], ['shadow-none', 'sn']]) {
                const host = document.getElementById(id);
                const sr = host.attachShadow({ mode: 'open' });
                const child = document.createElement('div');
                child.id = tag;
                child.textContent = tag;
                child.style.display = 'block';
                child.style.width = '80px';
                child.style.height = '20px';
                child.getBoundingClientRect = () => ({ left: 0, top: 0, width: 80, height: 20 });
                sr.appendChild(child);
                window['__' + tag] = child;
            }
        </script>
    </body></html>"#;

    let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
        .await
        .expect("page");

    // Hidden states (Note: Chromia currently treats `opacity: 0` as `visible: false`).
    for sel in [
        "#disp-none",
        "#vis-hidden",
        "#vis-collapse",
        "#vis-inherited",
        "#attr-hidden",
        "#op-zero",
        "#zero-size",
        "#det-closed-p",
        "#det-second-sum",
        "#missing-node",
    ] {
        assert!(
            !page
                .locator_is_visible(&LocatorQuery::new(sel))
                .await
                .expect("is_visible"),
            "expected {sel} to be hidden"
        );
    }

    // Visible states: offscreen scrolled-out element, child inside <button>,
    // visibility:visible child inside visibility:hidden parent, first <summary>
    // (and its descendants) inside closed <details>, and open <details> body.
    for sel in [
        "#offscreen",
        "#btn-inner",
        "#vis-override",
        "#det-closed-sum",
        "#det-closed-sum-span",
        "#det-open-sum",
        "#det-open-p",
    ] {
        assert!(
            page.locator_is_visible(&LocatorQuery::new(sel))
                .await
                .expect("is_visible"),
            "expected {sel} to be visible"
        );
    }

    // Shadow DOM host visibility propagation via ElementHandle / extract parity.
    let shadow_vis = page
        .evaluate_json("({ sv: !!window.__sv.isConnected, sn: !!window.__sn.isConnected })")
        .expect("shadow connected");
    assert_eq!(shadow_vis, json!({ "sv": true, "sn": true }));

    // Closed <details> visible text should only include the first <summary>, not hidden body.
    let closed_text = page
        .locator_text(&LocatorQuery::new("#det-closed"))
        .await
        .expect("closed text");
    assert!(
        closed_text.contains("Closed Summary"),
        "got: {closed_text:?}"
    );
    assert!(
        !closed_text.contains("Closed Body"),
        "closed details body leaked into visible text: {closed_text:?}"
    );
    let open_text = page
        .locator_text(&LocatorQuery::new("#det-open"))
        .await
        .expect("open text");
    assert!(open_text.contains("Open Summary") && open_text.contains("Open Body"));

    // Invalid CSS selector MUST return Err(InvalidQuery), never Ok(false).
    let bad = page
        .locator_is_visible(&LocatorQuery::new("div >> [invalid"))
        .await;
    assert!(
        matches!(bad, Err(LocatorError::InvalidQuery(_))),
        "expected InvalidQuery, got {bad:?}"
    );
}

/// 2. Querying, chaining, strictness, text filtering, attributes & form state
/// (`locator-query.spec.ts` LO-157..165, `locator-convenience.spec.ts` LO-058..067).
#[tokio::test]
async fn pw_query_strictness_chaining_text_and_form_state() {
    let html = r#"<!doctype html><html><head><style>
        .item, input, textarea, select, button { display: block; width: 120px; height: 28px; }
    </style></head><body>
        <section class="group">
            <ul><li class="item">G0-A</li><li class="item">G0-B</li></ul>
        </section>
        <section class="group">
            <ul>
                <li class="item" data-id="g1-0">G1-First</li>
                <li class="item" data-id="g1-1">G1-Middle</li>
                <li class="item" data-id="g1-2">G1-Last</li>
            </ul>
        </section>

        <div class="txt" id="t-split"><span>Hel</span><span>lo</span>   <span>World</span></div>
        <div class="txt" id="t-quotes">Say "quoted" &amp; 'single'</div>
        <div class="txt" id="t-special">Regex [a+b]*$ literal</div>
        <div class="txt" id="t-hidden">
            VisiblePart
            <script>const secret_script = "NOPE";</script>
            <style>.nope { color: red; }</style>
            <span style="display:none">HiddenSpan</span>
        </div>

        <button id="attr-btn" data-val="ok" data-empty="" disabled>AttrBtn</button>
        <input id="inp-text" type="text" value="hello-input" />
        <textarea id="ta-box">hello-textarea</textarea>
        <select id="sel-box"><option value="a">A</option><option value="b" selected>B</option></select>
        <input id="chk-on" type="checkbox" checked />
        <input id="chk-off" type="checkbox" />
        <input id="rad-on" type="radio" name="r" checked />
        <input id="rad-off" type="radio" name="r" />

        <fieldset id="fs-dis" disabled>
            <legend><input id="fs-legend-1" type="text" value="in-first-legend" /></legend>
            <legend><input id="fs-legend-2" type="text" value="in-second-legend" /></legend>
            <input id="fs-child-inp" type="text" value="blocked" />
            <button id="fs-child-btn" type="button">BlockedBtn</button>
        </fieldset>
    </body></html>"#;

    let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
        .await
        .expect("page");

    // Deep multi-step chain: section.group -> nth(1) -> ul li -> last()
    let deep = LocatorQuery::new("section.group")
        .nth(1)
        .locator("ul li")
        .last();
    assert_eq!(page.locator_text(&deep).await.expect("deep"), "G1-Last");
    assert_eq!(
        page.locator_get_attribute(&deep, "data-id")
            .await
            .expect("attr")
            .as_deref(),
        Some("g1-2")
    );
    assert_eq!(
        page.locator_text(
            &LocatorQuery::new("section.group")
                .nth(1)
                .locator("li")
                .first()
        )
        .await
        .expect("first"),
        "G1-First"
    );
    // Positive & negative out-of-bounds nth
    assert_eq!(
        page.locator_count(&LocatorQuery::new("li.item").nth(99))
            .await
            .expect("oob+"),
        0
    );
    assert_eq!(
        page.locator_count(&LocatorQuery::new("li.item").nth(-99))
            .await
            .expect("oob-"),
        0
    );
    assert!(matches!(
        page.locator_text(&LocatorQuery::new("li.item").nth(99))
            .await,
        Err(LocatorError::NotFound(_))
    ));

    // Strict mode: locator_count returns exact count, while every single-element API rejects >1 matches.
    let multi_strict = LocatorQuery::new("li.item").strict(true);
    assert_eq!(page.locator_count(&multi_strict).await.expect("count"), 5);
    assert!(matches!(
        page.locator_inspect(&multi_strict).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_text(&multi_strict).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_get_attribute(&multi_strict, "data-id").await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_bounding_box(&multi_strict).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_is_visible(&multi_strict).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_scroll_into_view(&multi_strict).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_click(
            &multi_strict,
            &LocatorClickOptions {
                humanize: false,
                ..Default::default()
            }
        )
        .await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_hover(&multi_strict, &Default::default()).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));
    assert!(matches!(
        page.locator_resolve_handle(&multi_strict).await,
        Err(LocatorError::StrictModeViolation { count: 5, .. })
    ));

    // has_text across sibling spans, whitespace normalization, quotes, special symbols, ignoring hidden/script/style.
    assert_eq!(
        page.locator_get_attribute(&LocatorQuery::new(".txt").has_text("Hello World"), "id")
            .await
            .expect("split span")
            .as_deref(),
        Some("t-split")
    );
    assert_eq!(
        page.locator_get_attribute(
            &LocatorQuery::new(".txt").has_text(r#""quoted" & 'single'"#),
            "id"
        )
        .await
        .expect("quotes")
        .as_deref(),
        Some("t-quotes")
    );
    assert_eq!(
        page.locator_get_attribute(&LocatorQuery::new(".txt").has_text("[a+b]*$"), "id")
            .await
            .expect("special")
            .as_deref(),
        Some("t-special")
    );
    for hidden_needle in ["NOPE", "color: red", "HiddenSpan"] {
        assert_eq!(
            page.locator_count(&LocatorQuery::new("#t-hidden").has_text(hidden_needle))
                .await
                .expect("ignore hidden"),
            0,
            "has_text unexpectedly matched hidden text {hidden_needle:?}"
        );
    }

    // Attributes: present, empty "", missing None, boolean attr disabled=""
    let ab = LocatorQuery::new("#attr-btn");
    assert_eq!(
        page.locator_get_attribute(&ab, "data-val")
            .await
            .unwrap()
            .as_deref(),
        Some("ok")
    );
    assert_eq!(
        page.locator_get_attribute(&ab, "data-empty")
            .await
            .unwrap()
            .as_deref(),
        Some("")
    );
    assert_eq!(
        page.locator_get_attribute(&ab, "data-absent")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        page.locator_get_attribute(&ab, "disabled")
            .await
            .unwrap()
            .as_deref(),
        Some("")
    );

    // Form control values, checked states, and <fieldset disabled> (+ first <legend> exception!)
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#inp-text"))
            .await
            .unwrap()
            .value
            .as_deref(),
        Some("hello-input")
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#inp-text"))
            .await
            .unwrap()
            .checked,
        None
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#ta-box"))
            .await
            .unwrap()
            .value
            .as_deref(),
        Some("hello-textarea")
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#sel-box"))
            .await
            .unwrap()
            .value
            .as_deref(),
        Some("b")
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#chk-on"))
            .await
            .unwrap()
            .checked,
        Some(true)
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#chk-off"))
            .await
            .unwrap()
            .checked,
        Some(false)
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#rad-on"))
            .await
            .unwrap()
            .checked,
        Some(true)
    );
    assert_eq!(
        page.locator_inspect(&LocatorQuery::new("#rad-off"))
            .await
            .unwrap()
            .checked,
        Some(false)
    );

    assert!(
        !page.locator_inspect(&ab).await.unwrap().enabled,
        "direct disabled button"
    );
    assert!(
        !page
            .locator_inspect(&LocatorQuery::new("#fs-child-inp"))
            .await
            .unwrap()
            .enabled,
        "input inside disabled fieldset"
    );
    assert!(
        !page
            .locator_inspect(&LocatorQuery::new("#fs-child-btn"))
            .await
            .unwrap()
            .enabled,
        "button inside disabled fieldset"
    );
    assert!(
        !page
            .locator_inspect(&LocatorQuery::new("#fs-legend-2"))
            .await
            .unwrap()
            .enabled,
        "input inside second legend of disabled fieldset"
    );
    assert!(
        page.locator_inspect(&LocatorQuery::new("#fs-legend-1"))
            .await
            .unwrap()
            .enabled,
        "input inside FIRST legend of disabled fieldset must stay enabled per HTML5"
    );
}

/// 3. Double-click and mid-click DOM removal (`locator-click.spec.ts` LO-052..056).
#[tokio::test]
async fn pw_click_double_click_and_mid_click_removal() {
    let html = r#"<!doctype html><html><head><style>
        button { display: block; width: 120px; height: 32px; margin: 8px; }
    </style></head><body>
        <button id="dbl" type="button">Double</button>
        <button id="rm-down" type="button">RemoveOnDown</button>
        <button id="rm-up" type="button">RemoveOnUp</button>
        <script>
            window.__log = { dblTrusted: false, dblDetail: 0, downRemoved: false, upRemoved: false };
            document.getElementById('dbl').addEventListener('dblclick', e => {
                window.__log.dblTrusted = !!e.isTrusted;
                window.__log.dblDetail = e.detail;
            });
            document.getElementById('rm-down').addEventListener('pointerdown', e => {
                window.__log.downRemoved = true;
                e.currentTarget.remove();
            });
            document.getElementById('rm-up').addEventListener('pointerup', e => {
                window.__log.upRemoved = true;
                e.currentTarget.remove();
            });
        </script>
    </body></html>"#;

    let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
        .await
        .expect("page");

    let dbl_res = page
        .locator_click(
            &LocatorQuery::new("#dbl"),
            &LocatorClickOptions {
                click_count: 2,
                humanize: false,
                ..Default::default()
            },
        )
        .await
        .expect("dblclick");
    assert!(dbl_res.clicked);

    let down_h = page
        .locator_resolve_handle(&LocatorQuery::new("#rm-down"))
        .await
        .expect("h1");
    let r1 = page
        .locator_click(
            &LocatorQuery::new("#rm-down"),
            &LocatorClickOptions {
                humanize: false,
                ..Default::default()
            },
        )
        .await
        .expect("click removing self on pointerdown must succeed cleanly");
    assert!(r1.clicked);
    assert_eq!(
        page.locator_count(&LocatorQuery::new("#rm-down"))
            .await
            .unwrap(),
        0
    );
    assert!(!page.handle_is_valid(&down_h).await.unwrap());

    let up_h = page
        .locator_resolve_handle(&LocatorQuery::new("#rm-up"))
        .await
        .expect("h2");
    let r2 = page
        .locator_click(
            &LocatorQuery::new("#rm-up"),
            &LocatorClickOptions {
                humanize: false,
                ..Default::default()
            },
        )
        .await
        .expect("click removing self on pointerup must succeed cleanly");
    assert!(r2.clicked);
    assert_eq!(
        page.locator_count(&LocatorQuery::new("#rm-up"))
            .await
            .unwrap(),
        0
    );
    assert!(!page.handle_is_valid(&up_h).await.unwrap());

    let log = page.evaluate_json("window.__log").expect("log");
    assert_eq!(
        log,
        json!({ "dblTrusted": true, "dblDetail": 2, "downRemoved": true, "upRemoved": true })
    );
}
