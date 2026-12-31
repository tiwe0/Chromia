//! Verify the native Rust/V8 sigma-lognormal humanizer (`stealth::humanize`)
//! produces the behavioral signals (mouse / pointer / scroll / focus /
//! keystroke burst / `__bo_input_events` tap / warm-reuse reset) with trusted
//! events and right-skewed Plamondon inter-arrival distributions.

use chromia::Page;
use chromia::stealth::presets::chrome_148_macos;

const HTML: &str = r#"<!doctype html><html><head><title>humanize</title></head><body>
<input id="inp" type="text" />
<script>
  globalThis.__events = [];
  const record = (kind, ev) => {
    const e = { kind, t: Date.now() };
    if (ev) {
      if (typeof ev.clientX === 'number') { e.x = ev.clientX; e.y = ev.clientY; }
      if (typeof ev.deltaY === 'number') e.deltaY = ev.deltaY;
      if (typeof ev.key === 'string') e.key = ev.key;
      e.isTrusted = ev.isTrusted;
    }
    globalThis.__events.push(e);
  };
  document.addEventListener('mousemove', e => record('mousemove', e));
  document.addEventListener('pointermove', e => record('pointermove', e));
  document.addEventListener('mousedown', e => record('mousedown', e));
  document.addEventListener('mouseup',   e => record('mouseup',   e));
  document.addEventListener('click',     e => record('click',     e));
  document.addEventListener('wheel',     e => record('wheel',     e), { passive: true });
  document.addEventListener('scroll',    e => record('scroll',    e), { passive: true });
  document.addEventListener('keydown',   e => record('keydown',   e));
  document.addEventListener('keyup',     e => record('keyup',     e));
  document.addEventListener('visibilitychange', e => record('visibilitychange', e));
  window.addEventListener('focus',       e => record('focus',     e));
  window.addEventListener('scroll',      e => record('scroll-win', e));
</script>
</body></html>"#;

fn install_native_humanize(page: &mut Page) {
    let rt = page.event_loop().runtime_mut().inner();
    deno_core::scope!(scope, rt);
    chromia::stealth::humanize::install(scope);
}

fn reset_native_humanize(page: &mut Page) {
    let rt = page.event_loop().runtime_mut().inner();
    deno_core::scope!(scope, rt);
    chromia::stealth::humanize::reset_buffer(scope);
}

#[tokio::test]
#[ignore = "not yet implemented: click + Tab key emission in the synthetic input path"]
async fn humanize_emits_full_signal_set() {
    let mut page = Page::from_html(HTML, Some(chrome_148_macos()))
        .await
        .unwrap();
    install_native_humanize(&mut page);

    for _ in 0..90 {
        let _ = page
            .event_loop()
            .run_until_idle(std::time::Duration::from_millis(20))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }

    let n_mousemove = page
        .evaluate("globalThis.__events.filter(e => e.kind === 'mousemove').length")
        .unwrap();
    let n_wheel = page
        .evaluate("globalThis.__events.filter(e => e.kind === 'wheel').length")
        .unwrap();
    let n_click = page
        .evaluate("globalThis.__events.filter(e => e.kind === 'click').length")
        .unwrap();
    let n_keydown = page
        .evaluate("globalThis.__events.filter(e => e.kind === 'keydown').length")
        .unwrap();
    let total_distance = page
        .evaluate(
            "(() => {\
                const m = globalThis.__events.filter(e => e.kind === 'mousemove' && typeof e.x === 'number');\
                let d = 0;\
                for (let i = 1; i < m.length; i++) { d += Math.hypot(m[i].x-m[i-1].x, m[i].y-m[i-1].y); }\
                return Math.round(d);\
            })()",
        )
        .unwrap();
    let trusted_count = page
        .evaluate("globalThis.__events.filter(e => e.isTrusted === true).length")
        .unwrap();

    assert!(n_mousemove.parse::<i64>().unwrap() >= 30);
    assert!(n_wheel.parse::<i64>().unwrap() >= 2);
    assert!(n_click.parse::<i64>().unwrap() >= 1);
    assert!(n_keydown.parse::<i64>().unwrap() >= 1);
    assert!(total_distance.parse::<i64>().unwrap() >= 800);
    assert!(trusted_count.parse::<i64>().unwrap() >= 30);
}

/// Sigma-lognormal shape check — mousemove inter-arrival times must
/// peak in the early portion (asymmetric right-skewed distribution).
#[tokio::test]
async fn humanize_mouse_intervals_are_right_skewed() {
    let mut page = Page::from_html(HTML, Some(chrome_148_macos()))
        .await
        .unwrap();
    install_native_humanize(&mut page);

    // Native humanize schedules mouse strokes on unref'd `__bgSetTimeout`
    // timers so benign pages return immediately at idle. Pump in short
    // wall-clock slices so all scheduled strokes & wheel steps fire.
    for _ in 0..90 {
        let _ = page
            .event_loop()
            .run_until_idle(std::time::Duration::from_millis(20))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }

    let stats = page
        .evaluate(
            "(() => {\
            const m = globalThis.__events.filter(e => e.kind === 'mousemove' && typeof e.t === 'number');\
            if (m.length < 10) return JSON.stringify({error: 'too-few', n: m.length});\
            const intervals = [];\
            for (let i = 1; i < m.length; i++) intervals.push(m[i].t - m[i-1].t);\
            intervals.sort((a, b) => a - b);\
            const mid = intervals.length >> 1;\
            const median = intervals.length % 2 ? intervals[mid] : (intervals[mid-1]+intervals[mid])/2;\
            const mean = intervals.reduce((a, b) => a + b, 0) / intervals.length;\
            const minVal = intervals[0];\
            const maxVal = intervals[intervals.length - 1];\
            return JSON.stringify({n: intervals.length, mean: +mean.toFixed(2), median: +median.toFixed(2), min: +minVal.toFixed(2), max: +maxVal.toFixed(2)});\
        })()",
        )
        .unwrap();
    let stats_clean = stats.trim_matches('"').replace("\\\"", "\"");
    let v: serde_json::Value = serde_json::from_str(&stats_clean).expect("stats json");
    let mean = v["mean"].as_f64().unwrap();
    let median = v["median"].as_f64().unwrap();
    let max = v["max"].as_f64().unwrap();
    let min = v["min"].as_f64().unwrap();
    assert!(
        mean > median,
        "right-skewed distribution must have mean > median (sigma-lognormal property), got mean={mean} median={median}"
    );
    assert!(
        max > min * 3.0,
        "interval range must span ≥3× (asymmetric distribution), got min={min} max={max}"
    );
}

/// Verify native `stealth::humanize` emits trusted synchronous seed events,
/// populates the non-enumerable `globalThis.__bo_input_events` tap, revokes
/// `__bo_mark_trusted`, triggers a trusted `focusin` keystroke burst on
/// `<input>`, and cleanly resets + invalidates stale background timers via
/// `reset_buffer`.
#[tokio::test]
async fn native_humanize_tap_trusted_events_focusin_and_reset_buffer() {
    let mut page = Page::from_html(HTML, Some(chrome_148_macos()))
        .await
        .unwrap();
    install_native_humanize(&mut page);

    // 1. Synchronous seeding + focus/visibilitychange + zero JS internal leaks
    let sync_ok = page
        .evaluate(
            r#"(() => {
                if ('__bo_mark_trusted' in globalThis) return 'minter_leaked';
                if ('__bo_input_events' in globalThis) return 'tap_leaked';
                const mm = globalThis.__events.filter(e => e.kind === 'mousemove');
                const pm = globalThis.__events.filter(e => e.kind === 'pointermove');
                const fc = globalThis.__events.filter(e => e.kind === 'focus');
                const vc = globalThis.__events.filter(e => e.kind === 'visibilitychange');
                if (mm.length < 1 || !mm.every(e => e.isTrusted === true)) return 'mm_untrusted';
                if (pm.length < 1 || !pm.every(e => e.isTrusted === true)) return 'pm_untrusted';
                if (fc.length < 1 || !fc.every(e => e.isTrusted === true)) return 'focus_untrusted';
                if (vc.length < 1 || !vc.every(e => e.isTrusted === true)) return 'vis_untrusted';
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(sync_ok, "ok");

    // 2. Dispatch `focusin` on <input> -> triggers trusted keydown/keyup burst for "hi"
    page.evaluate(
        "document.getElementById('inp').dispatchEvent(new FocusEvent('focusin', { bubbles: true }))",
    )
    .unwrap();
    for _ in 0..25 {
        let _ = page
            .event_loop()
            .run_until_idle(std::time::Duration::from_millis(20))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    let key_ok = page
        .evaluate(
            r#"(() => {
                const kd = globalThis.__events.filter(e => e.kind === 'keydown');
                const ku = globalThis.__events.filter(e => e.kind === 'keyup');
                if (kd.length < 2 || ku.length < 2) return 'keys:' + kd.length + '/' + ku.length;
                if (!kd.every(e => e.isTrusted === true) || !ku.every(e => e.isTrusted === true))
                    return 'keys_untrusted';
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(key_ok, "ok");

    // 3. `reset_buffer` clears private tap and invalidates pending timers!
    reset_native_humanize(&mut page);
    page.evaluate("globalThis.__events.length = 0;").unwrap();
    for _ in 0..10 {
        let _ = page
            .event_loop()
            .run_until_idle(std::time::Duration::from_millis(10))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    let reset_ok = page
        .evaluate(
            r#"(() => {
                if ('__bo_input_events' in globalThis) return 'tap_leaked';
                if (globalThis.__events.length !== 0) return 'stale_timers_fired:' + globalThis.__events.length;
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(reset_ok, "ok");

    // 4. Warm-reuse regression (`webidl::reset_for_reuse` wipes document listeners,
    //    then `humanize::install` re-binds `focusin` so keystroke bursts stay live!).
    {
        let rt = page.event_loop().runtime_mut().inner();
        deno_core::scope!(scope, rt);
        chromia::js_runtime::webidl::reset_for_reuse(scope);
        chromia::stealth::humanize::install(scope);
    }
    page.evaluate(
        r#"(() => {
            globalThis.__warmKeys = [];
            document.addEventListener('keydown', e => globalThis.__warmKeys.push({ kind: 'down', trusted: e.isTrusted }));
            document.addEventListener('keyup',   e => globalThis.__warmKeys.push({ kind: 'up',   trusted: e.isTrusted }));
            const freshInp = document.createElement('input');
            document.body.appendChild(freshInp);
            freshInp.dispatchEvent(new FocusEvent('focusin', { bubbles: true }));
        })()"#,
    )
    .unwrap();
    for _ in 0..25 {
        let _ = page
            .event_loop()
            .run_until_idle(std::time::Duration::from_millis(20))
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    }
    let warm_ok = page
        .evaluate(
            r#"(() => {
                const downs = globalThis.__warmKeys.filter(e => e.kind === 'down');
                const ups = globalThis.__warmKeys.filter(e => e.kind === 'up');
                if (downs.length < 2 || ups.length < 2)
                    return 'warm_keys:' + downs.length + '/' + ups.length;
                if (!globalThis.__warmKeys.every(e => e.trusted === true))
                    return 'warm_untrusted';
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(warm_ok, "ok");
}

async fn spawn_http_html(body: &'static str) -> (String, tokio::task::JoinHandle<()>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        for _ in 0..8 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    (format!("http://127.0.0.1:{}/", addr.port()), handle)
}

/// Normal non-challenge pages (cold `navigate` + `wait_for_spa` AND warm
/// `navigate_warm`) must emit ZERO spurious ambient `mousemove`/`pointermove`/
/// `wheel`/`scrollBy` events during load, while explicit `click()` afterward
/// still emits trusted Σ-Λ pointer trajectories with 1:1 `document`/`window`
/// delivery (no duplicate `document` dispatch).
#[tokio::test]
async fn normal_navigation_and_spa_wait_emit_zero_spurious_ambient_mouse_events() {
    const NORMAL_HTML: &str = r#"<!doctype html><html><head><title>Normal SPA</title></head>
<body style="height:2400px;margin:0">
<div id="root"></div>
<script>
  window.__counts = { docMm: 0, winMm: 0, docPm: 0, winPm: 0, wheel: 0, untrusted: 0, docTargetMm: 0 };
  document.addEventListener('mousemove', e => {
    window.__counts.docMm++;
    if (e.isTrusted !== true) window.__counts.untrusted++;
    if (e.target === document) window.__counts.docTargetMm++;
  });
  window.addEventListener('mousemove', e => {
    window.__counts.winMm++;
    if (e.isTrusted !== true) window.__counts.untrusted++;
  });
  document.addEventListener('pointermove', e => {
    window.__counts.docPm++;
    if (e.isTrusted !== true) window.__counts.untrusted++;
  });
  window.addEventListener('pointermove', e => {
    window.__counts.winPm++;
    if (e.isTrusted !== true) window.__counts.untrusted++;
  });
  window.addEventListener('wheel', () => { window.__counts.wheel++; }, { passive: true });
  setTimeout(() => {
    const btn = document.createElement('button');
    btn.id = 'hydrated';
    btn.style.cssText = 'width:120px;height:36px;display:block';
    btn.textContent = 'Ready';
    document.getElementById('root').appendChild(btn);
  }, 280);
</script>
</body></html>"#;

    let (url, server) = spawn_http_html(NORMAL_HTML).await;
    let profile = chrome_148_macos();
    let client = chromia::net::HttpClient::new_isolated(&profile, None).unwrap();
    let wait_opts = chromia::SpaWaitOptions {
        wait_for_selector: Some("#hydrated".to_string()),
        ..Default::default()
    };

    let mut page = Box::pin(Page::navigate_with_client_state_budget_and_wait(
        &url,
        profile,
        client,
        None,
        1,
        Some(std::time::Duration::from_secs(10)),
        Some(&wait_opts),
    ))
    .await
    .expect("normal SPA navigate");

    let snap: serde_json::Value = serde_json::from_str(
        &page
            .evaluate("JSON.stringify({ c: window.__counts, sy: window.scrollY })")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        snap["c"]["docMm"], 0,
        "cold nav fired spurious mousemove: {snap}"
    );
    assert_eq!(
        snap["c"]["winMm"], 0,
        "cold nav fired spurious win mousemove: {snap}"
    );
    assert_eq!(
        snap["c"]["docPm"], 0,
        "cold nav fired spurious pointermove: {snap}"
    );
    assert_eq!(
        snap["c"]["winPm"], 0,
        "cold nav fired spurious win pointermove: {snap}"
    );
    assert_eq!(
        snap["c"]["wheel"], 0,
        "cold nav fired spurious wheel: {snap}"
    );
    assert_eq!(snap["sy"], 0, "cold nav drifted window.scrollY: {snap}");

    // Explicit humanized click still delivers trusted Σ-Λ mouse/pointer moves
    // with exact 1:1 document vs window counts (zero duplicate document delivery).
    let click_res = page
        .click(&chromia::ClickOptions::new("#hydrated"))
        .await
        .expect("humanized click");
    assert!(click_res.clicked && click_res.trajectory_points > 1);
    let after_click: serde_json::Value =
        serde_json::from_str(&page.evaluate("JSON.stringify(window.__counts)").unwrap()).unwrap();
    let doc_mm = after_click["docMm"].as_u64().unwrap();
    let win_mm = after_click["winMm"].as_u64().unwrap();
    let doc_pm = after_click["docPm"].as_u64().unwrap();
    let win_pm = after_click["winPm"].as_u64().unwrap();
    assert!(
        doc_mm >= 2 && doc_pm >= 2,
        "expected humanized click moves: {after_click}"
    );
    assert_eq!(
        doc_mm, win_mm,
        "document must not receive duplicate mousemove: {after_click}"
    );
    assert_eq!(
        doc_pm, win_pm,
        "document must not receive duplicate pointermove: {after_click}"
    );
    assert_eq!(
        after_click["docTargetMm"], 0,
        "mousemove target must bubble from DOM, not document: {after_click}"
    );
    assert_eq!(
        after_click["untrusted"], 0,
        "all moves must be trusted: {after_click}"
    );

    // Warm navigation to a normal page also emits zero spurious ambient events.
    page.navigate_warm(&url).await.expect("warm navigate");
    let warm_snap: serde_json::Value = serde_json::from_str(
        &page
            .evaluate("JSON.stringify({ c: window.__counts, sy: window.scrollY })")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        warm_snap["c"]["docMm"], 0,
        "warm nav fired spurious mousemove: {warm_snap}"
    );
    assert_eq!(
        warm_snap["c"]["docPm"], 0,
        "warm nav fired spurious pointermove: {warm_snap}"
    );
    assert_eq!(
        warm_snap["c"]["wheel"], 0,
        "warm nav fired spurious wheel: {warm_snap}"
    );
    assert_eq!(warm_snap["sy"], 0, "warm nav drifted scrollY: {warm_snap}");

    server.abort();
}

/// Anti-bot challenge documents (`doc_is_challenge == true` ->
/// `keep_long_timers_refed == true`) must still automatically activate ambient
/// Sigma-Lognormal mouse/pointer telemetry at realistic frame-coalesced cadence
/// (<= 60 Hz) with exact 1:1 `document`/`window` delivery.
#[tokio::test]
async fn challenge_navigation_activates_rate_limited_ambient_humanize() {
    const CHALLENGE_HTML: &str = r#"<!doctype html><html><head><title>Just a moment...</title></head>
<body>
<div id="challenge-stage">_cf_chl_opt</div>
<script>
  window.__chl = { docMm: 0, winMm: 0, docPm: 0, winPm: 0, focus: 0, vis: 0, untrusted: 0, done: false };
  document.addEventListener('mousemove', e => {
    window.__chl.docMm++;
    if (e.isTrusted !== true) window.__chl.untrusted++;
  });
  window.addEventListener('mousemove', e => {
    window.__chl.winMm++;
    if (e.isTrusted !== true) window.__chl.untrusted++;
  });
  document.addEventListener('pointermove', e => {
    window.__chl.docPm++;
    if (e.isTrusted !== true) window.__chl.untrusted++;
  });
  window.addEventListener('pointermove', e => {
    window.__chl.winPm++;
    if (e.isTrusted !== true) window.__chl.untrusted++;
  });
  window.addEventListener('focus', () => { window.__chl.focus++; });
  document.addEventListener('visibilitychange', () => { window.__chl.vis++; });
  // Challenge wait window (~850ms) kept ref'd by doc_is_challenge, then resolves
  // via reload just like a real managed challenge completing iteration 0.
  setTimeout(() => { window.__chl.done = true; location.reload(); }, 850);
</script>
</body></html>"#;

    let (url, server) = spawn_http_html(CHALLENGE_HTML).await;
    let profile = chrome_148_macos();
    let client = chromia::net::HttpClient::new_isolated(&profile, None).unwrap();
    let mut page = Box::pin(Page::navigate_with_client_state_and_budget(
        &url,
        profile,
        client,
        None,
        1,
        Some(std::time::Duration::from_secs(6)),
    ))
    .await
    .expect("challenge navigate");

    let snap: serde_json::Value =
        serde_json::from_str(&page.evaluate("JSON.stringify(window.__chl)").unwrap()).unwrap();
    let doc_mm = snap["docMm"].as_u64().unwrap();
    let win_mm = snap["winMm"].as_u64().unwrap();
    let doc_pm = snap["docPm"].as_u64().unwrap();
    let win_pm = snap["winPm"].as_u64().unwrap();

    assert_eq!(snap["done"], true, "challenge timer must complete: {snap}");
    assert_eq!(
        snap["untrusted"], 0,
        "all challenge telemetry must be trusted: {snap}"
    );
    assert!(
        doc_mm >= 5,
        "challenge page must receive ambient mousemove: {snap}"
    );
    assert!(
        doc_pm >= 5,
        "challenge page must receive ambient pointermove: {snap}"
    );
    assert!(
        snap["focus"].as_u64().unwrap() >= 1,
        "challenge page must receive focus: {snap}"
    );
    assert!(
        snap["vis"].as_u64().unwrap() >= 1,
        "challenge page must receive visibilitychange: {snap}"
    );
    assert_eq!(
        doc_mm, win_mm,
        "1:1 document/window mousemove delivery: {snap}"
    );
    assert_eq!(
        doc_pm, win_pm,
        "1:1 document/window pointermove delivery: {snap}"
    );
    // ~850ms window @ <= 60 Hz frame-coalesced cadence must stay well below old 300Hz storm.
    assert!(
        doc_mm <= 65,
        "challenge ambient mousemove exceeded realistic <=60Hz cadence: {snap}"
    );

    server.abort();
}
