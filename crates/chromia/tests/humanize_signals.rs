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

    // 1. Synchronous seeding + focus/visibilitychange + non-enumerable tap + no leaked minter
    let sync_ok = page
        .evaluate(
            r#"(() => {
                if ('__bo_mark_trusted' in globalThis) return 'minter_leaked';
                const desc = Object.getOwnPropertyDescriptor(globalThis, '__bo_input_events');
                if (!desc || desc.enumerable) return 'tap_enumerable';
                const tap = globalThis.__bo_input_events;
                if (!tap || tap.mouse.length < 5 || tap.counters.mouse < 5) return 'tap_empty:' + (tap && tap.mouse.length);
                if (!Array.isArray(tap._lastPos) || tap._lastPos.length !== 2) return 'no_lastpos';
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
                const tap = globalThis.__bo_input_events;
                if (tap.key.length < 4 || tap.counters.key < 4) return 'tap_keys:' + tap.key.length;
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(key_ok, "ok");

    // 3. `reset_buffer` clears all tap arrays/counters and invalidates pending timers!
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
                const tap = globalThis.__bo_input_events;
                if (tap.mouse.length !== 0 || tap.key.length !== 0 || tap.scroll.length !== 0)
                    return 'tap_not_empty:' + tap.mouse.length;
                if (tap.counters.mouse !== 0 || tap.counters.key !== 0 || tap.counters.scroll !== 0)
                    return 'counters_not_zero';
                if ('_lastPos' in tap) return 'lastpos_still_set';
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
                const tap = globalThis.__bo_input_events;
                if (!tap || tap.key.length < 4 || tap.counters.key < 4)
                    return 'warm_tap_keys:' + (tap && tap.key.length);
                return 'ok';
            })()"#,
        )
        .unwrap();
    assert_eq!(warm_ok, "ok");
}
