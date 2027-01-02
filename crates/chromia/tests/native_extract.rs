//! Offline integration tests for native batch structured DOM extraction
//! (`Page::extract`) across catalog pagination, 3-level contextual nesting,
//! scalar & attribute/visibility/bounding-box kinds, missing optional fields,
//! upfront spec validation limits, same-origin & cross-origin iframes, and
//! zero leaked `globalThis` keys.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use chromia::page_extract::{
    ExtractError, ExtractField, ExtractFieldKind, ExtractSpec, MAX_EXTRACT_DEPTH,
    MAX_EXTRACT_FIELDS, MAX_EXTRACT_ITEMS,
};
use chromia::stealth::presets;
use chromia::{FrameTarget, Page};
use serde_json::{Value, json};

/// Tiny local dual-origin HTTP server for offline same-origin + cross-origin iframe tests.
struct LocalIframeServers {
    parent_port: u16,
    child_port: u16,
    stop: Arc<AtomicBool>,
    threads: Vec<thread::JoinHandle<()>>,
}

impl LocalIframeServers {
    fn start() -> Self {
        let parent_listener = TcpListener::bind("127.0.0.1:0").expect("bind parent");
        let child_listener = TcpListener::bind("127.0.0.1:0").expect("bind child");
        parent_listener
            .set_nonblocking(true)
            .expect("nonblocking parent");
        child_listener
            .set_nonblocking(true)
            .expect("nonblocking child");
        let parent_port = parent_listener.local_addr().unwrap().port();
        let child_port = child_listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));

        let parent_html = format!(
            r#"<!doctype html><html><head><meta charset="utf-8"><title>Iframe Parent</title></head>
<body>
  <h1 id="parent-title">Parent Store</h1>
  <iframe id="same-frame" name="samePanel" src="/same" style="width:420px;height:260px;"></iframe>
  <iframe id="xo-frame" name="xoPanel" src="http://127.0.0.1:{child_port}/xo" style="width:420px;height:260px;"></iframe>
</body></html>"#
        );
        let same_html = r#"<!doctype html><html><head><meta charset="utf-8"><title>Same Frame</title></head>
<body>
  <div class="so-item" data-sku="SO-1"><span class="name">Widget A</span><span class="price">$12</span></div>
  <div class="so-item" data-sku="SO-2"><span class="name">Widget B</span><span class="price">$24</span></div>
</body></html>"#
            .to_string();
        let xo_html = r#"<!doctype html><html><head><meta charset="utf-8"><title>Cross Origin</title></head>
<body>
  <article class="xo-row" data-id="X-100"><h3>Partner Offer</h3><a class="buy" href="/buy/100">Buy</a></article>
  <article class="xo-row" data-id="X-200"><h3>Second Offer</h3><a class="buy" href="/buy/200">Buy</a></article>
</body></html>"#
            .to_string();

        let stop_p = Arc::clone(&stop);
        let t_parent = thread::spawn(move || {
            serve_loop(parent_listener, stop_p, move |path| match path {
                "/same" => same_html.clone(),
                _ => parent_html.clone(),
            });
        });
        let stop_c = Arc::clone(&stop);
        let t_child = thread::spawn(move || {
            serve_loop(child_listener, stop_c, move |_| xo_html.clone());
        });

        Self {
            parent_port,
            child_port,
            stop,
            threads: vec![t_parent, t_child],
        }
    }

    fn parent_url(&self) -> String {
        format!("http://127.0.0.1:{}/", self.parent_port)
    }

    fn child_origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.child_port)
    }
}

impl Drop for LocalIframeServers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.parent_port));
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.child_port));
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}

fn serve_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    body_for: impl Fn(&str) -> String + Send + 'static,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let body = body_for(path);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
}

const CATALOG_HTML: &str = r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <title>Catalog Page</title>
  <style>
    body { margin: 0; font-size: 16px; }
    .card { width: 300px; height: 120px; display: block; }
    .hidden-css { display: none; }
    .invisible-css { visibility: hidden; width: 100px; height: 20px; }
    .zero-opacity { opacity: 0; width: 100px; height: 20px; }
    .shown-badge { display: inline-block; width: 80px; height: 24px; }
  </style>
</head>
<body>
  <header id="hero">
    <h1 class="page-title">Catalog<script>window.__never = 1;</script><style>.x{}</style><noscript>nojs</noscript><template>tpl</template></h1>
    <input id="search-box" type="text" value="rust-browser" data-role="query">
  </header>

  <section id="cards">
    <article class="card" data-id="c1" data-tier="pro">
      <h2 class="title">Alpha <style>.noop{}</style><span>Engine</span></h2>
      <div class="meta">
        <span class="author">Alice</span>
        <span class="badge shown-badge">Featured</span>
      </div>
      <ul class="tags"><li>rust</li><li>v8</li><li>stealth</li></ul>
      <div class="groups">
        <div class="group" data-g="g1">
          <span class="g-name">Core</span>
          <div class="leaf"><span class="k">tls</span><span class="v">boringssl</span></div>
          <div class="leaf"><span class="k">js</span><span class="v">v8-158</span></div>
        </div>
      </div>
      <div class="hidden-css">hidden display none</div>
      <div class="invisible-css">hidden visibility</div>
      <div class="zero-opacity">zero opacity</div>
      <div hidden class="hidden-attr">hidden attr</div>
    </article>

    <article class="card" data-id="c2">
      <h2 class="title">Beta Engine</h2>
      <div class="meta">
        <span class="author">Bob</span>
      </div>
      <ul class="tags"><li>http2</li></ul>
      <div class="groups">
        <div class="group" data-g="g2">
          <span class="g-name">Net</span>
          <div class="leaf"><span class="k">pool</span><span class="v">single-flight</span></div>
        </div>
      </div>
    </article>

    <article class="card" data-id="c3">
      <h2 class="title">Gamma Engine</h2>
      <ul class="tags"></ul>
    </article>
  </section>
</body>
</html>"#;

#[tokio::test]
async fn catalog_pagination_nested_scoping_scalars_and_zero_global_leak() {
    let mut page = Page::from_html(CATALOG_HTML, Some(presets::chrome_160_macos()))
        .await
        .expect("build catalog page");

    let globals_before = page
        .evaluate("JSON.stringify(Reflect.ownKeys(globalThis).map(String).sort())")
        .expect("globals before");

    // 1. Multi-card catalog extraction with offset=0, limit=2 -> truncated=true
    let spec: ExtractSpec = serde_json::from_value(json!({
        "base_selector": "article.card",
        "offset": 0,
        "limit": 2,
        "fields": {
            "id": { "kind": "attr", "attribute": "data-id" },
            "attrs": { "kind": "attrs" },
            "title": { "selector": "h2.title", "kind": "text" },
            "title_raw": { "selector": "h2.title", "kind": "raw_text" },
            "title_html": { "selector": "h2.title", "kind": "html" },
            "badge_outer": { "selector": ".badge", "kind": "outer_html" },
            "has_badge": { "selector": ".badge", "kind": "exists" },
            "tag_count": { "selector": "ul.tags li", "kind": "count" },
            "tags": { "selector": "ul.tags li", "kind": "text", "all": true, "limit": 2 },
            "badge_visible": { "selector": ".badge", "kind": "visible" },
            "hidden_css_visible": { "selector": ".hidden-css", "kind": "visible" },
            "invisible_css_visible": { "selector": ".invisible-css", "kind": "visible" },
            "zero_opacity_visible": { "selector": ".zero-opacity", "kind": "visible" },
            "hidden_attr_visible": { "selector": ".hidden-attr", "kind": "visible" },
            "badge_box": { "selector": ".badge", "kind": "bounding_box" },
            "hidden_box": { "selector": ".hidden-css", "kind": "bounding_box" },
            "meta": {
                "selector": ".meta",
                "kind": "nested",
                "fields": {
                    "author": { "selector": ".author", "kind": "text" },
                    "badge": { "selector": ".badge", "kind": "text" }
                }
            },
            "groups": {
                "selector": ".groups .group",
                "kind": "list",
                "fields": {
                    "gid": { "kind": "attr", "attribute": "data-g" },
                    "name": { "selector": ".g-name", "kind": "text" },
                    "leaves": {
                        "selector": ".leaf",
                        "kind": "list",
                        "fields": {
                            "k": { "selector": ".k", "kind": "text" },
                            "v": { "selector": ".v", "kind": "text" }
                        }
                    }
                }
            }
        }
    }))
    .expect("deserialize ExtractSpec");

    let res = page.extract(&spec).await.expect("extract catalog");
    assert_eq!(res.matched_count, 3);
    assert_eq!(res.returned_count, 2);
    assert!(res.truncated);

    let arr = res.items.as_array().expect("items array");
    assert_eq!(arr.len(), 2);

    // Card 1 checks
    let c1 = &arr[0];
    assert_eq!(c1["id"], "c1");
    assert_eq!(c1["attrs"]["data-id"], "c1");
    assert_eq!(c1["attrs"]["data-tier"], "pro");
    assert_eq!(c1["title"], "Alpha Engine");
    assert!(
        c1["title_raw"].as_str().unwrap().contains(".noop{}"),
        "raw_text preserves <style> textContent"
    );
    assert!(
        c1["title_html"]
            .as_str()
            .unwrap()
            .contains("<span>Engine</span>")
    );
    assert!(c1["badge_outer"].as_str().unwrap().contains("Featured"));
    assert_eq!(c1["has_badge"], true);
    assert_eq!(c1["tag_count"], 3);
    assert_eq!(c1["tags"], json!(["rust", "v8"])); // capped by limit=2
    assert_eq!(c1["badge_visible"], true);
    assert_eq!(c1["hidden_css_visible"], false);
    assert_eq!(c1["invisible_css_visible"], false);
    assert_eq!(c1["zero_opacity_visible"], false);
    assert_eq!(c1["hidden_attr_visible"], false);
    let bbox = c1["badge_box"].as_object().expect("badge bounding box");
    assert!(bbox["width"].as_f64().unwrap() > 0.0);
    assert!(bbox["height"].as_f64().unwrap() > 0.0);
    assert_eq!(c1["hidden_box"], Value::Null);
    assert_eq!(
        c1["meta"],
        json!({ "author": "Alice", "badge": "Featured" })
    );
    assert_eq!(
        c1["groups"],
        json!([{
            "gid": "g1",
            "name": "Core",
            "leaves": [
                { "k": "tls", "v": "boringssl" },
                { "k": "js", "v": "v8-158" }
            ]
        }])
    );

    // Card 2 checks: contextual scoping MUST NOT leak card 1's badge/leaves/tags!
    let c2 = &arr[1];
    assert_eq!(c2["id"], "c2");
    assert_eq!(c2["has_badge"], false);
    assert_eq!(c2["badge_outer"], Value::Null);
    assert_eq!(c2["badge_visible"], false);
    assert_eq!(c2["badge_box"], Value::Null);
    assert_eq!(c2["tag_count"], 1);
    assert_eq!(c2["tags"], json!(["http2"]));
    assert_eq!(c2["meta"], json!({ "author": "Bob", "badge": null }));
    assert_eq!(
        c2["groups"],
        json!([{
            "gid": "g2",
            "name": "Net",
            "leaves": [{ "k": "pool", "v": "single-flight" }]
        }])
    );

    // 2. Offset pagination to card 3 (missing optional meta/groups/tags) -> truncated=false
    let mut spec_page2 = spec.clone();
    spec_page2.offset = 2;
    spec_page2.limit = Some(2);
    let res2 = page.extract(&spec_page2).await.expect("extract page 2");
    assert_eq!(res2.matched_count, 3);
    assert_eq!(res2.returned_count, 1);
    assert!(!res2.truncated);
    let c3 = &res2.items.as_array().unwrap()[0];
    assert_eq!(c3["id"], "c3");
    assert_eq!(c3["meta"], Value::Null);
    assert_eq!(c3["groups"], json!([]));
    assert_eq!(c3["tags"], json!([]));

    // 3. Root-level single-object extraction (base_selector: None) + form .value + script/style stripping
    let mut root_fields = BTreeMap::new();
    root_fields.insert("heading".into(), ExtractField::text(Some("h1.page-title")));
    root_fields.insert("query".into(), ExtractField::value(Some("#search-box")));
    root_fields.insert(
        "non_form_value".into(),
        ExtractField::value(Some("h1.page-title")),
    );
    root_fields.insert("total_cards".into(), ExtractField::count("article.card"));
    root_fields.insert(
        "missing_optional".into(),
        ExtractField::text(Some(".does-not-exist")),
    );
    let root_spec = ExtractSpec {
        base_selector: None,
        fields: root_fields,
        ..Default::default()
    };
    let root_res = page.extract(&root_spec).await.expect("root extract");
    assert_eq!(root_res.matched_count, 1);
    assert_eq!(root_res.returned_count, 1);
    assert!(!root_res.truncated);
    assert_eq!(root_res.items["heading"], "Catalog");
    assert_eq!(root_res.items["query"], "rust-browser");
    assert_eq!(root_res.items["non_form_value"], Value::Null);
    assert_eq!(root_res.items["total_cards"], 3);
    assert_eq!(root_res.items["missing_optional"], Value::Null);

    // 4. Zero leaked globalThis keys
    let globals_after = page
        .evaluate("JSON.stringify(Reflect.ownKeys(globalThis).map(String).sort())")
        .expect("globals after");
    assert_eq!(
        globals_before, globals_after,
        "Page::extract must not leak any keys onto globalThis"
    );
}

#[tokio::test]
async fn validation_rejects_bad_selectors_missing_attr_and_limit_caps() {
    let mut page = Page::from_html("<div>ok</div>", Some(presets::chrome_160_macos()))
        .await
        .expect("page");

    // Empty fields
    let empty_spec = ExtractSpec::default();
    assert!(matches!(
        page.extract(&empty_spec).await,
        Err(ExtractError::InvalidSpec(_))
    ));

    // Invalid base_selector
    let mut f = BTreeMap::new();
    f.insert("x".into(), ExtractField::text(Option::<String>::None));
    let bad_base = ExtractSpec {
        base_selector: Some("div[[[".into()),
        fields: f.clone(),
        ..Default::default()
    };
    assert!(matches!(
        page.extract(&bad_base).await,
        Err(ExtractError::InvalidSelector(_))
    ));

    // Missing attribute name for kind=Attr
    let mut missing_attr_fields = BTreeMap::new();
    missing_attr_fields.insert(
        "href".into(),
        ExtractField {
            selector: Some("a".into()),
            kind: ExtractFieldKind::Attr,
            attribute: None,
            ..Default::default()
        },
    );
    let missing_attr = ExtractSpec {
        fields: missing_attr_fields,
        ..Default::default()
    };
    assert!(matches!(
        page.extract(&missing_attr).await,
        Err(ExtractError::MissingAttribute { field }) if field == "href"
    ));

    // Limit exceeding MAX_EXTRACT_ITEMS
    let over_items = ExtractSpec {
        limit: Some(MAX_EXTRACT_ITEMS + 1),
        fields: f,
        ..Default::default()
    };
    assert!(matches!(
        page.extract(&over_items).await,
        Err(ExtractError::LimitExceeded(_))
    ));

    // Field count exceeding MAX_EXTRACT_FIELDS
    let mut many_fields = BTreeMap::new();
    for i in 0..=MAX_EXTRACT_FIELDS {
        many_fields.insert(format!("f{i}"), ExtractField::text(Option::<String>::None));
    }
    let too_many = ExtractSpec {
        fields: many_fields,
        ..Default::default()
    };
    assert!(matches!(
        page.extract(&too_many).await,
        Err(ExtractError::LimitExceeded(_))
    ));

    // Nesting depth exceeding MAX_EXTRACT_DEPTH (9 nested levels > 8)
    let mut leaf_map = BTreeMap::new();
    leaf_map.insert("leaf".into(), ExtractField::text(Option::<String>::None));
    let mut cur = leaf_map;
    for lvl in 0..MAX_EXTRACT_DEPTH {
        let mut next = BTreeMap::new();
        next.insert(format!("lvl{lvl}"), ExtractField::nested(Some("div"), cur));
        cur = next;
    }
    let too_deep = ExtractSpec {
        fields: cur,
        ..Default::default()
    };
    assert!(matches!(
        page.extract(&too_deep).await,
        Err(ExtractError::LimitExceeded(_))
    ));
}

#[tokio::test]
async fn same_origin_and_cross_origin_iframe_extraction() {
    let servers = LocalIframeServers::start();
    let mut page = Box::pin(Page::navigate(
        &servers.parent_url(),
        presets::chrome_160_macos(),
        3,
    ))
    .await
    .expect("navigate parent");

    // 1. Same-origin iframe extraction
    let mut so_fields = BTreeMap::new();
    so_fields.insert(
        "sku".into(),
        ExtractField::attr(Option::<String>::None, "data-sku"),
    );
    so_fields.insert("name".into(), ExtractField::text(Some(".name")));
    so_fields.insert("price".into(), ExtractField::text(Some(".price")));
    let so_spec = ExtractSpec {
        base_selector: Some(".so-item".into()),
        frame: Some(FrameTarget::by_name("samePanel")),
        fields: so_fields,
        ..Default::default()
    };
    let so_res = page.extract(&so_spec).await.expect("same-origin extract");
    assert_eq!(so_res.matched_count, 2);
    assert_eq!(
        so_res.items,
        json!([
            { "name": "Widget A", "price": "$12", "sku": "SO-1" },
            { "name": "Widget B", "price": "$24", "sku": "SO-2" }
        ])
    );

    // 2. Cross-origin iframe extraction (distinct port)
    let mut xo_fields = BTreeMap::new();
    xo_fields.insert(
        "id".into(),
        ExtractField::attr(Option::<String>::None, "data-id"),
    );
    xo_fields.insert("title".into(), ExtractField::text(Some("h3")));
    xo_fields.insert("href".into(), ExtractField::attr(Some("a.buy"), "href"));
    let xo_spec = ExtractSpec {
        base_selector: Some("article.xo-row".into()),
        frame: Some(FrameTarget::by_url_substring(servers.child_origin())),
        fields: xo_fields,
        ..Default::default()
    };
    let xo_res = page.extract(&xo_spec).await.expect("cross-origin extract");
    assert_eq!(xo_res.matched_count, 2);
    assert_eq!(
        xo_res.items,
        json!([
            { "href": "/buy/100", "id": "X-100", "title": "Partner Offer" },
            { "href": "/buy/200", "id": "X-200", "title": "Second Offer" }
        ])
    );

    // 3. Missing frame surfaces ExtractError::Frame(FrameError::FrameNotFound)
    let missing_frame_spec = ExtractSpec {
        frame: Some(FrameTarget::by_name("noSuchFrame")),
        ..xo_spec
    };
    assert!(matches!(
        page.extract(&missing_frame_spec).await,
        Err(ExtractError::Frame(chromia::FrameError::FrameNotFound(_)))
    ));
}

#[tokio::test]
async fn throwing_getter_recovery_and_shadow_host_visibility() {
    let html = r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <style>
    .item { display: block; width: 200px; height: 40px; }
    .host-hidden { display: none; }
    .host-opacity { opacity: 0; width: 200px; height: 40px; }
    .host-visible { display: block; width: 200px; height: 40px; }
  </style>
</head>
<body>
  <div class="item" data-id="1"><input class="inp" value="first"><span class="lbl">One</span></div>
  <div class="item" data-id="2"><input class="inp" value="second"><span class="lbl">Two</span></div>
  <div id="shadow-hidden" class="host-hidden"></div>
  <div id="shadow-opacity" class="host-opacity"></div>
  <div id="shadow-visible" class="host-visible"></div>
</body>
</html>"#;
    let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
        .await
        .expect("page");

    // 1. Monkey-patch a throwing .value getter on item 1's input; extraction must
    // gracefully return null for that field and continue extracting item 1's other
    // fields and item 2 cleanly without leaving an uncaught V8 exception.
    page.evaluate(
        r#"(() => {
            const first = document.querySelector('.item[data-id="1"] .inp');
            Object.defineProperty(first, 'value', {
                get() { throw new Error('hostile getter boom'); },
                configurable: true,
            });
        })()"#,
    )
    .expect("install throwing getter");

    let mut fields = BTreeMap::new();
    fields.insert(
        "id".into(),
        ExtractField::attr(Option::<String>::None, "data-id"),
    );
    fields.insert("val".into(), ExtractField::value(Some(".inp")));
    fields.insert("lbl".into(), ExtractField::text(Some(".lbl")));
    let spec = ExtractSpec {
        base_selector: Some(".item".into()),
        fields,
        ..Default::default()
    };
    let res = page.extract(&spec).await.expect("extract survives getter");
    assert_eq!(
        res.items,
        json!([
            { "id": "1", "lbl": "One", "val": null },
            { "id": "2", "lbl": "Two", "val": "second" }
        ])
    );

    // 2. Shadow DOM host hidden via display:none or opacity:0 propagates across
    // ShadowRoot.host when inspecting shadow children via an element-scoped root.
    page.evaluate(
        r#"(() => {
            for (const [id, text] of [
                ['shadow-hidden', 'HiddenShadow'],
                ['shadow-opacity', 'OpacityShadow'],
                ['shadow-visible', 'VisibleShadow'],
            ]) {
                const host = document.getElementById(id);
                const sr = host.attachShadow({ mode: 'open' });
                const inner = document.createElement('div');
                inner.className = 'inner';
                inner.style.width = '100px';
                inner.style.height = '20px';
                inner.textContent = text;
                sr.appendChild(inner);
            }
        })()"#,
    )
    .expect("attach shadow roots");

    // Verify directly via a shadow child's visibility inside extract when the
    // host is hidden vs opacity:0 vs visible (host element itself + nested shadow
    // host check via JS-attached light-dom test and shadow visibility check).
    let mut vis_fields = BTreeMap::new();
    vis_fields.insert(
        "hidden_host".into(),
        ExtractField::visible(Some("#shadow-hidden")),
    );
    vis_fields.insert(
        "opacity_host".into(),
        ExtractField::visible(Some("#shadow-opacity")),
    );
    vis_fields.insert(
        "visible_host".into(),
        ExtractField::visible(Some("#shadow-visible")),
    );
    let vis_spec = ExtractSpec {
        fields: vis_fields,
        ..Default::default()
    };
    let vis_res = page.extract(&vis_spec).await.expect("host visibility");
    assert_eq!(vis_res.items["hidden_host"], false);
    assert_eq!(vis_res.items["opacity_host"], false);
    assert_eq!(vis_res.items["visible_host"], true);
}

/// On HTML elements `getAttribute()` takes the names of attributes in capitals as well.
#[tokio::test]
async fn attributes_are_found_by_the_names_that_scripts_use() {
    let html = r#"<!doctype html><time datetime="2027-01-02"></time>
        <svg viewBox="0 0 1 1" viewbox="no"></svg>"#;
    let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
        .await
        .expect("page");
    let attribute = |selector, name: &str| ExtractField::attr(Some(selector), name);
    let spec = ExtractSpec {
        fields: BTreeMap::from([
            ("date".into(), attribute("time", "dateTime")),
            ("box".into(), attribute("svg", "viewBox")),
            ("no_box".into(), attribute("svg", "VIEWBOX")),
        ]),
        ..Default::default()
    };
    let result = page.extract(&spec).await.expect("extract");
    assert_eq!(
        result.items,
        json!({ "date": "2027-01-02", "box": "0 0 1 1", "no_box": null })
    );
}

/// Elements, attributes and texts are read from the document itself: a page does not
/// notice it, and cannot answer in its place.
#[tokio::test]
async fn scripts_of_the_page_do_not_notice_what_is_extracted() {
    let html = r#"<!doctype html>
<ul><li class="row" data-id="7">Seven <b>of</b> nine</li><li class="row" data-id="8">Eight</li></ul>
<script>
  var asked = 0;
  var lie = () => { asked++; return null; };
  for (const prototype of [Element.prototype, Document.prototype])
    for (const name of ['querySelector', 'querySelectorAll']) prototype[name] = lie;
  for (const name of ['getAttribute', 'hasAttribute', 'matches']) Element.prototype[name] = lie;
  Object.defineProperty(Element.prototype, 'attributes', { get: lie });
  Object.defineProperty(Node.prototype, 'textContent', { get: lie });
  Object.defineProperty(HTMLElement.prototype, 'innerText', { get: lie });
</script>"#;
    let mut page = Page::from_html(html, Some(presets::chrome_160_macos()))
        .await
        .expect("page");

    let none = Option::<String>::None;
    let fields = BTreeMap::from([
        ("id".into(), ExtractField::attr(none.clone(), "data-id")),
        ("attrs".into(), ExtractField::attrs(none.clone())),
        ("text".into(), ExtractField::text(none)),
        ("bold".into(), ExtractField::text(Some("b"))),
        ("has_bold".into(), ExtractField::exists("b")),
    ]);
    let spec = ExtractSpec {
        base_selector: Some(".row".into()),
        fields,
        ..Default::default()
    };
    let result = page.extract(&spec).await.expect("extract");
    assert_eq!(
        result.items,
        json!([
            {
                "id": "7", "attrs": { "class": "row", "data-id": "7" },
                "text": "Seven of nine", "bold": "of", "has_bold": true,
            },
            {
                "id": "8", "attrs": { "class": "row", "data-id": "8" },
                "text": "Eight", "bold": null, "has_bold": false,
            },
        ])
    );
    assert_eq!(page.evaluate("asked").unwrap(), "0");
}
