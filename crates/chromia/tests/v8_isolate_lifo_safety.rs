//! Offline regression suite proving V8 `OwnedIsolate` LIFO drop safety across
//! `PagePool`, multi-`ChildIframe` `Page` resets/reloads/cancellations,
//! multi-iteration `Page::navigate`, `InstanceManager` / `tab_worker`, and
//! `CdpServer`.

use std::sync::Arc;
use std::time::Duration;

use chromia::host::manager::{
    CreateInstanceRequest, CreateTabRequest, InstanceManager, NavigateOptions,
};
use chromia::net::HttpClient;
use chromia::protocol::server::CdpServer;
use chromia::stealth::presets::chrome_160_linux;
use chromia::{Page, PagePool};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

async fn spawn_http_server(
    handler: impl Fn(String) -> (u16, String, Option<Arc<Notify>>) + Send + Sync + 'static,
) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local_addr").port();
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let path = String::from_utf8_lossy(&buf[..n])
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .to_string();
                let (status, body, hang) = handler(path);
                if let Some(notify) = hang {
                    notify.notify_one();
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return;
                }
                let reason = if status == 200 { "OK" } else { "ERROR" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://127.0.0.1:{port}"), task)
}

fn ok_html(body: &str) -> (u16, String, Option<Arc<Notify>>) {
    (200, body.to_string(), None)
}

async fn closed_loopback_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("local_addr").port();
    drop(listener);
    format!("http://127.0.0.1:{port}/unreachable")
}

#[tokio::test]
async fn page_pool_multi_page_lifo_drop_and_out_of_order_release() {
    // 1. In-order release of 3 idle pages + pool Drop (previously VecDeque FIFO abort).
    {
        let pool = PagePool::new(4);
        let p1 = pool.acquire(None).await.expect("p1");
        let p2 = pool.acquire(None).await.expect("p2");
        let p3 = pool.acquire(None).await.expect("p3");
        pool.release(p1);
        pool.release(p2);
        pool.release(p3);
    }

    // 2. Out-of-order release + re-acquire + pool Drop.
    {
        let pool = PagePool::new(4);
        let p1 = pool.acquire(None).await.expect("p1");
        let p2 = pool.acquire(None).await.expect("p2");
        let p3 = pool.acquire(None).await.expect("p3");
        pool.release(p2);
        pool.release(p3);
        pool.release(p1);
        let mut reused = pool.acquire(None).await.expect("reused");
        assert_eq!(reused.evaluate("2 + 2").expect("eval"), "4");
        pool.release(reused);
    }

    // 3. Overflow (`max_size = 1`) releasing older pages while newest `p3` is live.
    {
        let pool = PagePool::new(1);
        let p1 = pool.acquire(None).await.expect("p1");
        let p2 = pool.acquire(None).await.expect("p2");
        let p3 = pool.acquire(None).await.expect("p3");
        pool.release(p1);
        pool.release(p2);
        pool.release(p3);
    }

    // 4. Failed `PagePool::navigate` with 2 warm pages (both idle AND with newer `p2` checked out).
    {
        let bad_url = closed_loopback_url().await;
        let profile = chrome_160_linux();
        let pool = PagePool::new(2);
        let p1 = pool.acquire(Some(profile.clone())).await.expect("p1");
        let p2 = pool.acquire(Some(profile.clone())).await.expect("p2");
        pool.release(p1);
        // Newer `p2` is still checked out while `p1` fails `navigate_warm`.
        assert!(pool.navigate(&bad_url, profile.clone()).await.is_err());
        pool.release(p2);
        assert!(pool.navigate(&bad_url, profile).await.is_err());
    }

    // 5. Buried child iframe on idle `p1` while newer `p2` is live, plus `max_size=0` interleaved drain.
    {
        let pool = PagePool::new(4);
        let html = "<html><body><iframe srcdoc='<p>a</p>'></iframe></body></html>";
        let p1 = Page::from_html_with_url(html, "https://example.test/", None)
            .await
            .expect("p1");
        let p2 = pool.acquire(None).await.expect("p2");
        pool.release(p1); // `p1`'s child sits underneath live `p2`
        let p3 = pool.acquire(None).await.expect("p3 skips buried-child p1");
        pool.release(p3);
        pool.release(p2);
    }
    {
        let profile = chrome_160_linux();
        let client = HttpClient::new(&profile).expect("client");
        let pool = PagePool::new(0);
        let mut p1 = pool.acquire(Some(profile.clone())).await.expect("p1");
        let p2 = pool.acquire(Some(profile.clone())).await.expect("p2");
        p1.evaluate("document.body.innerHTML = '<iframe srcdoc=\"<p>x</p>\"></iframe>';")
            .expect("inject iframe");
        assert_eq!(
            p1.rematerialize_iframes("https://example.test/", &client, &profile)
                .await,
            1
        );
        let p3 = pool.acquire(Some(profile)).await.expect("p3");
        pool.release(p1);
        pool.release(p2);
        pool.release(p3); // drains p3(4) -> c1(3 on p1) -> p2(2) -> p1(1)
    }
}

#[tokio::test]
async fn page_multi_child_iframe_reset_reload_navigate_warm_and_take_dom_lifo() {
    let html_3 = "<!DOCTYPE html><html><head><title>Parent</title></head><body>\
        <iframe srcdoc='<p>1</p>'></iframe><iframe srcdoc='<p>2</p>'></iframe>\
        <iframe srcdoc='<p>3</p>'></iframe></body></html>";

    let mut p = Page::from_html_with_url(html_3, "https://example.test/", None)
        .await
        .expect("from_html");
    assert_eq!(p.child_iframe_count(), 3);
    p.reset_for_reuse();
    assert_eq!(p.child_iframe_count(), 0);
    assert_eq!(p.evaluate("1 + 1").expect("eval"), "2");
    drop(p);

    let mut p = Page::from_html_with_url(html_3, "https://example.test/", None)
        .await
        .expect("from_html");
    assert_eq!(p.child_iframe_count(), 3);
    p.reload_html(
        "<html><head><title>Reloaded</title></head><body>ok</body></html>",
        "https://example.test/reloaded",
    );
    assert_eq!(p.child_iframe_count(), 0);
    assert_eq!(p.title(), "Reloaded");
    drop(p);

    let (base_url, server) = spawn_http_server(|_| {
        ok_html("<html><head><title>WarmTarget</title></head><body>warm</body></html>")
    })
    .await;
    let mut p = Page::from_html_with_url(
        html_3,
        &format!("{base_url}/start"),
        Some(chrome_160_linux()),
    )
    .await
    .expect("from_html");
    assert_eq!(p.child_iframe_count(), 3);
    p.navigate_warm(&format!("{base_url}/next"))
        .await
        .expect("navigate_warm");
    assert_eq!(p.child_iframe_count(), 0);
    assert_eq!(p.title(), "WarmTarget");
    drop(p);
    server.abort();

    let p = Page::from_html_with_url(html_3, "https://example.test/", None)
        .await
        .expect("from_html");
    assert_eq!(p.child_iframe_count(), 3);
    assert!(!p.take_dom().is_empty());
}

#[tokio::test]
async fn page_build_cancelled_mid_iframes_drops_children_lifo() {
    let slow_started = Arc::new(Notify::new());
    let notify = Arc::clone(&slow_started);
    let (base_url, server) = spawn_http_server(move |path| match path.as_str() {
        "/page" => ok_html(
            "<!DOCTYPE html><html><body><iframe src='/f1'></iframe>\
             <iframe src='/f2'></iframe><iframe src='/f3-slow'></iframe></body></html>",
        ),
        "/f1" => ok_html("<html><body>f1</body></html>"),
        "/f2" => ok_html("<html><body>f2</body></html>"),
        "/f3-slow" => (200, String::new(), Some(Arc::clone(&notify))),
        _ => (404, "not found".into(), None),
    })
    .await;

    let profile = chrome_160_linux();
    let client = HttpClient::new(&profile).expect("client");
    let url = format!("{base_url}/page");
    let cancelled = tokio::select! {
        res = Page::navigate_with_client(&url, profile, client, 1) => {
            panic!("expected cancellation during slow 3rd iframe, got: {}", res.is_ok());
        }
        _ = slow_started.notified() => true,
    };
    assert!(cancelled);
    server.abort();
}

#[tokio::test]
async fn page_navigate_multi_iteration_redirect_and_iframes_lifo() {
    let (base_url, server) = spawn_http_server(|path| match path.as_str() {
        "/step1" => ok_html(
            "<!DOCTYPE html><html><head><title>Step1</title></head><body>\
             <iframe srcdoc='<p>a</p>'></iframe><iframe srcdoc='<p>b</p>'></iframe>\
             <script>location.href = '/step2';</script></body></html>",
        ),
        "/step2" => ok_html(
            "<!DOCTYPE html><html><head><title>Step2</title>\
             <meta http-equiv='refresh' content='0;url=/step3'></head><body>\
             <iframe srcdoc='<p>c</p>'></iframe><iframe srcdoc='<p>d</p>'></iframe></body></html>",
        ),
        "/step3" => ok_html(
            "<!DOCTYPE html><html><head><title>FinalStep</title></head><body>\
             <iframe srcdoc='<p>e</p>'></iframe><iframe srcdoc='<p>f</p>'></iframe>\
             <div id='done'>reached</div></body></html>",
        ),
        _ => (404, "not found".into(), None),
    })
    .await;

    let profile = chrome_160_linux();
    let client = HttpClient::new(&profile).expect("client");
    let mut page = Page::navigate_with_client(&format!("{base_url}/step1"), profile, client, 5)
        .await
        .expect("multi-iteration navigate");
    assert!(page.url().ends_with("/step3"), "url={}", page.url());
    assert_eq!(page.title(), "FinalStep");
    assert_eq!(page.child_iframe_count(), 2);
    assert_eq!(page.text_of("#done").as_deref(), Some("reached"));
    drop(page);
    server.abort();
}

#[tokio::test]
async fn instance_manager_tab_worker_repeated_navigate_cancel_and_tabs_lifo() {
    let slow_started = Arc::new(Notify::new());
    let notify = Arc::clone(&slow_started);
    let (base_url, server) = spawn_http_server(move |path| match path.as_str() {
        "/one" => ok_html(
            "<html><head><title>One</title></head><body>\
             <iframe srcdoc='<p>i1</p>'></iframe><iframe srcdoc='<p>i2</p>'></iframe></body></html>",
        ),
        "/two" => ok_html(
            "<html><head><title>Two</title></head><body><iframe src='/f1'></iframe>\
             <iframe src='/f2'></iframe><iframe src='/f3-slow'></iframe></body></html>",
        ),
        "/three" => ok_html("<html><head><title>Three</title></head><body>ok</body></html>"),
        "/f1" => ok_html("<html><body>f1</body></html>"),
        "/f2" => ok_html("<html><body>f2</body></html>"),
        "/f3-slow" => (200, String::new(), Some(Arc::clone(&notify))),
        _ => (404, "missing".into(), None),
    })
    .await;

    let bad_url = closed_loopback_url().await;
    let mgr = InstanceManager::new(2);
    let id = mgr
        .create_instance(CreateInstanceRequest::default())
        .await
        .expect("create_instance")
        .instance_id;
    let tab_id = mgr.list_tabs(&id).await.expect("list_tabs")[0]
        .tab_id
        .clone();

    let s1 = mgr.navigate(&id, &format!("{base_url}/one"), 1).await;
    assert_eq!(s1.expect("one").title, "One");
    assert!(mgr.navigate(&id, &bad_url, 1).await.is_err());
    assert_eq!(mgr.evaluate(&id, "document.title").await.expect("e"), "One");
    let slow = mgr
        .tab_navigate_with_options(
            &id,
            &tab_id,
            &format!("{base_url}/two"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_millis(250)),
                ..Default::default()
            },
        )
        .await;
    assert!(slow.is_err());
    let s3 = mgr.navigate(&id, &format!("{base_url}/three"), 1).await;
    assert_eq!(s3.expect("three").title, "Three");
    let tab2 = mgr.create_tab(&id, CreateTabRequest::default()).await;
    mgr.close_tab(&id, &tab2.expect("tab2").tab_id)
        .await
        .expect("close");
    mgr.destroy_instance(&id, false).await.expect("destroy");
    server.abort();
}

#[tokio::test]
async fn cdp_server_multi_navigate_with_iframes_lifo() {
    let (base_url, server) = spawn_http_server(|path| match path.as_str() {
        "/a" => ok_html(
            "<html><head><title>CdpA</title></head><body>\
             <iframe srcdoc='<p>c1</p>'></iframe><iframe srcdoc='<p>c2</p>'></iframe></body></html>",
        ),
        "/b" => ok_html("<html><head><title>CdpB</title></head><body>B</body></html>"),
        _ => (404, "missing".into(), None),
    })
    .await;

    let (url_a, url_b) = (format!("{base_url}/a"), format!("{base_url}/b"));
    let init = url_a.clone();
    let cdp = tokio::task::spawn_blocking(move || CdpServer::start_with_url(&init, 0))
        .await
        .expect("join")
        .expect("start_with_url");
    let (ws, _) = tokio_tungstenite::connect_async(&cdp.ws_url())
        .await
        .expect("ws");
    let (mut tx, mut rx) = ws.split();

    for (id, url, title) in [(1u64, &url_b, "CdpB"), (3u64, &url_a, "CdpA")] {
        let nav = format!(r#"{{"id":{id},"method":"Page.navigate","params":{{"url":"{url}"}}}}"#);
        tx.send(Message::Text(nav.into())).await.expect("nav");
        loop {
            if let Message::Text(t) = rx.next().await.expect("msg").expect("ok") {
                let v: serde_json::Value = serde_json::from_str(&t).expect("json");
                if v.get("id").and_then(|n| n.as_u64()) == Some(id) {
                    break;
                }
            }
        }
        let eval = format!(
            r#"{{"id":{},"method":"Runtime.evaluate","params":{{"expression":"document.title"}}}}"#,
            id + 1
        );
        tx.send(Message::Text(eval.into())).await.expect("eval");
        if let Message::Text(t) = rx.next().await.expect("eval").expect("ok") {
            assert!(t.contains(title), "expected {title} in {t}");
        }
    }

    let _ = tx.send(Message::Close(None)).await;
    tokio::task::spawn_blocking(move || drop(cdp))
        .await
        .expect("drop cdp");
    server.abort();
}
