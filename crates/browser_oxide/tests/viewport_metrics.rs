//! Regression tests for viewport metrics and CSSOM View layout sizing.
//!
//! Covers:
//! - `window.innerWidth`/`innerHeight`, `visualViewport.width`/`height`, and
//!   `document.documentElement.clientWidth`/`clientHeight` parity across profiles
//! - BrowserLeaks' `#viewport` probe (`position: absolute; width: 100%; height: 100%;
//!   left: 0; top: 0;`) from a stylesheet, which previously collapsed to `1908x6`
//! - CSS `100vw`/`100vh` and `position: fixed; inset: 0` viewport sizing
//! - Non-root elements' `clientWidth`/`clientHeight` vs `offsetWidth`/`offsetHeight`
//!   (border exclusion, positioned ancestor containing blocks, detached `<html>`)

use browser_oxide::stealth::presets;
use browser_oxide::Page;

#[tokio::test]
async fn viewport_metrics_consistent_across_profiles() {
    let cases = [
        ("win", presets::chrome_148_windows()),
        ("macos", presets::chrome_148_macos()),
        ("firefox_mac", presets::firefox_135_macos()),
        ("android", presets::pixel_9_pro_chrome_148()),
        ("ios", presets::iphone_15_pro_safari_18()),
    ];

    for (label, profile) in cases {
        let expected_w = profile.inner_width;
        let expected_h = profile.inner_height;

        // Mirrors BrowserLeaks' exact `#viewport` probe plus `100vw`/`100vh`
        // and `position: fixed; inset: 0` probes.
        let html = r#"<!DOCTYPE html>
<html>
<head>
    <style>
        #viewport { width: 100%; height: 100%; position: absolute; left: 0; top: 0; }
        #fixed-vp { position: fixed; inset: 0; }
        #units-vp { width: 100vw; height: 100vh; }
    </style>
</head>
<body>
    <div id="viewport"></div>
    <div id="fixed-vp"></div>
    <div id="units-vp"></div>
</body>
</html>"#;

        let mut page = Page::with_profile(html, "https://example.test/", profile)
            .await
            .unwrap();

        let raw = page
            .evaluate(
                r#"(() => {
                    const vp = document.getElementById('viewport');
                    const fx = document.getElementById('fixed-vp');
                    const un = document.getElementById('units-vp');
                    const rect = vp.getBoundingClientRect();
                    return JSON.stringify({
                        innerW: window.innerWidth,
                        innerH: window.innerHeight,
                        vvW: window.visualViewport.width,
                        vvH: window.visualViewport.height,
                        docElW: document.documentElement.clientWidth,
                        docElH: document.documentElement.clientHeight,
                        vpClientW: vp.clientWidth,
                        vpClientH: vp.clientHeight,
                        vpRectW: rect.width,
                        vpRectH: rect.height,
                        vpRectX: rect.x,
                        vpRectY: rect.y,
                        fxClientW: fx.clientWidth,
                        fxClientH: fx.clientHeight,
                        unClientW: un.clientWidth,
                        unClientH: un.clientHeight,
                    });
                })()"#,
            )
            .unwrap();

        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["innerW"], expected_w, "{label}: innerWidth");
        assert_eq!(v["innerH"], expected_h, "{label}: innerHeight");
        assert_eq!(v["vvW"], expected_w, "{label}: visualViewport.width");
        assert_eq!(v["vvH"], expected_h, "{label}: visualViewport.height");
        assert_eq!(
            v["docElW"], expected_w,
            "{label}: documentElement.clientWidth"
        );
        assert_eq!(
            v["docElH"], expected_h,
            "{label}: documentElement.clientHeight"
        );
        assert_eq!(v["vpClientW"], expected_w, "{label}: #viewport.clientWidth");
        assert_eq!(
            v["vpClientH"], expected_h,
            "{label}: #viewport.clientHeight"
        );
        assert_eq!(v["vpRectW"], expected_w as f64, "{label}: #viewport rect.w");
        assert_eq!(v["vpRectH"], expected_h as f64, "{label}: #viewport rect.h");
        assert_eq!(v["vpRectX"], 0.0, "{label}: #viewport rect.x");
        assert_eq!(v["vpRectY"], 0.0, "{label}: #viewport rect.y");
        assert_eq!(v["fxClientW"], expected_w, "{label}: #fixed-vp.clientWidth");
        assert_eq!(
            v["fxClientH"], expected_h,
            "{label}: #fixed-vp.clientHeight"
        );
        assert_eq!(v["unClientW"], expected_w, "{label}: #units-vp.clientWidth");
        assert_eq!(
            v["unClientH"], expected_h,
            "{label}: #units-vp.clientHeight"
        );
    }
}

#[tokio::test]
async fn non_root_element_client_vs_offset_and_positioned_ancestor() {
    let profile = presets::chrome_148_windows();
    let html = r#"<!DOCTYPE html>
<html>
<head>
    <style>
        #plain { width: 200px; height: 100px; }
        #bordered { width: 200px; height: 100px; border: 5px solid #000; }
        #border-box { width: 200px; height: 100px; box-sizing: border-box; border: 5px solid #000; }
        #rel-parent { position: relative; width: 320px; height: 140px; }
        #abs-child { position: absolute; width: 100%; height: 100%; left: 0; top: 0; }
        #tall { height: 2400px; }
    </style>
</head>
<body>
    <div id="plain"></div>
    <div id="bordered"></div>
    <div id="border-box"></div>
    <div id="rel-parent"><div id="abs-child"></div></div>
    <div id="tall"></div>
</body>
</html>"#;

    let mut page = Page::with_profile(html, "https://example.test/", profile.clone())
        .await
        .unwrap();

    let raw = page
        .evaluate(
            r#"(() => {
                const plain = document.getElementById('plain');
                const bordered = document.getElementById('bordered');
                const borderBox = document.getElementById('border-box');
                const absChild = document.getElementById('abs-child');
                const detachedHtml = document.createElement('html');
                return JSON.stringify({
                    plainClientW: plain.clientWidth,
                    plainClientH: plain.clientHeight,
                    plainOffsetW: plain.offsetWidth,
                    plainOffsetH: plain.offsetHeight,
                    borderedClientW: bordered.clientWidth,
                    borderedClientH: bordered.clientHeight,
                    borderedOffsetW: bordered.offsetWidth,
                    borderedOffsetH: bordered.offsetHeight,
                    borderBoxClientW: borderBox.clientWidth,
                    borderBoxClientH: borderBox.clientHeight,
                    borderBoxOffsetW: borderBox.offsetWidth,
                    borderBoxOffsetH: borderBox.offsetHeight,
                    absChildClientW: absChild.clientWidth,
                    absChildClientH: absChild.clientHeight,
                    docElClientH: document.documentElement.clientHeight,
                    docElScrollH: document.documentElement.scrollHeight,
                    detachedHtmlW: detachedHtml.clientWidth,
                    detachedHtmlH: detachedHtml.clientHeight,
                });
            })()"#,
        )
        .unwrap();

    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();

    // Unstyled borders default to 0px (no phantom 6px border inflation).
    assert_eq!(v["plainClientW"], 200);
    assert_eq!(v["plainClientH"], 100);
    assert_eq!(v["plainOffsetW"], 200);
    assert_eq!(v["plainOffsetH"], 100);

    // Explicit border adds to offsetWidth/Height (content-box) but NOT clientWidth/Height.
    assert_eq!(v["borderedClientW"], 200);
    assert_eq!(v["borderedClientH"], 100);
    assert_eq!(v["borderedOffsetW"], 210);
    assert_eq!(v["borderedOffsetH"], 110);

    // border-box keeps offsetWidth/Height at 200x100 and subtracts border for clientWidth/Height.
    assert_eq!(v["borderBoxOffsetW"], 200);
    assert_eq!(v["borderBoxOffsetH"], 100);
    assert_eq!(v["borderBoxClientW"], 190);
    assert_eq!(v["borderBoxClientH"], 90);

    // Positioned ancestor establishes the containing block for absolute children.
    assert_eq!(v["absChildClientW"], 320);
    assert_eq!(v["absChildClientH"], 140);

    // Tall document content grows scrollHeight beyond the viewport while
    // documentElement.clientHeight stays viewport-clipped.
    assert_eq!(v["docElClientH"], profile.inner_height);
    assert!(
        v["docElScrollH"].as_i64().unwrap() >= 2400,
        "scrollHeight should reflect full tall content, got {}",
        v["docElScrollH"]
    );

    // Detached <html> element is not the document root and must return 0x0.
    assert_eq!(v["detachedHtmlW"], 0);
    assert_eq!(v["detachedHtmlH"], 0);
}

#[tokio::test]
async fn external_stylesheet_viewport_and_warm_reload_preserve_profile_viewport() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let css = "body{min-width:640px;background:#eaeaec url('data:image/png;base64,iVBORw0KGgo=');}\
               @media (max-width:640px){body{min-width:0}}\
               #rtc-iframe{display:none}\
               #viewport{width:100%;height:100%;position:absolute;left:0;top:0}\
               #viewport::after{width:10px;height:10px}\
               .tb,#f-ext{border-top:1px #fff solid !important}";
    let html = "<!DOCTYPE html><html><head>\
                <link type=\"text/css\" rel=\"stylesheet\" media=\"all\" href=\"/css/style.css?v=1\">\
                </head><body><div id=\"viewport\"></div></body></html>";

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let (ct, body) = if req.contains("GET /css/style.css") {
                    ("text/css; charset=utf-8", css)
                } else {
                    ("text/html; charset=utf-8", html)
                };
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let profile = presets::firefox_135_macos();
    let expected_w = profile.inner_width;
    let expected_h = profile.inner_height;
    let client = browser_oxide::net::HttpClient::new_isolated(&profile, None).unwrap();
    let url = format!("http://{addr}/");
    let mut page = Page::navigate_with_client(&url, profile, client, 1)
        .await
        .unwrap();

    let got = page
        .evaluate("`${document.getElementById('viewport').clientWidth}x${document.getElementById('viewport').clientHeight}`")
        .unwrap();
    assert_eq!(got, format!("{expected_w}x{expected_h}"));

    // Warm reload via `reload_html` replaces DomState; StealthState must still
    // keep the layout viewport synced to the profile (not revert to 1920x1080).
    page.reload_html(
        "<!DOCTYPE html><html><head><style>#v{position:fixed;inset:0}</style></head><body><div id=\"v\"></div></body></html>",
        &url,
    );
    let after_reload = page
        .evaluate("`${document.getElementById('v').clientWidth}x${document.getElementById('v').clientHeight}`")
        .unwrap();
    assert_eq!(after_reload, format!("{expected_w}x{expected_h}"));

    // Opaque URL schemes (data:, blob:, javascript:, about:, mailto:, tel:,
    // view-source:) must NOT be joined onto a base URL.
    let opaque = page
        .evaluate(
            r#"(() => {
                const u = new URL('  DATA:text/javascript,window.__x=1 ', 'https://www.reddit.com/r/rust/');
                const m = new URL('mailto:a@b.test', 'https://www.reddit.com/r/rust/');
                return JSON.stringify({ href: u.href, protocol: u.protocol, origin: u.origin, mail: m.href });
            })()"#,
        )
        .unwrap();
    assert_eq!(
        opaque,
        r#"{"href":"data:text/javascript,window.__x=1","protocol":"data:","origin":"null","mail":"mailto:a@b.test"}"#
    );
}
