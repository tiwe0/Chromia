//! Wave I offline integration tests for advanced high-level interactions
//! (`hover`, `press`, `select_option`, and `tab_*` multi-tab variants) via
//! [`chromia::host::InstanceManager`]:
//! - Trusted `:hover` CSS dropdown reveal, pointer/mouse enter/leave
//!   transitions (`relatedTarget`, `isTrusted === true`), and zero-footprint
//!   stealth.
//! - Keyboard shortcuts & modifiers (`Control+A`, `Backspace` + `repeat`,
//!   `Tab`/`Shift+Tab` focus cycling, explicit `modifiers` merge, `Escape`,
//!   `Enter` form submit), validation errors preserving `Page`.
//! - Single & `<select multiple>` selection by value/label/index, disabled
//!   `<option>` / `<optgroup>` / `<select>` guards, trusted `input` + `change`.
//! - Strict multi-tab isolation (`tab_hover`, `tab_press`, `tab_select_option`)
//!   and prompt `HostError::Cancelled` on `destroy_instance`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use chromia::host::{
    CreateInstanceRequest, CreateTabRequest, HostError, HoverOptions, InstanceManager, KeyModifier,
    PressOptions, SelectOptionOptions, TypeOptions,
};
use chromia::stealth::presets::chrome_160_linux;

struct Wave1TestServer {
    base_url: String,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Wave1TestServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local wave1 test server");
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
                                .and_then(|l| l.split_whitespace().nth(1))
                                .unwrap_or("/");
                            let (status, body) = match path {
                                "/hover" => ("200 OK", HOVER_HTML),
                                "/press" => ("200 OK", PRESS_HTML),
                                "/select" => ("200 OK", SELECT_HTML),
                                _ => ("404 Not Found", "not found"),
                            };
                            let resp = format!(
                                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes()).await;
                            let _ = stream.flush().await;
                            let _ = stream.shutdown().await;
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

const HOVER_HTML: &str = r#"<!DOCTYPE html>
<html>
<head>
  <title>Wave1 Hover</title>
  <style>
    .dropdown { position: relative; display: inline-block; width: 160px; height: 40px; }
    .dropdown .menu { display: none; }
    .dropdown:hover .menu { display: block; }
    #other-target { display: inline-block; width: 140px; height: 40px; margin-left: 40px; }
  </style>
</head>
<body>
  <main>
    <h1>Hover Dropdown Verification</h1>
    <div id="dd" class="dropdown">
      <button id="trigger-a" type="button" style="width:140px;height:36px">Menu Trigger</button>
      <div id="menu" class="menu">Dropdown Item</div>
    </div>
    <button id="other-target" type="button">Other Target</button>
  </main>
  <script>
    window.__hoverLog = [];
    const wire = (id) => {
      const el = document.getElementById(id);
      for (const ev of ['pointerover','mouseover','pointerenter','mouseenter','pointermove','mousemove','pointerout','mouseout','pointerleave','mouseleave']) {
        el.addEventListener(ev, (e) => {
          window.__hoverLog.push({
            id,
            type: e.type,
            trusted: e.isTrusted === true,
            rel: e.relatedTarget ? e.relatedTarget.id : null
          });
        });
      }
    };
    wire('trigger-a');
    wire('other-target');
  </script>
</body>
</html>"#;

const PRESS_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>Wave1 Press</title></head>
<body>
  <main>
    <h1>Keyboard Press Verification</h1>
    <form id="demo-form">
      <input id="field-a" type="text" value="hello" style="width:180px;height:28px" />
      <input id="field-b" type="text" value="world" style="width:180px;height:28px" />
      <button id="submit-btn" type="submit">Send</button>
    </form>
  </main>
  <script>
    window.__keys = [];
    window.__modalOpen = true;
    window.__submitted = false;
    document.addEventListener('keydown', (e) => {
      window.__keys.push({
        type: 'keydown',
        key: e.key,
        code: e.code,
        ctrl: e.ctrlKey,
        shift: e.shiftKey,
        alt: e.altKey,
        meta: e.metaKey,
        repeat: e.repeat,
        trusted: e.isTrusted === true
      });
      if (e.key === 'Escape') {
        window.__modalOpen = false;
      }
    });
    document.getElementById('demo-form').addEventListener('submit', (e) => {
      e.preventDefault();
      window.__submitted = true;
    });
  </script>
</body>
</html>"#;

const SELECT_HTML: &str = r#"<!DOCTYPE html>
<html>
<head><title>Wave1 Select</title></head>
<body>
  <main>
    <h1>Select Option Verification</h1>
    <div id="not-select">plain div</div>
    <select id="country">
      <option value="us">United States</option>
      <option value="jp">Japan</option>
      <option value="de">Germany</option>
      <option value="xx" disabled>Disabled Country</option>
      <optgroup label="Legacy" disabled>
        <option value="yy">Disabled Group Option</option>
      </optgroup>
    </select>
    <select id="tags" multiple>
      <option value="rust">Rust</option>
      <option value="wasm">WebAssembly</option>
      <option value="v8">V8 Engine</option>
    </select>
    <select id="locked" disabled>
      <option value="one">One</option>
    </select>
  </main>
  <script>
    window.__selEvents = [];
    for (const id of ['country', 'tags']) {
      const el = document.getElementById(id);
      for (const ev of ['input', 'change']) {
        el.addEventListener(ev, (e) => {
          window.__selEvents.push({ id, type: e.type, trusted: e.isTrusted === true, value: el.value });
        });
      }
    }
  </script>
</body>
</html>"#;

fn press_fast(key: &str) -> PressOptions {
    let mut opts = PressOptions::new(key);
    opts.humanize = false;
    opts
}

fn base_req(id: &str) -> CreateInstanceRequest {
    CreateInstanceRequest {
        instance_id: Some(id.to_string()),
        profile: Some(chrome_160_linux()),
        ..Default::default()
    }
}

#[tokio::test]
async fn hover_dropdown_reveal_leave_transitions_and_stealth() {
    let server = Wave1TestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "w1-hover";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");
    mgr.navigate(id, &server.url("/hover"), 1)
        .await
        .expect("navigate /hover");

    assert_eq!(
        mgr.evaluate(
            id,
            "getComputedStyle(document.getElementById('menu')).display"
        )
        .await
        .unwrap(),
        "none"
    );

    let res_a = mgr
        .hover(id, HoverOptions::new("#trigger-a"))
        .await
        .expect("hover #trigger-a");
    assert!(res_a.hovered);
    assert_eq!(res_a.tag_name, "BUTTON");
    assert!(res_a.trajectory_points > 0);
    assert_eq!(
        mgr.evaluate(
            id,
            "getComputedStyle(document.getElementById('menu')).display"
        )
        .await
        .unwrap(),
        "block",
        "CSS .dropdown:hover .menu must become visible"
    );
    assert_eq!(
        mgr.evaluate(id, "Boolean(document.querySelector('#trigger-a:hover'))")
            .await
            .unwrap(),
        "true"
    );

    // Moving pointer to #other-target must fire leave/out on #trigger-a and collapse menu.
    let res_b = mgr
        .hover(id, HoverOptions::new("#other-target"))
        .await
        .expect("hover #other-target");
    assert!(res_b.hovered);
    assert_eq!(
        mgr.evaluate(
            id,
            "getComputedStyle(document.getElementById('menu')).display"
        )
        .await
        .unwrap(),
        "none"
    );

    let log_json = mgr
        .evaluate(id, "JSON.stringify(window.__hoverLog)")
        .await
        .unwrap();
    let log: Vec<serde_json::Value> = serde_json::from_str(&log_json).unwrap();
    assert!(!log.is_empty());
    assert!(
        log.iter().all(|e| e["trusted"] == true),
        "all hover events must be isTrusted === true: {log_json}"
    );
    assert!(
        log.iter()
            .any(|e| e["id"] == "trigger-a" && e["type"] == "pointerenter")
    );
    assert!(
        log.iter().any(|e| e["id"] == "trigger-a"
            && e["type"] == "mouseleave"
            && e["rel"] == "other-target"),
        "mouseleave must carry relatedTarget #other-target: {log_json}"
    );
    assert!(
        log.iter()
            .any(|e| e["id"] == "other-target" && e["type"] == "mouseenter")
    );

    // Zero-footprint stealth check after hover interactions.
    let stealth = mgr
        .evaluate(
            id,
            r#"JSON.stringify({
                leaked: Reflect.ownKeys(globalThis).filter(k => /chromia|__bo_|humanize|hovered_node/i.test(String(k))).map(String),
                globalSyms: Object.getOwnPropertySymbols(globalThis).length,
                dispatchNative: Function.prototype.toString.call(EventTarget.prototype.dispatchEvent).includes('[native code]')
            })"#,
        )
        .await
        .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&stealth).unwrap();
    assert_eq!(parsed["leaked"], serde_json::json!([]), "stealth={stealth}");
    assert_eq!(parsed["globalSyms"], 0, "stealth={stealth}");
    assert_eq!(parsed["dispatchNative"], true);

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn press_shortcuts_modifiers_tab_backspace_enter_escape_and_validation() {
    let server = Wave1TestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "w1-press";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");
    mgr.navigate(id, &server.url("/press"), 1)
        .await
        .expect("navigate /press");

    // Control+A selects "hello" in #field-a, Backspace clears it.
    let mut sel_all = press_fast("Control+A");
    sel_all.selector = Some("#field-a".to_string());
    let r_all = mgr.press(id, sel_all).await.expect("Control+A");
    assert!(r_all.modifiers.contains(&KeyModifier::Control));
    assert_eq!(r_all.target_tag, "INPUT");

    mgr.press(id, press_fast("Backspace"))
        .await
        .expect("Backspace after Control+A");
    assert_eq!(
        mgr.evaluate(id, "document.getElementById('field-a').value")
            .await
            .unwrap(),
        ""
    );

    // Type "abc", then press Backspace with repeat=2 -> leaves "a".
    let mut type_opts = TypeOptions::new("#field-a", "abc");
    type_opts.humanize = false;
    mgr.type_text(id, type_opts).await.expect("type abc");
    let mut bs2 = press_fast("Backspace");
    bs2.repeat = 2;
    let r_bs2 = mgr.press(id, bs2).await.expect("Backspace x2");
    assert_eq!(r_bs2.repeat, 2);
    assert_eq!(
        mgr.evaluate(id, "document.getElementById('field-a').value")
            .await
            .unwrap(),
        "a"
    );

    // Tab cycles focus to #field-b; Shift+Tab cycles back to #field-a.
    mgr.press(id, press_fast("Tab")).await.expect("Tab");
    assert_eq!(
        mgr.evaluate(id, "document.activeElement.id").await.unwrap(),
        "field-b"
    );
    mgr.press(id, press_fast("Shift+Tab"))
        .await
        .expect("Shift+Tab");
    assert_eq!(
        mgr.evaluate(id, "document.activeElement.id").await.unwrap(),
        "field-a"
    );

    // Explicit modifiers merge (Shift + 'k' -> key 'K', code 'KeyK') + Escape + Enter submit.
    let mut chord = press_fast("k");
    chord.modifiers = vec![KeyModifier::Control, KeyModifier::Shift];
    let r_chord = mgr.press(id, chord).await.expect("Ctrl+Shift+K");
    assert!(r_chord.modifiers.contains(&KeyModifier::Control));
    assert!(r_chord.modifiers.contains(&KeyModifier::Shift));
    assert_eq!(r_chord.key, "K");
    assert_eq!(r_chord.code, "KeyK");

    mgr.press(id, press_fast("Escape")).await.expect("Escape");
    assert_eq!(
        mgr.evaluate(id, "window.__modalOpen").await.unwrap(),
        "false"
    );

    let mut enter = press_fast("Enter");
    enter.selector = Some("#field-a".to_string());
    let r_enter = mgr.press(id, enter).await.expect("Enter submit");
    assert!(r_enter.submitted);
    assert_eq!(
        mgr.evaluate(id, "window.__submitted").await.unwrap(),
        "true"
    );

    // Verify all logged keydown events were trusted.
    let keys_json = mgr
        .evaluate(id, "JSON.stringify(window.__keys)")
        .await
        .unwrap();
    let keys: Vec<serde_json::Value> = serde_json::from_str(&keys_json).unwrap();
    assert!(!keys.is_empty());
    assert!(
        keys.iter().all(|k| k["trusted"] == true),
        "all keydown events must be isTrusted === true: {keys_json}"
    );
    assert!(keys.iter().any(|k| {
        k["key"] == "K" && k["code"] == "KeyK" && k["ctrl"] == true && k["shift"] == true
    }));

    // Invalid repeat=0 or repeat=21 must return InvalidConfig while preserving Page.
    for bad_repeat in [0u8, 21u8] {
        let mut bad = press_fast("Enter");
        bad.repeat = bad_repeat;
        assert!(matches!(
            mgr.press(id, bad).await,
            Err(HostError::InvalidConfig(_))
        ));
    }
    assert_eq!(
        mgr.evaluate(id, "document.title").await.unwrap(),
        "Wave1 Press"
    );

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn select_option_single_multiple_disabled_guards_and_events() {
    let server = Wave1TestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "w1-select";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");
    mgr.navigate(id, &server.url("/select"), 1)
        .await
        .expect("navigate /select");

    // Single select by value, label, and index.
    let r_val = mgr
        .select_option(id, SelectOptionOptions::by_value("#country", "jp"))
        .await
        .expect("select by value");
    assert_eq!(r_val.selected_values, vec!["jp"]);
    assert_eq!(r_val.selected_labels, vec!["Japan"]);
    assert_eq!(r_val.selected_indices, vec![1]);

    let r_lbl = mgr
        .select_option(id, SelectOptionOptions::by_label("#country", "Germany"))
        .await
        .expect("select by label");
    assert_eq!(r_lbl.selected_values, vec!["de"]);
    assert_eq!(r_lbl.selected_indices, vec![2]);

    let r_idx = mgr
        .select_option(id, SelectOptionOptions::by_index("#country", 0))
        .await
        .expect("select by index");
    assert_eq!(r_idx.selected_values, vec!["us"]);

    // Multi-select selects all matching options and clears unmatched ones.
    let r_multi = mgr
        .select_option(
            id,
            SelectOptionOptions {
                selector: "#tags".to_string(),
                values: vec!["rust".to_string(), "v8".to_string()],
                labels: vec![],
                indices: vec![],
                timeout_ms: None,
            },
        )
        .await
        .expect("multi-select");
    assert_eq!(r_multi.selected_values, vec!["rust", "v8"]);
    assert_eq!(r_multi.selected_indices, vec![0, 2]);
    assert_eq!(
        mgr.evaluate(
            id,
            "Array.from(document.getElementById('tags').selectedOptions).map(o => o.value).join(',')"
        )
        .await
        .unwrap(),
        "rust,v8"
    );

    // Trusted input & change events fired.
    let evs_json = mgr
        .evaluate(id, "JSON.stringify(window.__selEvents)")
        .await
        .unwrap();
    let evs: Vec<serde_json::Value> = serde_json::from_str(&evs_json).unwrap();
    assert!(evs.iter().all(|e| e["trusted"] == true), "evs={evs_json}");
    assert!(
        evs.iter()
            .any(|e| e["id"] == "country" && e["type"] == "input")
    );
    assert!(
        evs.iter()
            .any(|e| e["id"] == "country" && e["type"] == "change")
    );
    assert!(
        evs.iter()
            .any(|e| e["id"] == "tags" && e["type"] == "change")
    );

    // Disabled <option>, disabled <optgroup>, disabled <select>, non-<select>, empty criteria.
    for val in ["xx", "yy"] {
        assert!(matches!(
            mgr.select_option(id, SelectOptionOptions::by_value("#country", val))
                .await,
            Err(HostError::InvalidConfig(_) | HostError::ElementNotFound(_))
        ));
    }
    let bad_opts = [
        SelectOptionOptions::by_value("#locked", "one"),
        SelectOptionOptions::by_value("#not-select", "us"),
        SelectOptionOptions {
            selector: "#country".to_string(),
            values: vec![],
            labels: vec![],
            indices: vec![],
            timeout_ms: None,
        },
    ];
    for opt in bad_opts {
        assert!(matches!(
            mgr.select_option(id, opt).await,
            Err(HostError::InvalidConfig(_))
        ));
    }
    // Page preserved cleanly after invalid calls.
    assert_eq!(
        mgr.evaluate(id, "document.getElementById('country').value")
            .await
            .unwrap(),
        "us"
    );

    mgr.destroy_instance(id, false).await.unwrap();
    server.shutdown().await;
}

#[tokio::test]
async fn multi_tab_isolation_and_destroy_instance_cancellation() {
    let server = Wave1TestServer::start().await;
    let mgr = InstanceManager::new(4);
    let id = "w1-multitab";
    mgr.create_instance(base_req(id))
        .await
        .expect("create instance");

    // Tab 1 loads /select, Tab 2 (active) also loads /select.
    mgr.navigate(id, &server.url("/select"), 1)
        .await
        .expect("tab1 /select");
    let tab2 = mgr
        .create_tab(
            id,
            CreateTabRequest {
                url: Some(server.url("/select")),
                activate: true,
                max_iterations: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("tab2 /select");

    // Mutate tab-1 explicitly via tab_select_option while tab-2 is active.
    let sel_t1 = mgr
        .tab_select_option(id, "tab-1", SelectOptionOptions::by_value("#country", "jp"))
        .await
        .expect("tab-1 select_option");
    assert_eq!(sel_t1.selected_values, vec!["jp"]);
    assert_eq!(
        mgr.tab_evaluate(id, "tab-1", "document.getElementById('country').value")
            .await
            .unwrap(),
        "jp"
    );
    assert_eq!(
        mgr.tab_evaluate(id, &tab2.tab_id, "document.getElementById('country').value")
            .await
            .unwrap(),
        "us",
        "tab-2 must stay isolated from tab-1 select_option"
    );

    // Navigate tab-1 to /hover & tab-2 to /press, exercise tab_hover & tab_press independently.
    mgr.tab_navigate(id, "tab-1", &server.url("/hover"), 1)
        .await
        .expect("tab-1 /hover");
    mgr.tab_navigate(id, &tab2.tab_id, &server.url("/press"), 1)
        .await
        .expect("tab-2 /press");

    let h = mgr
        .tab_hover(
            id,
            "tab-1",
            HoverOptions {
                selector: "#trigger-a".to_string(),
                humanize: false,
                timeout_ms: None,
            },
        )
        .await
        .expect("tab-1 hover");
    assert!(h.hovered);
    let mut esc = PressOptions::new("Escape");
    esc.humanize = false;
    mgr.tab_press(id, &tab2.tab_id, esc)
        .await
        .expect("tab-2 press");
    assert_eq!(
        mgr.tab_evaluate(
            id,
            "tab-1",
            "getComputedStyle(document.getElementById('menu')).display"
        )
        .await
        .unwrap(),
        "block"
    );
    assert_eq!(
        mgr.tab_evaluate(id, &tab2.tab_id, "window.__modalOpen")
            .await
            .unwrap(),
        "false"
    );

    // Pending hover with long timeout cancels promptly with HostError::Cancelled on destroy_instance.
    let mgr_bg = mgr.clone();
    let pending = tokio::spawn(async move {
        mgr_bg
            .hover(
                id,
                HoverOptions {
                    selector: "#never-appears".to_string(),
                    humanize: false,
                    timeout_ms: Some(30_000),
                },
            )
            .await
    });
    tokio::time::sleep(Duration::from_millis(80)).await;
    let t0 = Instant::now();
    mgr.destroy_instance(id, false)
        .await
        .expect("destroy_instance");
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "destroy_instance blocked behind pending hover for {:?}",
        t0.elapsed()
    );
    let cancelled = pending.await.unwrap();
    assert!(
        matches!(cancelled, Err(HostError::Cancelled)),
        "expected Cancelled, got: {cancelled:?}"
    );

    server.shutdown().await;
}
