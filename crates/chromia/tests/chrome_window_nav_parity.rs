//! Offline regression tests for Chrome 160 & Anti-Bot Parity — Slice 4:
//! 1. Real `window.navigation` singleton (`Navigation`, `NavigationHistoryEntry`,
//!    `NavigationCurrentEntryChangeEvent`, `navigate`/`reload`/`traverseTo`/
//!    `back`/`forward`/`updateCurrentEntry`, `history` sync) + 200/10s
//!    `history.{pushState,replaceState}` IPC flood throttle.
//! 2. `window.chrome` configurable data descriptor (`writable/enumerable/configurable`),
//!    realistic `chrome.csi()`, and monotonic transport-accurate `chrome.loadTimes()`
//!    (`https` vs `http` vs `about:blank`).
//! 3. Iframe `location.ancestorOrigins`, live `window.length` & `window[0..N]`
//!    for static and removed iframes, and `EventTarget.prototype` inheritance
//!    for `addEventListener`/`removeEventListener`/`dispatchEvent`.
//! 4. `window.open()` popup blocking without vs with transient user activation,
//!    Window `on*` handlers (`onerror`, `ondevicemotion`, `ondeviceorientation`,
//!    `ondeviceorientationabsolute`), and modern Window methods.
//! 5. `document.timeline`, `document.pictureInPictureEnabled`,
//!    `Document.parseHTMLUnsafe`, `Element.prototype.{setHTMLUnsafe, getHTML}`,
//!    and in-place `document.write()` relative to `document.currentScript`.

use std::sync::{Arc, Mutex};

use chromia::Page;
use chromia::host::ClickOptions;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_macos;
use chromia::tab_context::{
    SharedBrowserContext, TabContextBinding, TabHostCallbacks, WindowOpenRequest,
};
use serde_json::Value;

#[derive(Debug, Default)]
struct OpenRecorder {
    opens: Mutex<Vec<WindowOpenRequest>>,
}

impl TabHostCallbacks for OpenRecorder {
    fn on_window_open(&self, req: WindowOpenRequest) {
        self.opens.lock().unwrap().push(req);
    }
    fn on_tab_close(&self, _tab_id: &str) {}
    fn on_tab_focus(&self, _tab_id: &str) {}
}

#[tokio::test]
async fn navigation_singleton_history_sync_and_ipc_flood_throttle() {
    let mut page = Page::from_html_with_url(
        "<!doctype html><html><body><h1>Nav</h1></body></html>",
        "https://app.test/home",
        Some(chrome_160_macos()),
    )
    .await
    .unwrap();

    let res: Value = page
        .evaluate_json_with_options(
            r#"(async () => {
                const events = [];
                navigation.addEventListener('currententrychange', (e) => {
                    events.push({
                        kind: 'listener',
                        navType: e.navigationType,
                        fromUrl: e.from ? e.from.url : null,
                        isChangeEvent: e instanceof NavigationCurrentEntryChangeEvent,
                    });
                });
                let onChangeHits = 0;
                navigation.oncurrententrychange = () => { onChangeHits++; };

                const e0 = navigation.currentEntry;
                const initOk = navigation instanceof Navigation
                    && navigation instanceof EventTarget
                    && navigation === window.navigation
                    && navigation.transition === null
                    && e0 instanceof NavigationHistoryEntry
                    && e0 instanceof EventTarget
                    && navigation.entries().length === 1
                    && navigation.entries()[0] === e0
                    && e0.url === 'https://app.test/home'
                    && e0.index === 0
                    && e0.sameDocument === true
                    && e0.getState() === undefined
                    && typeof e0.id === 'string' && e0.id.length === 36
                    && typeof e0.key === 'string' && e0.key.length === 36
                    && navigation.canGoBack === false
                    && navigation.canGoForward === false;

                history.pushState({ h: 1 }, '', '/step1');
                const e1 = navigation.currentEntry;
                const afterPush = navigation.entries().length === 2
                    && e1.url === 'https://app.test/step1'
                    && e1.index === 1
                    && e1.key !== e0.key
                    && navigation.canGoBack === true
                    && navigation.canGoForward === false;

                const e1Key = e1.key;
                const e1Id = e1.id;
                history.replaceState({ h: '1b' }, '', '/step1b');
                const e1b = navigation.currentEntry;
                const afterReplace = navigation.entries().length === 2
                    && e1b.url === 'https://app.test/step1b'
                    && e1b.key === e1Key
                    && e1b.id !== e1Id;

                navigation.updateCurrentEntry({ state: { navVal: 42 } });
                const st1 = navigation.currentEntry.getState();
                st1.navVal = 999;
                const stateClonedOk = navigation.currentEntry.getState().navVal === 42
                    && history.state.h === '1b';

                const nav2 = await navigation.navigate('/step2', { state: { page: 2 } }).finished;
                const afterNav2 = nav2.url === 'https://app.test/step2'
                    && nav2.index === 2
                    && nav2.getState().page === 2
                    && location.pathname === '/step2';

                const backEntry = await navigation.back().finished;
                const backOk = backEntry.index === 1
                    && location.pathname === '/step1b'
                    && navigation.canGoForward === true;

                const fwdEntry = await navigation.forward().finished;
                const fwdOk = fwdEntry.index === 2 && location.pathname === '/step2';

                const trav0 = await navigation.traverseTo(e0.key).finished;
                const travOk = trav0.index === 0 && location.pathname === '/home';

                let badKeyErr = '';
                try {
                    await navigation.traverseTo('no-such-key').finished;
                } catch (err) {
                    badKeyErr = err.name;
                }

                // Throwing option getters must propagate synchronously (not be swallowed).
                const catchThrow = (fn) => { try { fn(); return ''; } catch (e) { return e.name + ':' + e.message; } };
                const throwNavHistory = catchThrow(() => navigation.navigate('/t', {
                    get history() { throw new RangeError('boom-hist'); }
                }));
                const throwNavState = catchThrow(() => navigation.navigate('/t', {
                    get state() { throw new RangeError('boom-state'); }
                }));
                const throwReloadState = catchThrow(() => navigation.reload({
                    get state() { throw new RangeError('boom-reload'); }
                }));

                // IPC flood protection: 200 pushState/replaceState calls max per 10s
                // (2 calls already used above, so at most 198 more should apply).
                // Real Chrome/Blink silently ignores call 201+ without throwing or
                // mutating `location` / `history.state` / `navigation.currentEntry`.
                let applied = 0;
                let throttledErr = '';
                let entryIdAtCap = '';
                for (let i = 0; i < 250; i++) {
                    try {
                        history.replaceState({ floodIdx: i }, '', '#flood-' + i);
                        if (location.hash === '#flood-' + i) {
                            applied++;
                            entryIdAtCap = navigation.currentEntry.id;
                        }
                    } catch (err) {
                        throttledErr = err.name;
                        break;
                    }
                }
                const finalHash = location.hash;
                const finalStateIdx = history.state ? history.state.floodIdx : -1;
                const navUnchangedAfterCap = navigation.currentEntry.id === entryIdAtCap;

                // Rebrowser `ipcFloodingProtection` probe shape in a fresh iframe:
                // 300 rapid `replaceState({ i }, '')` calls must NOT throw and must
                // stop applying at `i === 200`.
                const iframe = document.createElement('iframe');
                document.body.appendChild(iframe);
                const fw = iframe.contentWindow;
                let rebrowserErr = '';
                for (let i = 1; i <= 300; i++) {
                    try {
                        fw.history.replaceState({ i }, '');
                    } catch (err) {
                        rebrowserErr = err.name;
                        break;
                    }
                }
                const rebrowserApplied = fw.history.state ? fw.history.state.i : 0;

                return {
                    initOk,
                    afterPush,
                    afterReplace,
                    stateClonedOk,
                    afterNav2,
                    backOk,
                    fwdOk,
                    travOk,
                    badKeyErr,
                    throwNavHistory,
                    throwNavState,
                    throwReloadState,
                    eventCount: events.length,
                    onChangeHits,
                    firstEvent: events[0],
                    applied,
                    throttledErr,
                    finalHash,
                    finalStateIdx,
                    navUnchangedAfterCap,
                    rebrowserErr,
                    rebrowserApplied,
                };
            })()"#,
            true,
            None,
        )
        .await
        .unwrap();

    assert_eq!(res["initOk"], true, "init: {res}");
    assert_eq!(res["afterPush"], true, "push: {res}");
    assert_eq!(res["afterReplace"], true, "replace: {res}");
    assert_eq!(res["stateClonedOk"], true, "state clone: {res}");
    assert_eq!(res["afterNav2"], true, "navigate: {res}");
    assert_eq!(res["backOk"], true, "back: {res}");
    assert_eq!(res["fwdOk"], true, "forward: {res}");
    assert_eq!(res["travOk"], true, "traverseTo: {res}");
    assert_eq!(res["badKeyErr"], "InvalidStateError");
    assert_eq!(res["throwNavHistory"], "RangeError:boom-hist");
    assert_eq!(res["throwNavState"], "RangeError:boom-state");
    assert_eq!(res["throwReloadState"], "RangeError:boom-reload");
    assert_eq!(res["firstEvent"]["navType"], "push");
    assert_eq!(res["firstEvent"]["isChangeEvent"], true);
    assert!(res["onChangeHits"].as_u64().unwrap() >= 6);
    assert_eq!(res["applied"], 198, "throttle cap: {res}");
    assert_eq!(
        res["throttledErr"], "",
        "Blink silently ignores call 201+: {res}"
    );
    assert_eq!(res["finalHash"], "#flood-197");
    assert_eq!(res["finalStateIdx"], 197);
    assert_eq!(res["navUnchangedAfterCap"], true);
    assert_eq!(res["rebrowserErr"], "");
    assert_eq!(res["rebrowserApplied"], 200);
}

#[tokio::test]
async fn chrome_descriptor_csi_and_transport_accurate_load_times() {
    let mut https_page = Page::from_html_with_url(
        "<!doctype html><html><body>HTTPS</body></html>",
        "https://secure.test/index",
        Some(chrome_160_macos()),
    )
    .await
    .unwrap();
    let https_res: Value = https_page
        .evaluate_json(
            r#"(() => {
                const desc = Object.getOwnPropertyDescriptor(window, 'chrome');
                const csi = chrome.csi();
                const lt = chrome.loadTimes();
                return {
                    writable: desc.writable,
                    enumerable: desc.enumerable,
                    configurable: desc.configurable,
                    startEInt: Number.isInteger(csi.startE),
                    onloadTInt: Number.isInteger(csi.onloadT),
                    onloadGeStart: csi.onloadT >= csi.startE,
                    pageTPlausible: csi.pageT > 0 && csi.pageT < 60000,
                    tran: csi.tran,
                    monotonic: lt.requestTime <= lt.startLoadTime
                        && lt.startLoadTime <= lt.commitLoadTime
                        && lt.commitLoadTime <= lt.finishDocumentLoadTime
                        && lt.finishDocumentLoadTime <= lt.finishLoadTime,
                    connectionInfo: lt.connectionInfo,
                    npn: lt.npnNegotiatedProtocol,
                    spdy: lt.wasFetchedViaSpdy,
                };
            })()"#,
        )
        .unwrap();
    assert_eq!(https_res["writable"], true);
    assert_eq!(https_res["enumerable"], true);
    assert_eq!(https_res["configurable"], true);
    assert_eq!(https_res["startEInt"], true);
    assert_eq!(https_res["onloadTInt"], true);
    assert_eq!(https_res["onloadGeStart"], true);
    assert_eq!(https_res["pageTPlausible"], true);
    assert_eq!(https_res["tran"], 15);
    assert_eq!(https_res["monotonic"], true);
    assert_eq!(https_res["connectionInfo"], "h2");
    assert_eq!(https_res["npn"], "h2");
    assert_eq!(https_res["spdy"], true);

    let mut http_page = Page::from_html_with_url(
        "<!doctype html><html><body>HTTP</body></html>",
        "http://plain.test/index",
        Some(chrome_160_macos()),
    )
    .await
    .unwrap();
    let http_res: Value = http_page
        .evaluate_json(
            r#"(() => {
                const lt = chrome.loadTimes();
                return {
                    connectionInfo: lt.connectionInfo,
                    npn: lt.npnNegotiatedProtocol,
                    spdy: lt.wasFetchedViaSpdy,
                    wasNpn: lt.wasNpnNegotiated,
                };
            })()"#,
        )
        .unwrap();
    assert_eq!(http_res["connectionInfo"], "http/1.1");
    assert_eq!(http_res["npn"], "http/1.1");
    assert_eq!(http_res["spdy"], false);
    assert_eq!(http_res["wasNpn"], false);
}

#[tokio::test]
async fn iframe_ancestor_origins_live_window_length_and_event_target_inheritance() {
    let mut page = Page::from_html_with_url(
        r#"<!doctype html><html><body>
            <iframe id="f1" srcdoc="<p>one</p><iframe id='inner' srcdoc='<p>nested</p>'></iframe>"></iframe>
            <iframe id="f2" srcdoc="<p>two</p>"></iframe>
        </body></html>"#,
        "https://parent.test/root",
        Some(chrome_160_macos()),
    )
    .await
    .unwrap();

    let res: Value = page
        .evaluate_json(
            r#"(() => {
                const topAo = location.ancestorOrigins;
                const f1 = document.getElementById('f1');
                const f2 = document.getElementById('f2');
                const w0 = window[0];
                const w1 = window[1];
                const w0Matches = w0 === f1.contentWindow;
                const w1Matches = w1 === f2.contentWindow;
                const lenBefore = window.length;
                const in0 = '0' in window;
                const in2 = '2' in window;

                const childAo = w0.location.ancestorOrigins;
                const childAoSame = childAo === w0.location.ancestorOrigins;
                const inner = w0.document.getElementById('inner');
                const nestedLen = w0.length;
                const nested0Matches = w0[0] === inner.contentWindow;
                const grandAo = inner.contentWindow.location.ancestorOrigins;

                // Verify `ancestorOrigins` cache invalidates when parent origin changes (same depth 1).
                Object.defineProperty(window, 'origin', { value: 'https://updated.test', configurable: true });
                const childAoUpdated = w0.location.ancestorOrigins;
                const childAoUpdated0 = childAoUpdated[0];
                const childAoUpdatedSame = childAoUpdated === w0.location.ancestorOrigins;

                f1.remove();
                const lenAfter = window.length;
                const w0After = window[0] === f2.contentWindow;

                let fired = 0;
                const fn = () => { fired++; };
                window.addEventListener('parity-ping', fn);
                window.dispatchEvent(new Event('parity-ping'));
                window.removeEventListener('parity-ping', fn);
                window.dispatchEvent(new Event('parity-ping'));

                return {
                    topAoLen: topAo.length,
                    topAoItem0: topAo.item(0),
                    lenBefore,
                    in0,
                    in2,
                    w0Matches,
                    w1Matches,
                    childAoLen: childAo.length,
                    childAoSame,
                    childAo0: childAo[0],
                    childAoItem0: childAo.item(0),
                    childAoContains: childAo.contains('https://parent.test'),
                    childAoSpread: Array.from(childAo),
                    childAoUpdated0,
                    childAoUpdatedSame,
                    nestedLen,
                    nested0Matches,
                    grandAoLen: grandAo.length,
                    grandAoSpread: Array.from(grandAo),
                    lenAfter,
                    w0After,
                    ownAdd: Object.prototype.hasOwnProperty.call(window, 'addEventListener'),
                    ownRemove: Object.prototype.hasOwnProperty.call(window, 'removeEventListener'),
                    ownDispatch: Object.prototype.hasOwnProperty.call(window, 'dispatchEvent'),
                    inheritedAdd: window.addEventListener === EventTarget.prototype.addEventListener,
                    fired,
                };
            })()"#,
        )
        .unwrap();

    assert_eq!(res["topAoLen"], 0);
    assert_eq!(res["topAoItem0"], Value::Null);
    assert_eq!(res["lenBefore"], 2);
    assert_eq!(res["in0"], true);
    assert_eq!(res["in2"], false);
    assert_eq!(res["w0Matches"], true);
    assert_eq!(res["w1Matches"], true);
    assert_eq!(res["childAoLen"], 1);
    assert_eq!(res["childAoSame"], true);
    assert_eq!(res["childAo0"], "https://parent.test");
    assert_eq!(res["childAoItem0"], "https://parent.test");
    assert_eq!(res["childAoContains"], true);
    assert_eq!(
        res["childAoSpread"],
        serde_json::json!(["https://parent.test"])
    );
    assert_eq!(res["childAoUpdated0"], "https://updated.test");
    assert_eq!(res["childAoUpdatedSame"], true);
    assert_eq!(res["nestedLen"], 1);
    assert_eq!(res["nested0Matches"], true);
    assert_eq!(res["grandAoLen"], 2);
    assert_eq!(
        res["grandAoSpread"],
        serde_json::json!(["https://parent.test", "https://parent.test"])
    );
    assert_eq!(res["lenAfter"], 1);
    assert_eq!(res["w0After"], true);
    assert_eq!(res["ownAdd"], false);
    assert_eq!(res["ownRemove"], false);
    assert_eq!(res["ownDispatch"], false);
    assert_eq!(res["inheritedAdd"], true);
    assert_eq!(res["fired"], 1);
}

#[tokio::test]
async fn window_open_popup_blocking_and_modern_window_methods() {
    let ctx = SharedBrowserContext::new();
    let rec = Arc::new(OpenRecorder::default());
    ctx.set_host_callbacks(rec.clone());
    let _ = ctx
        .register_tab("tab-1".into(), None, "https://app.test/index", "")
        .unwrap();

    let profile = chrome_160_macos();
    let client = HttpClient::new(&profile).unwrap();
    let mut page = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><button id="go">Open</button></body></html>"#,
        "https://app.test/index",
        Some(profile),
        Some(client),
        TabContextBinding::new("tab-1", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    // Without transient user activation, `window.open()` must return `null`.
    let blocked: Value = page
        .evaluate_json_with_options(
            r#"(async () => {
                const blockedPopup = window.open('/popup', '_blank');
                const handlers = ['onerror', 'ondevicemotion', 'ondeviceorientation', 'ondeviceorientationabsolute']
                    .every((k) => k in window && window[k] === null);
                window.onerror = () => true;
                const onerrorSet = typeof window.onerror === 'function';
                window.onerror = 123;
                const onerrorReset = window.onerror === null;

                const methodsNative = [
                    'moveTo', 'moveBy', 'resizeTo', 'resizeBy',
                    'getScreenDetails', 'queryLocalFonts',
                    'showOpenFilePicker', 'showSaveFilePicker', 'showDirectoryPicker',
                ].every((k) => typeof window[k] === 'function' && window[k].toString().includes('[native code]'));

                const rejectName = async (p) => { try { await p; return ''; } catch (e) { return e.name; } };
                return {
                    blockedIsNull: blockedPopup === null,
                    hasEventProp: 'event' in window && window.event === undefined,
                    handlers,
                    onerrorSet,
                    onerrorReset,
                    methodsNative,
                    screenErr: await rejectName(window.getScreenDetails()),
                    fontsErr: await rejectName(window.queryLocalFonts()),
                    pickerErr: await rejectName(window.showOpenFilePicker()),
                };
            })()"#,
            true,
            None,
        )
        .await
        .unwrap();

    assert_eq!(
        blocked["blockedIsNull"], true,
        "unactivated open: {blocked}"
    );
    assert_eq!(rec.opens.lock().unwrap().len(), 0);
    assert_eq!(blocked["hasEventProp"], true);
    assert_eq!(blocked["handlers"], true);
    assert_eq!(blocked["onerrorSet"], true);
    assert_eq!(blocked["onerrorReset"], true);
    assert_eq!(blocked["methodsNative"], true);
    assert_eq!(blocked["screenErr"], "NotAllowedError");
    assert_eq!(blocked["fontsErr"], "NotAllowedError");
    assert_eq!(blocked["pickerErr"], "SecurityError");

    // After a real trusted click, transient activation permits `window.open()`.
    page.click(&ClickOptions {
        humanize: false,
        ..ClickOptions::new("#go")
    })
    .await
    .unwrap();
    let allowed: Value = page
        .evaluate_json("Boolean(window.open('/popup', 'allowedPop'))")
        .unwrap();
    assert_eq!(allowed, true);
    assert_eq!(rec.opens.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn document_timeline_unsafe_html_and_in_place_document_write() {
    let mut page = Page::from_html_with_url(
        r#"<!doctype html><html><body>
            <table><tbody>
                <tr>
                    <td id="c1"><script>document.write('alpha'); document.write('-beta');</script><span id="tail">!</span></td>
                    <td id="c2"><script>document.write(String(navigator.cookieEnabled));</script></td>
                </tr>
                <tr id="r2"><script>document.write('<td id="c3">gamma</td>');</script></tr>
            </tbody></table>
            <div id="mount"></div>
        </body></html>"#,
        "https://app.test/table",
        Some(chrome_160_macos()),
    )
    .await
    .unwrap();

    let res: Value = page
        .evaluate_json(
            r#"(() => {
                const tl = document.timeline;
                const tlOk = tl instanceof DocumentTimeline
                    && tl instanceof AnimationTimeline
                    && tl === document.timeline
                    && typeof tl.currentTime === 'number'
                    && tl.currentTime >= 0;

                const parsed = Document.parseHTMLUnsafe(
                    '<div id="h"><template shadowrootmode="open" shadowrootserializable><span class="s">shadow-ok</span></template><p>light</p></div>'
                );
                const host = parsed.getElementById('h');
                const parseOk = parsed instanceof Document
                    && parsed.defaultView === null
                    && host.shadowRoot !== null
                    && host.shadowRoot.querySelector('.s').textContent === 'shadow-ok';

                const mount = document.getElementById('mount');
                mount.setHTMLUnsafe(
                    '<section id="box"><template shadowrootmode="open" shadowrootserializable><b>inner</b></template><i>light</i></section>'
                );
                const box = mount.querySelector('#box');
                const plainHtml = mount.getHTML();
                const serHtml = mount.getHTML({ serializableShadowRoots: true });

                const closedHost = document.createElement('div');
                const closedSr = closedHost.attachShadow({ mode: 'closed' });
                closedSr.innerHTML = '<em>secret</em>';
                mount.appendChild(closedHost);
                const closedHtml = mount.getHTML({ shadowRoots: [closedSr] });

                // Throwing option getters on `DocumentTimeline` and `Element.getHTML` must propagate.
                const catchThrow = (fn) => { try { fn(); return ''; } catch (e) { return e.name + ':' + e.message; } };
                const throwTimeline = catchThrow(() => new DocumentTimeline({
                    get originTime() { throw new RangeError('boom-tl'); }
                }));
                const throwGetHtml = catchThrow(() => mount.getHTML({
                    get shadowRoots() { throw new RangeError('boom-gh'); }
                }));

                const c1 = document.getElementById('c1');
                const c2 = document.getElementById('c2');
                const c3 = document.getElementById('c3');
                const nonScriptText = (el) => Array.from(el.childNodes)
                    .filter((n) => n.nodeName !== 'SCRIPT')
                    .map((n) => n.textContent)
                    .join('');
                return {
                    tlOk,
                    pipEnabled: document.pictureInPictureEnabled,
                    parseOk,
                    boxShadowText: box.shadowRoot.querySelector('b').textContent,
                    plainHtml,
                    serHasTemplate: serHtml.includes('<template shadowrootmode="open" shadowrootserializable=""><b>inner</b></template>'),
                    closedHasSecret: closedHtml.includes('<template shadowrootmode="closed"><em>secret</em></template>'),
                    throwTimeline,
                    throwGetHtml,
                    c1Text: nonScriptText(c1).replace(/\s+/g, ''),
                    c2Text: nonScriptText(c2).trim(),
                    c3Text: c3 ? c3.textContent.trim() : null,
                    c3ParentTag: c3 && c3.parentElement ? c3.parentElement.tagName : null,
                    bodyLastId: document.body.lastElementChild ? document.body.lastElementChild.id : null,
                };
            })()"#,
        )
        .unwrap();

    assert_eq!(res["tlOk"], true, "timeline: {res}");
    assert_eq!(res["pipEnabled"], true);
    assert_eq!(res["parseOk"], true, "parseHTMLUnsafe: {res}");
    assert_eq!(res["boxShadowText"], "inner");
    assert_eq!(
        res["plainHtml"],
        "<section id=\"box\"><i>light</i></section>"
    );
    assert_eq!(res["serHasTemplate"], true, "getHTML serializable: {res}");
    assert_eq!(res["closedHasSecret"], true, "getHTML shadowRoots: {res}");
    assert_eq!(res["throwTimeline"], "RangeError:boom-tl");
    assert_eq!(res["throwGetHtml"], "RangeError:boom-gh");
    assert_eq!(res["c1Text"], "alpha-beta!", "document.write order: {res}");
    assert_eq!(res["c2Text"], "true", "document.write table cell: {res}");
    assert_eq!(res["c3Text"], "gamma", "document.write tr->td: {res}");
    assert_eq!(res["c3ParentTag"], "TR");
    assert_eq!(res["bodyLastId"], "mount", "no body-tail leak: {res}");
}
