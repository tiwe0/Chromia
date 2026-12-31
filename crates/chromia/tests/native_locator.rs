//! Offline integration tests for Wave 1 Slice B: native stateless `Locator`,
//! Playwright-style strict mode, pure-Rust/V8 DOM inspection, native Σ-Λ
//! actions, same-origin & cross-origin iframe locators, and ABA-proof /
//! navigation-proof `ElementHandle` stale detection.

use std::sync::Arc;
use std::time::Duration;

use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_linux;
use chromia::{
    FrameTarget, KeyModifier, LocatorClickOptions, LocatorError, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorTypeOptions,
    LocatorWaitOptions, Page,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn spawn_http_server(
    handler: impl Fn(String) -> (u16, String) + Send + Sync + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local_addr").port();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let path = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let (status, body) = handler(path);
                let reason = if status == 200 { "OK" } else { "NOT FOUND" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), task)
}

#[tokio::test]
async fn locator_query_chaining_nth_filters_strict_and_serde() {
    // Verify flat and chained serde forms deserialize identically.
    let flat: LocatorQuery = serde_json::from_str(
        r#"{"selector":".item","nth":-1,"has_text":"Beta","visible_only":true,"strict":true}"#,
    )
    .expect("flat deserialize");
    let chained = LocatorQuery::new(".item")
        .last()
        .has_text("Beta")
        .visible_only(true)
        .strict(true);
    assert_eq!(flat, chained);
    assert!(
        serde_json::from_str::<LocatorQuery>(r#"{"steps":[{"selector":"div"}],"nth":0}"#).is_err(),
        "flat filter combined with steps must fail deserialization"
    );

    let html = r#"<!DOCTYPE html><html><head><style>
        .card { width: 200px; height: 40px; }
        .btn { width: 80px; height: 24px; }
        .off { display: none; }
    </style></head><body>
        <section class="group" id="g1">
            <div class="card"><button class="btn">Alpha</button></div>
            <div class="card"><button class="btn off">Hidden Beta</button></div>
            <div class="card"><button class="btn">Visible Beta</button></div>
        </section>
        <section class="group" id="g2">
            <div class="card"><button class="btn">Gamma</button></div>
            <div class="card"><button class="btn">Delta</button></div>
        </section>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .expect("page");

    assert_eq!(
        page.locator_count(&LocatorQuery::new(".btn"))
            .await
            .expect("count"),
        5
    );
    // Negative nth (-1 = last), positive nth, and out-of-bounds nth.
    assert_eq!(
        page.locator_text(&LocatorQuery::new(".btn").first())
            .await
            .expect("first"),
        "Alpha"
    );
    assert_eq!(
        page.locator_text(&LocatorQuery::new(".btn").last())
            .await
            .expect("last"),
        "Delta"
    );
    assert_eq!(
        page.locator_text(&LocatorQuery::new(".btn").nth(-2))
            .await
            .expect("nth -2"),
        "Gamma"
    );
    assert_eq!(
        page.locator_count(&LocatorQuery::new(".btn").nth(99))
            .await
            .expect("oob"),
        0
    );
    assert!(matches!(
        page.locator_text(&LocatorQuery::new(".btn").nth(-99)).await,
        Err(LocatorError::NotFound(_))
    ));

    // Chained `.locator().nth().locator()`.
    let second_group_first_btn = LocatorQuery::new("section.group")
        .nth(1)
        .locator(".card")
        .last()
        .locator("button");
    assert_eq!(
        page.locator_text(&second_group_first_btn)
            .await
            .expect("chained"),
        "Delta"
    );

    // `has_text` + `visible_only` filtering.
    let beta_all = LocatorQuery::new(".btn").has_text("Beta");
    assert_eq!(page.locator_count(&beta_all).await.expect("beta all"), 2);
    let beta_vis = LocatorQuery::new(".btn")
        .has_text("Beta")
        .visible_only(true);
    assert_eq!(page.locator_count(&beta_vis).await.expect("beta vis"), 1);
    assert_eq!(
        page.locator_text(&beta_vis).await.expect("beta vis text"),
        "Visible Beta"
    );

    // Strict mode violation vs explicit `.nth()` disambiguation.
    let strict_err = page
        .locator_inspect(&LocatorQuery::new(".btn").strict(true))
        .await;
    assert!(
        matches!(
            strict_err,
            Err(LocatorError::StrictModeViolation { count: 5, .. })
        ),
        "expected StrictModeViolation(5), got: {strict_err:?}"
    );
    let disambiguated = page
        .locator_inspect(&LocatorQuery::new(".btn").nth(0).strict(true))
        .await
        .expect("strict with nth");
    assert_eq!(disambiguated.text, "Alpha");

    // Upfront CSS syntax validation must reject invalid step-2 selectors even when step 0 has 0 matches.
    let bad_step2 = LocatorQuery::new("#missing").locator("div[[[");
    assert!(matches!(
        bad_step2.validate(),
        Err(LocatorError::InvalidQuery(_))
    ));
    assert!(matches!(
        page.locator_count(&bad_step2).await,
        Err(LocatorError::InvalidQuery(_))
    ));
    assert!(matches!(
        page.locator_wait_for(&bad_step2, &LocatorWaitOptions::detached())
            .await,
        Err(LocatorError::InvalidQuery(_))
    ));

    // `has_text` must NOT match hidden `<script>` / `display:none`-only containers.
    page.evaluate(
        "const d1 = document.createElement('div'); d1.className = 'ghost'; \
         const s = document.createElement('script'); s.textContent = 'const k = \"Beta\";'; d1.appendChild(s); \
         const d2 = document.createElement('div'); d2.className = 'ghost'; \
         d2.innerHTML = '<span style=\"display:none\">Beta</span>'; \
         document.body.appendChild(d1); document.body.appendChild(d2);",
    )
    .expect("inject ghost");
    assert_eq!(
        page.locator_count(&LocatorQuery::new(".ghost").has_text("Beta"))
            .await
            .expect("ghost count"),
        0
    );
}

#[tokio::test]
async fn locator_inspection_visibility_bounding_box_and_scroll_into_view() {
    let html = r#"<!DOCTYPE html><html><head><style>
        .box { width: 140px; height: 40px; display: block; }
        #disp-none { display: none; width: 100px; height: 30px; }
        #vis-hidden { visibility: hidden; width: 100px; height: 30px; }
        #op-zero { opacity: 0; width: 100px; height: 30px; }
        #ancestor-none { display: none; }
        #spacer { height: 2200px; width: 100px; }
        #far-down { width: 120px; height: 32px; }
    </style></head><body>
        <div id="vis" class="box" data-role="hero">Hello <span style="display:none">Secret</span>World<script>window.__k=1;</script></div>
        <div id="disp-none">None</div>
        <div id="vis-hidden">Hidden</div>
        <div id="op-zero">Zero</div>
        <div id="html-hidden" class="box" hidden>AttrHidden</div>
        <div id="ancestor-none"><div id="child-of-none" class="box">InheritedNone</div></div>
        <input id="chk" type="checkbox" checked class="box">
        <input id="dis" type="text" value="locked" disabled class="box">
        <div id="spacer"></div>
        <button id="far-down">Far Button</button>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .expect("page");

    let info = page
        .locator_inspect(&LocatorQuery::new("#vis"))
        .await
        .expect("inspect #vis");
    assert_eq!(info.tag_name, "DIV");
    assert_eq!(info.text, "Hello World");
    assert!(info.raw_text.contains("Secret"));
    assert_eq!(
        info.attributes.get("data-role").map(String::as_str),
        Some("hero")
    );
    assert!(info.visible);
    assert!(info.attached);
    assert!(info.enabled);
    assert_eq!(info.value, None);
    assert_eq!(info.checked, None);
    let bb = info.bounding_box.expect("visible box");
    assert!(bb.width >= 100.0 && bb.height >= 30.0, "box={bb:?}");

    assert_eq!(
        page.locator_get_attribute(&LocatorQuery::new("#vis"), "data-role")
            .await
            .expect("attr"),
        Some("hero".to_string())
    );
    assert_eq!(
        page.locator_get_attribute(&LocatorQuery::new("#vis"), "data-missing")
            .await
            .expect("missing attr"),
        None
    );

    // Form control inspection (`checked`, `value`, `enabled`).
    let chk_info = page
        .locator_inspect(&LocatorQuery::new("#chk"))
        .await
        .expect("chk");
    assert_eq!(chk_info.checked, Some(true));
    assert!(chk_info.enabled);
    let dis_info = page
        .locator_inspect(&LocatorQuery::new("#dis"))
        .await
        .expect("dis");
    assert_eq!(dis_info.value.as_deref(), Some("locked"));
    assert!(!dis_info.enabled);

    // Visibility matrix: display:none, visibility:hidden, opacity:0, hidden attr, hidden ancestor, missing.
    assert!(
        page.locator_is_visible(&LocatorQuery::new("#vis"))
            .await
            .expect("vis")
    );
    for hidden_sel in [
        "#disp-none",
        "#vis-hidden",
        "#op-zero",
        "#html-hidden",
        "#child-of-none",
        "#does-not-exist",
    ] {
        assert!(
            !page
                .locator_is_visible(&LocatorQuery::new(hidden_sel))
                .await
                .expect("is_visible"),
            "expected {hidden_sel} to be not visible"
        );
    }
    assert!(
        page.locator_bounding_box(&LocatorQuery::new("#disp-none"))
            .await
            .expect("bb disp-none")
            .is_none()
    );

    // Off-screen `scroll_into_view`.
    let siv = page
        .locator_scroll_into_view(&LocatorQuery::new("#far-down"))
        .await
        .expect("scroll_into_view");
    assert!(siv.scrolled, "expected off-screen element to scroll");
    assert!(siv.bounding_box.is_some());
}

#[tokio::test]
async fn locator_native_sigma_lambda_actions_and_wait_for() {
    let html = r#"<!DOCTYPE html><html><head><style>
        button, input, select { width: 120px; height: 32px; display: block; }
        #delayed { width: 100px; height: 24px; display: none; }
    </style></head><body>
        <div class="row"><button class="act">First</button></div>
        <div class="row"><button class="act" id="target-btn">Second</button></div>
        <input id="name-input" type="text" value="old">
        <select id="plan"><option value="free">Free</option><option value="pro">Pro</option></select>
        <div id="delayed">Ready!</div>
        <script>
            window.__events = [];
            document.querySelector('#target-btn').addEventListener('click', (e) => {
                window.__events.push('click:' + e.isTrusted);
            });
            document.querySelector('#target-btn').addEventListener('mouseenter', (e) => {
                window.__events.push('hover:' + e.isTrusted);
            });
            document.querySelector('#name-input').addEventListener('keydown', (e) => {
                if (e.ctrlKey && e.key.toLowerCase() === 'a') window.__events.push('ctrl-a:' + e.isTrusted);
            });
            document.querySelector('#plan').addEventListener('change', (e) => {
                window.__events.push('plan:' + e.target.value + ':' + e.isTrusted);
            });
            setTimeout(() => {
                document.querySelector('#delayed').style.display = 'block';
            }, 60);
        </script>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .expect("page");
    let before_keys = page
        .evaluate("JSON.stringify(Object.getOwnPropertyNames(globalThis).sort())")
        .expect("before keys");

    let btn_loc = LocatorQuery::new(".row").last().locator("button.act");
    let hov = page
        .locator_hover(&btn_loc, &LocatorHoverOptions::default())
        .await
        .expect("hover");
    assert!(hov.hovered);
    assert_eq!(hov.tag_name, "BUTTON");

    let clk = page
        .locator_click(&btn_loc, &LocatorClickOptions::default())
        .await
        .expect("click");
    assert!(clk.clicked);
    assert!(clk.trajectory_points > 0);

    let input_loc = LocatorQuery::new("#name-input");
    let mut type_opts = LocatorTypeOptions::new("Chromia");
    type_opts.clear = true;
    type_opts.humanize = false;
    let typed = page
        .locator_type(&input_loc, &type_opts)
        .await
        .expect("type");
    assert_eq!(typed.typed_chars, 7);
    assert_eq!(
        page.locator_inspect(&input_loc)
            .await
            .expect("inspect")
            .value
            .as_deref(),
        Some("Chromia")
    );

    let mut press_opts = LocatorPressOptions::new("a");
    press_opts.modifiers = vec![KeyModifier::Control];
    press_opts.humanize = false;
    let pressed = page
        .locator_press(&input_loc, &press_opts)
        .await
        .expect("press");
    assert_eq!(pressed.target_tag, "INPUT");

    let sel_res = page
        .locator_select_option(
            &LocatorQuery::new("#plan"),
            &LocatorSelectOptions::by_value("pro"),
        )
        .await
        .expect("select_option");
    assert_eq!(sel_res.selected_values, vec!["pro".to_string()]);

    let waited = page
        .locator_wait_for(
            &LocatorQuery::new("#delayed"),
            &LocatorWaitOptions::visible().with_timeout_ms(2_000),
        )
        .await
        .expect("wait visible");
    assert!(waited.matched);

    let evs = page
        .evaluate("JSON.stringify(window.__events)")
        .expect("events");
    for expected in ["hover:true", "click:true", "ctrl-a:true", "plan:pro:true"] {
        assert!(evs.contains(expected), "missing {expected} in {evs}");
    }

    // Zero JS-visible globals leaked onto globalThis.
    let after_keys = page
        .evaluate("JSON.stringify(Object.getOwnPropertyNames(globalThis).sort())")
        .expect("after keys");
    assert_eq!(before_keys, after_keys, "locator leaked globalThis keys");

    // `clear: true` + `locator_type` and repeated `Backspace` via `locator_press` on a `has_text` contenteditable.
    page.evaluate(
        "const ce = document.createElement('div'); ce.id = 'ce'; ce.setAttribute('contenteditable', 'true'); \
         ce.style.width = '120px'; ce.style.height = '24px'; ce.textContent = 'Hello'; document.body.appendChild(ce);",
    )
    .expect("add contenteditable");
    let ce_hello = LocatorQuery::new("div[contenteditable]").has_text("Hello");
    let mut ce_type = LocatorTypeOptions::new("World");
    ce_type.clear = true;
    ce_type.humanize = false;
    page.locator_type(&ce_hello, &ce_type)
        .await
        .expect("clear+type on has_text contenteditable");
    assert_eq!(
        page.locator_text(&LocatorQuery::new("#ce"))
            .await
            .expect("ce text"),
        "World"
    );
    let mut ce_bs = LocatorPressOptions::new("Backspace");
    ce_bs.repeat = 3;
    ce_bs.humanize = false;
    page.locator_press(
        &LocatorQuery::new("div[contenteditable]").has_text("World"),
        &ce_bs,
    )
    .await
    .expect("repeat Backspace on has_text contenteditable");
    assert_eq!(
        page.locator_text(&LocatorQuery::new("#ce"))
            .await
            .expect("ce after bs"),
        "Wo"
    );

    // Throwing `getBoundingClientRect` must report `is_visible = false` and `bounding_box = None` (no fake 40x20).
    page.evaluate(
        "const broken = document.createElement('div'); broken.id = 'broken-rect'; broken.textContent = 'x'; \
         broken.getBoundingClientRect = () => { throw new Error('rect boom'); }; document.body.appendChild(broken);",
    )
    .expect("add broken-rect");
    assert!(
        !page
            .locator_is_visible(&LocatorQuery::new("#broken-rect"))
            .await
            .expect("broken vis")
    );
    assert!(
        page.locator_bounding_box(&LocatorQuery::new("#broken-rect"))
            .await
            .expect("broken bb")
            .is_none()
    );
}

#[tokio::test]
async fn element_handle_aba_detach_and_navigation_stale_detection() {
    let html = r#"<!DOCTYPE html><html><head><style>
        button { width: 100px; height: 30px; }
    </style></head><body>
        <div id="host"><button id="target">Original</button></div>
        <script>
            window.__clicks = 0;
            document.querySelector('#target').addEventListener('click', () => { window.__clicks++; });
        </script>
    </body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/v1", None)
        .await
        .expect("page");

    let q = LocatorQuery::new("#target");
    let h1 = page.locator_resolve_handle(&q).await.expect("mint h1");
    let h1_again = page
        .locator_resolve_handle(&q)
        .await
        .expect("mint h1 again");
    assert_eq!(h1.id, h1_again.id, "same live element reuses handle id");
    assert!(page.handle_is_valid(&h1).await.expect("valid"));

    // Survives V8 GC on untouched element & supports handle inspect/hover/click/scroll.
    page.collect_garbage();
    assert!(page.handle_is_valid(&h1).await.expect("valid after gc"));
    assert_eq!(
        page.handle_inspect(&h1).await.expect("inspect").text,
        "Original"
    );
    assert!(
        page.handle_hover(
            &h1,
            &LocatorHoverOptions {
                humanize: false,
                timeout_ms: None
            }
        )
        .await
        .expect("handle_hover")
        .hovered
    );
    assert!(
        page.handle_click(
            &h1,
            &LocatorClickOptions {
                humanize: false,
                ..Default::default()
            }
        )
        .await
        .expect("handle_click")
        .clicked
    );
    let _ = page.handle_scroll_into_view(&h1).await.expect("handle_siv");
    assert_eq!(
        page.evaluate("String(window.__clicks)").expect("clicks"),
        "1"
    );

    // 1. Detach + recreate with identical id/selector -> old handle MUST be stale.
    page.evaluate(
        "const old = document.querySelector('#target'); old.remove(); \
         const b = document.createElement('button'); b.id = 'target'; b.textContent = 'Recreated'; \
         document.querySelector('#host').appendChild(b);",
    )
    .expect("detach+recreate");
    assert!(!page.handle_is_valid(&h1).await.expect("stale check"));
    assert!(matches!(
        page.handle_inspect(&h1).await,
        Err(LocatorError::StaleElement(_))
    ));
    assert!(matches!(
        page.handle_click(
            &h1,
            &LocatorClickOptions {
                humanize: false,
                ..Default::default()
            }
        )
        .await,
        Err(LocatorError::StaleElement(_))
    ));

    // 2. Mint handle on recreated node, then simulate direct arena ABA slot reuse.
    let h2 = page.locator_resolve_handle(&q).await.expect("mint h2");
    assert!(page.handle_is_valid(&h2).await.expect("h2 valid"));
    {
        let op_state = page.event_loop().runtime_mut().op_state();
        let mut st = op_state.borrow_mut();
        let ds = st.borrow_mut::<chromia::js_runtime::state::DomState>();
        let recycled_id = chromia::dom::NodeId::from_raw(h2.node_id);
        let parent = ds
            .dom
            .get(recycled_id)
            .and_then(|n| n.parent)
            .expect("parent");
        ds.dom.remove(recycled_id);
        let aba = ds
            .dom
            .create_element(chromia::dom::QualName::new("span"), Vec::new());
        assert_eq!(
            aba.to_raw(),
            h2.node_id,
            "arena free_list must recycle exact slot"
        );
        ds.dom.append_child(parent, aba);
    }
    assert!(!page.handle_is_valid(&h2).await.expect("aba stale"));
    assert!(matches!(
        page.handle_inspect(&h2).await,
        Err(LocatorError::StaleElement(_))
    ));

    // 2b. Forged / mismatched ABA handle id targeting a live connected node must also fail.
    let mut forged_aba = h2.clone();
    forged_aba.id = u64::MAX - 1;
    assert!(
        !page
            .handle_is_valid(&forged_aba)
            .await
            .expect("forged aba stale")
    );

    // 3. Reload / navigation (`reload_html`) advances document epoch and invalidates handles.
    let h3 = page
        .locator_resolve_handle(&LocatorQuery::new("#host"))
        .await
        .expect("mint h3");
    assert!(page.handle_is_valid(&h3).await.expect("h3 valid"));
    page.reload_html(
        "<!DOCTYPE html><html><body><div id='host'><button id='target'>V2</button></div></body></html>",
        "https://example.test/v2",
    );
    assert!(!page.handle_is_valid(&h3).await.expect("reload stale"));
    let h4 = page
        .locator_resolve_handle(&LocatorQuery::new("#host"))
        .await
        .expect("mint h4");
    assert_ne!(
        h3.doc_epoch, h4.doc_epoch,
        "reload must mint fresh doc_epoch"
    );
}

#[tokio::test]
async fn locator_and_handle_work_across_same_origin_and_cross_origin_iframes() {
    let (cross_base, cross_srv) = spawn_http_server(|path| match path.as_str() {
        "/cross" => (
            200,
            "<!DOCTYPE html><html><body><button id='xo-btn' style='width:90px;height:26px'>CrossBtn</button>\
             <script>window.__xo=0;document.querySelector('#xo-btn').addEventListener('click',()=>window.__xo++);</script></body></html>"
                .into(),
        ),
        _ => (404, "missing".into()),
    })
    .await;

    let cross_for_host = cross_base.clone();
    let (host_base, host_srv) = spawn_http_server(move |path| match path.as_str() {
        "/" => (
            200,
            format!(
                "<!DOCTYPE html><html><body>\
                 <iframe id='so' name='same' src='/same' width='300' height='120'></iframe>\
                 <iframe id='xo' name='cross' src='{cross_for_host}/cross' width='300' height='120'></iframe>\
                 </body></html>"
            ),
        ),
        "/same" => (
            200,
            "<!DOCTYPE html><html><body><button id='so-btn' style='width:90px;height:26px'>SameBtn</button>\
             <script>window.__so=0;document.querySelector('#so-btn').addEventListener('click',()=>window.__so++);</script></body></html>"
                .into(),
        ),
        _ => (404, "missing".into()),
    })
    .await;

    let profile = chrome_160_linux();
    let client = HttpClient::new(&profile).expect("client");
    let mut page = Page::navigate_with_client(&format!("{host_base}/"), profile, client, 1)
        .await
        .expect("nav");

    let frames = page.list_frames_async().await;
    assert!(
        frames
            .iter()
            .any(|f| f.name.as_deref() == Some("same") && f.same_origin),
        "expected same-origin iframe, got: {frames:?}"
    );
    assert!(
        frames
            .iter()
            .any(|f| f.name.as_deref() == Some("cross") && !f.same_origin),
        "expected cross-origin iframe, got: {frames:?}"
    );

    // Same-origin iframe locator + click + handle.
    let so_q = LocatorQuery::new("#so-btn").in_frame(FrameTarget::by_name("same"));
    assert_eq!(page.locator_text(&so_q).await.expect("so text"), "SameBtn");
    assert!(page.locator_is_visible(&so_q).await.expect("so vis"));
    let so_h = page.locator_resolve_handle(&so_q).await.expect("so handle");
    assert!(page.handle_is_valid(&so_h).await.expect("so valid"));
    page.handle_click(
        &so_h,
        &LocatorClickOptions {
            humanize: false,
            ..Default::default()
        },
    )
    .await
    .expect("so click");
    assert_eq!(
        page.frame_evaluate(
            &FrameTarget::by_name("same"),
            "String(window.__so)",
            false,
            Duration::from_secs(2)
        )
        .await
        .expect("so eval"),
        "1"
    );

    // Cross-origin iframe locator + click + handle.
    let xo_q = LocatorQuery::new("#xo-btn").in_frame(FrameTarget::by_name("cross"));
    assert_eq!(page.locator_text(&xo_q).await.expect("xo text"), "CrossBtn");
    assert!(page.locator_is_visible(&xo_q).await.expect("xo vis"));
    let xo_h = page.locator_resolve_handle(&xo_q).await.expect("xo handle");
    assert!(page.handle_is_valid(&xo_h).await.expect("xo valid"));
    page.locator_click(
        &xo_q,
        &LocatorClickOptions {
            humanize: false,
            ..Default::default()
        },
    )
    .await
    .expect("xo click");
    assert_eq!(
        page.frame_evaluate(
            &FrameTarget::by_name("cross"),
            "String(window.__xo)",
            false,
            Duration::from_secs(2)
        )
        .await
        .expect("xo eval"),
        "1"
    );

    host_srv.abort();
    cross_srv.abort();
}
