//! Tests for the generic navigation primitives introduced by the
//! zero-per-engine refactor.
//!
//! Each primitive (`location.reload()`, `location.href = ...`,
//! `location.replace()`, `<meta http-equiv="refresh">`) must set
//! `globalThis.__pendingNavigation` to a `{url, kind}` object. The
//! driver loop in `Page::navigate` watches this flag to re-navigate.

use chromia::Page;
use std::time::Duration;

fn read_pending_navigation(page: &mut Page) -> (String, String) {
    assert_eq!(
        page.evaluate("String('__pendingNavigation' in globalThis)")
            .unwrap_or_default(),
        "false",
        "__pendingNavigation must live in Rust OpState, never on globalThis"
    );
    match page.event_loop().runtime_mut().take_pending_navigation() {
        Some(nav) => (nav.url, nav.kind),
        None => (String::new(), String::new()),
    }
}

#[tokio::test]
async fn location_reload_sets_pending_navigation() {
    let mut page = Page::from_html_with_url(
        "<html><body><script>\
            location.reload();\
         </script></body></html>",
        "https://example.com/path",
        Some(chromia::stealth::presets::chrome_148_ru()),
    )
    .await
    .expect("build page");

    let (url, kind) = read_pending_navigation(&mut page);
    assert_eq!(kind, "reload", "expected kind=reload, got {kind:?}");
    assert_eq!(
        url, "https://example.com/path",
        "expected reload url to be the current href"
    );
}

#[tokio::test]
async fn location_href_assignment_sets_pending_navigation() {
    let mut page = Page::from_html_with_url(
        "<html><body><script>\
            location.href = 'https://example.com/other';\
         </script></body></html>",
        "https://example.com/",
        Some(chromia::stealth::presets::chrome_148_ru()),
    )
    .await
    .expect("build page");

    let (url, kind) = read_pending_navigation(&mut page);
    assert_eq!(kind, "assign", "expected kind=assign, got {kind:?}");
    assert_eq!(url, "https://example.com/other");
}

#[tokio::test]
async fn location_replace_sets_pending_navigation() {
    let mut page = Page::from_html_with_url(
        "<html><body><script>\
            location.replace('https://example.com/replaced');\
         </script></body></html>",
        "https://example.com/",
        Some(chromia::stealth::presets::chrome_148_ru()),
    )
    .await
    .expect("build page");

    let (url, kind) = read_pending_navigation(&mut page);
    assert_eq!(kind, "replace", "expected kind=replace, got {kind:?}");
    assert_eq!(url, "https://example.com/replaced");
}

#[tokio::test]
async fn location_assign_sets_pending_navigation() {
    let mut page = Page::from_html_with_url(
        "<html><body><script>\
            location.assign('https://example.com/assigned');\
         </script></body></html>",
        "https://example.com/",
        Some(chromia::stealth::presets::chrome_148_ru()),
    )
    .await
    .expect("build page");

    let (url, kind) = read_pending_navigation(&mut page);
    assert_eq!(kind, "assign");
    assert_eq!(url, "https://example.com/assigned");
}

#[tokio::test]
async fn meta_refresh_sets_pending_navigation() {
    // `from_html_with_url` runs scripts but does NOT process the
    // meta-refresh scanner (that lives in `build_page_with_scripts`).
    // So we install the same scanner inline via a <script> tag in the
    // fixture. The point of this test is to exercise the
    // __pendingNavigation signal for a meta-refresh target, which is
    // equivalent to the scanner's own behavior.
    let html = r#"
        <html>
        <head>
            <meta http-equiv="refresh" content="0;url=https://target.example/">
        </head>
        <body>
        <script>
            (function() {
                const metas = document.getElementsByTagName('meta');
                for (let i = 0; i < metas.length; i++) {
                    const m = metas[i];
                    const equiv = String(m.getAttribute('http-equiv') || '').toLowerCase();
                    if (equiv !== 'refresh') continue;
                    const content = String(m.getAttribute('content') || '');
                    const match = content.match(/^\s*(\d+)(?:\s*[;,]\s*url\s*=\s*(.+))?$/i);
                    if (!match) continue;
                    const delay = parseInt(match[1], 10) || 0;
                    const target = ((match[2] || '').trim()).replace(/^['"]|['"]$/g, '') || location.href;
                    setTimeout(() => {
                        location.assign(target);
                    }, delay * 1000);
                    break;
                }
            })();
        </script>
        </body></html>
    "#;
    let mut page = Page::from_html_with_url(
        html,
        "https://source.example/",
        Some(chromia::stealth::presets::chrome_148_ru()),
    )
    .await
    .expect("build page");

    // The scanner uses setTimeout(…, 0) — drain the event loop so it fires.
    page.evaluate_async("1", Duration::from_secs(1))
        .await
        .expect("drain");

    let (url, kind) = read_pending_navigation(&mut page);
    assert_eq!(kind, "assign", "expected kind=assign for meta-refresh");
    assert_eq!(url, "https://target.example/");
}

/// A page at `https://example.com/a/b?c=1`.
async fn page_with(body: &str) -> Page {
    Page::from_html_with_url(
        &format!("<html><body>{body}</body></html>"),
        "https://example.com/a/b?c=1",
        Some(chromia::stealth::presets::chrome_148_ru()),
    )
    .await
    .expect("build page")
}

#[tokio::test]
async fn the_address_follows_the_scripts() {
    let mut page = page_with("").await;
    assert_eq!(page.url(), "https://example.com/a/b?c=1");
    for (script, address) in [
        ("location.hash = '#/x'", "https://example.com/a/b?c=1#/x"),
        ("history.pushState(0, '', '/d/')", "https://example.com/d/"),
        (
            "history.replaceState(0, '', 'e')",
            "https://example.com/d/e",
        ),
        ("location.href = '/f'", "https://example.com/d/e"),
    ] {
        page.evaluate(script).unwrap();
        assert_eq!(page.url(), address, "{script}");
    }
    let (url, _) = read_pending_navigation(&mut page);
    assert_eq!(url, "https://example.com/f");
}

#[tokio::test]
async fn an_address_is_relative_to_the_one_that_was_pushed() {
    let mut page = page_with("").await;
    let found = page.evaluate(
        "history.pushState(0, '', '/d/');
         const link = document.createElement('a');
         link.href = 'x';
         [document.URL, document.baseURI, link.href, new Request('x').url].join(' ')",
    );
    assert_eq!(
        found.unwrap(),
        "https://example.com/d/ https://example.com/d/ https://example.com/d/x \
         https://example.com/d/x"
    );
}

#[tokio::test]
async fn a_window_that_opens_in_itself_goes_there() {
    for target in ["_self", "_TOP", "_parent"] {
        let mut page = page_with("").await;
        let script = format!("window.open('next', '{target}') === window");
        assert_eq!(page.evaluate(&script).unwrap(), "true");
        let (url, _) = read_pending_navigation(&mut page);
        assert_eq!(url, "https://example.com/a/next", "{target}");
    }
}

#[tokio::test]
async fn a_history_has_fifty_entries() {
    let mut page = page_with("").await;
    let found = page
        .evaluate_with_options(
            "for (let i = 0; i < 70; i++) history.pushState(i, '', '#' + i);
             const states = [history.length, history.state];
             new Promise((done) => {
                 addEventListener('popstate', (event) => done([...states, event.state].join(' ')));
                 history.go(-49);
             })",
            true,
            Duration::from_secs(5),
        )
        .await;
    assert_eq!(found.unwrap(), "50 69 20");
}

/// Advertisements in frames would take the page away.
#[tokio::test]
async fn a_frame_does_not_take_the_page_along() {
    let mut page = page_with(
        "<iframe srcdoc=\"<script>location.href = 'https://ads.example/'</script>\"></iframe>",
    )
    .await;
    page.evaluate("document.querySelector('iframe').contentWindow.location.reload()")
        .unwrap();
    let pending = read_pending_navigation(&mut page);
    assert_eq!(pending, (String::new(), String::new()));
    assert!(!page.event_loop().runtime().nav_pending());
}
