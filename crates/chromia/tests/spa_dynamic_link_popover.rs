//! Integration tests for Gap 2 generic Web Platform standards:
//! 1. HTML §4.2.4 dynamic `<link rel="stylesheet">` loading (`load`/`error`
//!    events, CSS cascade/`document.styleSheets` update, `__pendingScripts`
//!    SPA-wait integration, deduplication, and `HTMLLinkElement.href` URL
//!    resolution).
//! 2. CSS Selectors Level 4 state pseudo-classes (`:popover-open`, `:modal`,
//!    `:fullscreen`, `:open`, `:autofill`, `:user-valid`, `:user-invalid`,
//!    `:defined`, `:picture-in-picture`) and WHATWG HTML §6.12 Popover API
//!    (`HTMLElement.prototype.{popover, showPopover, hidePopover, togglePopover}`).

use chromia::net::HttpClient;
use chromia::stealth::presets;
use chromia::{Page, SpaWaitOptions};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// Spawn a minimal HTTP/1.1 fixture server on a dedicated OS thread with per-path
/// hit counting so tests can verify dynamic `<link rel="stylesheet">` fetch counts.
fn spawn_css_fixture_server(
    entries: &[(&str, &str, &str)],
    dyn_css_hits: Arc<AtomicUsize>,
) -> String {
    let routes: HashMap<String, (String, String)> = entries
        .iter()
        .map(|(p, ct, b)| ((*p).to_string(), ((*ct).to_string(), (*b).to_string())))
        .collect();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let routes = Arc::new(routes);
            let _ = tx.send(format!("http://127.0.0.1:{port}"));
            while let Ok((mut stream, _)) = listener.accept().await {
                let routes = Arc::clone(&routes);
                let dyn_css_hits = Arc::clone(&dyn_css_hits);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .split('?')
                        .next()
                        .unwrap_or("/");
                    if path == "/dynamic.css" {
                        dyn_css_hits.fetch_add(1, Ordering::SeqCst);
                    }
                    let resp = match routes.get(path) {
                        Some((ct, body)) => format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        ),
                        None => {
                            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                .to_string()
                        }
                    };
                    let _ = stream.write_all(resp.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
    });
    rx.recv().expect("fixture server startup")
}

fn page_json(page: &mut Page, expr: &str) -> Value {
    let raw = page.evaluate(expr).unwrap();
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

#[tokio::test]
async fn css_selectors_level4_and_html_popover_api() {
    let html = r#"<!DOCTYPE html>
<html>
<body>
    <button id="anchor">Open</button>
    <div id="pop" popover="auto">Hello Popover</div>
    <div id="plain">Plain</div>
    <details id="det" open><summary>S</summary>Body</details>
    <details id="det-closed"><summary>S</summary>Body</details>
    <dialog id="dlg" open>Hi</dialog>
    <x-unregistered id="unk"></x-unregistered>
</body>
</html>"#;

    let mut page = Page::from_html_with_url(
        html,
        "https://popover.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page");

    let v = page_json(
        &mut page,
        r#"JSON.stringify((() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }

            // 1. Chrome-accurate descriptors, arities & brand checks
            const p = HTMLElement.prototype;
            const popDesc = Object.getOwnPropertyDescriptor(p, 'popover');
            const descriptors = {
                getFn: typeof popDesc.get === 'function',
                setFn: typeof popDesc.set === 'function',
                enumerable: popDesc.enumerable,
                configurable: popDesc.configurable,
                showLen: p.showPopover.length,
                hideLen: p.hidePopover.length,
                toggleLen: p.togglePopover.length,
                brandGet: errName(() => popDesc.get.call({})),
                brandShow: errName(() => p.showPopover.call({})),
                brandHide: errName(() => p.hidePopover.call({})),
                brandToggle: errName(() => p.togglePopover.call({})),
            };

            // 2. Enumerated `popover` attribute reflection (Chrome 148 parity)
            const tmp = document.createElement('div');
            const reflect = { init: tmp.popover };
            tmp.popover = ''; reflect.empty = tmp.popover; reflect.emptyAttr = tmp.getAttribute('popover');
            tmp.popover = 'AUTO'; reflect.upperAuto = tmp.popover;
            tmp.popover = 'hint'; reflect.hint = tmp.popover;
            tmp.popover = 'manual'; reflect.manual = tmp.popover;
            tmp.popover = 'bogus'; reflect.bogus = tmp.popover; reflect.bogusAttr = tmp.getAttribute('popover');
            tmp.popover = null; reflect.afterNull = tmp.popover; reflect.hasAttrNull = tmp.hasAttribute('popover');

            // 3. Error paths (NotSupportedError & InvalidStateError)
            const plain = document.getElementById('plain');
            const disconn = document.createElement('div');
            disconn.popover = 'auto';
            const errors = {
                plainShow: errName(() => plain.showPopover()),
                plainHide: errName(() => plain.hidePopover()),
                plainToggle: errName(() => plain.togglePopover()),
                disconnShow: errName(() => disconn.showPopover()),
                disconnHide: errName(() => disconn.hidePopover()),
            };

            // 4. Live showPopover / hidePopover / togglePopover + :popover-open + events
            const anchor = document.getElementById('anchor');
            const pop = document.getElementById('pop');
            const evLog = [];
            let cancelNextBefore = false;
            pop.addEventListener('beforetoggle', (e) => {
                evLog.push(`before:${e.oldState}->${e.newState}:c=${e.cancelable}`);
                if (cancelNextBefore) e.preventDefault();
            });
            pop.addEventListener('toggle', (e) => {
                evLog.push(`toggle:${e.oldState}->${e.newState}:c=${e.cancelable}`);
            });

            const initiallyOpen = pop.matches(':popover-open');
            // Cancel opening via beforetoggle.preventDefault()
            cancelNextBefore = true;
            pop.showPopover({ source: anchor });
            const openAfterCancel = pop.matches(':popover-open');
            cancelNextBefore = false;

            // Open normally
            pop.showPopover({ source: anchor });
            const openAfterShow = pop.matches(':popover-open');
            const openMatchesColonOpen = pop.matches(':open');
            const qsPopoverOpenId = document.querySelector(':popover-open')?.id || null;

            // Hide normally
            pop.hidePopover();
            const openAfterHide = pop.matches(':popover-open');

            // togglePopover variants (undefined, null, boolean, { force })
            const t1 = pop.togglePopover();
            const m1 = pop.matches(':popover-open');
            const t2 = pop.togglePopover({ force: true });
            const t3 = pop.togglePopover(false);
            const m3 = pop.matches(':popover-open');
            const t4 = pop.togglePopover(null);
            const m4 = pop.matches(':popover-open');
            const t5 = pop.togglePopover({ force: false });
            const m5 = pop.matches(':popover-open');

            // 5. CSS Selectors Level 4 pseudo-classes (no SyntaxError!)
            const l4 = {
                modal: plain.matches(':modal'),
                fullscreen: plain.matches(':fullscreen'),
                autofill: plain.matches(':autofill'),
                webkitAutofill: plain.matches(':-webkit-autofill'),
                userValid: plain.matches(':user-valid'),
                userInvalid: plain.matches(':user-invalid'),
                pip: plain.matches(':picture-in-picture'),
                definedDiv: plain.matches(':defined'),
                definedUnknown: document.getElementById('unk').matches(':defined'),
                openDetails: document.getElementById('det').matches(':open'),
                closedDetails: document.getElementById('det-closed').matches(':open'),
                openDialog: document.getElementById('dlg').matches(':open'),
            };

            return {
                descriptors,
                reflect,
                errors,
                initiallyOpen,
                openAfterCancel,
                openAfterShow,
                openMatchesColonOpen,
                qsPopoverOpenId,
                openAfterHide,
                toggle: { t1, m1, t2, t3, m3, t4, m4, t5, m5 },
                evLog,
                l4,
            };
        })())"#,
    );

    assert_eq!(
        v["descriptors"],
        serde_json::json!({
            "getFn": true,
            "setFn": true,
            "enumerable": true,
            "configurable": true,
            "showLen": 0,
            "hideLen": 0,
            "toggleLen": 0,
            "brandGet": "TypeError",
            "brandShow": "TypeError",
            "brandHide": "TypeError",
            "brandToggle": "TypeError",
        })
    );
    assert_eq!(
        v["reflect"],
        serde_json::json!({
            "init": null,
            "empty": "auto",
            "emptyAttr": "",
            "upperAuto": "auto",
            "hint": "hint",
            "manual": "manual",
            "bogus": "manual",
            "bogusAttr": "bogus",
            "afterNull": null,
            "hasAttrNull": false,
        })
    );
    assert_eq!(
        v["errors"],
        serde_json::json!({
            "plainShow": "NotSupportedError",
            "plainHide": "NotSupportedError",
            "plainToggle": "NotSupportedError",
            "disconnShow": "InvalidStateError",
            "disconnHide": "OK",
        })
    );
    assert_eq!(v["initiallyOpen"], false);
    assert_eq!(v["openAfterCancel"], false);
    assert_eq!(v["openAfterShow"], true);
    assert_eq!(v["openMatchesColonOpen"], true);
    assert_eq!(v["qsPopoverOpenId"], "pop");
    assert_eq!(v["openAfterHide"], false);
    assert_eq!(
        v["toggle"],
        serde_json::json!({
            "t1": true,
            "m1": true,
            "t2": true,
            "t3": false,
            "m3": false,
            "t4": true,
            "m4": true,
            "t5": false,
            "m5": false,
        })
    );
    assert_eq!(
        v["evLog"][0],
        serde_json::json!("before:closed->open:c=true")
    );
    assert_eq!(
        v["evLog"][1],
        serde_json::json!("before:closed->open:c=true")
    );
    assert_eq!(
        v["evLog"][2],
        serde_json::json!("toggle:closed->open:c=false")
    );
    assert_eq!(
        v["l4"],
        serde_json::json!({
            "modal": false,
            "fullscreen": false,
            "autofill": false,
            "webkitAutofill": false,
            "userValid": false,
            "userInvalid": false,
            "pip": false,
            "definedDiv": true,
            "definedUnknown": false,
            "openDetails": true,
            "closedDetails": false,
            "openDialog": true,
        })
    );
}

#[tokio::test]
async fn dynamic_link_stylesheet_loading_events_cascade_and_href_resolution() {
    let html = r#"<!DOCTYPE html>
<html>
<head>
    <link id="init-css" rel="stylesheet" href="/init.css">
    <link id="preload-js" rel="modulepreload" href="/mod.js">
</head>
<body>
    <div id="box" class="dyn-box">Box</div>
    <div id="app"></div>
    <script>
        window.__res = {
            initHref: document.getElementById('init-css').href,
            initAttr: document.getElementById('init-css').getAttribute('href'),
            preloadHref: document.getElementById('preload-js').href,
            sheetsBefore: document.styleSheets.length,
            okLoads: 0,
            okErrors: 0,
            missingLoads: 0,
            missingErrors: 0,
            done: false,
        };

        // Mimic Vite __vite__preload: append <link rel="stylesheet"> and await load/error.
        function loadCss(href, onOk, onErr) {
            return new Promise((resolve) => {
                const l = document.createElement('link');
                l.rel = '  StyleSheet  ';
                l.href = href;
                l.addEventListener('load', () => { onOk(); resolve('load'); });
                l.addEventListener('error', () => { onErr(); resolve('error'); });
                document.head.appendChild(l);
                // Re-appending the same element must NOT trigger a duplicate fetch/load.
                document.head.appendChild(l);
            });
        }

        Promise.all([
            loadCss('/dynamic.css', () => window.__res.okLoads++, () => window.__res.okErrors++),
            loadCss('/missing.css', () => window.__res.missingLoads++, () => window.__res.missingErrors++),
            // #6 regressions: media="print", disabled=true, and detached-while-in-flight must NOT apply CSS
            new Promise((resolve) => {
                const lp = document.createElement('link');
                lp.rel = 'stylesheet';
                lp.media = 'print';
                lp.href = '/ignored.css';
                lp.addEventListener('load', () => resolve('print-load'));
                document.head.appendChild(lp);
            }),
            // A disabled one is not even loaded, so it hears nothing.
            new Promise((resolve) => {
                const ld = document.createElement('link');
                ld.rel = 'stylesheet';
                ld.disabled = true;
                ld.href = '/ignored.css';
                ld.addEventListener('load', () => resolve('disabled-load'));
                document.head.appendChild(ld);
                setTimeout(() => resolve('disabled-silent'), 200);
            }),
            new Promise((resolve) => {
                const lr = document.createElement('link');
                lr.rel = 'stylesheet';
                lr.href = '/ignored.css';
                lr.addEventListener('load', () => resolve('detached-load'));
                document.head.appendChild(lr);
                lr.remove();
            }),
        ]).then(([okOutcome, missOutcome, printOut, disOut, detOut]) => {
            window.__res.okOutcome = okOutcome;
            window.__res.missOutcome = missOutcome;
            window.__res.gatedOutcomes = [printOut, disOut, detOut];
            window.__res.sheetsAfter = document.styleSheets.length;
            const cs = getComputedStyle(document.getElementById('box'));
            window.__res.dynColor = cs.color;
            window.__res.dynWidth = cs.width;
            window.__res.ignoredBg = cs.backgroundColor;
            const h1 = document.createElement('h1');
            h1.textContent = 'hydrated-after-css';
            document.getElementById('app').appendChild(h1);
            window.__res.done = true;
        });
    </script>
</body>
</html>"#;

    let dyn_hits = Arc::new(AtomicUsize::new(0));
    let base = spawn_css_fixture_server(
        &[
            ("/", "text/html; charset=utf-8", html),
            (
                "/init.css",
                "text/css; charset=utf-8",
                ".init { display: block; }",
            ),
            (
                "/dynamic.css",
                "text/css; charset=utf-8",
                ".dyn-box { color: rgb(12, 34, 56); width: 222px; }",
            ),
            (
                "/ignored.css",
                "text/css; charset=utf-8",
                ".dyn-box { background-color: rgb(255, 0, 0); }",
            ),
        ],
        Arc::clone(&dyn_hits),
    );

    let profile = presets::chrome_160_macos();
    let client = HttpClient::new(&profile).unwrap();
    let wait = SpaWaitOptions {
        wait_for_selector: None,
        wait_for_function: None,
        wait_for_network_idle_ms: Some(300),
        ..Default::default()
    };

    let mut page = Page::navigate_with_client_state_budget_and_wait(
        &format!("{base}/"),
        profile,
        client,
        None,
        1,
        Some(Duration::from_secs(10)),
        Some(&wait),
    )
    .await
    .expect("navigate fixture");

    let v = page_json(&mut page, "JSON.stringify(window.__res)");
    assert_eq!(
        v["done"], true,
        "expected Vite-style CSS preload to finish: {v}"
    );
    assert_eq!(v["initHref"], format!("{base}/init.css"));
    assert_eq!(v["initAttr"], "/init.css");
    assert_eq!(v["preloadHref"], format!("{base}/mod.js"));
    assert_eq!(v["okOutcome"], "load");
    assert_eq!(v["missOutcome"], "error");
    assert_eq!(v["okLoads"], 1);
    assert_eq!(v["okErrors"], 0);
    assert_eq!(v["missingLoads"], 0);
    assert_eq!(v["missingErrors"], 1);
    assert!(
        v["sheetsAfter"].as_u64().unwrap() > v["sheetsBefore"].as_u64().unwrap(),
        "dynamic stylesheet must register into document.styleSheets: {v}"
    );
    assert_eq!(v["dynColor"], "rgb(12, 34, 56)");
    assert_eq!(v["dynWidth"], "222px");
    assert_eq!(
        v["gatedOutcomes"],
        serde_json::json!(["print-load", "disabled-silent", "detached-load"])
    );
    assert_ne!(
        v["ignoredBg"], "rgb(255, 0, 0)",
        "media=print / disabled / detached <link> must NOT inject CSS: {v}"
    );
    assert_eq!(
        v["sheetsAfter"].as_u64().unwrap(),
        v["sheetsBefore"].as_u64().unwrap() + 1,
        "only /dynamic.css (not gated links) should be added to document.styleSheets: {v}"
    );
    assert_eq!(
        page.evaluate("document.querySelector('h1')?.textContent || ''")
            .unwrap(),
        "hydrated-after-css"
    );
    assert_eq!(
        dyn_hits.load(Ordering::SeqCst),
        1,
        "re-appending the same <link> element must deduplicate fetches"
    );
}

#[tokio::test]
async fn popover_disconnect_and_layout_attr_invalidation() {
    let html = r#"<!DOCTYPE html>
<html>
<head>
    <style>details:open { color: rgb(40, 50, 60); }</style>
</head>
<body>
    <div id="wrap"><div id="pop" popover="auto">Pop</div></div>
    <div id="tgt" class="target">Target</div>
    <details id="det"><summary>S</summary>D</details>
</body>
</html>"#;

    let mut page = Page::from_html_with_url(
        html,
        "https://popover-r1.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page");

    let v = page_json(
        &mut page,
        r#"JSON.stringify((() => {
            const wrap = document.getElementById('wrap');
            const pop = document.getElementById('pop');
            let detachedHideEvents = 0;
            pop.addEventListener('beforetoggle', () => { if (!pop.isConnected) detachedHideEvents++; });
            pop.addEventListener('toggle', () => { if (!pop.isConnected) detachedHideEvents++; });

            // 1. Disconnect direct popover: clears popover_open, hidePopover while detached is no-op,
            //    and re-inserting does NOT resurrect :popover-open.
            pop.showPopover();
            const openBeforeRemove = pop.matches(':popover-open');
            pop.remove();
            pop.hidePopover();
            wrap.appendChild(pop);
            const openAfterReinsert = pop.matches(':popover-open');

            // 2. Disconnect ancestor of open popover: clears descendant popover_open too.
            pop.showPopover();
            wrap.remove();
            document.body.appendChild(wrap);
            const openAfterAncestorReinsert = pop.matches(':popover-open');

            // 3. removeAttribute('popover') clears popover_open so re-adding does NOT resurrect it.
            pop.showPopover();
            const openBeforeRemoveAttr = pop.matches(':popover-open');
            pop.removeAttribute('popover');
            pop.setAttribute('popover', 'auto');
            const openAfterReaddAttr = pop.matches(':popover-open');

            // 4. Mutating <style media="print"> invalidates cached rules & updates getComputedStyle.
            const styleEl = document.createElement('style');
            styleEl.textContent = '.target { color: rgb(10, 20, 30); }';
            document.head.appendChild(styleEl);
            const tgt = document.getElementById('tgt');
            const colorBeforeMedia = getComputedStyle(tgt).color;
            styleEl.setAttribute('media', 'print');
            const colorPrintMedia = getComputedStyle(tgt).color;
            styleEl.removeAttribute('media');
            const colorAfterRemoveMedia = getComputedStyle(tgt).color;

            // 5. Mutating details[open] invalidates layout/style cache for :open rules.
            const det = document.getElementById('det');
            const detClosedColor = getComputedStyle(det).color;
            det.setAttribute('open', '');
            const detOpenColor = getComputedStyle(det).color;
            det.removeAttribute('open');
            const detReclosedColor = getComputedStyle(det).color;

            return {
                openBeforeRemove,
                detachedHideEvents,
                openAfterReinsert,
                openAfterAncestorReinsert,
                openBeforeRemoveAttr,
                openAfterReaddAttr,
                colorBeforeMedia,
                colorPrintMedia,
                colorAfterRemoveMedia,
                detClosedColor,
                detOpenColor,
                detReclosedColor,
            };
        })())"#,
    );

    assert_eq!(v["openBeforeRemove"], true);
    assert_eq!(v["detachedHideEvents"], 0);
    assert_eq!(v["openAfterReinsert"], false);
    assert_eq!(v["openAfterAncestorReinsert"], false);
    assert_eq!(v["openBeforeRemoveAttr"], true);
    assert_eq!(v["openAfterReaddAttr"], false);
    assert_eq!(v["colorBeforeMedia"], "rgb(10, 20, 30)");
    assert_eq!(v["colorPrintMedia"], "rgb(0, 0, 0)");
    assert_eq!(v["colorAfterRemoveMedia"], "rgb(10, 20, 30)");
    assert_eq!(v["detClosedColor"], "rgb(0, 0, 0)");
    assert_eq!(v["detOpenColor"], "rgb(40, 50, 60)");
    assert_eq!(v["detReclosedColor"], "rgb(0, 0, 0)");
}

#[tokio::test]
async fn native_path2d_and_css_scope_selector() {
    let html = r#"<!DOCTYPE html>
<html>
<body>
    <div id="a">
        <div id="b">
            <span id="s1"></span>
            <div id="nested-sticky" data-sticky-height="--sticky-header-height"></div>
        </div>
        <span id="s2"></span>
        <div id="direct-sticky" data-sticky-height="--sticky-header-height"></div>
    </div>
    <div id="host"></div>
</body>
</html>"#;

    let mut page = Page::from_html_with_url(
        html,
        "https://path2d-scope.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page");

    let v = page_json(
        &mut page,
        r#"JSON.stringify((() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }

            // 1. Native Path2D Chrome-148 surface & descriptors
            const C = Path2D;
            const P = C.prototype;
            const methods = [
                ['addPath', 1], ['arc', 5], ['arcTo', 5], ['bezierCurveTo', 6],
                ['closePath', 0], ['ellipse', 7], ['lineTo', 2], ['moveTo', 2],
                ['quadraticCurveTo', 4], ['rect', 4], ['roundRect', 4],
            ];
            const methodParity = methods.every(([k, len]) => {
                const d = Object.getOwnPropertyDescriptor(P, k);
                return d && d.enumerable === true && d.configurable === true && d.writable === true
                    && typeof d.value === 'function' && d.value.length === len
                    && Function.prototype.toString.call(d.value) === `function ${k}() { [native code] }`;
            });
            const surface = {
                ctorNative: Function.prototype.toString.call(C) === 'function Path2D() { [native code] }',
                ctorLen: C.length,
                tag: P[Symbol.toStringTag],
                protoIsObject: Object.getPrototypeOf(P) === Object.prototype,
                ctorProtoIsFn: Object.getPrototypeOf(C) === Function.prototype,
                methodParity,
                ownCount: Object.getOwnPropertyNames(P).length,
            };

            // 2. Path2D construction, drawing, cloning, addPath, and exact WebIDL errors
            const p = new Path2D();
            p.moveTo(0, 0);
            p.lineTo(10, 10);
            p.quadraticCurveTo(15, 5, 20, 10);
            p.bezierCurveTo(25, 0, 30, 20, 35, 10);
            p.arcTo(40, 10, 40, 20, 5);
            p.arc(50, 50, 10, 0, Math.PI);
            p.ellipse(60, 60, 12, 8, 0.25, 0, Math.PI * 2);
            p.rect(0, 0, 20, 20);
            p.roundRect(0, 0, 40, 30, [4, { x: 6, y: 2 }]);
            p.closePath();

            const svgP = new Path2D('M0 0 L10 10 H20 V20 C25 25 30 30 35 20 S45 10 50 20 Q55 25 60 20 T70 20 A10 10 0 0180 30 Z');
            const badSvg = new Path2D('not valid svg');
            const cloned = new Path2D(p);
            cloned.addPath(svgP, { a: 2, d: 2, e: 5, f: 6 });
            cloned.addPath(cloned); // self-add must not borrow-panic
            cloned.addPath(badSvg, new DOMMatrix());

            const pathErrors = {
                noNew: errName(() => Path2D()),
                brand: errName(() => P.moveTo.call({}, 0, 0)),
                addPath0: errName(() => p.addPath()),
                addPathBad: errName(() => p.addPath({})),
                addPathBadMat: errName(() => p.addPath(p, 123)),
                addPathConflict: errName(() => p.addPath(p, { a: 1, m11: 2 })),
                arcNeg: errName(() => p.arc(0, 0, -1, 0, 1)),
                arcToNeg: errName(() => p.arcTo(0, 0, 1, 1, -1)),
                ellipseNegRx: errName(() => p.ellipse(0, 0, -1, 1, 0, 0, 1)),
                ellipseNegRy: errName(() => p.ellipse(0, 0, 1, -1, 0, 0, 1)),
                roundRectNeg: errName(() => p.roundRect(0, 0, 10, 10, -1)),
                roundRect0: errName(() => p.roundRect(0, 0, 10, 10, [])),
                roundRect5: errName(() => p.roundRect(0, 0, 10, 10, [1, 2, 3, 4, 5])),
                moveTo1: errName(() => p.moveTo(1)),
                nonFiniteOk: errName(() => { p.moveTo(NaN, 1); p.arc(NaN, 0, -1, 0, 1); p.roundRect(0, 0, 10, 10, NaN); }),
            };

            // 3. CSS Selectors Level 4 :scope across Element, Document, Fragment, ShadowRoot, matches, closest
            const a = document.getElementById('a');
            const b = document.getElementById('b');
            const s1 = document.getElementById('s1');
            const frag = document.createDocumentFragment();
            const fd = document.createElement('div');
            frag.appendChild(fd);
            const sr = document.getElementById('host').attachShadow({ mode: 'open' });
            const sd = document.createElement('div');
            sr.appendChild(sd);

            const scope = {
                elDirect: Array.from(a.querySelectorAll(':scope > span')).map((x) => x.id),
                elDesc: Array.from(a.querySelectorAll(':scope span')).map((x) => x.id),
                elSelf: a.querySelector(':scope'),
                elIs: Array.from(a.querySelectorAll(':is(:scope > div) > span')).map((x) => x.id),
                stickyDirect: a.querySelector(':scope > [data-sticky-height="--sticky-header-height"]')?.id ?? null,
                docSelf: document.querySelector(':scope')?.tagName ?? null,
                docBody: document.querySelector(':scope > body')?.tagName ?? null,
                docDirectDiv: document.querySelector(':scope > div'),
                fragDirect: frag.querySelector(':scope > div'),
                srDirect: sr.querySelector(':scope > div'),
                matchesSelf: a.matches(':scope'),
                matchesParent: b.matches('div > :scope'),
                matchesNotSelf: b.matches(':scope > span'),
                closestSelf: s1.closest(':scope')?.id ?? null,
                closestParentNotScope: s1.closest('div:scope'),
            };

            return { surface, pathErrors, scope };
        })())"#,
    );

    assert_eq!(
        v["surface"],
        serde_json::json!({
            "ctorNative": true, "ctorLen": 0, "tag": "Path2D",
            "protoIsObject": true, "ctorProtoIsFn": true,
            "methodParity": true, "ownCount": 12,
        })
    );
    assert_eq!(
        v["pathErrors"],
        serde_json::json!({
            "noNew": "TypeError", "brand": "TypeError",
            "addPath0": "TypeError", "addPathBad": "TypeError",
            "addPathBadMat": "TypeError", "addPathConflict": "TypeError",
            "arcNeg": "IndexSizeError", "arcToNeg": "IndexSizeError",
            "ellipseNegRx": "IndexSizeError", "ellipseNegRy": "IndexSizeError",
            "roundRectNeg": "RangeError", "roundRect0": "RangeError",
            "roundRect5": "RangeError", "moveTo1": "TypeError",
            "nonFiniteOk": "OK",
        })
    );
    assert_eq!(
        v["scope"],
        serde_json::json!({
            "elDirect": ["s2"], "elDesc": ["s1", "s2"], "elSelf": null,
            "elIs": ["s1"], "stickyDirect": "direct-sticky",
            "docSelf": "HTML", "docBody": "BODY", "docDirectDiv": null,
            "fragDirect": null, "srDirect": null,
            "matchesSelf": true, "matchesParent": true, "matchesNotSelf": false,
            "closestSelf": "s1", "closestParentNotScope": null,
        })
    );

    // 4. Verify [Exposed=(Window,Worker)] native Path2D inside a DedicatedWorker
    page.evaluate_async(
        r#"(() => {
            const src = `
                const p = new Path2D('M0 0 L10 10 Z');
                p.roundRect(1, 2, 10, 10, 3);
                postMessage(JSON.stringify({
                    native: Function.prototype.toString.call(Path2D) === 'function Path2D() { [native code] }',
                    isInst: p instanceof Path2D,
                }));
            `;
            const u = URL.createObjectURL(new Blob([src], { type: 'text/javascript' }));
            const w = new Worker(u);
            w.onmessage = (e) => { window.__wPath2D = e.data; w.terminate(); URL.revokeObjectURL(u); };
            w.onerror = (e) => { window.__wPath2D = JSON.stringify({ err: e.message }); w.terminate(); URL.revokeObjectURL(u); };
        })()"#,
        Duration::from_secs(5),
    )
    .await
    .expect("worker Path2D check");
    let wv = page_json(&mut page, "window.__wPath2D || '{}'");
    assert_eq!(wv, serde_json::json!({ "native": true, "isInst": true }));
}
