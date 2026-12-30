//! Comprehensive offline Wave IV integration tests for unified same-origin,
//! nested, `srcdoc`, and cross-origin `<iframe>` enumeration, evaluation, and
//! Σ-Λ interaction targeting.

mod fixtures;

use std::sync::atomic::Ordering;
use std::time::Duration;

use chromia::stealth::presets;
use chromia::{
    ClickOptions, FrameError, FrameTarget, HoverOptions, InputFilePayload, Page, PressOptions,
    ScrollOptions, SelectOptionOptions, SetInputFilesOptions, TypeOptions, WaitForOptions,
};
use serde_json::Value;

use fixtures::{DualPortServers, STEALTH_AUDIT_JS, assert_stealth_clean};

#[tokio::test]
async fn wave4_list_frames_and_unified_targeting_across_all_frame_models() {
    let servers = DualPortServers::start();
    let mut page = Box::pin(Page::navigate(
        &servers.parent_url(),
        presets::chrome_160_macos(),
        3,
    ))
    .await
    .expect("navigate parent");

    // 1. Enumerate ALL active iframes (same-origin, outer, nested inner, cross-origin, srcdoc)
    let frames = page.list_frames_async().await;
    assert_eq!(
        frames.len(),
        5,
        "expected 5 frames (same, outer, inner, xo-auth, srcdoc), got: {frames:#?}"
    );
    for (idx, f) in frames.iter().enumerate() {
        assert_eq!(f.index, idx);
        assert!(f.frame_id.starts_with("frame-"));
        assert!(f.element_count > 0, "frame {} has 0 elements", f.frame_id);
    }

    // Determinism: calling list_frames() a second time returns identical frame_ids
    let frames_again = page.list_frames();
    let ids1: Vec<&str> = frames.iter().map(|f| f.frame_id.as_str()).collect();
    let ids2: Vec<&str> = frames_again.iter().map(|f| f.frame_id.as_str()).collect();
    assert_eq!(ids1, ids2);

    let same = frames
        .iter()
        .find(|f| f.name.as_deref() == Some("samePanel"))
        .expect("samePanel");
    assert!(same.same_origin);
    assert_eq!(same.id_attr.as_deref(), Some("same-frame"));
    assert!(same.url.ends_with("/same"), "same.url={}", same.url);
    assert!(same.parent_frame_id.is_none());
    assert!(same.rect.width >= 320.0 && same.rect.height >= 200.0);

    let outer = frames
        .iter()
        .find(|f| f.name.as_deref() == Some("outerFrame"))
        .expect("outerFrame");
    let inner = frames
        .iter()
        .find(|f| f.name.as_deref() == Some("innerFrame"))
        .expect("innerFrame");
    assert!(outer.same_origin && inner.same_origin);
    assert_eq!(
        inner.parent_frame_id.as_deref(),
        Some(outer.frame_id.as_str())
    );

    let xo = frames
        .iter()
        .find(|f| f.name.as_deref() == Some("authCheckout"))
        .expect("authCheckout");
    assert!(!xo.same_origin, "Port B iframe must be same_origin=false");
    assert!(
        xo.url.starts_with(&servers.auth_origin()),
        "xo.url={}",
        xo.url
    );
    let xo_dom_rect: Value = serde_json::from_str(
        &page
            .evaluate("JSON.stringify(document.getElementById('xo-auth').getBoundingClientRect())")
            .unwrap(),
    )
    .unwrap();
    assert!(
        (xo.rect.x - xo_dom_rect["left"].as_f64().unwrap()).abs() < 1.0
            && (xo.rect.y - xo_dom_rect["top"].as_f64().unwrap()).abs() < 1.0
            && (xo.rect.width - 420.0).abs() < 1.0
            && (xo.rect.height - 320.0).abs() < 1.0,
        "xo.rect={:?} dom={xo_dom_rect}",
        xo.rect
    );
    assert!(xo.rect.x >= 120.0 && xo.rect.y >= 90.0);

    let sd = frames
        .iter()
        .find(|f| f.name.as_deref() == Some("srcdocBox"))
        .expect("srcdocBox");
    assert!(sd.same_origin);
    assert_eq!(sd.url, "about:srcdoc");

    // 2. Query & evaluate across all 4 frame archetypes
    assert_eq!(
        page.frame_query_text(&FrameTarget::by_frame_id(&same.frame_id), "#same-heading")
            .await
            .unwrap()
            .as_deref(),
        Some("Same-Origin Panel")
    );
    assert_eq!(
        page.frame_query_text(&FrameTarget::by_name("srcdocBox"), "#sd-msg")
            .await
            .unwrap()
            .as_deref(),
        Some("inline-srcdoc")
    );
    assert_eq!(
        page.frame_evaluate(
            &FrameTarget::by_selector("iframe#inline-doc"),
            "window.__srcdocVal",
            false,
            Duration::from_secs(2),
        )
        .await
        .unwrap(),
        "77"
    );
    assert_eq!(
        page.frame_evaluate(
            &FrameTarget::by_url_substring("/checkout"),
            "new Promise(r => setTimeout(() => r('xo-async-ok'), 25))",
            true,
            Duration::from_secs(3),
        )
        .await
        .unwrap(),
        "xo-async-ok"
    );
    assert_eq!(
        page.frame_evaluate(
            &FrameTarget::by_name("samePanel"),
            "new Promise(r => setTimeout(() => r(window.__sameReady + ':ok'), 25))",
            true,
            Duration::from_secs(3),
        )
        .await
        .unwrap(),
        "from-same:ok"
    );

    // 3. Cross-origin Port B checkout form: type + click (with viewport rect offset!) + wait_for
    let xo_target = FrameTarget::by_name("authCheckout");
    let typed_email = page
        .frame_type_text(
            &xo_target,
            &TypeOptions {
                clear: true,
                wpm: Some(180.0),
                timeout_ms: Some(2000),
                ..TypeOptions::new("#email", "alice@bank.test")
            },
        )
        .await
        .expect("type email in cross-origin iframe");
    assert_eq!(
        (typed_email.typed_chars, typed_email.value_length),
        (15, 15)
    );

    page.frame_type_text(
        &xo_target,
        &TypeOptions {
            clear: true,
            wpm: Some(200.0),
            timeout_ms: Some(2000),
            ..TypeOptions::new("#card", "4242424242421234")
        },
    )
    .await
    .expect("type card in cross-origin iframe");

    let click_res = page
        .frame_click(&xo_target, &ClickOptions::new("#pay-btn"))
        .await
        .expect("click pay button in cross-origin iframe");
    assert!(click_res.clicked);
    assert!(click_res.trajectory_points >= 2);
    assert!(
        click_res.x >= xo.rect.x && click_res.y >= xo.rect.y,
        "ClickResult coordinates must be offset by iframe rect {:?}: {click_res:?}",
        xo.rect
    );

    let wait_res = page
        .frame_wait_for(
            &xo_target,
            &WaitForOptions {
                selector: Some("#login-ok".into()),
                timeout_ms: Some(3000),
                ..Default::default()
            },
        )
        .await
        .expect("wait for cross-origin login-ok badge");
    assert!(wait_res.matched);
    assert_eq!(servers.login_posts.load(Ordering::SeqCst), 1);
    assert_eq!(
        page.frame_query_text(&xo_target, "#login-ok")
            .await
            .unwrap()
            .as_deref(),
        Some("paid:alice@bank.test:1234")
    );

    // Scroll inside cross-origin iframe and verify trusted events
    let xo_scroll = page
        .frame_scroll(
            &xo_target,
            &ScrollOptions {
                delta_y: 260.0,
                humanize: true,
                ..Default::default()
            },
        )
        .await
        .expect("scroll cross-origin iframe");
    assert!(xo_scroll.scroll_y > 0.0);
    let xo_events: Value = serde_json::from_str(
        &page
            .frame_evaluate(
                &xo_target,
                "JSON.stringify(window.__xoEvents)",
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (
            xo_events["clickTrusted"].as_bool(),
            xo_events["inputTrusted"].as_bool(),
            xo_events["wheelTrusted"].as_bool(),
            xo_events["submits"].as_u64(),
        ),
        (Some(true), Some(true), Some(true), Some(1))
    );

    // 4. Nested same-origin iframe via selector_chain + verify shared parent realm
    let nested_target = FrameTarget::by_selector_chain(["iframe#outer", "iframe#inner"]);
    page.frame_type_text(
        &nested_target,
        &TypeOptions {
            humanize: false,
            ..TypeOptions::new("#nested-in", "deep-value")
        },
    )
    .await
    .expect("type inside nested iframe");
    let nested_click = page
        .frame_click(&nested_target, &ClickOptions::new("#nested-btn"))
        .await
        .expect("click inside nested iframe");
    assert!(nested_click.clicked);
    assert_eq!(
        page.frame_query_text(&nested_target, "#nested-out")
            .await
            .unwrap()
            .as_deref(),
        Some("nested:deep-value")
    );
    assert!(
        inner.url.ends_with("/inner"),
        "nested inner url={}",
        inner.url
    );
    assert_eq!(
        page.evaluate(
            "document.getElementById('outer').contentWindow.document.getElementById('inner').contentWindow.__nestedClicked"
        )
        .unwrap(),
        "true",
        "parent JS must observe the exact same native nested same-origin realm"
    );

    // 5. Same-origin scroll + wait_for + timeout recovery (preserves parent & frame!)
    let same_target = FrameTarget::by_name("samePanel");
    page.frame_type_text(&same_target, &TypeOptions::new("#same-input", "wave4"))
        .await
        .unwrap();
    page.frame_click(&same_target, &ClickOptions::new("#same-btn"))
        .await
        .unwrap();
    page.frame_wait_for(
        &same_target,
        &WaitForOptions {
            selector: Some("#same-done".into()),
            timeout_ms: Some(2000),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        page.frame_query_text(&same_target, "#same-done")
            .await
            .unwrap()
            .as_deref(),
        Some("applied:wave4")
    );
    let same_scroll = page
        .frame_scroll(
            &same_target,
            &ScrollOptions {
                delta_y: 220.0,
                humanize: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(same_scroll.scroll_y > 0.0);

    // 6. Zero-footprint stealth inside parent AND every iframe realm!
    assert_stealth_clean(&page.evaluate(STEALTH_AUDIT_JS).unwrap(), "parent");
    for (label, target) in [
        ("same-origin", FrameTarget::by_name("samePanel")),
        (
            "nested-same-origin",
            FrameTarget::by_selector_chain(["iframe#outer", "iframe#inner"]),
        ),
        ("srcdoc", FrameTarget::by_name("srcdocBox")),
        ("cross-origin", FrameTarget::by_name("authCheckout")),
    ] {
        let audit = page
            .frame_evaluate(&target, STEALTH_AUDIT_JS, false, Duration::from_secs(2))
            .await
            .unwrap_or_else(|e| panic!("stealth audit failed in {label}: {e}"));
        assert_stealth_clean(&audit, label);
    }
}

#[tokio::test]
async fn wave4_frame_timeouts_and_not_found_preserve_live_page_and_frames() {
    let servers = DualPortServers::start();
    let mut page = Box::pin(Page::navigate(
        &servers.parent_url(),
        presets::chrome_160_macos(),
        3,
    ))
    .await
    .expect("navigate parent");

    // Invalid targets
    assert!(matches!(
        page.frame_evaluate(
            &FrameTarget::default(),
            "1+1",
            false,
            Duration::from_secs(1)
        )
        .await,
        Err(FrameError::InvalidTarget(_))
    ));
    let both_sel = FrameTarget {
        selector: Some("#outer".into()),
        selector_chain: vec!["#outer".into()],
        ..Default::default()
    };
    assert!(matches!(
        page.frame_evaluate(&both_sel, "1+1", false, Duration::from_secs(1))
            .await,
        Err(FrameError::InvalidTarget(_))
    ));

    // Missing frames -> FrameNotFound
    for missing in [
        FrameTarget::by_frame_id("frame-999999"),
        FrameTarget::by_name("noSuchFrame"),
        FrameTarget::by_selector("#does-not-exist"),
        FrameTarget::by_selector("#main-h1"), // element exists but is NOT an iframe
        FrameTarget::by_index(99),
        FrameTarget::by_url_substring("/no-such-url"),
    ] {
        let err = page
            .frame_evaluate(&missing, "1+1", false, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert!(
            matches!(err, FrameError::FrameNotFound(_)),
            "expected FrameNotFound for {missing:?}, got {err:?}"
        );
    }

    // Promise timeout & WaitTimeout in BOTH same-origin and cross-origin frames
    // must preserve parent AND target frame cleanly for subsequent calls.
    for target in [
        FrameTarget::by_name("samePanel"),
        FrameTarget::by_name("authCheckout"),
    ] {
        let eval_to = page
            .frame_evaluate(
                &target,
                "new Promise(() => {})",
                true,
                Duration::from_millis(120),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(eval_to, FrameError::EvaluateTimeout(_)),
            "{eval_to:?}"
        );

        let spin_to = page
            .frame_evaluate(
                &target,
                "while (true) {}",
                false,
                Duration::from_millis(120),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(spin_to, FrameError::EvaluateTimeout(_)),
            "{spin_to:?}"
        );

        let wait_to = page
            .frame_wait_for(
                &target,
                &WaitForOptions {
                    selector: Some("#never-appears".into()),
                    timeout_ms: Some(120),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(wait_to, FrameError::WaitTimeout(_)), "{wait_to:?}");

        // Both frame and parent remain 100% healthy after timeouts!
        assert_eq!(
            page.frame_evaluate(&target, "6 * 7", false, Duration::from_secs(2))
                .await
                .unwrap(),
            "42"
        );
    }
    assert_eq!(
        page.evaluate("document.title").unwrap(),
        "Wave IV Multi-Frame Host"
    );
}

#[tokio::test]
async fn wave4_round1_csp_frame_src_and_src_mutation_regressions() {
    let servers = DualPortServers::start();
    // 1. Nested same-origin iframe under `script-src 'none'; frame-src 'self'` CSP:
    //    sync `list_frames()` must NOT call `op_net_fetch_sync` or poison the realm,
    //    and `list_frames_async()` + `frame_evaluate()` must fetch via async `HttpClient`
    //    honoring `frame-src 'self'`.
    let csp_url = format!("{}csp-host", servers.parent_url());
    let mut csp_page = Box::pin(Page::navigate(&csp_url, presets::chrome_160_macos(), 3))
        .await
        .expect("navigate csp-host");

    let sync_before = csp_page.list_frames();
    assert_eq!(sync_before.len(), 2, "sync_before={sync_before:#?}");

    let async_frames = csp_page.list_frames_async().await;
    let csp_inner = async_frames
        .iter()
        .find(|f| f.name.as_deref() == Some("cspInner"))
        .expect("cspInner frame");
    assert!(csp_inner.same_origin && csp_inner.element_count > 0);
    assert_eq!(
        csp_page
            .frame_evaluate(
                &FrameTarget::by_name("cspInner"),
                "document.getElementById('csp-msg').textContent",
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap(),
        "csp-nested-ok"
    );

    // Drop the first Page before constructing a second Page on the same thread
    // to obey V8's LIFO isolate stack order.
    drop(csp_page);

    // 2. Dynamic `iframe.src` mutation on BOTH same-origin and cross-origin frames
    //    must invalidate stale cached HTML/runtimes and serve the new URL.
    let mut page = Box::pin(Page::navigate(
        &servers.parent_url(),
        presets::chrome_160_macos(),
        3,
    ))
    .await
    .expect("navigate parent");
    assert_eq!(
        page.frame_query_text(&FrameTarget::by_name("samePanel"), "#same-heading")
            .await
            .unwrap()
            .as_deref(),
        Some("Same-Origin Panel")
    );
    page.evaluate("document.getElementById('same-frame').setAttribute('src', '/same-v2')")
        .unwrap();
    let refreshed = page.list_frames_async().await;
    let same_v2 = refreshed
        .iter()
        .find(|f| f.name.as_deref() == Some("samePanel"))
        .expect("samePanel after src mutation");
    assert!(same_v2.url.ends_with("/same-v2"), "url={}", same_v2.url);
    assert_eq!(
        page.frame_query_text(&FrameTarget::by_name("samePanel"), "#same-heading")
            .await
            .unwrap()
            .as_deref(),
        Some("Same-Origin V2")
    );

    let xo_v2_url = format!("{}/checkout-v2", servers.auth_origin());
    page.evaluate(&format!(
        "document.getElementById('xo-auth').setAttribute('src', '{xo_v2_url}')"
    ))
    .unwrap();
    assert_eq!(
        page.frame_query_text(&FrameTarget::by_name("authCheckout"), "#xo-title")
            .await
            .unwrap()
            .as_deref(),
        Some("Cross-Origin V2")
    );
}

#[tokio::test]
async fn wave4_frame_hover_press_and_select_option_same_and_cross_origin() {
    let servers = DualPortServers::start();
    let adv_url = format!("{}adv-host", servers.parent_url());
    let mut page = Box::pin(Page::navigate(&adv_url, presets::chrome_160_macos(), 3))
        .await
        .expect("navigate adv-host");

    let frames = page.list_frames_async().await;
    assert_eq!(frames.len(), 2, "frames={frames:#?}");

    for (name, min_x, min_y) in [("sameAdv", 50.0, 40.0), ("xoAdv", 110.0, 280.0)] {
        let target = FrameTarget::by_name(name);

        // 1. frame_hover: trusted mouseenter + CSS :hover + parent-viewport rect offset
        let hov = page
            .frame_hover(
                &target,
                &HoverOptions {
                    selector: "#drop".into(),
                    humanize: true,
                    timeout_ms: Some(2000),
                },
            )
            .await
            .unwrap_or_else(|e| panic!("frame_hover({name}) failed: {e}"));
        assert!(hov.hovered && hov.trajectory_points >= 2);
        assert!(
            hov.x >= min_x && hov.y >= min_y,
            "{name}: hover coords ({}, {}) must be offset by iframe rect ({min_x}, {min_y})",
            hov.x,
            hov.y
        );
        assert_eq!(
            page.frame_evaluate(
                &target,
                "getComputedStyle(document.getElementById('menu')).display",
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap(),
            "block"
        );

        // 2. frame_press: literal Space (" "), Control+A + Backspace, and repeated Tab
        let space = page
            .frame_press(
                &target,
                &PressOptions {
                    key: " ".into(),
                    selector: Some("#f1".into()),
                    humanize: false,
                    ..PressOptions::new(" ")
                },
            )
            .await
            .unwrap();
        assert_eq!((space.key.as_str(), space.code.as_str()), (" ", "Space"));

        page.frame_press(
            &target,
            &PressOptions {
                key: "Control+A".into(),
                selector: Some("#f1".into()),
                humanize: false,
                ..PressOptions::new("Control+A")
            },
        )
        .await
        .unwrap();
        page.frame_press(
            &target,
            &PressOptions {
                key: "Backspace".into(),
                humanize: false,
                ..PressOptions::new("Backspace")
            },
        )
        .await
        .unwrap();
        assert_eq!(
            page.frame_evaluate(
                &target,
                "document.getElementById('f1').value",
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap(),
            ""
        );

        page.frame_press(
            &target,
            &PressOptions {
                key: "Tab".into(),
                selector: Some("#f1".into()),
                repeat: 2,
                humanize: false,
                ..PressOptions::new("Tab")
            },
        )
        .await
        .unwrap();
        assert_eq!(
            page.frame_evaluate(
                &target,
                "document.activeElement && document.activeElement.id",
                false,
                Duration::from_secs(2),
            )
            .await
            .unwrap(),
            "f3"
        );

        // 3. frame_select_option: select by visible label + verify trusted change event
        let sel = page
            .frame_select_option(&target, &SelectOptionOptions::by_label("#tier", "Pro Plan"))
            .await
            .unwrap();
        assert_eq!(sel.selected_values, vec!["pro".to_string()]);
        assert_eq!(sel.selected_labels, vec!["Pro Plan".to_string()]);
        assert_eq!(sel.selected_indices, vec![1]);

        // 4. frame_set_input_files: inject FileList, read File.text(), verify trusted change
        let payload =
            InputFilePayload::from_bytes("receipt.txt", Some("text/plain"), b"wave4-upload-ok");
        let up_res = page
            .frame_set_input_files(&target, &SetInputFilesOptions::new("#up", vec![payload]))
            .await
            .unwrap_or_else(|e| panic!("frame_set_input_files({name}) failed: {e}"));
        assert_eq!(up_res.file_count, 1);
        assert_eq!(up_res.file_names, vec!["receipt.txt".to_string()]);
        assert_eq!(up_res.total_bytes, 15);
        assert_eq!(
            page.frame_evaluate(
                &target,
                "document.getElementById('up').files[0].text()",
                true,
                Duration::from_secs(2),
            )
            .await
            .unwrap(),
            "wave4-upload-ok"
        );

        let adv: Value = serde_json::from_str(
            &page
                .frame_evaluate(
                    &target,
                    "JSON.stringify(window.__adv)",
                    false,
                    Duration::from_secs(2),
                )
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            (
                adv["hovered"].as_bool(),
                adv["spaceKey"].as_str(),
                adv["ctrlA"].as_bool(),
                adv["selectedVal"].as_str(),
                adv["fileChanged"].as_bool(),
                adv["fileName"].as_str(),
                adv["fileValue"].as_str(),
            ),
            (
                Some(true),
                Some("Space"),
                Some(true),
                Some("pro"),
                Some(true),
                Some("receipt.txt"),
                Some(r"C:\fakepath\receipt.txt"),
            ),
            "{name}: adv={adv}"
        );
    }
}
