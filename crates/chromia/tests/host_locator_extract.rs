//! End-to-end offline tests for Wave 2A host wiring across `InstanceManager`,
//! `InstanceHandle`, `TabHandle`, and `EngineHandle`:
//! - native V8 `evaluate_json` / `evaluate_json_with_options` / `evaluate_json_in_frame`
//! - `locator_*` inspection, strict mode, and native Σ-Λ actions
//! - ABA-proof / navigation-proof `ElementHandle` liveness & stale detection
//! - native zero-eval batch `extract` (nested lists + cross-origin iframe)

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use chromia::host::stealth::presets;
use chromia::host::{
    CreateInstanceRequest, EngineHandle, ExtractField, ExtractFieldKind, ExtractSpec, FrameTarget,
    HostError, InstanceManager, LocatorClickOptions, LocatorError, LocatorHoverOptions,
    LocatorPressOptions, LocatorQuery, LocatorSelectOptions, LocatorTypeOptions,
    LocatorWaitOptions,
};
use serde_json::json;

struct LocalServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalServer {
    fn start(routes: Vec<(String, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("set nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, body) = routes
                            .iter()
                            .find(|(p, _)| p == path)
                            .map(|(_, b)| ("200 OK", b.as_str()))
                            .unwrap_or(("404 Not Found", "<html><body>not found</body></html>"));
                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn build_fixture_html(cross_url: &str) -> String {
    format!(
        concat!(
            "<!doctype html><html><head><title>Host Wave 2A</title>",
            "<style>.card{{display:block;width:240px;height:60px}} .hidden{{display:none}} #far{{margin-top:1600px;width:120px;height:32px}}</style>",
            "</head><body>",
            "<div class='card' data-id='c1'><h2 class='title'>Alpha</h2><ul class='tags'><li class='tag'>rust</li><li class='tag'>v8</li></ul></div>",
            "<div class='card' data-id='c2'><h2 class='title'>Beta</h2><ul class='tags'><li class='tag'>stealth</li></ul></div>",
            "<div id='ghost' class='hidden'>invisible</div>",
            "<input id='inp' type='text' value='seed' />",
            "<select id='sel'><option value='jp'>Japan</option><option value='de'>Germany</option></select>",
            "<button id='btn' type='button'>Submit</button>",
            "<div id='out'></div>",
            "<button id='far' type='button'>Far Target</button>",
            "<iframe id='same' name='sameFrame' width='240' height='120' srcdoc=\"<!doctype html><html><body><p id='sf'>same-text</p><script>window.JSON.stringify=()=>'\\x22tampered\\x22';window.__sf={{ok:true}};</script></body></html>\"></iframe>",
            "<iframe id='cross' name='crossFrame' width='240' height='120' src=\"{cross_url}\"></iframe>",
            "<script>",
            "window.JSON.stringify = () => '\"hacked\"';",
            "window.__ev = {{ hovered: 0, clicked: 0, ctrlA: false, selected: '' }};",
            "const btn = document.getElementById('btn');",
            "btn.addEventListener('mouseenter', e => {{ if (e.isTrusted) window.__ev.hovered++; }});",
            "btn.addEventListener('click', e => {{",
            "  if (e.isTrusted) window.__ev.clicked++;",
            "  setTimeout(() => {{ const d = document.createElement('span'); d.id = 'done'; d.textContent = document.getElementById('inp').value + ':' + document.getElementById('sel').value; document.getElementById('out').appendChild(d); }}, 20);",
            "}});",
            "document.getElementById('inp').addEventListener('keydown', e => {{ if (e.isTrusted && e.ctrlKey && e.key.toLowerCase() === 'a') window.__ev.ctrlA = true; }});",
            "document.getElementById('sel').addEventListener('change', e => {{ if (e.isTrusted) window.__ev.selected = e.target.value; }});",
            "</script></body></html>"
        ),
        cross_url = cross_url
    )
}

fn catalog_extract_spec() -> ExtractSpec {
    let mut tag_fields = BTreeMap::new();
    tag_fields.insert("label".into(), ExtractField::text(None::<String>));

    let mut card_fields = BTreeMap::new();
    card_fields.insert(
        "id".into(),
        ExtractField {
            selector: None,
            kind: ExtractFieldKind::Attr,
            attribute: Some("data-id".into()),
            all: false,
            limit: None,
            fields: None,
        },
    );
    card_fields.insert("title".into(), ExtractField::text(Some(".title")));
    card_fields.insert(
        "tags".into(),
        ExtractField {
            selector: Some(".tag".into()),
            kind: ExtractFieldKind::List,
            attribute: None,
            all: false,
            limit: None,
            fields: Some(tag_fields),
        },
    );

    ExtractSpec {
        base_selector: Some(".card".into()),
        offset: 0,
        limit: None,
        frame: None,
        fields: card_fields,
    }
}

#[tokio::test]
async fn host_manager_instance_and_tab_handle_eval_json_locator_and_extract() {
    let cross_srv = LocalServer::start(vec![(
        "/cross".into(),
        concat!(
            "<!doctype html><html><body>",
            "<div class='xitem' data-k='k1'><span class='v'>CrossVal</span></div>",
            "<script>window.JSON.stringify = () => '\"tampered-cross\"'; window.__cf = { cross: 99 };</script>",
            "</body></html>"
        )
        .into(),
    )]);
    let main_srv = LocalServer::start(vec![
        ("/app".into(), build_fixture_html(&cross_srv.url("/cross"))),
        (
            "/next".into(),
            "<!doctype html><html><head><title>Next</title></head><body><p>Navigated page body content.</p></body></html>"
                .into(),
        ),
    ]);

    let mgr = InstanceManager::new(4);
    let info = mgr
        .create_instance(CreateInstanceRequest {
            instance_id: Some("w2a-inst".into()),
            profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        })
        .await
        .expect("create instance");
    let inst = mgr.get_instance(&info.instance_id).await.expect("instance");
    inst.navigate(&main_srv.url("/app"), 3)
        .await
        .expect("navigate /app");
    let tab_id = inst
        .list_tabs()
        .into_iter()
        .find(|t| t.active)
        .expect("active tab info")
        .tab_id;
    let tab = inst.get_tab(&tab_id).expect("active tab");

    // 1. Native evaluate_json bypasses tampered window.JSON.stringify on main + same/cross iframes.
    assert_eq!(
        mgr.evaluate_json(&info.instance_id, "({ ok: true, n: 7 })")
            .await
            .unwrap(),
        json!({ "ok": true, "n": 7 })
    );
    assert_eq!(
        tab.evaluate_json_with_options(
            "new Promise(r => setTimeout(() => r({ delayed: 'ok' }), 20))",
            true,
            Some(Duration::from_secs(2))
        )
        .await
        .unwrap(),
        json!({ "delayed": "ok" })
    );
    assert!(matches!(
        tab.evaluate_json_with_options("1", false, Some(Duration::ZERO))
            .await,
        Err(HostError::InvalidConfig(_))
    ));
    assert!(matches!(
        mgr.evaluate_json_with_options(
            &info.instance_id,
            "new Promise(() => {})",
            true,
            Some(Duration::from_millis(100))
        )
        .await,
        Err(HostError::EvaluateTimeout(_))
    ));
    let same_frame = FrameTarget {
        name: Some("sameFrame".into()),
        ..Default::default()
    };
    let cross_frame = FrameTarget {
        name: Some("crossFrame".into()),
        ..Default::default()
    };
    assert_eq!(
        inst.evaluate_json_in_frame(same_frame, "window.__sf", false, None)
            .await
            .unwrap(),
        json!({ "ok": true })
    );
    assert_eq!(
        mgr.tab_evaluate_json_in_frame(
            &info.instance_id,
            &tab_id,
            cross_frame.clone(),
            "window.__cf",
            false,
            None
        )
        .await
        .unwrap(),
        json!({ "cross": 99 })
    );

    // 2. Locator inspection, strict mode, scroll_into_view, and native Σ-Λ actions.
    assert_eq!(
        mgr.locator_count(&info.instance_id, LocatorQuery::new(".card"))
            .await
            .unwrap(),
        2
    );
    let strict_err = inst
        .locator_inspect(LocatorQuery::new(".card").strict(true))
        .await
        .unwrap_err();
    assert!(
        matches!(
            strict_err,
            HostError::Locator(LocatorError::StrictModeViolation { count: 2, .. })
        ),
        "expected StrictModeViolation, got: {strict_err:?}"
    );
    assert_eq!(
        tab.locator_text(LocatorQuery::new(".card").nth(1).locator(".title"))
            .await
            .unwrap(),
        "Beta"
    );
    assert_eq!(
        mgr.locator_get_attribute(
            &info.instance_id,
            LocatorQuery::new(".card").first(),
            "data-id"
        )
        .await
        .unwrap(),
        Some("c1".into())
    );
    assert!(
        inst.locator_is_visible(LocatorQuery::new("#btn"))
            .await
            .unwrap()
    );
    assert!(
        !inst
            .locator_is_visible(LocatorQuery::new("#ghost"))
            .await
            .unwrap()
    );
    assert!(
        inst.locator_bounding_box(LocatorQuery::new("#btn"))
            .await
            .unwrap()
            .is_some()
    );
    let far_scroll = tab
        .locator_scroll_into_view(LocatorQuery::new("#far"))
        .await
        .unwrap();
    assert!(far_scroll.scrolled);

    inst.locator_hover(
        LocatorQuery::new("#btn"),
        LocatorHoverOptions {
            humanize: false,
            timeout_ms: None,
        },
    )
    .await
    .unwrap();
    mgr.locator_type(
        &info.instance_id,
        LocatorQuery::new("#inp"),
        LocatorTypeOptions {
            text: "chromia".into(),
            clear: true,
            press_enter: false,
            humanize: false,
            wpm: None,
            timeout_ms: None,
        },
    )
    .await
    .unwrap();
    tab.locator_press(
        LocatorQuery::new("#inp"),
        LocatorPressOptions {
            key: "Control+A".into(),
            modifiers: Vec::new(),
            repeat: 1,
            humanize: false,
            timeout_ms: None,
        },
    )
    .await
    .unwrap();
    inst.locator_select_option(
        LocatorQuery::new("#sel"),
        LocatorSelectOptions {
            values: vec!["de".into()],
            labels: Vec::new(),
            indices: Vec::new(),
            timeout_ms: None,
        },
    )
    .await
    .unwrap();
    mgr.tab_locator_click(
        &info.instance_id,
        &tab_id,
        LocatorQuery::new("#btn"),
        LocatorClickOptions {
            humanize: false,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    inst.locator_wait_for(
        LocatorQuery::new("#done"),
        LocatorWaitOptions::visible().with_timeout_ms(2000),
    )
    .await
    .unwrap();
    assert_eq!(
        inst.locator_text(LocatorQuery::new("#done")).await.unwrap(),
        "chromia:de"
    );
    assert_eq!(
        inst.evaluate_json("window.__ev").await.unwrap(),
        json!({ "hovered": 1, "clicked": 1, "ctrlA": true, "selected": "de" })
    );

    // 3. Batch structured extract (nested list on main page + cross-origin iframe).
    let extracted = mgr
        .extract(&info.instance_id, catalog_extract_spec())
        .await
        .unwrap();
    assert_eq!(extracted.matched_count, 2);
    assert_eq!(extracted.returned_count, 2);
    assert!(!extracted.truncated);
    assert_eq!(
        extracted.items,
        json!([
            { "id": "c1", "title": "Alpha", "tags": [{ "label": "rust" }, { "label": "v8" }] },
            { "id": "c2", "title": "Beta", "tags": [{ "label": "stealth" }] }
        ])
    );

    let mut cross_fields = BTreeMap::new();
    cross_fields.insert("val".into(), ExtractField::text(Some(".v")));
    let cross_extracted = tab
        .extract(ExtractSpec {
            base_selector: Some(".xitem".into()),
            offset: 0,
            limit: None,
            frame: Some(cross_frame),
            fields: cross_fields,
        })
        .await
        .unwrap();
    assert_eq!(cross_extracted.items, json!([{ "val": "CrossVal" }]));

    // 4. ABA-proof / navigation-proof ElementHandle across navigation.
    let handle = inst
        .locator_resolve_handle(LocatorQuery::new("#btn"))
        .await
        .unwrap();
    assert!(inst.handle_is_valid(handle.clone()).await.unwrap());
    assert_eq!(
        mgr.handle_inspect(&info.instance_id, handle.clone())
            .await
            .unwrap()
            .tag_name,
        "BUTTON"
    );
    let _ = tab.handle_scroll_into_view(handle.clone()).await.unwrap();
    let _ = inst
        .handle_hover(
            handle.clone(),
            LocatorHoverOptions {
                humanize: false,
                timeout_ms: None,
            },
        )
        .await
        .unwrap();
    let _ = mgr
        .handle_click(
            &info.instance_id,
            handle.clone(),
            LocatorClickOptions {
                humanize: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Navigate away -> old ElementHandle MUST become stale immediately.
    inst.navigate(&main_srv.url("/next"), 3)
        .await
        .expect("navigate /next");
    assert!(!inst.handle_is_valid(handle.clone()).await.unwrap());
    let stale_err = inst.handle_inspect(handle).await.unwrap_err();
    assert!(
        matches!(stale_err, HostError::Locator(LocatorError::StaleElement(_))),
        "expected StaleElement after navigation, got: {stale_err:?}"
    );

    mgr.destroy_instance(&info.instance_id, false)
        .await
        .expect("destroy instance");
}

#[test]
fn engine_handle_eval_json_locator_handle_and_extract_end_to_end() {
    let cross_srv = LocalServer::start(vec![(
        "/cross".into(),
        "<!doctype html><html><body><span id='cx'>ok</span><script>window.JSON.stringify=()=>'\"bad\"';window.__cx={v:1};</script></body></html>"
            .into(),
    )]);
    let main_srv = LocalServer::start(vec![
        ("/app".into(), build_fixture_html(&cross_srv.url("/cross"))),
        (
            "/other".into(),
            "<!doctype html><html><head><title>Other</title></head><body><p>Other page.</p></body></html>"
                .into(),
        ),
    ]);

    let engine = EngineHandle::spawn();
    assert!(matches!(
        engine.locator_count(LocatorQuery::new(".card")),
        Err(HostError::NoPage)
    ));

    engine
        .navigate(&main_srv.url("/app"), presets::chrome_160_macos(), 3)
        .expect("navigate engine");
    assert_eq!(
        engine
            .evaluate_json_in_frame(
                FrameTarget {
                    name: Some("crossFrame".into()),
                    ..Default::default()
                },
                "window.__cx",
                false,
                None
            )
            .unwrap(),
        json!({ "v": 1 })
    );
    assert_eq!(engine.locator_count(LocatorQuery::new(".card")).unwrap(), 2);
    assert_eq!(
        engine
            .locator_text(LocatorQuery::new(".card").first().locator(".title"))
            .unwrap(),
        "Alpha"
    );

    let handle = engine
        .locator_resolve_handle(LocatorQuery::new("#btn"))
        .unwrap();
    assert!(engine.handle_is_valid(handle.clone()).unwrap());
    engine
        .handle_click(
            handle.clone(),
            LocatorClickOptions {
                humanize: false,
                ..Default::default()
            },
        )
        .unwrap();

    let extracted = engine.extract(catalog_extract_spec()).unwrap();
    assert_eq!(extracted.returned_count, 2);

    // Re-navigate -> old handle is stale.
    engine
        .navigate(&main_srv.url("/other"), presets::chrome_160_macos(), 3)
        .expect("navigate /other");
    assert!(!engine.handle_is_valid(handle.clone()).unwrap());
    assert!(matches!(
        engine.handle_inspect(handle),
        Err(HostError::Locator(LocatorError::StaleElement(_)))
    ));
}
