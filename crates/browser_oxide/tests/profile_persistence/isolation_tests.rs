//! Regression tests verifying strict per-instance isolation and JS security:
//! - Isolated `document.cookie` writes never leak into `shared_session()`
//! - `fetch()` `Set-Cookie: HttpOnly` never leaks into `document.cookie`
//! - `<script type="module">` uses the isolated `HttpClient` (not `shared_session()`)
//! - Synchronous XHR uses `clone_with_fresh_pool()` (preserving isolated jar)
//! - `__proto__` cookie names never pollute `Object.prototype`
//! - Non-enumerable IndexedDB snapshot hooks never leak onto `window`

use crate::fixtures::{spawn_threaded_test_server, RouteResponse};
use browser_oxide::net::{shared_session, HttpClient};
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use std::collections::HashMap;
use url::Url;

#[tokio::test]
async fn idb_hooks_do_not_leak_enumerable_window_properties() {
    let mut page = Page::from_html(
        "<html><body></body></html>",
        Some(presets::chrome_160_windows()),
    )
    .await
    .unwrap();

    // Non-enumerable: must NOT appear in Object.keys(window) or for..in.
    let leaked_keys = page
        .evaluate(
            r#"(() => {
                const enumKeys = Object.keys(window);
                const forInKeys = [];
                for (const k in window) forInKeys.push(k);
                const bad = ['__exportIndexedDB', '__importIndexedDB', '_browser_oxide'];
                return JSON.stringify({
                    inObjectKeys: bad.filter((k) => enumKeys.includes(k)),
                    inForIn: bad.filter((k) => forInKeys.includes(k)),
                    hasExport: typeof globalThis.__exportIndexedDB === 'function',
                    hasImport: typeof globalThis.__importIndexedDB === 'function',
                    descEnum: Object.getOwnPropertyDescriptor(globalThis, '__exportIndexedDB')?.enumerable,
                });
            })()"#,
        )
        .unwrap();

    let v: serde_json::Value = serde_json::from_str(&leaked_keys).unwrap();
    assert_eq!(v["inObjectKeys"], serde_json::json!([]));
    assert_eq!(v["inForIn"], serde_json::json!([]));
    assert_eq!(v["hasExport"], true);
    assert_eq!(v["hasImport"], true);
    assert_eq!(v["descEnum"], false);
}

#[tokio::test]
async fn set_cookie_proto_name_does_not_pollute_object_prototype() {
    let mut routes = HashMap::new();
    routes.insert(
        "/".to_string(),
        RouteResponse::html(
            vec!["__proto__=polluted; Path=/".to_string()],
            "<html><body>ok</body></html>",
        ),
    );
    let (base_url, _) = spawn_threaded_test_server(routes);

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    let mut page = Page::navigate_with_client(&base_url, profile, client, 1)
        .await
        .unwrap();

    let res = page
        .evaluate(
            r#"JSON.stringify({
                nullProto: Object.getPrototypeOf(globalThis.__jsCookies) === null,
                cookieStr: document.cookie,
                protoClean: ({}).polluted === undefined,
            })"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&res).unwrap();
    assert_eq!(v["nullProto"], true);
    assert_eq!(v["protoClean"], true);
    assert!(
        v["cookieStr"]
            .as_str()
            .unwrap_or("")
            .contains("__proto__=polluted"),
        "expected __proto__ cookie to be stored safely as a data property: {res}"
    );
}

#[tokio::test]
async fn isolated_document_cookie_does_not_leak_to_shared_session() {
    let mut routes = HashMap::new();
    routes.insert(
        "/iso-cookie".to_string(),
        RouteResponse::html(
            Vec::new(),
            r#"<html><body><script>
                document.cookie = "iso_only_secret=xyz999; path=/";
            </script></body></html>"#,
        ),
    );
    let (base_url, _) = spawn_threaded_test_server(routes);
    let target_url = Url::parse(&format!("{base_url}/iso-cookie")).unwrap();

    // Clear any prior test entries for 127.0.0.1 in the shared session first.
    shared_session()
        .cookies
        .lock()
        .await
        .clear_for_domain("127.0.0.1");

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    let _page = Page::navigate_with_client(target_url.as_str(), profile, client.clone(), 1)
        .await
        .unwrap();

    // Isolated client MUST hold the cookie written by JS.
    let iso_cookies = client
        .cookies_for_url(&target_url)
        .await
        .unwrap_or_default();
    assert!(
        iso_cookies.contains("iso_only_secret=xyz999"),
        "isolated client should contain JS cookie, got: '{iso_cookies}'"
    );

    // Process-wide shared_session() MUST NOT receive any cookie from an isolated client.
    let shared_cookies = shared_session()
        .cookies
        .lock()
        .await
        .cookies_for(&target_url)
        .unwrap_or_default();
    assert!(
        !shared_cookies.contains("iso_only_secret"),
        "isolated document.cookie leaked into shared_session(): '{shared_cookies}'"
    );
}

#[tokio::test]
async fn fetch_response_httponly_cookie_does_not_leak_to_document_cookie() {
    let mut routes = HashMap::new();
    routes.insert(
        "/page".to_string(),
        RouteResponse::html(
            Vec::new(),
            r#"<html><body><div id="out">pending</div><script>
                (async () => {
                    await fetch('/api/auth');
                    document.getElementById('out').textContent = JSON.stringify({
                        cookie: document.cookie,
                        nullProto: Object.getPrototypeOf(globalThis.__jsCookies) === null,
                    });
                })();
            </script></body></html>"#,
        ),
    );
    routes.insert(
        "/api/auth".to_string(),
        RouteResponse::html(
            vec![
                "http_secret=topsecret; Path=/; HttpOnly".to_string(),
                "js_visible=ok123; Path=/".to_string(),
            ],
            "ok",
        ),
    );
    let (base_url, _) = spawn_threaded_test_server(routes);

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    let mut page =
        Page::navigate_with_client(&format!("{base_url}/page"), profile, client.clone(), 1)
            .await
            .unwrap();

    let out: serde_json::Value = serde_json::from_str(&page.text_of("#out").unwrap()).unwrap();
    let js_cookie = out["cookie"].as_str().unwrap_or("");
    assert!(
        js_cookie.contains("js_visible=ok123"),
        "non-HttpOnly cookie from fetch() should appear in document.cookie: '{js_cookie}'"
    );
    assert!(
        !js_cookie.contains("http_secret"),
        "HttpOnly cookie from fetch() MUST NOT leak into document.cookie: '{js_cookie}'"
    );
    assert_eq!(out["nullProto"], true);

    // Outgoing HTTP cookie jar MUST still retain both cookies (including HttpOnly).
    let api_url = Url::parse(&format!("{base_url}/api/auth")).unwrap();
    let net_cookies = client.cookies_for_url(&api_url).await.unwrap_or_default();
    assert!(net_cookies.contains("http_secret=topsecret"));
    assert!(net_cookies.contains("js_visible=ok123"));
}

#[tokio::test]
async fn isolated_es_module_and_sync_xhr_use_isolated_client_not_shared_session() {
    let mut routes = HashMap::new();
    routes.insert(
        "/mod-page".to_string(),
        RouteResponse::html(
            Vec::new(),
            r#"<html><body>
                <div id="mod-out">pending</div>
                <div id="xhr-out">pending</div>
                <script type="module">
                    import { seenCookie } from '/mod.js';
                    document.getElementById('mod-out').textContent = seenCookie;
                </script>
                <script>
                    const xhr = new XMLHttpRequest();
                    xhr.open('GET', '/sync-echo', false);
                    xhr.send();
                    document.getElementById('xhr-out').textContent = xhr.responseText;
                </script>
            </body></html>"#,
        ),
    );
    routes.insert(
        "/mod.js".to_string(),
        RouteResponse::js_echo_cookie(r#"export const seenCookie = "{{COOKIE}}";"#),
    );
    routes.insert(
        "/sync-echo".to_string(),
        RouteResponse::text_echo_cookie("{{COOKIE}}"),
    );
    let (base_url, _) = spawn_threaded_test_server(routes);
    let base_parsed = Url::parse(&format!("{base_url}/")).unwrap();

    // Seed a decoy cookie in global shared_session() that an isolated instance must NEVER send.
    shared_session().cookies.lock().await.set_cookies(
        &base_parsed,
        &["global_decoy=MUST_NOT_LEAK; Path=/".to_string()],
    );

    let profile = presets::chrome_160_windows();
    let client = HttpClient::new_isolated(&profile, None).unwrap();
    client
        .inject_cookies(&base_parsed, &["iso_tok=ISOLATED_OK; Path=/".to_string()])
        .await;

    let mut page = Page::navigate_with_client(&format!("{base_url}/mod-page"), profile, client, 1)
        .await
        .unwrap();

    let mod_cookie = page.text_of("#mod-out").unwrap_or_default();
    assert!(
        mod_cookie.contains("iso_tok=ISOLATED_OK"),
        "ES module fetch should carry isolated client cookie, got: '{mod_cookie}'"
    );
    assert!(
        !mod_cookie.contains("global_decoy"),
        "ES module fetch leaked shared_session() cookie: '{mod_cookie}'"
    );

    let xhr_cookie = page.text_of("#xhr-out").unwrap_or_default();
    assert!(
        xhr_cookie.contains("iso_tok=ISOLATED_OK"),
        "sync XHR should carry isolated client cookie, got: '{xhr_cookie}'"
    );
    assert!(
        !xhr_cookie.contains("global_decoy"),
        "sync XHR leaked shared_session() cookie: '{xhr_cookie}'"
    );

    // Clean up shared_session() test decoy.
    shared_session()
        .cookies
        .lock()
        .await
        .clear_for_domain("127.0.0.1");
}
