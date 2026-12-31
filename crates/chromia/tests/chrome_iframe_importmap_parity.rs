//! Offline regression tests for Chrome 160 & Anti-Bot Parity Slice 5:
//! 1. Detached `<iframe>` returns `null` for `contentWindow` & `contentDocument`.
//! 2. Dynamically appended `<iframe srcdoc="...">` / `about:blank` fires `load` (`onload`).
//! 3. `<script type="importmap">` bare/prefix/scoped resolution with `<script type="module">`.
//! 4. Broken `<img>` dispatches `error` (`img.onerror`) and valid `<img>` dispatches `load`.
//! 5. Dedicated & Shared Worker `self` own/proto parity + profile locale isolation.
//! 6. `navigator.permissions.query` `.name` normalization, `navigator.storageBuckets`,
//!    and `navigator.userActivation.{isActive, hasBeenActive}`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use chromia::Page;
use chromia::page_interact::{ClickOptions, MouseButton};
use chromia::stealth::presets;

struct LocalHttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LocalHttpServer {
    fn start(routes: Vec<(String, &'static str, &'static str, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local test server");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("set nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        let (status, ctype, body) = routes
                            .iter()
                            .find(|(p, _, _, _)| p == path)
                            .map(|(_, s, ct, b)| (*s, *ct, b.as_slice()))
                            .unwrap_or((
                                "404 Not Found",
                                "text/plain; charset=utf-8",
                                b"not found".as_slice(),
                            ));
                        let header = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for LocalHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[tokio::test]
async fn detached_iframe_returns_null_and_dynamic_srcdoc_fires_onload() {
    let html = concat!(
        "<!doctype html><html><head><title>Iframe Parity</title></head>",
        "<body><iframe id=\"s1\"></iframe><iframe id=\"s2\"></iframe></body></html>"
    );
    let mut page = Page::with_profile(html, "https://example.com/", presets::chrome_160_macos())
        .await
        .expect("build page");

    let res = page
        .evaluate_json_with_options(
            r#"
            (async () => {
                // 0. Static DOM-order window[0..N]: accessing s2 BEFORE s1 must never shadow s1.
                const s1 = document.getElementById('s1');
                const s2 = document.getElementById('s2');
                const s2CwFirst = s2.contentWindow;
                const s1CwSecond = s1.contentWindow;
                const staticOrderOk = window.length === 2
                    && window[0] === s1CwSecond
                    && window[1] === s2CwFirst
                    && window[0] !== window[1];

                // 1. Detached iframe must return null for contentWindow & contentDocument.
                const detached = document.createElement('iframe');
                const detachedCw = detached.contentWindow;
                const detachedCd = detached.contentDocument;

                // 2. Pattern A: srcdoc + onload attached BEFORE appendChild.
                const f1 = document.createElement('iframe');
                f1.srcdoc = '<!doctype html><html><body><span id="a">hi-a</span><script>window.__ran = 1;</script></body></html>';
                const p1 = new Promise((resolve) => {
                    f1.onload = () => {
                        resolve({
                            ran: f1.contentWindow.__ran,
                            text: f1.contentDocument.getElementById('a')?.textContent,
                            distinctArray: f1.contentWindow.Array !== Array,
                        });
                    };
                });
                document.body.appendChild(f1);
                const appendOrderOk = window.length === 3
                    && window[0] === s1CwSecond
                    && window[1] === s2CwFirst
                    && window[2] === f1.contentWindow;

                // 3. Pattern B: appendChild FIRST, then attach onload in the same turn.
                const f2 = document.createElement('iframe');
                f2.srcdoc = '<!doctype html><html><body><p id="b">hi-b</p></body></html>';
                document.body.appendChild(f2);
                const p2 = new Promise((resolve) => {
                    f2.addEventListener('load', () => {
                        resolve(f2.contentDocument.getElementById('b')?.textContent);
                    });
                });

                // 4. Pattern C: about:blank dynamic iframe fires onload & nested outer.contentWindow[0].
                const f3 = document.createElement('iframe');
                document.body.appendChild(f3);
                const p3 = new Promise((resolve) => {
                    f3.onload = () => resolve(f3.contentWindow !== null);
                });
                const inner = f3.contentDocument.createElement('iframe');
                f3.contentDocument.body.appendChild(inner);
                const nestedFrameOk = f3.contentWindow.length === 1
                    && f3.contentWindow[0] === inner.contentWindow;

                const [r1, r2, r3] = await Promise.all([p1, p2, p3]);

                // 5. Removing an attached iframe clears contentWindow / contentDocument back to null.
                f1.remove();
                const afterRemoveCw = f1.contentWindow;
                const afterRemoveCd = f1.contentDocument;

                return {
                    staticOrderOk,
                    appendOrderOk,
                    nestedFrameOk,
                    detachedCwIsNull: detachedCw === null,
                    detachedCdIsNull: detachedCd === null,
                    r1,
                    r2,
                    r3,
                    afterRemoveCwIsNull: afterRemoveCw === null,
                    afterRemoveCdIsNull: afterRemoveCd === null,
                };
            })()
            "#,
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("iframe parity eval");

    assert_eq!(res["staticOrderOk"], true);
    assert_eq!(res["appendOrderOk"], true);
    assert_eq!(res["nestedFrameOk"], true);
    assert_eq!(res["detachedCwIsNull"], true);
    assert_eq!(res["detachedCdIsNull"], true);
    assert_eq!(res["r1"]["ran"], 1);
    assert_eq!(res["r1"]["text"], "hi-a");
    assert_eq!(res["r1"]["distinctArray"], true);
    assert_eq!(res["r2"], "hi-b");
    assert_eq!(res["r3"], true);
    assert_eq!(res["afterRemoveCwIsNull"], true);
    assert_eq!(res["afterRemoveCdIsNull"], true);
}

#[tokio::test]
async fn importmap_resolves_bare_prefix_and_scoped_es_modules() {
    let page_html = concat!(
        "<!doctype html><html><head><title>ImportMap Test</title>",
        "<script type=\"importmap\">{ malformed json should be ignored gracefully</script>",
        "<script type=\"importmap\">",
        "{\"imports\":{\"#entry\":\"/dist/entry.js\",\"lib/\":\"/vendor/lib/\"},",
        "\"scopes\":{\"/scoped/\":{\"#entry\":\"/dist/scoped.js\"}}}",
        "</script>",
        "<script type=\"module\">",
        "import { boot } from '#entry';",
        "import { add } from 'lib/math.js';",
        "import { fromScoped } from '/scoped/loader.js';",
        "window.__importMapResult = { boot: boot(), sum: add(19, 23), scoped: fromScoped() };",
        "</script>",
        "</head><body><div id=\"app\">ok</div><iframe src=\"/sub-iframe\"></iframe></body></html>"
    );

    let server = LocalHttpServer::start(vec![
        (
            "/".to_string(),
            "200 OK",
            "text/html; charset=utf-8",
            page_html.as_bytes().to_vec(),
        ),
        (
            "/sub-iframe".to_string(),
            "200 OK",
            "text/html; charset=utf-8",
            b"<!doctype html><html><body><script>window.__sub = 1;</script></body></html>".to_vec(),
        ),
        (
            "/dist/entry.js".to_string(),
            "200 OK",
            "application/javascript; charset=utf-8",
            b"export function boot() { return 'main-entry'; }".to_vec(),
        ),
        (
            "/dist/scoped.js".to_string(),
            "200 OK",
            "application/javascript; charset=utf-8",
            b"export function boot() { return 'scoped-entry'; }".to_vec(),
        ),
        (
            "/vendor/lib/math.js".to_string(),
            "200 OK",
            "application/javascript; charset=utf-8",
            b"export function add(a, b) { return a + b; }".to_vec(),
        ),
        (
            "/scoped/loader.js".to_string(),
            "200 OK",
            "application/javascript; charset=utf-8",
            b"import { boot } from '#entry'; export function fromScoped() { return boot(); }"
                .to_vec(),
        ),
    ]);

    let mut page = Page::navigate(&server.url("/"), presets::chrome_160_macos(), 3)
        .await
        .expect("navigate importmap page");

    // Creating and dropping a sibling Page (which runs `find_scripts` and
    // `set_document_url` for another URL) must NEVER clobber `page`'s import map.
    {
        let sibling = Page::with_profile(
            "<html><body><script>1;</script></body></html>",
            "https://sibling.test/",
            presets::chrome_160_macos(),
        )
        .await
        .expect("build sibling page");
        drop(sibling);
    }

    let res = page
        .evaluate_json_with_options(
            r#"
            (async () => {
                const dyn = await import('lib/math.js');
                return {
                    initial: window.__importMapResult,
                    dynSum: dyn.add(100, 23),
                };
            })()
            "#,
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("eval importmap result");

    assert_eq!(res["initial"]["boot"], "main-entry");
    assert_eq!(res["initial"]["sum"], 42);
    assert_eq!(res["initial"]["scoped"], "scoped-entry");
    assert_eq!(res["dynSum"], 123);

    // Warm reuse (`reload_html` -> `replace_dom`) onto a document without an
    // import map must clear the previous document's import map cleanly.
    page.reload_html(
        "<!doctype html><html><body>plain</body></html>",
        &server.url("/plain"),
    );
    let stale_err = page
        .evaluate_json_with_options(
            "(async () => { try { await import('#entry'); return false; } catch (_) { return true; } })()",
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("eval after reload_html");
    assert_eq!(stale_err, true);
}

#[tokio::test]
async fn broken_img_dispatches_error_and_valid_img_dispatches_load() {
    let valid_svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"64\" height=\"32\"></svg>";
    let page_html = "<!doctype html><html><head><title>Img Test</title></head><body></body></html>";

    let server = LocalHttpServer::start(vec![
        (
            "/".to_string(),
            "200 OK",
            "text/html; charset=utf-8",
            page_html.as_bytes().to_vec(),
        ),
        (
            "/ok.svg".to_string(),
            "200 OK",
            "image/svg+xml",
            valid_svg.to_vec(),
        ),
    ]);

    let mut page = Page::navigate(&server.url("/"), presets::chrome_160_macos(), 3)
        .await
        .expect("navigate img test page");

    let res = page
        .evaluate_json_with_options(
            r#"
            (async () => {
                // 1. Sannysoft order: set src BEFORE appending & attaching onerror (HTTP 404).
                const img404 = document.createElement('img');
                img404.src = '/definitely-missing.png';
                document.body.appendChild(img404);
                const p404 = new Promise((resolve) => {
                    img404.onerror = () => resolve({
                        nw: img404.naturalWidth,
                        nh: img404.naturalHeight,
                        complete: img404.complete,
                    });
                });

                // 2. Corrupt data: image URI must dispatch error & reject decode().
                const imgBadData = new Image();
                const pBadData = new Promise((resolve) => {
                    imgBadData.addEventListener('error', async () => {
                        let decodeErr = null;
                        try { await imgBadData.decode(); } catch (e) { decodeErr = e.name; }
                        resolve({
                            nw: imgBadData.naturalWidth,
                            nh: imgBadData.naturalHeight,
                            decodeErr,
                        });
                    });
                });
                imgBadData.src = 'data:image/png;base64,NOT_VALID_PNG_BYTES';

                // 3. Valid 1x1 PNG data URI must dispatch load with naturalWidth=1, naturalHeight=1.
                const imgDataOk = new Image();
                const pDataOk = new Promise((resolve) => {
                    imgDataOk.onload = () => resolve({
                        nw: imgDataOk.naturalWidth,
                        nh: imgDataOk.naturalHeight,
                        complete: imgDataOk.complete,
                    });
                });
                imgDataOk.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

                // 4. Valid HTTP SVG image must dispatch load with 64x32.
                const imgHttpOk = new Image();
                const pHttpOk = new Promise((resolve) => {
                    imgHttpOk.onload = () => resolve({
                        nw: imgHttpOk.naturalWidth,
                        nh: imgHttpOk.naturalHeight,
                    });
                });
                imgHttpOk.src = '/ok.svg';

                // 5. Non-ASCII img.src straddling UTF-8 byte index 5 must dispatch error without panicking.
                const imgUtf8 = new Image();
                const pUtf8 = new Promise((resolve) => {
                    imgUtf8.onerror = () => resolve({
                        nw: imgUtf8.naturalWidth,
                        nh: imgUtf8.naturalHeight,
                    });
                });
                imgUtf8.src = 'a中文';

                const imgUtf8Png = new Image();
                const pUtf8Png = new Promise((resolve) => {
                    imgUtf8Png.onerror = () => resolve({
                        nw: imgUtf8Png.naturalWidth,
                        nh: imgUtf8Png.naturalHeight,
                    });
                });
                imgUtf8Png.src = '图片.png';

                return {
                    http404: await p404,
                    badData: await pBadData,
                    dataOk: await pDataOk,
                    httpOk: await pHttpOk,
                    utf8Err: await pUtf8,
                    utf8PngErr: await pUtf8Png,
                };
            })()
            "#,
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("img events eval");

    assert_eq!(res["http404"]["nw"], 0);
    assert_eq!(res["http404"]["nh"], 0);
    assert_eq!(res["http404"]["complete"], true);
    assert_eq!(res["badData"]["nw"], 0);
    assert_eq!(res["badData"]["nh"], 0);
    assert_eq!(res["badData"]["decodeErr"], "EncodingError");
    assert_eq!(res["dataOk"]["nw"], 1);
    assert_eq!(res["dataOk"]["nh"], 1);
    assert_eq!(res["dataOk"]["complete"], true);
    assert_eq!(res["httpOk"]["nw"], 64);
    assert_eq!(res["httpOk"]["nh"], 32);
    assert_eq!(res["utf8Err"]["nw"], 0);
    assert_eq!(res["utf8Err"]["nh"], 0);
    assert_eq!(res["utf8PngErr"]["nw"], 0);
    assert_eq!(res["utf8PngErr"]["nh"], 0);
}

#[tokio::test]
async fn worker_scope_proto_placement_and_locale_isolation() {
    let html = "<!doctype html><html><head><title>Worker Parity</title></head><body></body></html>";
    let mut page = Page::with_profile(html, "https://example.com/", presets::chrome_160_macos())
        .await
        .expect("build page");

    let res = page
        .evaluate_json_with_options(
            r#"
            (async () => {
                const dwCode = `
                    const own = (k) => Object.prototype.hasOwnProperty.call(self, k);
                    const onWgs = (k) => Object.prototype.hasOwnProperty.call(WorkerGlobalScope.prototype, k);
                    const onDwgs = (k) => Object.prototype.hasOwnProperty.call(DedicatedWorkerGlobalScope.prototype, k);
                    const dn = new Intl.DisplayNames(undefined, { type: 'language' });
                    const lf = new Intl.ListFormat(undefined, { type: 'disjunction' });
                    const seg = new Intl.Segmenter();
                    const dtf = new Intl.DateTimeFormat();
                    const nf = new Intl.NumberFormat();
                    postMessage({
                        name: self.name,
                        ownFetch: own('fetch'),
                        ownNav: own('navigator'),
                        ownSetTimeout: own('setTimeout'),
                        ownAddEv: own('addEventListener'),
                        wgsFetch: onWgs('fetch'),
                        wgsNav: onWgs('navigator'),
                        wgsSetTimeout: onWgs('setTimeout'),
                        dwgsPostMessage: onDwgs('postMessage'),
                        dwgsOnmessage: onDwgs('onmessage'),
                        dwgsClose: onDwgs('close'),
                        dwgsName: onDwgs('name'),
                        callableFetch: typeof self.fetch === 'function',
                        callableSetTimeout: typeof self.setTimeout === 'function',
                        callableAddEv: typeof self.addEventListener === 'function',
                        dnEn: dn.of('en'),
                        dnLocale: dn.resolvedOptions().locale,
                        lfOut: lf.format(['0', '1']),
                        segLocale: seg.resolvedOptions().locale,
                        dtfLocale: dtf.resolvedOptions().locale,
                        nfLocale: nf.resolvedOptions().locale,
                        usd: (1).toLocaleString(undefined, { style: 'currency', currency: 'USD' }),
                    });
                `;
                const dwUrl = URL.createObjectURL(new Blob([dwCode], { type: 'application/javascript' }));
                const dw = new Worker(dwUrl, { name: 'parity-worker' });
                const dwRes = await new Promise((resolve, reject) => {
                    dw.onmessage = (e) => resolve(e.data);
                    dw.onerror = (e) => reject(new Error(e.message || 'dw error'));
                });
                dw.terminate();

                const swCode = `
                    self.onconnect = (e) => {
                        const port = e.ports[0];
                        const dn = new Intl.DisplayNames(undefined, { type: 'language' });
                        port.postMessage({
                            dnEn: dn.of('en'),
                            usd: (1).toLocaleString(undefined, { style: 'currency', currency: 'USD' }),
                        });
                    };
                `;
                const swUrl = URL.createObjectURL(new Blob([swCode], { type: 'application/javascript' }));
                const sw = new SharedWorker(swUrl, 'shared-parity');
                const swRes = await new Promise((resolve) => {
                    sw.port.onmessage = (e) => resolve(e.data);
                    sw.port.start();
                });

                return { dw: dwRes, sw: swRes };
            })()
            "#,
            true,
            Some(Duration::from_secs(10)),
        )
        .await
        .expect("worker parity eval");

    assert_eq!(res["dw"]["name"], "parity-worker");
    assert_eq!(res["dw"]["ownFetch"], false);
    assert_eq!(res["dw"]["ownNav"], false);
    assert_eq!(res["dw"]["ownSetTimeout"], false);
    assert_eq!(res["dw"]["ownAddEv"], false);
    assert_eq!(res["dw"]["wgsFetch"], true);
    assert_eq!(res["dw"]["wgsNav"], true);
    assert_eq!(res["dw"]["wgsSetTimeout"], true);
    assert_eq!(res["dw"]["dwgsPostMessage"], true);
    assert_eq!(res["dw"]["dwgsOnmessage"], true);
    assert_eq!(res["dw"]["dwgsClose"], true);
    assert_eq!(res["dw"]["dwgsName"], true);
    assert_eq!(res["dw"]["callableFetch"], true);
    assert_eq!(res["dw"]["callableSetTimeout"], true);
    assert_eq!(res["dw"]["callableAddEv"], true);
    assert_eq!(res["dw"]["dnEn"], "English");
    assert!(
        res["dw"]["dnLocale"]
            .as_str()
            .unwrap_or("")
            .starts_with("en")
    );
    assert_eq!(res["dw"]["lfOut"], "0 or 1");
    assert!(
        res["dw"]["segLocale"]
            .as_str()
            .unwrap_or("")
            .starts_with("en")
    );
    assert!(
        res["dw"]["dtfLocale"]
            .as_str()
            .unwrap_or("")
            .starts_with("en")
    );
    assert!(
        res["dw"]["nfLocale"]
            .as_str()
            .unwrap_or("")
            .starts_with("en")
    );
    assert_eq!(res["dw"]["usd"], "$1.00");
    assert_eq!(res["sw"]["dnEn"], "English");
    assert_eq!(res["sw"]["usd"], "$1.00");
}

#[tokio::test]
async fn permissions_name_normalization_storage_buckets_and_user_activation() {
    let html = concat!(
        "<!doctype html><html><head><title>Navigator Parity</title>",
        "<style>#go { width: 120px; height: 40px; }</style>",
        "</head><body><button id=\"go\" type=\"button\">Go</button></body></html>"
    );
    let mut page = Page::with_profile(html, "https://example.com/", presets::chrome_160_macos())
        .await
        .expect("build page");

    let before = page
        .evaluate_json_with_options(
            r#"
            (async () => {
                // StorageBucketManager.prototype methods must exist BEFORE first navigator.storageBuckets access.
                const eagerProtoOk = typeof StorageBucketManager.prototype.open === 'function'
                    && typeof StorageBucketManager.prototype.keys === 'function'
                    && typeof StorageBucketManager.prototype.delete === 'function';

                const cam = await navigator.permissions.query({ name: 'camera' });
                const mic = await navigator.permissions.query({ name: 'microphone' });
                const cr = await navigator.permissions.query({ name: 'clipboard-read' });
                const cw = await navigator.permissions.query({ name: 'clipboard-write' });
                const geo = await navigator.permissions.query({ name: 'geolocation' });
                const keys = await navigator.storageBuckets.keys();
                const bucket = await navigator.storageBuckets.open('drafts');

                let openSymErr = null;
                try {
                    await navigator.storageBuckets.open(Symbol('bad'));
                } catch (e) {
                    openSymErr = e.name;
                }
                let delSymErr = null;
                try {
                    await navigator.storageBuckets.delete(Symbol('bad'));
                } catch (e) {
                    delSymErr = e.name;
                }

                return {
                    eagerProtoOk,
                    cam: cam.name,
                    mic: mic.name,
                    cr: cr.name,
                    cw: cw.name,
                    geo: geo.name,
                    bucketsSameObject: navigator.storageBuckets === navigator.storageBuckets,
                    bucketsKeysIsArray: Array.isArray(keys),
                    bucketName: bucket.name,
                    openSymErr,
                    delSymErr,
                    isActiveBefore: navigator.userActivation.isActive,
                    hasBeenActiveBefore: navigator.userActivation.hasBeenActive,
                };
            })()
            "#,
            true,
            Some(Duration::from_secs(5)),
        )
        .await
        .expect("permissions & storageBuckets eval");

    assert_eq!(before["eagerProtoOk"], true);
    assert_eq!(before["cam"], "video_capture");
    assert_eq!(before["mic"], "audio_capture");
    assert_eq!(before["cr"], "clipboard_read");
    assert_eq!(before["cw"], "clipboard_write");
    assert_eq!(before["geo"], "geolocation");
    assert_eq!(before["bucketsSameObject"], true);
    assert_eq!(before["bucketsKeysIsArray"], true);
    assert_eq!(before["bucketName"], "drafts");
    assert_eq!(before["openSymErr"], "TypeError");
    assert_eq!(before["delSymErr"], "TypeError");
    assert_eq!(before["isActiveBefore"], false);
    assert_eq!(before["hasBeenActiveBefore"], false);

    // Trusted click activates both transient `isActive` and sticky `hasBeenActive`.
    page.click(&ClickOptions {
        selector: "#go".to_string(),
        button: MouseButton::Left,
        click_count: 1,
        humanize: false,
        timeout_ms: None,
    })
    .await
    .expect("click button");

    let after = page
        .evaluate_json(
            "({ isActive: navigator.userActivation.isActive, hasBeenActive: navigator.userActivation.hasBeenActive })",
        )
        .expect("read userActivation after click");
    assert_eq!(after["isActive"], true);
    assert_eq!(after["hasBeenActive"], true);
}
