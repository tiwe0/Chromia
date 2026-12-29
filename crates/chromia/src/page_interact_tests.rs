use super::*;

#[tokio::test]
async fn click_type_scroll_wait_for_are_trusted_and_zero_footprint() {
    let html = r#"<!doctype html>
<html><body style="height:3000px">
  <form id="f">
    <input id="inp" type="text" value="old" />
    <input id="chk" type="checkbox" />
    <label id="chk-lbl" for="chk">Check me</label>
    <button id="btn" type="button">Go</button>
    <button id="sub-btn" type="submit">Submit</button>
    <a id="lnk" href="/next-page">Next</a>
  </form>
  <div id="ce" contenteditable="true"></div>
  <div id="box" style="height:100px;overflow:auto"><div style="height:800px">tall</div></div>
  <script>
    window.__events = [];
    window.__submitCount = 0;
    document.getElementById('f').addEventListener('submit', e => {
      e.preventDefault();
      window.__submitted = true;
      window.__submitCount += 1;
    });
    document.getElementById('btn').addEventListener('click', e => {
      window.__events.push({ type: e.type, trusted: e.isTrusted, button: e.button });
      setTimeout(() => {
        if (!document.getElementById('async-mounted')) {
          const d = document.createElement('div');
          d.id = 'async-mounted';
          d.textContent = 'mounted';
          document.body.appendChild(d);
        }
      }, 35);
    });
    document.getElementById('btn').addEventListener('dblclick', e => {
      window.__dblTrusted = e.isTrusted;
    });
    document.getElementById('btn').addEventListener('contextmenu', e => {
      e.preventDefault();
      window.__ctxTrusted = e.isTrusted;
    });
    document.getElementById('inp').addEventListener('input', e => {
      window.__lastInputTrusted = e.isTrusted;
      window.__lastInputType = e.inputType;
    });
    window.addEventListener('wheel', e => { window.__wheelTrusted = e.isTrusted; });
  </script>
</body></html>"#;
    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();
    page.install_humanize();

    // 1. Click with Σ-Λ trajectory + trusted events + delayed DOM mount.
    let click_res = page.click(&ClickOptions::new("#btn")).await.unwrap();
    assert!(click_res.clicked);
    assert_eq!(click_res.tag_name, "BUTTON");
    assert!(click_res.trajectory_points > 1);
    assert!(!click_res.navigated);
    assert_eq!(
        page.evaluate("JSON.stringify(window.__events)").unwrap(),
        r#"[{"type":"click","trusted":true,"button":0}]"#
    );

    // 2. wait_for resolves the delayed element cleanly (and function predicate).
    let wait_res = page
        .wait_for(&WaitForOptions {
            selector: Some("#async-mounted".into()),
            function: Some(
                "() => document.getElementById('async-mounted')?.textContent === 'mounted'".into(),
            ),
            timeout_ms: Some(2_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(wait_res.matched);

    // 3. Double click fires trusted dblclick; right click fires trusted contextmenu.
    page.click(&ClickOptions {
        click_count: 2,
        humanize: false,
        ..ClickOptions::new("#btn")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("String(window.__dblTrusted)").unwrap(),
        "true"
    );

    page.click(&ClickOptions {
        button: MouseButton::Right,
        humanize: false,
        ..ClickOptions::new("#btn")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("String(window.__ctxTrusted)").unwrap(),
        "true"
    );

    // 4. Checkbox & label-for activation toggle checked.
    page.click(&ClickOptions {
        humanize: false,
        ..ClickOptions::new("#chk")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("String(document.getElementById('chk').checked)")
            .unwrap(),
        "true"
    );
    page.click(&ClickOptions {
        humanize: false,
        ..ClickOptions::new("#chk-lbl")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("String(document.getElementById('chk').checked)")
            .unwrap(),
        "false"
    );

    // 5. type_text clears, types with trusted InputEvent, and submits on Enter.
    let type_res = page
        .type_text(&TypeOptions {
            selector: "#inp".into(),
            text: "hello".into(),
            clear: true,
            press_enter: true,
            humanize: true,
            wpm: Some(120.0),
            timeout_ms: None,
        })
        .await
        .unwrap();
    assert_eq!(type_res.typed_chars, 5);
    assert_eq!(type_res.value_length, 5);
    assert!(type_res.submitted);
    assert_eq!(
        page.evaluate("document.getElementById('inp').value")
            .unwrap(),
        "hello"
    );
    assert_eq!(
        page.evaluate("String(window.__lastInputTrusted)").unwrap(),
        "true"
    );
    assert_eq!(page.evaluate("String(window.__submitted)").unwrap(), "true");
    assert_eq!(page.evaluate("String(window.__submitCount)").unwrap(), "1");

    // 5b. Clicking <button type="submit"> triggers form submission too.
    page.click(&ClickOptions {
        humanize: false,
        ..ClickOptions::new("#sub-btn")
    })
    .await
    .unwrap();
    assert_eq!(page.evaluate("String(window.__submitCount)").unwrap(), "2");

    // 6. contenteditable typing works cleanly.
    page.type_text(&TypeOptions {
        humanize: false,
        ..TypeOptions::new("#ce", "abc")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("document.getElementById('ce').textContent")
            .unwrap(),
        "abc"
    );

    // 7. Window scroll, to_top, and element container scroll work with trusted wheel.
    let sc = page
        .scroll(&ScrollOptions {
            delta_y: 400.0,
            humanize: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!((sc.scroll_y - 400.0).abs() < 2.0, "got {sc:?}");
    assert!(sc.steps >= 3);
    assert_eq!(
        page.evaluate("String(window.__wheelTrusted)").unwrap(),
        "true"
    );
    let top_sc = page
        .scroll(&ScrollOptions {
            to_top: true,
            humanize: false,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(top_sc.scroll_y.abs() < 1.0, "got {top_sc:?}");

    let box_sc = page
        .scroll(&ScrollOptions {
            selector: Some("#box".into()),
            delta_y: 120.0,
            humanize: false,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!((box_sc.scroll_y - 120.0).abs() < 1.0);

    // 8. Anchor click records pending_navigation (`navigated == true`), even on repeat click.
    let lnk_res = page
        .click(&ClickOptions {
            humanize: false,
            ..ClickOptions::new("#lnk")
        })
        .await
        .unwrap();
    assert!(lnk_res.navigated);
    let lnk_res_2 = page
        .click(&ClickOptions {
            humanize: false,
            ..ClickOptions::new("#lnk")
        })
        .await
        .unwrap();
    assert!(lnk_res_2.navigated);

    // 9. Validation, missing selector, wait timeout (without poisoning live page), network_idle, legacy helpers, zero footprint.
    assert!(matches!(
        page.click(&ClickOptions::new("  ")).await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.click(&ClickOptions::new("#missing")).await,
        Err(InteractError::ElementNotFound(_))
    ));
    assert!(matches!(
        page.wait_for(&WaitForOptions::default()).await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.wait_for(&WaitForOptions {
            selector: Some("#never".into()),
            timeout_ms: Some(100),
            ..Default::default()
        })
        .await,
        Err(InteractError::WaitTimeout(_))
    ));
    // Live page remains healthy after wait_for timeout.
    let idle_ok = page
        .wait_for(&WaitForOptions {
            network_idle_ms: Some(50),
            timeout_ms: Some(1_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(idle_ok.matched);
    assert!(matches!(
        page.wait_for(&WaitForOptions {
            network_idle_ms: Some(400),
            timeout_ms: Some(80),
            ..Default::default()
        })
        .await,
        Err(InteractError::WaitTimeout(_))
    ));
    assert_eq!(page.human_click("#btn").unwrap(), "clicked");
    assert_eq!(page.human_type("#inp", "!").unwrap(), "typed 1 chars");
    assert_eq!(
        page.evaluate(
            "Reflect.ownKeys(globalThis).filter(k => String(k).toLowerCase().includes('chromia')).length"
        )
        .unwrap(),
        "0"
    );
}

#[tokio::test]
async fn type_text_updates_react_style_overridden_value_descriptor() {
    let html = r#"<!doctype html>
<html><body>
  <input id="r-inp" type="text" value="" />
  <script>
    const el = document.getElementById('r-inp');
    const protoDesc = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    window.__trackerCalls = 0;
    Object.defineProperty(el, 'value', {
      configurable: true,
      get() { return protoDesc.get.call(this); },
      set(v) { window.__trackerCalls += 1; protoDesc.set.call(this, v); }
    });
    window.__seenValues = [];
    el.addEventListener('input', e => {
      if (e.isTrusted) window.__seenValues.push(e.target.value);
    });
  </script>
</body></html>"#;
    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();

    let res = page
        .type_text(&TypeOptions {
            humanize: false,
            ..TypeOptions::new("#r-inp", "ok")
        })
        .await
        .unwrap();
    assert_eq!(res.typed_chars, 2);
    assert_eq!(res.value_length, 2);
    // Prototype setter bypassed the overridden own-property tracker (React pattern).
    assert_eq!(page.evaluate("String(window.__trackerCalls)").unwrap(), "0");
    assert_eq!(
        page.evaluate("JSON.stringify(window.__seenValues)")
            .unwrap(),
        r#"["o","ok"]"#
    );
}

#[tokio::test]
async fn click_timeout_ms_waits_for_delayed_selector() {
    let html = r#"<!doctype html>
<html><body>
  <script>
    setTimeout(() => {
      const b = document.createElement('button');
      b.id = 'late-btn';
      b.addEventListener('click', () => { window.__lateClicked = true; });
      document.body.appendChild(b);
    }, 40);
  </script>
</body></html>"#;
    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();

    let res = page
        .click(&ClickOptions {
            humanize: false,
            timeout_ms: Some(1_000),
            ..ClickOptions::new("#late-btn")
        })
        .await
        .unwrap();
    assert!(res.clicked);
    assert_eq!(
        page.evaluate("String(window.__lateClicked)").unwrap(),
        "true"
    );
}

#[tokio::test]
async fn engine_handle_interact_round_trip() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let html = concat!(
        "<!doctype html><html><body style='height:2500px'>",
        "<input id='q' type='text' value='' />",
        "<button id='go' type='button'>Go</button>",
        "<script>document.getElementById('go').addEventListener('click',()=>{window.__clicked=document.getElementById('q').value;});</script>",
        "</body></html>"
    );
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let url = format!("http://{addr}/");
    tokio::task::spawn_blocking(move || {
        let handle = crate::host::EngineHandle::spawn();
        let snap = handle
            .navigate(&url, crate::stealth::presets::chrome_160_macos(), 2)
            .unwrap();
        assert!(snap.html.contains("id=\"q\""));

        let typed = handle
            .type_text(TypeOptions {
                humanize: false,
                ..TypeOptions::new("#q", "chromia")
            })
            .unwrap();
        assert_eq!(typed.typed_chars, 7);

        let clicked = handle
            .click(ClickOptions {
                humanize: false,
                ..ClickOptions::new("#go")
            })
            .unwrap();
        assert!(clicked.clicked);

        let scrolled = handle
            .scroll(ScrollOptions {
                delta_y: 250.0,
                humanize: false,
                ..Default::default()
            })
            .unwrap();
        assert!((scrolled.scroll_y - 250.0).abs() < 2.0);

        let waited = handle
            .wait_for(WaitForOptions {
                function: Some("() => window.__clicked === 'chromia'".into()),
                timeout_ms: Some(1_500),
                ..Default::default()
            })
            .unwrap();
        assert!(waited.matched);

        let async_val = handle
            .evaluate_with_options(
                "Promise.resolve(window.__clicked)",
                true,
                Some(std::time::Duration::from_secs(2)),
            )
            .unwrap();
        assert_eq!(async_val, "chromia");
    })
    .await
    .unwrap();
    let _ = server.await;
}

#[tokio::test]
async fn cyclic_label_disabled_controls_bulk_type_and_runaway_listener_safety() {
    let html = r#"<!doctype html>
<html><body>
  <form id="df">
    <label id="self-lbl" for="self-lbl">Self</label>
    <label id="cyc-a" for="cyc-b">A</label>
    <label id="cyc-b" for="cyc-a">B</label>
    <input id="dis-chk" type="checkbox" disabled />
    <label id="dis-lbl" for="dis-chk">Disabled Check</label>
    <button id="dis-sub" type="submit" disabled>Disabled Submit</button>
    <textarea id="big"></textarea>
    <button id="hang" type="button">Hang</button>
  </form>
  <script>
    window.__disSubmits = 0;
    document.getElementById('df').addEventListener('submit', e => {
      e.preventDefault();
      window.__disSubmits += 1;
    });
    document.getElementById('hang').addEventListener('click', () => {
      while (true) {}
    });
  </script>
</body></html>"#;
    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();

    // 1. Self-referential and cyclic <label for> never recurse / stack-overflow.
    assert!(
        page.click(&ClickOptions {
            humanize: false,
            ..ClickOptions::new("#self-lbl")
        })
        .await
        .unwrap()
        .clicked
    );
    assert!(
        page.click(&ClickOptions {
            humanize: false,
            ..ClickOptions::new("#cyc-a")
        })
        .await
        .unwrap()
        .clicked
    );

    // 2. Disabled checkbox, label-for-disabled-checkbox, and disabled submit button skip activation.
    for sel in ["#dis-chk", "#dis-lbl", "#dis-sub"] {
        page.click(&ClickOptions {
            humanize: false,
            ..ClickOptions::new(sel)
        })
        .await
        .unwrap();
    }
    assert_eq!(
        page.evaluate("String(document.getElementById('dis-chk').checked)")
            .unwrap(),
        "false"
    );
    assert_eq!(page.evaluate("String(window.__disSubmits)").unwrap(), "0");

    // 3. MAX_TYPE_TEXT_LEN enforced; large 20 KB payload types quickly in linear chunks.
    let too_big = "x".repeat(MAX_TYPE_TEXT_LEN + 1);
    assert!(matches!(
        page.type_text(&TypeOptions {
            humanize: false,
            ..TypeOptions::new("#big", too_big)
        })
        .await,
        Err(InteractError::InvalidOptions(_))
    ));

    let bulk = "a".repeat(20_000);
    let bulk_res = page
        .type_text(&TypeOptions {
            humanize: false,
            ..TypeOptions::new("#big", bulk)
        })
        .await
        .unwrap();
    assert_eq!(bulk_res.typed_chars, 20_000);
    assert_eq!(bulk_res.value_length, 20_000);
    assert_eq!(
        page.evaluate("String(document.getElementById('big').value.length)")
            .unwrap(),
        "20000"
    );

    // 4. Cumulative keystroke pacing never exceeds MAX_TYPE_PACING_MS (1500ms) on 500 chars.
    let long_line = "b".repeat(500);
    let planned_ms: u64 = page
        .event_loop()
        .runtime_mut()
        .with_scope(|scope| actions::plan_keystrokes(scope, &long_line, Some(40.0), true))
        .into_iter()
        .map(|(_, pre, hold)| pre + hold)
        .sum();
    assert!(
        planned_ms <= 1_505,
        "cumulative pacing {planned_ms}ms exceeded MAX_TYPE_PACING_MS"
    );

    // 5. Runaway `while (true) {}` listener is broken cleanly without poisoning the live page.
    let hang_err = page
        .click(&ClickOptions {
            humanize: false,
            timeout_ms: Some(150),
            ..ClickOptions::new("#hang")
        })
        .await;
    assert!(
        matches!(hang_err, Err(InteractError::WaitTimeout(_))),
        "expected WaitTimeout, got {hang_err:?}"
    );
    assert_eq!(page.evaluate("String(1 + 1)").unwrap(), "2");

    // 6. HostError::ElementNotFound does not duplicate the "element not found:" prefix.
    let host_err = crate::host::HostError::from(InteractError::ElementNotFound(
        "element not found for selector '#x'".to_string(),
    ));
    assert_eq!(host_err.to_string(), "element not found for selector '#x'");
}

#[tokio::test]
async fn wait_for_strict_network_idle_rejects_partial_quiet_window() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                if req.starts_with("GET /slow ") {
                    tokio::time::sleep(Duration::from_millis(240)).await;
                    let body = "ok";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let body = "<!doctype html><html><body><p>hi</p></body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
                let _ = sock.shutdown().await;
            });
        }
    });

    let url = format!("http://{addr}/");
    let mut page = Page::navigate(&url, crate::stealth::presets::chrome_160_macos(), 1)
        .await
        .unwrap();

    // Kick off a 240ms fetch, then require 400ms continuous quiet within 420ms budget:
    // the fetch ends at ~240ms (so network is idle at expiry!), yet only ~180ms of quiet
    // time has elapsed — strict wait_for MUST return WaitTimeout, never a false positive!
    page.evaluate("window.__p = fetch('/slow').then(r => r.text()); 'started'")
        .unwrap();
    let res = page
        .wait_for(&WaitForOptions {
            network_idle_ms: Some(400),
            timeout_ms: Some(420),
            ..Default::default()
        })
        .await;
    assert!(
        matches!(res, Err(InteractError::WaitTimeout(_))),
        "expected WaitTimeout for partial quiet window, got {res:?}"
    );

    // Follow-up wait_for on the preserved live page succeeds once network stays quiet.
    let ok = page
        .wait_for(&WaitForOptions {
            network_idle_ms: Some(80),
            timeout_ms: Some(1_000),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(ok.matched);
    let _ = server.await;
}

#[tokio::test]
async fn explicit_scroll_quiesces_ambient_humanize_timers() {
    let html = r#"<!doctype html><html><body style="height:3000px"><p>tall</p></body></html>"#;
    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();
    page.install_humanize();

    let first = page
        .scroll(&ScrollOptions {
            delta_y: 400.0,
            humanize: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!((first.scroll_y - 400.0).abs() < 1.0, "got {first:?}");

    // Pump past the ambient scroll_tick_cb firing window (~200-550ms) and confirm
    // zero background drift occurs once explicit interactions have taken over.
    tokio::time::sleep(Duration::from_millis(650)).await;
    let _ = page
        .event_loop()
        .run_until_idle(Duration::from_millis(80))
        .await;
    let after_wait: f64 = page
        .evaluate("String(window.scrollY)")
        .unwrap()
        .parse()
        .unwrap();
    assert!(
        (after_wait - 400.0).abs() < 1.0,
        "ambient humanize timer drifted scrollY to {after_wait}"
    );

    let second = page
        .scroll(&ScrollOptions {
            delta_y: 200.0,
            humanize: false,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!((second.scroll_y - 600.0).abs() < 1.0, "got {second:?}");
}
