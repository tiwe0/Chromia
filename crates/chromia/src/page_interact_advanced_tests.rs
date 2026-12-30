use super::*;
use crate::page_interact::TypeOptions;

#[tokio::test]
async fn hover_fires_trusted_events_updates_css_hover_and_leaves_previous() {
    let html = r#"<!doctype html>
<html><head><style>
  .dropdown .menu { display: none; }
  .dropdown:hover .menu { display: block; }
</style></head><body>
  <div id="dd" class="dropdown">
    <button id="trigger" type="button">Menu</button>
    <div id="menu" class="menu">Item 1</div>
  </div>
  <div id="other">Other</div>
  <script>
    window.__log = [];
    for (const id of ['dd', 'trigger', 'other']) {
      const el = document.getElementById(id);
      for (const ev of ['pointerover','mouseover','pointerenter','mouseenter','pointermove','mousemove','pointerout','mouseout','pointerleave','mouseleave']) {
        el.addEventListener(ev, e => {
          if (e.target === el || ev.includes('enter') || ev.includes('leave')) {
            window.__log.push(id + ':' + e.type + ':' + e.isTrusted);
          }
        });
      }
    }
  </script>
</body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();
    page.install_humanize();

    // Before hover: CSS `:hover` does not match, menu is display:none.
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('menu')).display")
            .unwrap(),
        "none"
    );
    assert_eq!(
        page.evaluate("String(document.querySelector('.dropdown:hover') !== null)")
            .unwrap(),
        "false"
    );

    // Hover child trigger -> both trigger and ancestor .dropdown match `:hover`!
    let res = page.hover(&HoverOptions::new("#trigger")).await.unwrap();
    assert!(res.hovered);
    assert_eq!(res.tag_name, "BUTTON");
    assert!(res.trajectory_points > 1);
    assert_eq!(
        page.evaluate("String(document.querySelector('.dropdown:hover') !== null)")
            .unwrap(),
        "true"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('menu')).display")
            .unwrap(),
        "block"
    );

    // Hover #other -> leaves #trigger and #dd, enters #other, menu hides again.
    page.hover(&HoverOptions {
        humanize: false,
        ..HoverOptions::new("#other")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("String(document.querySelector('.dropdown:hover') !== null)")
            .unwrap(),
        "false"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('menu')).display")
            .unwrap(),
        "none"
    );
    let log = page.evaluate("window.__log.join(',')").unwrap();
    assert!(log.contains("trigger:pointerover:true"), "log={log}");
    assert!(log.contains("trigger:mouseenter:true"), "log={log}");
    assert!(log.contains("dd:mouseenter:true"), "log={log}");
    assert!(log.contains("trigger:pointerout:true"), "log={log}");
    assert!(log.contains("trigger:mouseleave:true"), "log={log}");
    assert!(log.contains("dd:mouseleave:true"), "log={log}");
    assert!(log.contains("other:pointerover:true"), "log={log}");
    assert!(log.contains("other:mousemove:true"), "log={log}");
}

#[tokio::test]
async fn press_handles_chords_modifiers_editing_tab_cycling_and_submit() {
    let html = r#"<!doctype html>
<html><body>
  <form id="f">
    <input id="first" type="text" value="hello" />
    <input id="second" type="text" value="world" />
    <button id="go" type="submit">Go</button>
  </form>
  <script>
    window.__keys = [];
    window.__submitted = 0;
    document.getElementById('f').addEventListener('submit', e => {
      e.preventDefault();
      window.__submitted += 1;
    });
    document.addEventListener('keydown', e => {
      window.__keys.push({
        key: e.key, code: e.code, ctrl: e.ctrlKey, shift: e.shiftKey,
        alt: e.altKey, meta: e.metaKey, repeat: e.repeat, trusted: e.isTrusted
      });
    });
  </script>
</body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();

    // 1. Backspace x2 on #first ("hello" -> "hel"), verify repeat flag.
    let bs = page
        .press(&PressOptions {
            selector: Some("#first".into()),
            repeat: 2,
            humanize: false,
            ..PressOptions::new("Backspace")
        })
        .await
        .unwrap();
    assert_eq!(bs.key, "Backspace");
    assert_eq!(bs.code, "Backspace");
    assert_eq!(bs.repeat, 2);
    assert_eq!(bs.target_tag, "INPUT");
    assert_eq!(
        page.evaluate("document.getElementById('first').value")
            .unwrap(),
        "hel"
    );

    // 2. Control+A then Backspace clears #first cleanly.
    let sel_all = page
        .press(&PressOptions {
            selector: Some("#first".into()),
            humanize: false,
            ..PressOptions::new("Control+A")
        })
        .await
        .unwrap();
    assert_eq!(sel_all.modifiers, vec![KeyModifier::Control]);
    assert_eq!(sel_all.code, "KeyA");
    page.press(&PressOptions {
        humanize: false,
        ..PressOptions::new("Backspace")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("document.getElementById('first').value")
            .unwrap(),
        ""
    );

    // 3. Tab cycles focus #first -> #second, Shift+Tab cycles back -> #first.
    page.press(&PressOptions {
        humanize: false,
        ..PressOptions::new("Tab")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("document.activeElement.id").unwrap(),
        "second"
    );
    page.press(&PressOptions {
        humanize: false,
        ..PressOptions::new("Shift+Tab")
    })
    .await
    .unwrap();
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "first");

    // 4. Enter on input submits enclosing form.
    let ent = page
        .press(&PressOptions {
            humanize: false,
            ..PressOptions::new("Enter")
        })
        .await
        .unwrap();
    assert!(ent.submitted);
    assert_eq!(page.evaluate("String(window.__submitted)").unwrap(), "1");

    // 5. Multi-modifier chord + invalid repeat/key validation.
    let chord = page
        .press(&PressOptions {
            humanize: false,
            ..PressOptions::new("Control+Shift+K")
        })
        .await
        .unwrap();
    assert_eq!(chord.key, "K");
    assert_eq!(chord.code, "KeyK");
    assert_eq!(
        chord.modifiers,
        vec![KeyModifier::Control, KeyModifier::Shift]
    );
    assert_eq!(
        page.evaluate("String(window.__keys.every(k => k.trusted === true))")
            .unwrap(),
        "true"
    );
    assert!(matches!(
        page.press(&PressOptions {
            repeat: 0,
            ..PressOptions::new("Escape")
        })
        .await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.press(&PressOptions::new("BogusMod+A")).await,
        Err(InteractError::InvalidOptions(_))
    ));

    // 6. type_text followed by Backspace trims the trailing char cleanly.
    page.type_text(&TypeOptions {
        clear: true,
        humanize: false,
        ..TypeOptions::new("#first", "abc")
    })
    .await
    .unwrap();
    page.press(&PressOptions {
        humanize: false,
        ..PressOptions::new("Backspace")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("document.getElementById('first').value")
            .unwrap(),
        "ab"
    );
}

#[tokio::test]
async fn select_option_supports_single_multiple_disabled_guards_and_trusted_events() {
    let html = r#"<!doctype html>
<html><body>
  <select id="country">
    <option value="us">United States</option>
    <option value="de">Germany</option>
    <option value="jp" disabled>Japan</option>
    <optgroup label="Blocked" disabled>
      <option value="xx">Disabled Group</option>
    </optgroup>
  </select>
  <select id="tags" multiple>
    <option value="a">Alpha</option>
    <option value="b">Beta</option>
    <option value="c">Gamma</option>
  </select>
  <select id="locked" disabled><option value="1">One</option></select>
  <div id="not-a-select">nope</div>
  <script>
    window.__ev = [];
    for (const id of ['country', 'tags']) {
      const s = document.getElementById(id);
      s.addEventListener('input', e => window.__ev.push(id + ':input:' + e.isTrusted));
      s.addEventListener('change', e => window.__ev.push(id + ':change:' + e.isTrusted));
    }
  </script>
</body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();

    // 1. Single select by label.
    let single = page
        .select_option(&SelectOptionOptions::by_label("#country", "Germany"))
        .await
        .unwrap();
    assert_eq!(single.selected_values, vec!["de"]);
    assert_eq!(single.selected_labels, vec!["Germany"]);
    assert_eq!(single.selected_indices, vec![1]);
    assert_eq!(
        page.evaluate("document.getElementById('country').value")
            .unwrap(),
        "de"
    );

    // 2. Multiple select by values + index combined.
    let multi = page
        .select_option(&SelectOptionOptions {
            selector: "#tags".into(),
            values: vec!["a".into()],
            labels: vec![],
            indices: vec![2],
            timeout_ms: None,
        })
        .await
        .unwrap();
    assert_eq!(multi.selected_values, vec!["a", "c"]);
    assert_eq!(multi.selected_labels, vec!["Alpha", "Gamma"]);
    assert_eq!(multi.selected_indices, vec![0, 2]);
    assert_eq!(
        page.evaluate("Array.from(document.getElementById('tags').selectedOptions).map(o => o.value).join(',')")
            .unwrap(),
        "a,c"
    );

    // 3. Trusted input + change events fired on both selects.
    assert_eq!(
        page.evaluate("window.__ev.join(',')").unwrap(),
        "country:input:true,country:change:true,tags:input:true,tags:change:true"
    );

    // 4. Guards: disabled option, disabled optgroup option, disabled select, non-select, empty criteria.
    assert!(matches!(
        page.select_option(&SelectOptionOptions::by_value("#country", "jp"))
            .await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.select_option(&SelectOptionOptions::by_value("#country", "xx"))
            .await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.select_option(&SelectOptionOptions::by_value("#locked", "1"))
            .await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.select_option(&SelectOptionOptions::by_value("#not-a-select", "x"))
            .await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.select_option(&SelectOptionOptions {
            selector: "#country".into(),
            values: vec![],
            labels: vec![],
            indices: vec![],
            timeout_ms: None,
        })
        .await,
        Err(InteractError::InvalidOptions(_))
    ));
    assert!(matches!(
        page.select_option(&SelectOptionOptions::by_value("#country", "missing"))
            .await,
        Err(InteractError::ElementNotFound(_))
    ));

    // 5. Zero-footprint check: no leaked chromia/humanize globals or symbols.
    assert_eq!(
        page.evaluate(
            "Reflect.ownKeys(globalThis).filter(k => typeof k === 'symbol' || /chromia|__bo_|humanize/i.test(String(k))).length"
        )
        .unwrap(),
        "0"
    );
}

#[tokio::test]
async fn engine_handle_advanced_interact_round_trip() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let body = concat!(
                "<!doctype html><html><head><style>",
                ".box .tip{display:none}.box:hover .tip{display:block}",
                "</style></head><body>",
                "<div class='box'><span id='h'>H</span><span id='tip' class='tip'>Tip</span></div>",
                "<input id='q' value='xy' />",
                "<select id='s'><option value='1'>One</option><option value='2'>Two</option></select>",
                "</body></html>"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });

    let url = format!("http://{addr}/");
    let handle = tokio::task::spawn_blocking(move || {
        let eng = crate::host::EngineHandle::spawn();
        let snap = eng
            .navigate(&url, crate::stealth::presets::chrome_160_linux(), 1)
            .unwrap();
        assert!(!snap.is_challenge);
        let h = eng
            .hover(HoverOptions {
                humanize: false,
                ..HoverOptions::new("#h")
            })
            .unwrap();
        assert!(h.hovered);
        assert_eq!(
            eng.evaluate("getComputedStyle(document.getElementById('tip')).display")
                .unwrap(),
            "block"
        );
        let p = eng
            .press(PressOptions {
                selector: Some("#q".into()),
                humanize: false,
                ..PressOptions::new("Backspace")
            })
            .unwrap();
        assert_eq!(p.key, "Backspace");
        assert_eq!(
            eng.evaluate("document.getElementById('q').value").unwrap(),
            "x"
        );
        let s = eng
            .select_option(SelectOptionOptions::by_value("#s", "2"))
            .unwrap();
        assert_eq!(s.selected_values, vec!["2"]);
    });
    handle.await.unwrap();
    let _ = server.await;
}

#[tokio::test]
async fn wave1_round1_regressions_detached_hover_readonly_press_and_tab_repeat() {
    let html = r#"<!doctype html>
<html><head><style>
  .dd .menu { display: none; }
  .dd:hover .menu { display: block; }
</style></head><body>
  <div id="dd" class="dd">
    <button id="trig" type="button">Hover me</button>
    <div id="menu" class="menu">Popup</div>
  </div>
  <div id="other">Other</div>
  <input id="ro-in" type="text" value="immutable" readonly />
  <textarea id="ro-ta" readonly>fixed</textarea>
  <input id="t1" type="text" />
  <input id="t2" type="text" />
  <input id="t3" type="text" />
  <script>
    window.__detachedEvents = 0;
    window.__roInputs = 0;
    const trig = document.getElementById('trig');
    for (const ev of ['pointerout','mouseout','pointerleave','mouseleave']) {
      trig.addEventListener(ev, () => {
        if (!trig.isConnected) window.__detachedEvents += 1;
      });
    }
    for (const id of ['ro-in', 'ro-ta']) {
      const el = document.getElementById(id);
      el.addEventListener('beforeinput', () => { window.__roInputs += 1; });
      el.addEventListener('input', () => { window.__roInputs += 1; });
    }
  </script>
</body></html>"#;

    let mut page = Page::from_html_with_url(html, "https://example.test/", None)
        .await
        .unwrap();

    // 1. Removing a hovered element immediately clears ancestor `:hover` AND never
    //    fires leave/out events on the detached node when hovering another element.
    page.hover(&HoverOptions {
        humanize: false,
        ..HoverOptions::new("#trig")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('menu')).display")
            .unwrap(),
        "block"
    );
    page.evaluate("document.getElementById('trig').remove()")
        .unwrap();
    assert_eq!(
        page.evaluate("String(document.querySelector('.dd:hover') !== null)")
            .unwrap(),
        "false"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('menu')).display")
            .unwrap(),
        "none"
    );
    page.hover(&HoverOptions {
        humanize: false,
        ..HoverOptions::new("#other")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("String(window.__detachedEvents)").unwrap(),
        "0"
    );

    // 2. Readonly <input> and <textarea> reject mutating keys while allowing Control+A / Home.
    for key in ["Backspace", "Delete", "x"] {
        page.press(&PressOptions {
            selector: Some("#ro-in".into()),
            humanize: false,
            ..PressOptions::new(key)
        })
        .await
        .unwrap();
    }
    page.press(&PressOptions {
        selector: Some("#ro-ta".into()),
        humanize: false,
        ..PressOptions::new("Enter")
    })
    .await
    .unwrap();
    page.press(&PressOptions {
        selector: Some("#ro-in".into()),
        humanize: false,
        ..PressOptions::new("Control+A")
    })
    .await
    .unwrap();
    assert_eq!(
        page.evaluate("document.getElementById('ro-in').value")
            .unwrap(),
        "immutable"
    );
    assert_eq!(
        page.evaluate("document.getElementById('ro-ta').value")
            .unwrap(),
        "fixed"
    );
    assert_eq!(page.evaluate("String(window.__roInputs)").unwrap(), "0");
    assert_eq!(
        page.evaluate("String(document.getElementById('ro-in').selectionEnd)")
            .unwrap(),
        "9"
    );

    // 3. Tab with selector + repeat: 2 advances #t1 -> #t2 -> #t3 (not stuck on #t2!).
    page.press(&PressOptions {
        selector: Some("#t1".into()),
        repeat: 2,
        humanize: false,
        ..PressOptions::new("Tab")
    })
    .await
    .unwrap();
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "t3");

    // Shift+Tab with selector + repeat: 2 moves #t3 -> #t2 -> #t1.
    page.press(&PressOptions {
        selector: Some("#t3".into()),
        repeat: 2,
        humanize: false,
        ..PressOptions::new("Shift+Tab")
    })
    .await
    .unwrap();
    assert_eq!(page.evaluate("document.activeElement.id").unwrap(), "t1");
}
