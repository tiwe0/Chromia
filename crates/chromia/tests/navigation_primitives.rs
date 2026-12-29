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
