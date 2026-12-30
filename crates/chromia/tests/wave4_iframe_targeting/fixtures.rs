//! Shared dual-origin local HTTP fixture servers and zero-footprint stealth
//! assertions for the Wave IV iframe targeting integration test suite.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub(crate) const STEALTH_AUDIT_JS: &str = r#"(() => {
  const forbiddenNames = ['_chromia','__chromia','__scriptErrors','__fetchLog','__cookieWrites','__jsCookies','__markGlobalsBaseline','__resetPageGlobals','__cancelAllListeners','__resetDomRegistries','__bgSetTimeout','__cancelAllTimers','__exportIndexedDB','__importIndexedDB','__bo_input_events','__keepLongTimersRefed','__drainCspViolations','__pendingNavigation','__bo_mark_trusted','Deno'];
  const ownKeys = Reflect.ownKeys(window);
  const strKeys = ownKeys.filter((k) => typeof k === 'string');
  const symKeys = ownKeys.filter((k) => typeof k === 'symbol');
  const leakedForbidden = forbiddenNames.filter((k) => k in window || strKeys.includes(k));
  const leakedPrefix = strKeys.filter((k) => k.startsWith('__bo_') || k.startsWith('__chromia') || k.startsWith('_chromia'));
  const leakedSymbols = symKeys.map((s) => Symbol.keyFor(s) || String(s)).filter((d) => d.includes('chromia') || d.includes('__bo_'));
  const cd = Object.getOwnPropertyDescriptor(Document.prototype, 'cookie');
  const cGet = cd && cd.get ? Function.prototype.toString.call(cd.get) : '';
  const cSet = cd && cd.set ? Function.prototype.toString.call(cd.set) : '';
  return JSON.stringify({
    leakedForbidden, leakedPrefix, leakedSymbols,
    cookieGetNative: cGet.includes('[native code]') && !cGet.includes('INSTRUMENT'),
    cookieSetNative: cSet.includes('[native code]') && !cSet.includes('INSTRUMENT'),
    onerrorUnpatched: window.onerror === null || window.onerror === undefined,
    fetchNative: Function.prototype.toString.call(window.fetch).includes('[native code]'),
    xhrOpenNative: Function.prototype.toString.call(XMLHttpRequest.prototype.open).includes('[native code]'),
    xhrSendNative: Function.prototype.toString.call(XMLHttpRequest.prototype.send).includes('[native code]'),
    fnOwnSymbols: {
      fetch: Object.getOwnPropertySymbols(window.fetch).length,
      xhrOpen: Object.getOwnPropertySymbols(XMLHttpRequest.prototype.open).length,
      xhrSend: Object.getOwnPropertySymbols(XMLHttpRequest.prototype.send).length,
    },
  });
})()"#;

pub(crate) fn assert_stealth_clean(raw: &str, label: &str) {
    let v: Value =
        serde_json::from_str(raw).unwrap_or_else(|e| panic!("{label}: invalid JSON ({e}): {raw}"));
    for k in ["leakedForbidden", "leakedPrefix", "leakedSymbols"] {
        assert_eq!(v[k], serde_json::json!([]), "{label} ({k}): {v}");
    }
    for k in [
        "cookieGetNative",
        "cookieSetNative",
        "onerrorUnpatched",
        "fetchNative",
        "xhrOpenNative",
        "xhrSendNative",
    ] {
        assert_eq!(v[k], true, "{label} ({k}): {v}");
    }
    assert_eq!(
        v["fnOwnSymbols"],
        serde_json::json!({ "fetch": 0, "xhrOpen": 0, "xhrSend": 0 }),
        "{label}: {v}"
    );
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<(String, String, String)> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            for line in String::from_utf8_lossy(&raw[..pos]).lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v.trim().parse().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end + content_len
        {
            break;
        }
    }
    let end = header_end?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("GET").to_string();
    let path = first.next().unwrap_or("/").to_string();
    let body = String::from_utf8_lossy(&raw[end..(end + content_len).min(raw.len())]).to_string();
    Some((method, path, body))
}

async fn write_http_ok(stream: &mut tokio::net::TcpStream, ct: &str, extra: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}

const XO_CHECKOUT_HTML: &str = r#"<!doctype html><html><head><title>Cross-Origin Auth</title>
<style>body{margin:0;height:1800px;} #email,#card,#pay-btn{display:block;width:180px;height:32px;margin:10px;} #scroll-box{width:200px;height:80px;overflow:auto;} #scroll-inner{height:500px;}</style>
</head><body>
  <h2 id="xo-title">Secure Cross-Origin Payment</h2>
  <form id="pay-form">
    <input id="email" type="text" value="stale@example.com" />
    <input id="card" type="text" value="" />
    <button id="pay-btn" type="submit">Pay Now</button>
  </form>
  <div id="scroll-box"><div id="scroll-inner">Terms of service</div></div>
  <div id="pay-status">ready</div>
  <script>
    window.__xoEvents = { clickTrusted: false, inputTrusted: false, wheelTrusted: false, submits: 0 };
    const emailEl = document.getElementById('email'), cardEl = document.getElementById('card');
    emailEl.addEventListener('input', (e) => { if (e.isTrusted) window.__xoEvents.inputTrusted = true; });
    cardEl.addEventListener('input', (e) => { if (e.isTrusted) window.__xoEvents.inputTrusted = true; });
    window.addEventListener('wheel', (e) => { if (e.isTrusted) window.__xoEvents.wheelTrusted = true; });
    document.getElementById('pay-btn').addEventListener('click', (e) => { if (e.isTrusted) window.__xoEvents.clickTrusted = true; });
    document.getElementById('pay-form').addEventListener('submit', async (e) => {
      e.preventDefault(); window.__xoEvents.submits++;
      const res = await fetch('/api/login', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ user: emailEl.value, card: cardEl.value }),
      });
      const data = await res.json();
      setTimeout(() => {
        const b = document.createElement('div');
        b.id = 'login-ok'; b.textContent = 'paid:' + data.user + ':' + data.last4;
        document.getElementById('pay-status').appendChild(b);
      }, 30);
    });
  </script>
</body></html>"#;

const SAME_PANEL_HTML: &str = r#"<!doctype html><html><head><style>body{margin:0;height:1400px;}</style></head><body>
  <h2 id="same-heading">Same-Origin Panel</h2>
  <input id="same-input" type="text" /><button id="same-btn" type="button">Apply</button>
  <div id="same-out"></div>
  <script>
    window.__sameReady = 'from-same'; window.__sameTrusted = { click: false, wheel: false };
    window.addEventListener('wheel', (e) => { if (e.isTrusted) window.__sameTrusted.wheel = true; });
    document.getElementById('same-btn').addEventListener('click', (e) => {
      if (e.isTrusted) window.__sameTrusted.click = true;
      setTimeout(() => {
        const d = document.createElement('span');
        d.id = 'same-done'; d.textContent = 'applied:' + document.getElementById('same-input').value;
        document.getElementById('same-out').appendChild(d);
      }, 30);
    });
  </script>
</body></html>"#;

const OUTER_HTML: &str = r#"<!doctype html><html><head><style>body{margin:0;} #inner{position:absolute;left:20px;top:30px;width:260px;height:160px;}</style></head>
<body><p id="outer-label">Outer Frame</p><iframe id="inner" name="innerFrame" src="/inner"></iframe></body></html>"#;

const INNER_HTML: &str = r#"<!doctype html><html><head><style>body{margin:0;} #nested-btn{width:120px;height:32px;}</style></head><body>
  <input id="nested-in" type="text" value="" /><button id="nested-btn" type="button">Nested Go</button>
  <div id="nested-out">initial</div>
  <script>
    window.__nestedClicked = false;
    document.getElementById('nested-btn').addEventListener('click', (e) => {
      window.__nestedClicked = Boolean(e.isTrusted);
      document.getElementById('nested-out').textContent = 'nested:' + document.getElementById('nested-in').value;
    });
  </script>
</body></html>"#;

const ADV_WIDGET_HTML: &str = r#"<!doctype html><html><head><style>
body{margin:0;} .drop{width:140px;height:32px} .drop .menu{display:none} .drop:hover .menu{display:block}
</style></head><body>
  <div class="drop" id="drop">Trigger<div class="menu" id="menu">Revealed</div></div>
  <input id="f1" type="text" value="seed" />
  <input id="f2" type="text" value="" />
  <input id="f3" type="text" value="" />
  <select id="tier"><option value="free">Free</option><option value="pro">Pro Plan</option><option value="ent">Enterprise</option></select>
  <input id="up" type="file" />
  <script>
    window.__adv = { hovered: false, spaceKey: null, ctrlA: false, selectedVal: null, fileChanged: false, fileName: '', fileValue: '' };
    document.getElementById('drop').addEventListener('mouseenter', (e) => { if (e.isTrusted) window.__adv.hovered = true; });
    document.getElementById('f1').addEventListener('keydown', (e) => {
      if (e.isTrusted && e.key === ' ') window.__adv.spaceKey = e.code;
      if (e.isTrusted && e.ctrlKey && e.key.toLowerCase() === 'a') window.__adv.ctrlA = true;
    });
    document.getElementById('tier').addEventListener('change', (e) => {
      if (e.isTrusted) window.__adv.selectedVal = e.target.value;
    });
    document.getElementById('up').addEventListener('change', (e) => {
      if (e.isTrusted) window.__adv.fileChanged = true;
      window.__adv.fileName = e.target.files[0] ? e.target.files[0].name : '';
      window.__adv.fileValue = e.target.value;
    });
  </script>
</body></html>"#;

pub(crate) struct DualPortServers {
    parent_addr: SocketAddr,
    auth_addr: SocketAddr,
    pub(crate) login_posts: Arc<AtomicUsize>,
    stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    _thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for DualPortServers {
    fn drop(&mut self) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl DualPortServers {
    pub(crate) fn start() -> Self {
        let login_posts = Arc::new(AtomicUsize::new(0));
        let login_counter = Arc::clone(&login_posts);
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();

        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("build fixture server runtime");
            rt.block_on(async move {
                let auth_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind port B");
                let auth_addr = auth_listener.local_addr().unwrap();
                let parent_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind port A");
                let parent_addr = parent_listener.local_addr().unwrap();
                let _ = addr_tx.send((parent_addr, auth_addr));

                let auth_task = tokio::spawn(async move {
                    while let Ok((mut stream, _)) = auth_listener.accept().await {
                        let posts = Arc::clone(&login_counter);
                        tokio::spawn(async move {
                            let Some((method, path, body_in)) = read_http_request(&mut stream).await
                            else {
                                return;
                            };
                            let (ct, body) = match (method.as_str(), path.as_str()) {
                                ("POST", "/api/login") => {
                                    posts.fetch_add(1, Ordering::SeqCst);
                                    let p: Value =
                                        serde_json::from_str(&body_in).unwrap_or(Value::Null);
                                    let user = p["user"].as_str().unwrap_or("anon");
                                    let card = p["card"].as_str().unwrap_or("");
                                    let last4 = &card[card.len().saturating_sub(4)..];
                                    (
                                        "application/json",
                                        serde_json::json!({ "ok": true, "user": user, "last4": last4 })
                                            .to_string(),
                                    )
                                }
                                (_, "/checkout-v2") => (
                                    "text/html; charset=utf-8",
                                    r#"<!doctype html><html><body><h2 id="xo-title">Cross-Origin V2</h2></body></html>"#
                                        .to_string(),
                                ),
                                (_, "/xo-adv") => ("text/html; charset=utf-8", ADV_WIDGET_HTML.to_string()),
                                _ => ("text/html; charset=utf-8", XO_CHECKOUT_HTML.to_string()),
                            };
                            write_http_ok(&mut stream, ct, "", &body).await;
                        });
                    }
                });

                let auth_url = format!("http://{auth_addr}/checkout");
                let parent_task = tokio::spawn(async move {
                    while let Ok((mut stream, _)) = parent_listener.accept().await {
                        let auth_url = auth_url.clone();
                        tokio::spawn(async move {
                            let Some((_m, path, _)) = read_http_request(&mut stream).await else {
                                return;
                            };
                            let (extra, body) = match path.as_str() {
                                "/same" => ("", SAME_PANEL_HTML.to_string()),
                                "/same-v2" => (
                                    "",
                                    r#"<!doctype html><html><body><h2 id="same-heading">Same-Origin V2</h2></body></html>"#
                                        .to_string(),
                                ),
                                "/outer" => ("", OUTER_HTML.to_string()),
                                "/inner" => ("", INNER_HTML.to_string()),
                                "/csp-host" => (
                                    "Content-Security-Policy: script-src 'none'; frame-src 'self'\r\n",
                                    r#"<!doctype html><html><body><iframe id="csp-outer" name="cspOuter" src="/csp-outer"></iframe></body></html>"#
                                        .to_string(),
                                ),
                                "/csp-outer" => (
                                    "",
                                    r#"<!doctype html><html><body><iframe id="csp-inner" name="cspInner" src="/csp-inner"></iframe></body></html>"#
                                        .to_string(),
                                ),
                                "/csp-inner" => (
                                    "",
                                    r#"<!doctype html><html><body><p id="csp-msg">csp-nested-ok</p></body></html>"#
                                        .to_string(),
                                ),
                                "/same-adv" => ("", ADV_WIDGET_HTML.to_string()),
                                "/adv-host" => (
                                    "",
                                    format!(
                                        r#"<!doctype html><html><head><style>
  body {{ margin: 0; position: relative; }}
  #same-adv {{ position: absolute; left: 50px; top: 40px; width: 320px; height: 220px; }}
  #xo-adv {{ position: absolute; left: 110px; top: 280px; width: 320px; height: 220px; }}
</style></head><body>
  <iframe id="same-adv" name="sameAdv" src="/same-adv"></iframe>
  <iframe id="xo-adv" name="xoAdv" src="http://{auth_addr}/xo-adv"></iframe>
</body></html>"#
                                    ),
                                ),
                                _ => (
                                    "",
                                    format!(
                                        r#"<!doctype html><html><head><title>Wave IV Multi-Frame Host</title>
  <style>
    body {{ margin: 0; position: relative; height: 1600px; }} h1 {{ margin: 0; }}
    #same-frame {{ position: absolute; left: 10px; top: 10px; width: 320px; height: 200px; }}
    #outer {{ position: absolute; left: 10px; top: 240px; width: 340px; height: 220px; }}
    #xo-auth {{ position: absolute; left: 120px; top: 90px; width: 420px; height: 320px; }}
    #inline-doc {{ position: absolute; left: 20px; top: 500px; width: 280px; height: 140px; }}
  </style></head><body>
  <h1 id="main-h1">Parent Application</h1>
  <iframe id="same-frame" name="samePanel" src="/same"></iframe>
  <iframe id="outer" name="outerFrame" src="/outer"></iframe>
  <iframe id="xo-auth" name="authCheckout" src="{auth_url}"></iframe>
  <iframe id="inline-doc" name="srcdocBox" srcdoc="<!doctype html><html><body><p id='sd-msg'>inline-srcdoc</p><script>window.__srcdocVal = 77;</script></body></html>"></iframe>
</body></html>"#
                                    ),
                                ),
                            };
                            write_http_ok(&mut stream, "text/html; charset=utf-8", extra, &body)
                                .await;
                        });
                    }
                });

                let _ = stop_rx.await;
                auth_task.abort();
                parent_task.abort();
            });
        });

        let (parent_addr, auth_addr) = addr_rx.recv().expect("fixture server addresses");
        Self {
            parent_addr,
            auth_addr,
            login_posts,
            stop_tx: Some(stop_tx),
            _thread: Some(thread),
        }
    }

    pub(crate) fn parent_url(&self) -> String {
        format!("http://{}/", self.parent_addr)
    }

    pub(crate) fn auth_origin(&self) -> String {
        format!("http://{}", self.auth_addr)
    }
}
