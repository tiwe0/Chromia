//! End-to-end offline integration tests for the High-Level Interaction API
//! (`click`, `type_text`, `scroll`, `wait_for`) across `InstanceManager`,
//! `InstanceHandle`, and `TabHandle`, backed by the native Rust Σ-Λ humanize
//! engine.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use chromia::Page;
use chromia::host::{
    ClickOptions, CreateInstanceRequest, CreateTabRequest, HostError, InstanceManager, MouseButton,
    PressOptions, ScrollOptions, TypeOptions, WaitForOptions,
};
use chromia::stealth::presets::chrome_160_linux;

struct InteractTestServer {
    base_url: String,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl InteractTestServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        let stop = Arc::new(Notify::new());
        let stop_bg = Arc::clone(&stop);

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_bg.notified() => break,
                    accept_res = listener.accept() => {
                        let Ok((mut stream, _)) = accept_res else { break; };
                        tokio::spawn(async move {
                            let mut buf = [0u8; 4096];
                            let Ok(n) = stream.read(&mut buf).await else { return; };
                            if n == 0 {
                                return;
                            }
                            let req = String::from_utf8_lossy(&buf[..n]);
                            let path = req
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let (status, ct, body) = match path {
                                "/app" => ("200 OK", "text/html; charset=utf-8", APP_HTML),
                                "/tab2" => ("200 OK", "text/html; charset=utf-8", TAB2_HTML),
                                "/react-nav" => ("200 OK", "text/html; charset=utf-8", REACT_NAV_HTML),
                                _ => ("404 Not Found", "text/plain", "not found"),
                            };
                            let resp = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                            let _ = stream.flush().await;
                        });
                    }
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            stop,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.task.await;
    }
}

const APP_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>Interact App</title></head>
<body style="margin:0;padding:16px">
  <form id="signup-form">
    <input id="email" type="text" value="old@example.com" style="width:240px;height:32px;display:block" />
    <textarea id="bio" style="width:240px;height:60px;display:block"></textarea>
    <div id="editor" contenteditable="true" style="width:240px;height:40px"></div>
    <input id="agree" type="checkbox" style="width:24px;height:24px" />
    <button id="submit-btn" type="submit" style="width:120px;height:36px">Submit</button>
  </form>
  <div id="ctx-target" style="width:160px;height:32px">Context Target</div>
  <div id="dbl-target" style="width:160px;height:32px">Double Target</div>
  <button id="delayed-trigger" type="button" style="width:160px;height:32px">Spawn Async</button>
  <button id="storage-btn" type="button" style="width:160px;height:32px">Broadcast Storage</button>
  <div id="scroll-box" style="width:300px;height:120px;overflow:auto">
    <div style="width:300px;height:900px">Scrollable inner content</div>
  </div>
  <div style="width:400px;height:2400px">Tall document spacer</div>
  <script>
    window.__untrusted = 0; window.__submitted = 0; window.__ctxFired = 0;
    window.__dblFired = 0; window.__wheelCount = 0; window.__readyCount = 0;
    function logEv(e) { if (e.isTrusted !== true) window.__untrusted++; }
    for (const ev of ['pointermove','mousemove','pointerdown','mousedown','pointerup','mouseup','click']) {
      document.addEventListener(ev, logEv, true);
    }
    for (const ev of ['keydown','beforeinput','input','keyup']) {
      document.getElementById('email').addEventListener(ev, logEv);
    }
    document.getElementById('ctx-target').addEventListener('contextmenu', e => {
      e.preventDefault(); logEv(e); window.__ctxFired++;
    });
    document.getElementById('dbl-target').addEventListener('dblclick', e => {
      logEv(e); window.__dblFired++;
    });
    document.getElementById('signup-form').addEventListener('submit', e => {
      e.preventDefault(); window.__submitted++;
    });
    window.addEventListener('wheel', e => { logEv(e); window.__wheelCount++; });
    document.getElementById('delayed-trigger').addEventListener('click', () => {
      setTimeout(() => {
        const banner = document.createElement('div');
        banner.id = 'async-banner';
        banner.textContent = 'ready-after-click';
        document.body.appendChild(banner);
        window.__readyCount++;
      }, 60);
    });
    document.getElementById('storage-btn').addEventListener('click', () => {
      localStorage.setItem('interact_sync', 'from-tab1-click');
    });
  </script>
</body>
</html>"#;

const TAB2_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>Interact Tab Two</title></head>
<body style="margin:0;padding:16px">
  <div id="tab2-status">idle</div>
  <div style="width:400px;height:2000px">Tab 2 tall spacer</div>
  <script>
    window.__gotStorage = '';
    window.addEventListener('storage', e => {
      if (e.key === 'interact_sync') {
        window.__gotStorage = e.newValue || '';
        document.getElementById('tab2-status').textContent = window.__gotStorage;
      }
    });
  </script>
</body>
</html>"#;

const REACT_NAV_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>React Controlled & Nav</title></head>
<body style="margin:0;padding:16px">
  <input id="controlled" type="text" style="width:220px;height:32px" />
  <a id="nav-link" href="/tab2" style="display:inline-block;width:120px;height:32px">Go Tab 2</a>
  <script>
    window.__reactInputEvents = [];
    const inp = document.getElementById('controlled');
    // Mimic React's controlled input instance value tracker shadowing prototype setter.
    const protoDesc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    Object.defineProperty(inp, 'value', {
      configurable: true,
      get() { return protoDesc.get.call(this); },
      set(v) { protoDesc.set.call(this, v); }
    });
    inp.addEventListener('input', e => {
      window.__reactInputEvents.push({
        val: inp.value,
        trusted: e.isTrusted === true,
        inputType: e.inputType || ''
      });
    });
  </script>
</body>
</html>"#;

fn new_instance_req(id: &str) -> CreateInstanceRequest {
    CreateInstanceRequest {
        instance_id: Some(id.to_string()),
        profile: Some(chrome_160_linux()),
        ..Default::default()
    }
}

async fn eval_str(mgr: &InstanceManager, id: &str, js: &str) -> String {
    mgr.evaluate(id, js).await.expect("evaluate")
}

fn type_fast(selector: &str, text: &str) -> TypeOptions {
    TypeOptions {
        humanize: false,
        ..TypeOptions::new(selector, text)
    }
}

fn wait_sel(selector: &str, timeout_ms: u64) -> WaitForOptions {
    WaitForOptions {
        selector: Some(selector.to_string()),
        timeout_ms: Some(timeout_ms),
        ..Default::default()
    }
}

#[tokio::test]
async fn click_type_scroll_wait_for_end_to_end_with_trusted_events_and_zero_leaks() {
    let server = InteractTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "interact-e2e";
    mgr.create_instance(new_instance_req(id))
        .await
        .expect("create instance");
    mgr.navigate(id, &server.url("/app"), 1)
        .await
        .expect("navigate /app");

    // 1. Humanized left click on checkbox toggles it via Σ-Λ trajectory.
    let click_res = mgr
        .click(id, ClickOptions::new("#agree"))
        .await
        .expect("click #agree");
    assert!(click_res.clicked && !click_res.navigated);
    assert_eq!(click_res.selector, "#agree");
    assert!(click_res.tag_name.eq_ignore_ascii_case("input"));
    assert!(click_res.trajectory_points > 0);
    assert_eq!(
        eval_str(&mgr, id, "String(document.getElementById('agree').checked)").await,
        "true"
    );

    // 2. Right click fires trusted contextmenu; non-humanized dblclick fires dblclick.
    let mut right_opts = ClickOptions::new("#ctx-target");
    right_opts.button = MouseButton::Right;
    mgr.click(id, right_opts).await.expect("right click");
    assert_eq!(eval_str(&mgr, id, "String(window.__ctxFired)").await, "1");

    let dbl_res = mgr
        .click(
            id,
            ClickOptions {
                click_count: 2,
                humanize: false,
                ..ClickOptions::new("#dbl-target")
            },
        )
        .await
        .expect("double click");
    assert_eq!(dbl_res.trajectory_points, 0);
    assert_eq!(eval_str(&mgr, id, "String(window.__dblFired)").await, "1");

    // 3. Humanized type_text with clear + WPM + press_enter submits form.
    let type_res = mgr
        .type_text(
            id,
            TypeOptions {
                clear: true,
                press_enter: true,
                wpm: Some(180.0),
                ..TypeOptions::new("#email", "bot@chromia.dev")
            },
        )
        .await
        .expect("type #email");
    assert_eq!(type_res.typed_chars, "bot@chromia.dev".len());
    assert_eq!(type_res.value_length, "bot@chromia.dev".len());
    assert!(type_res.submitted);
    assert_eq!(
        eval_str(&mgr, id, "document.getElementById('email').value").await,
        "bot@chromia.dev"
    );
    assert_eq!(eval_str(&mgr, id, "String(window.__submitted)").await, "1");

    // 4. Textarea and contenteditable typing.
    mgr.type_text(id, type_fast("#bio", "Hello textarea"))
        .await
        .expect("type #bio");
    assert_eq!(
        eval_str(&mgr, id, "document.getElementById('bio').value").await,
        "Hello textarea"
    );
    mgr.type_text(id, type_fast("#editor", "Rich text"))
        .await
        .expect("type #editor");
    assert_eq!(
        eval_str(&mgr, id, "document.getElementById('editor').textContent").await,
        "Rich text"
    );

    // 5. Window scroll (delta_y + to_top) and element container scroll.
    let scroll_down = mgr
        .scroll(
            id,
            ScrollOptions {
                delta_y: 450.0,
                humanize: true,
                ..Default::default()
            },
        )
        .await
        .expect("scroll window down");
    assert!(scroll_down.steps > 0 && scroll_down.scroll_y > 0.0);
    assert!(
        eval_str(&mgr, id, "String(window.__wheelCount)")
            .await
            .parse::<usize>()
            .unwrap()
            > 0
    );

    let scroll_top = mgr
        .scroll(
            id,
            ScrollOptions {
                to_top: true,
                humanize: false,
                ..Default::default()
            },
        )
        .await
        .expect("scroll window to_top");
    assert_eq!(scroll_top.scroll_y, 0.0);

    let box_scroll = mgr
        .scroll(
            id,
            ScrollOptions {
                selector: Some("#scroll-box".to_string()),
                delta_y: 220.0,
                humanize: true,
                ..Default::default()
            },
        )
        .await
        .expect("scroll #scroll-box");
    assert!(box_scroll.scroll_y > 0.0);

    // 6. Click async trigger, then wait_for selector and JS function predicate.
    mgr.click(id, ClickOptions::new("#delayed-trigger"))
        .await
        .expect("click #delayed-trigger");
    assert!(
        mgr.wait_for(id, wait_sel("#async-banner", 3_000))
            .await
            .expect("wait_for #async-banner")
            .matched
    );
    assert_eq!(
        mgr.query_text(id, "#async-banner")
            .await
            .unwrap()
            .as_deref(),
        Some("ready-after-click")
    );
    assert!(
        mgr.wait_for(
            id,
            WaitForOptions {
                function: Some("() => window.__readyCount >= 1".to_string()),
                timeout_ms: Some(2_000),
                ..Default::default()
            },
        )
        .await
        .expect("wait_for function")
        .matched
    );

    // 7. Every synthetic event MUST be trusted, and ZERO internal globals/symbols may leak.
    assert_eq!(eval_str(&mgr, id, "String(window.__untrusted)").await, "0");
    let leaked = eval_str(
        &mgr,
        id,
        "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia') || String(k).startsWith('__bo_')).length",
    )
    .await;
    assert_eq!(leaked, "0");

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn interact_errors_and_timeouts_preserve_live_page_state() {
    let server = InteractTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "interact-errors";
    mgr.create_instance(new_instance_req(id))
        .await
        .expect("create instance");

    // Pre-navigation interactions return HostError::NoPage.
    assert!(matches!(
        mgr.click(id, ClickOptions::new("#agree")).await,
        Err(HostError::NoPage)
    ));
    assert!(matches!(
        mgr.type_text(id, TypeOptions::new("#email", "a")).await,
        Err(HostError::NoPage)
    ));
    assert!(matches!(
        mgr.scroll(id, ScrollOptions::default()).await,
        Err(HostError::NoPage)
    ));
    assert!(matches!(
        mgr.wait_for(id, wait_sel("#agree", 1_000)).await,
        Err(HostError::NoPage)
    ));

    mgr.navigate(id, &server.url("/app"), 1)
        .await
        .expect("navigate /app");

    // Missing selector -> ElementNotFound; invalid options -> InvalidConfig.
    let mut missing = ClickOptions::new("#does-not-exist");
    missing.timeout_ms = Some(150);
    assert!(matches!(
        mgr.click(id, missing).await,
        Err(HostError::ElementNotFound(_))
    ));
    assert!(matches!(
        mgr.type_text(id, TypeOptions::new("  ", "abc")).await,
        Err(HostError::InvalidConfig(_))
    ));
    assert!(matches!(
        mgr.wait_for(id, WaitForOptions::default()).await,
        Err(HostError::InvalidConfig(_))
    ));
    assert!(matches!(
        mgr.scroll(
            id,
            ScrollOptions {
                to_top: true,
                to_bottom: true,
                ..Default::default()
            }
        )
        .await,
        Err(HostError::InvalidConfig(_))
    ));

    // Unsatisfied wait_for -> WaitTimeout WITHOUT wiping or poisoning the live Page.
    let wt_err = mgr
        .wait_for(id, wait_sel("#never-exists", 180))
        .await
        .expect_err("unsatisfied wait_for must time out");
    assert!(
        matches!(wt_err, HostError::WaitTimeout(_)),
        "expected HostError::WaitTimeout, got: {wt_err:?}"
    );

    // Page stays live and subsequent async wait_for succeeds (zero js_terminated poisoning).
    assert_eq!(eval_str(&mgr, id, "document.title").await, "Interact App");
    mgr.click(id, ClickOptions::new("#delayed-trigger"))
        .await
        .expect("click after wait_for timeout");
    assert!(
        mgr.wait_for(id, wait_sel("#async-banner", 2_500))
            .await
            .expect("subsequent wait_for must succeed after earlier WaitTimeout")
            .matched
    );

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn multi_tab_interactions_cross_tab_storage_and_cancellation_safety() {
    let server = InteractTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "interact-multitab";
    mgr.create_instance(new_instance_req(id))
        .await
        .expect("create instance");

    mgr.navigate(id, &server.url("/app"), 1)
        .await
        .expect("navigate tab 1");
    let tab1_id = mgr.list_tabs(id).await.unwrap()[0].tab_id.clone();

    let tab2 = mgr
        .create_tab(
            id,
            CreateTabRequest {
                url: Some(server.url("/tab2")),
                activate: false,
                ..Default::default()
            },
        )
        .await
        .expect("create background tab 2");

    // 1. Clicking storage button in tab 1 propagates StorageEvent into tab 2.
    mgr.tab_click(id, &tab1_id, ClickOptions::new("#storage-btn"))
        .await
        .expect("click #storage-btn in tab 1");

    let synced = mgr
        .tab_wait_for(
            id,
            &tab2.tab_id,
            WaitForOptions {
                function: Some("() => window.__gotStorage === 'from-tab1-click'".to_string()),
                timeout_ms: Some(3_000),
                ..Default::default()
            },
        )
        .await
        .expect("tab 2 must observe cross-tab StorageEvent");
    assert!(synced.matched);
    assert_eq!(
        mgr.tab_query_text(id, &tab2.tab_id, "#tab2-status")
            .await
            .unwrap()
            .as_deref(),
        Some("from-tab1-click")
    );

    // 2. Scrolling background tab 2 leaves active tab 1 at scrollY == 0.
    let tab2_scroll = mgr
        .tab_scroll(
            id,
            &tab2.tab_id,
            ScrollOptions {
                delta_y: 320.0,
                humanize: false,
                ..Default::default()
            },
        )
        .await
        .expect("scroll tab 2");
    assert!(tab2_scroll.scroll_y > 0.0);
    assert_eq!(
        mgr.tab_evaluate(id, &tab1_id, "String(window.scrollY)")
            .await
            .unwrap(),
        "0"
    );

    // 3. Dropping a 30s caller wait_for future cancels promptly via `reply.closed()`
    //    without blocking subsequent commands or poisoning the V8 isolate.
    let cancel_t0 = Instant::now();
    let dropped = tokio::time::timeout(
        Duration::from_millis(120),
        mgr.wait_for(id, wait_sel("#never-gonna-show", 30_000)),
    )
    .await;
    assert!(
        dropped.is_err(),
        "outer caller timeout should cancel wait_for"
    );
    assert_eq!(eval_str(&mgr, id, "21 * 2").await, "42");
    assert!(
        cancel_t0.elapsed() < Duration::from_secs(2),
        "caller-drop wait_for cancellation blocked for {:?}",
        cancel_t0.elapsed()
    );

    // 4. Closing tab 2 while a 30s tab_wait_for is pending cancels immediately via shutdown.
    let mgr_bg = mgr.clone();
    let tab2_id = tab2.tab_id.clone();
    let pending_wait = tokio::spawn(async move {
        mgr_bg
            .tab_wait_for(id, &tab2_id, wait_sel("#never", 30_000))
            .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    let close_t0 = Instant::now();
    mgr.close_tab(id, &tab2.tab_id)
        .await
        .expect("close tab 2 during pending wait_for");
    assert!(
        close_t0.elapsed() < Duration::from_secs(2),
        "close_tab blocked behind pending wait_for for {:?}",
        close_t0.elapsed()
    );
    let bg_res = pending_wait.await.unwrap();
    assert!(
        matches!(bg_res, Err(HostError::Cancelled | HostError::Disconnected)),
        "expected Cancelled/Disconnected on tab close, got: {bg_res:?}"
    );

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn react_controlled_input_and_link_click_navigated_flag() {
    let server = InteractTestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "interact-react";
    mgr.create_instance(new_instance_req(id))
        .await
        .expect("create instance");
    mgr.navigate(id, &server.url("/react-nav"), 1)
        .await
        .expect("navigate /react-nav");

    let typed = mgr
        .type_text(id, type_fast("#controlled", "React19"))
        .await
        .expect("type into React-controlled input");
    assert_eq!(typed.typed_chars, 7);
    assert_eq!(typed.value_length, 7);

    let events_json = eval_str(&mgr, id, "JSON.stringify(window.__reactInputEvents)").await;
    let events: Vec<serde_json::Value> = serde_json::from_str(&events_json).unwrap();
    assert_eq!(events.len(), 7);
    assert_eq!(events.last().unwrap()["val"], "React19");
    assert_eq!(events.last().unwrap()["trusted"], true);

    let nav_click = mgr
        .click(id, ClickOptions::new("#nav-link"))
        .await
        .expect("click #nav-link");
    assert!(nav_click.clicked && nav_click.navigated);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn a_click_follows_svg_links() {
    for address in ["href='#there'", "xlink:href='#there'"] {
        let html = format!(
            "<!DOCTYPE html><body style='margin:0'>\
             <svg style='display:block;width:200px;height:100px'><a {address}>\
             <rect id=target style='display:block;width:100px;height:50px'/></a></svg>"
        );
        let mut page = Page::from_html_with_url(&html, "https://example.com/", None)
            .await
            .expect("page");
        let click = ClickOptions {
            humanize: false,
            ..ClickOptions::new("#target")
        };
        page.click(&click).await.expect("click");
        assert_eq!(
            page.evaluate("location.hash").expect("evaluate"),
            "#there",
            "<a {address}>"
        );
    }
}

/// Links in drawings are links too, also with the old way to write their address.
#[tokio::test]
async fn tab_reaches_links_of_svg() {
    let html = r##"<a id="html" href="#1">1</a>
        <svg xmlns:xlink="http://www.w3.org/1999/xlink">
            <a id="no-link"><text>2</text></a>
            <a id="old" xlink:href="#3"><text>3</text></a>
            <a id="new" href="#4"><text>4</text></a>
        </svg>"##;
    let mut page = Page::from_html(html, None).await.expect("page");
    let mut tab = PressOptions::new("Tab");
    tab.humanize = false;
    for id in ["html", "old", "new"] {
        page.press(&tab).await.expect("Tab");
        assert_eq!(page.evaluate("document.activeElement.id").unwrap(), id);
    }
}
