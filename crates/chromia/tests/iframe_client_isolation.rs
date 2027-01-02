//! Regression tests for Wave 3 Defect 1: `ChildIframe::from_srcdoc` and
//! `ChildIframe::from_url` MUST reuse the parent's `HttpClient` so materializing
//! `<iframe>` elements never clobbers the thread-local `FETCH_CLIENT` CookieJar
//! or proxy configuration for subsequent `fetch()` / `wait_for_spa()` calls.

use chromia::dom::node::NodeId;
use chromia::host::manager::{CreateInstanceRequest, InstanceManager, NavigateOptions};
use chromia::iframe::ChildIframe;
use chromia::net::HttpClient;
use chromia::profile_store::{PersistedCookie, PersistedState};
use chromia::stealth::presets;
use chromia::{Page, SpaWaitOptions};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

async fn write_http(
    stream: &mut tokio::net::TcpStream,
    status: &str,
    content_type: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
    let _ = stream.flush().await;
}

async fn read_req_target_and_cookie(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, String)> {
    let mut buf = vec![0u8; 8192];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    if n == 0 {
        return None;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let target = req
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let cookie = req
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
        .unwrap_or("")
        .to_string();
    Some((target, cookie))
}

struct LocalServer {
    base_url: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl LocalServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_loop = seen.clone();
        let stop = Arc::new(Notify::new());
        let stop_loop = stop.clone();

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_loop.notified() => break,
                    res = listener.accept() => {
                        let Ok((mut stream, _)) = res else { break; };
                        let seen = seen_loop.clone();
                        tokio::spawn(async move {
                            let Some((path, cookie)) = read_req_target_and_cookie(&mut stream).await else { return; };
                            seen.lock().unwrap().push((path.clone(), cookie.clone()));
                            let has_auth = cookie.contains("auth_token=secret_httponly") && cookie.contains("ct0=csrf_tok_123");
                            match path.as_str() {
                                "/page-with-iframes" => {
                                    // Mirrors x.com/home Run B: iframes (srcdoc, src, empty, javascript:)
                                    // materialize during build BEFORE the 260ms authenticated fetch fires.
                                    let html = r#"<!doctype html><html><head><title>Iframe Auth App</title></head><body>
                                      <iframe srcdoc="<p>inline child</p><script>window.__childRan = true;</script>"></iframe>
                                      <iframe src="/child-frame"></iframe>
                                      <iframe src="/empty-frame"></iframe>
                                      <iframe src="javascript:void(0)"></iframe>
                                      <div id="root"></div>
                                      <script>
                                        setTimeout(() => {
                                          fetch('/authed-api').then(r => r.json().then(d => ({ status: r.status, data: d }))).then(res => {
                                            const el = document.createElement('div');
                                            el.id = 'authed-result';
                                            el.setAttribute('data-ok', String(res.status === 200 && res.data.cookie_ok));
                                            el.textContent = res.status === 200 ? 'authed-ok' : ('auth-failed-' + res.status);
                                            document.getElementById('root').appendChild(el);
                                          });
                                        }, 260);
                                      </script></body></html>"#;
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", html).await;
                                }
                                "/child-frame" => {
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", "<!doctype html><html><body><span id='cf'>frame</span></body></html>").await;
                                }
                                "/empty-frame" => {
                                    write_http(&mut stream, "200 OK", "text/html; charset=utf-8", "").await;
                                }
                                "/authed-api" => {
                                    if has_auth {
                                        write_http(&mut stream, "200 OK", "application/json", r#"{"cookie_ok":true}"#).await;
                                    } else {
                                        write_http(&mut stream, "401 Unauthorized", "application/json", r#"{"cookie_ok":false}"#).await;
                                    }
                                }
                                _ => write_http(&mut stream, "404 Not Found", "text/plain", "not found").await,
                            }
                        });
                    }
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            seen,
            stop,
            task,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.task.await;
    }
}

fn auth_state(domain: &str) -> PersistedState {
    let mk = |name: &str, value: &str, http_only: bool| PersistedCookie {
        name: name.into(),
        value: value.into(),
        domain: domain.into(),
        path: "/".into(),
        expires: None,
        secure: false,
        http_only,
        same_site: Some("Lax".into()),
        host_only: true,
    };
    PersistedState {
        cookies: vec![
            mk("auth_token", "secret_httponly", true),
            mk("ct0", "csrf_tok_123", false),
        ],
        ..Default::default()
    }
}

#[tokio::test]
async fn iframe_srcdoc_and_src_preserve_cookie_jar_with_and_without_spa_wait() {
    let server = LocalServer::start().await;
    let mgr = InstanceManager::new(4);
    mgr.create_instance(CreateInstanceRequest {
        instance_id: Some("iframe-cookie-inst".into()),
        profile: Some(presets::chrome_160_linux()),
        initial_state: Some(auth_state("127.0.0.1")),
        ..Default::default()
    })
    .await
    .expect("create instance");

    // 1. With SpaWaitOptions (`has_spa_wait = true`, exact x.com/home Run B sequence):
    //    iframes materialize during build BEFORE the 260ms authenticated fetch fires.
    let wait = SpaWaitOptions {
        wait_for_selector: Some("#authed-result[data-ok='true']".into()),
        ..Default::default()
    };
    let snap = mgr
        .navigate_with_options(
            "iframe-cookie-inst",
            &server.url("/page-with-iframes"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(10)),
                wait: Some(wait),
                ..Default::default()
            },
        )
        .await
        .expect("authenticated post-iframe fetch must succeed with SpaWaitOptions");
    assert_eq!(snap.title, "Iframe Auth App");
    assert_eq!(
        mgr.query_text("iframe-cookie-inst", "#authed-result")
            .await
            .unwrap()
            .as_deref(),
        Some("authed-ok")
    );

    // Post-navigation evaluate fetch must ALSO retain the isolated CookieJar.
    let status = mgr
        .evaluate_with_options(
            "iframe-cookie-inst",
            "fetch('/authed-api').then(r => String(r.status))",
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("post-nav authed fetch");
    assert_eq!(status, "200");

    // 2. Without SpaWaitOptions (default navigation path): post-build fetch must
    //    still retain the isolated CookieJar after iframe materialization.
    let snap2 = mgr
        .navigate_with_options(
            "iframe-cookie-inst",
            &server.url("/page-with-iframes"),
            NavigateOptions {
                max_iterations: 1,
                timeout: Some(Duration::from_secs(10)),
                ..Default::default()
            },
        )
        .await
        .expect("default navigate with iframes");
    assert_eq!(snap2.title, "Iframe Auth App");
    let status2 = mgr
        .evaluate_with_options(
            "iframe-cookie-inst",
            "fetch('/authed-api').then(r => String(r.status))",
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("post-default-nav authed fetch");
    assert_eq!(status2, "200");

    mgr.destroy_instance("iframe-cookie-inst", false)
        .await
        .unwrap();
    server.shutdown().await;
}

struct ConnectProxy {
    proxy_url: String,
    connects: Arc<Mutex<Vec<String>>>,
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl ConnectProxy {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let connects = Arc::new(Mutex::new(Vec::new()));
        let connects_loop = connects.clone();
        let stop = Arc::new(Notify::new());
        let stop_loop = stop.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop_loop.notified() => break,
                    res = listener.accept() => {
                        let Ok((mut client, _)) = res else { break; };
                        let connects = connects_loop.clone();
                        tokio::spawn(async move {
                            let mut head = Vec::with_capacity(512);
                            let mut tmp = [0u8; 256];
                            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                                let n = client.read(&mut tmp).await.unwrap_or(0);
                                if n == 0 { return; }
                                head.extend_from_slice(&tmp[..n]);
                            }
                            let head_str = String::from_utf8_lossy(&head);
                            let Some(target) = head_str.lines().next()
                                .and_then(|l| l.strip_prefix("CONNECT "))
                                .and_then(|r| r.split_whitespace().next())
                                .map(ToString::to_string)
                            else {
                                let _ = client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\n\r\n").await;
                                return;
                            };
                            connects.lock().unwrap().push(target.clone());
                            let Ok(mut upstream) = tokio::net::TcpStream::connect(&target).await else {
                                let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
                                return;
                            };
                            let _ = client.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n").await;
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
                        });
                    }
                }
            }
        });
        Self {
            proxy_url: format!("http://{addr}"),
            connects,
            stop,
            task,
        }
    }

    async fn shutdown(self) {
        self.stop.notify_waiters();
        let _ = self.task.await;
    }
}

#[tokio::test]
async fn iframe_materialization_preserves_proxy_and_cookies_in_fetch_client() {
    let origin = LocalServer::start().await;
    let proxy = ConnectProxy::start().await;
    let profile = presets::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, Some(&proxy.proxy_url))
        .expect("build proxied isolated HttpClient");
    let state = auth_state("127.0.0.1");

    let wait = SpaWaitOptions {
        wait_for_selector: Some("#authed-result[data-ok='true']".into()),
        ..Default::default()
    };
    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &origin.url("/page-with-iframes"),
        profile,
        client,
        Some(&state),
        1,
        Some(Duration::from_secs(10)),
        Some(&wait),
    )
    .await
    .expect("proxied page with iframes must preserve proxy & cookies");

    assert_eq!(page.text_of("#authed-result").as_deref(), Some("authed-ok"));

    // Post-build JS fetch via evaluate_with_options must STILL route through the proxy.
    let eval_res = page
        .evaluate_with_options(
            "fetch('/authed-api').then(r => r.json()).then(d => String(d.cookie_ok))",
            true,
            Duration::from_secs(5),
        )
        .await
        .expect("post-iframe proxied eval fetch");
    assert_eq!(eval_res, "true");

    let connects = proxy.connects.lock().unwrap().clone();
    assert!(
        connects.len() >= 2,
        "expected HTTP CONNECT proxy to carry both page/iframe and post-iframe fetches; saw {connects:?}"
    );
    let hits = origin.seen.lock().unwrap().clone();
    assert!(
        hits.iter()
            .filter(|(t, c)| t == "/authed-api" && c.contains("auth_token=secret_httponly"))
            .count()
            >= 2,
        "expected both wait_for_spa and post-nav fetches to carry isolated cookie; saw {hits:?}"
    );

    proxy.shutdown().await;
    origin.shutdown().await;
}

#[tokio::test]
async fn child_iframe_from_url_empty_html_without_stealth_profile_does_not_panic() {
    let server = LocalServer::start().await;
    let profile = presets::chrome_160_linux();
    let client = HttpClient::new_isolated(&profile, None).expect("build isolated client");
    {
        let jar_arc = client.cookies();
        let mut jar = jar_arc.lock().unwrap();
        jar.import_cookies(&auth_state("127.0.0.1").cookies);
    }

    // Passing `stealth_profile = None` on an empty-body iframe previously panicked
    // at `stealth_profile.unwrap()` and clobbered FETCH_CLIENT.
    let _child = ChildIframe::from_url(
        NodeId::from_raw(1),
        &server.url("/empty-frame"),
        &client,
        None,
        Duration::from_secs(5),
    )
    .await
    .expect("empty-html iframe with stealth_profile=None must not panic");

    let active = chromia::js_runtime::extensions::fetch_ext::fetch_client()
        .expect("FETCH_CLIENT must remain installed");
    let parsed = url::Url::parse(&server.url("/authed-api")).unwrap();
    let cookies = active.cookies_for_url(&parsed).await.unwrap_or_default();
    assert!(
        cookies.contains("auth_token=secret_httponly"),
        "FETCH_CLIENT must still share the isolated CookieJar; got {cookies:?}"
    );

    server.shutdown().await;
}
