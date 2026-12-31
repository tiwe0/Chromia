//! Step 1A Tier B integration tests for cross-tab `BroadcastChannel`,
//! `window.open()` / `window.opener` / native `WindowProxy`, bidirectional
//! cross-tab `postMessage` (`targetOrigin`, `transfer`, `DataCloneError`,
//! `SyntaxError`, brand checks), `noopener` / `noreferrer` / `max_tabs`,
//! warm-reuse cache clearing, GC reclamation, and standalone compatibility.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chromia::Page;
use chromia::host::ClickOptions;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_windows;
use chromia::tab_context::{
    CrossTabEvent, SharedBrowserContext, TabContextBinding, TabHostCallbacks, WindowOpenRequest,
};
use serde_json::Value;

async fn activate(page: &mut Page) {
    let mut opts = ClickOptions::new("#act");
    opts.humanize = false;
    page.click(&opts).await.unwrap();
}

#[derive(Debug, Default)]
struct RecordingCallbacks {
    opens: Mutex<Vec<WindowOpenRequest>>,
    closes: Mutex<Vec<String>>,
    focuses: Mutex<Vec<String>>,
}

impl TabHostCallbacks for RecordingCallbacks {
    fn on_window_open(&self, req: WindowOpenRequest) {
        self.opens.lock().unwrap().push(req);
    }
    fn on_tab_close(&self, tab_id: &str) {
        self.closes.lock().unwrap().push(tab_id.to_string());
    }
    fn on_tab_focus(&self, tab_id: &str) {
        self.focuses.lock().unwrap().push(tab_id.to_string());
    }
}

#[tokio::test]
async fn cross_tab_broadcast_channel_fanout_isolation_and_error_handling() {
    let ctx = SharedBrowserContext::new();
    let _ = ctx
        .register_tab("tab-a".into(), None, "https://app.test/a", "")
        .unwrap();
    let inbox_b = ctx
        .register_tab("tab-b".into(), None, "https://app.test/b", "")
        .unwrap();
    let _ = ctx
        .register_tab("tab-c".into(), None, "https://evil.test/c", "")
        .unwrap();

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).unwrap();

    let mut page_a = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__a1 = [];
        globalThis.__a2 = [];
        globalThis.__aOther = [];
        globalThis.bcA1 = new BroadcastChannel('chat');
        globalThis.bcA2 = new BroadcastChannel('chat');
        globalThis.bcOther = new BroadcastChannel('other');
        bcA1.onmessage = (e) => __a1.push(e.data);
        bcA2.onmessage = (e) => __a2.push({ msg: e.data.msg, origin: e.origin });
        bcOther.onmessage = (e) => __aOther.push(e.data);
        </script></body></html>"#,
        "https://app.test/a",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-a", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    let mut page_b = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__b1 = [];
        globalThis.__b2 = [];
        globalThis.__bClosed = [];
        globalThis.__bOther = [];
        globalThis.__bErrors = 0;
        globalThis.bcB1 = new BroadcastChannel('chat');
        globalThis.bcB2 = new BroadcastChannel('chat');
        globalThis.bcBClosed = new BroadcastChannel('chat');
        globalThis.bcBOther = new BroadcastChannel('other');
        bcB1.onmessage = (e) => {
            const firstByte = e.data.bytes[0];
            e.data.bytes[0] = 99; // mutate our clone only
            __b1.push({
                msg: e.data.msg,
                firstByte,
                hasTag: e.data.tags instanceof Set && e.data.tags.has('y'),
                mapVal: e.data.map instanceof Map ? e.data.map.get('k') : null,
                origin: e.origin,
                isTrusted: e.isTrusted,
                isMessageEvent: e instanceof MessageEvent,
            });
        };
        bcB1.onmessageerror = (e) => { if (e.isTrusted) __bErrors++; };
        bcB2.onmessage = (e) => {
            __b2.push({
                msg: e.data.msg,
                firstByte: e.data.bytes[0],
                origin: e.origin,
                isTrusted: e.isTrusted,
            });
        };
        bcBClosed.onmessage = (e) => __bClosed.push(e.data);
        bcBClosed.close();
        bcBOther.onmessage = (e) => __bOther.push(e.data);
        </script></body></html>"#,
        "https://app.test/b",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-b", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    let mut page_c = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__c = [];
        globalThis.bcC = new BroadcastChannel('chat');
        bcC.onmessage = (e) => __c.push(e.data);
        </script></body></html>"#,
        "https://evil.test/c",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-c", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    // Post rich structured-clone payload with getter count verification + error checks
    let post_res = page_a
        .evaluate(
            r#"(() => {
                let reads = 0;
                const payload = {
                    get msg() { reads++; return 'hello-tabs'; },
                    bytes: new Uint8Array([7, 8, 9]),
                    tags: new Set(['x', 'y']),
                    map: new Map([['k', 42]]),
                };
                bcA1.postMessage(payload);
                let cloneErr = '';
                try { bcA1.postMessage(() => {}); } catch (e) { cloneErr = e.name; }
                let closedErr = '';
                const temp = new BroadcastChannel('tmp');
                temp.close();
                try { temp.postMessage('x'); } catch (e) { closedErr = e.name; }
                return JSON.stringify({ reads, cloneErr, closedErr });
            })()"#,
        )
        .unwrap();
    let post_v: Value = serde_json::from_str(&post_res).unwrap();
    assert_eq!(post_v["reads"], 1, "getter must run exactly once");
    assert_eq!(post_v["cloneErr"], "DataCloneError");
    assert_eq!(post_v["closedErr"], "InvalidStateError");

    // Let same-tab macrotask deliver to bcA2
    let _ = page_a
        .event_loop()
        .run_until_idle(Duration::from_secs(2))
        .await;
    let a_state: Value = serde_json::from_str(
        &page_a
            .evaluate("JSON.stringify({ a1: __a1, a2: __a2, aOther: __aOther })")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(a_state["a1"].as_array().unwrap().len(), 0);
    assert_eq!(a_state["a2"].as_array().unwrap().len(), 1);
    assert_eq!(a_state["a2"][0]["msg"], "hello-tabs");
    assert_eq!(a_state["aOther"].as_array().unwrap().len(), 0);

    // Tab B receives independent structured clones on bcB1 & bcB2 ONLY
    let b_state: Value = serde_json::from_str(
        &page_b
            .evaluate(
                "JSON.stringify({ b1: __b1, b2: __b2, bClosed: __bClosed, bOther: __bOther })",
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(b_state["b1"].as_array().unwrap().len(), 1);
    assert_eq!(b_state["b1"][0]["msg"], "hello-tabs");
    assert_eq!(b_state["b1"][0]["firstByte"], 7);
    assert_eq!(b_state["b1"][0]["hasTag"], true);
    assert_eq!(b_state["b1"][0]["mapVal"], 42);
    assert_eq!(b_state["b1"][0]["origin"], "https://app.test");
    assert_eq!(b_state["b1"][0]["isTrusted"], true);
    assert_eq!(b_state["b1"][0]["isMessageEvent"], true);

    // bcB2 got an independent clone (not affected by bcB1 mutating bytes[0] = 99)
    assert_eq!(b_state["b2"].as_array().unwrap().len(), 1);
    assert_eq!(b_state["b2"][0]["firstByte"], 7);
    assert_eq!(b_state["b2"][0]["isTrusted"], true);
    assert_eq!(b_state["bClosed"].as_array().unwrap().len(), 0);
    assert_eq!(b_state["bOther"].as_array().unwrap().len(), 0);

    // Cross-origin Tab C received nothing
    assert_eq!(page_c.evaluate("JSON.stringify(__c)").unwrap(), "[]");

    // Corrupt serialized bytes trigger trusted `messageerror` on matching open channel
    inbox_b.push(CrossTabEvent::BroadcastMessage {
        origin: "https://app.test".to_string(),
        channel_name: "chat".to_string(),
        payload: vec![0xff, 0x00, 0x01, 0x02],
    });
    assert_eq!(page_b.evaluate("String(__bErrors)").unwrap(), "1");

    // Opaque about:blank origins never leak BroadcastChannel messages across tabs
    let _ = ctx
        .register_tab("opaque-1".into(), None, "about:blank", "")
        .unwrap();
    let _ = ctx
        .register_tab("opaque-2".into(), None, "about:blank", "")
        .unwrap();
    let mut o1 = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "about:blank",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("opaque-1", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    let mut o2 = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__got = 0;
        globalThis.bc = new BroadcastChannel('opaque-room');
        bc.onmessage = () => __got++;
        </script></body></html>"#,
        "about:blank",
        Some(profile),
        Some(client),
        TabContextBinding::new("opaque-2", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    o1.evaluate("new BroadcastChannel('opaque-room').postMessage('secret');")
        .unwrap();
    assert_eq!(o2.evaluate("String(__got)").unwrap(), "0");
}

#[tokio::test]
async fn window_open_opener_window_proxy_bidirectional_post_message_and_lifecycle() {
    let ctx = SharedBrowserContext::with_max_tabs(3);
    let cb = Arc::new(RecordingCallbacks::default());
    ctx.set_host_callbacks(cb.clone());

    let _ = ctx
        .register_tab("tab-1".into(), None, "https://app.test/app/index.html", "")
        .unwrap();

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).unwrap();

    let mut opener = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><button id="act">Go</button><script>
        globalThis.__inbox = [];
        window.addEventListener('message', (e) => {
            __inbox.push({
                data: e.data,
                origin: e.origin,
                isTrusted: e.isTrusted,
                sameAsPopup: e.source === globalThis.__popup,
            });
        });
        </script></body></html>"#,
        "https://app.test/app/index.html",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-1", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    // Open named popup with relative URL (after trusted click user activation),
    // immediately send buffered postMessage, verify WindowProxy & `_self`.
    activate(&mut opener).await;
    let open_info: Value = serde_json::from_str(
        &opener
            .evaluate(
                r#"(() => {
                    const p1 = window.open('../oauth/start', 'authPopup');
                    globalThis.__popup = p1;
                    p1.postMessage({ step: 'init', seq: 1 }, 'https://app.test');
                    const p2 = window.open('', 'authPopup');
                    const selfWin = window.open('', '_self');
                    let badUrlErr = '';
                    try { window.open('http://[invalid'); } catch (e) { badUrlErr = e.name; }
                    return JSON.stringify({
                        opened: p1 !== null,
                        sameNamedProxy: p1 === p2,
                        selfIsWindow: selfWin === window,
                        closed: p1.closed,
                        openerIsSelf: p1.opener === window,
                        selfRefs: p1.window === p1 && p1.self === p1 && p1.frames === p1 && p1.top === p1 && p1.parent === p1,
                        lengthZero: p1.length === 0,
                        tag: Object.prototype.toString.call(p1),
                        nativePostMsg: p1.postMessage.toString().includes('[native code]'),
                        nativeClose: p1.close.toString().includes('[native code]'),
                        badUrlErr,
                    });
                })()"#,
            )
            .unwrap(),
    )
    .unwrap();

    assert_eq!(open_info["opened"], true);
    assert_eq!(open_info["sameNamedProxy"], true);
    assert_eq!(open_info["selfIsWindow"], true);
    assert_eq!(open_info["closed"], false);
    assert_eq!(open_info["openerIsSelf"], true);
    assert_eq!(open_info["selfRefs"], true);
    assert_eq!(open_info["lengthZero"], true);
    assert_eq!(open_info["tag"], "[object Window]");
    assert_eq!(open_info["nativePostMsg"], true);
    assert_eq!(open_info["nativeClose"], true);
    assert_eq!(open_info["badUrlErr"], "SyntaxError");

    let recorded_opens = cb.opens.lock().unwrap().clone();
    assert_eq!(recorded_opens.len(), 2);
    let popup_tab_id = recorded_opens[0].target_tab_id.clone();
    assert_eq!(recorded_opens[0].opener_tab_id, "tab-1");
    assert_eq!(recorded_opens[0].url, "https://app.test/oauth/start");
    assert_eq!(recorded_opens[0].target_name, "authPopup");
    assert!(!recorded_opens[0].noopener);
    assert!(!recorded_opens[0].reused_existing);
    assert_eq!(recorded_opens[1].target_tab_id, popup_tab_id);
    assert!(recorded_opens[1].reused_existing);

    // Now construct the popup Page bound to the pre-allocated tab_id:
    // the buffered `{ step: 'init', seq: 1 }` must arrive during load!
    let mut popup = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__popupMsgs = [];
        window.addEventListener('message', (e) => {
            __popupMsgs.push({
                data: e.data,
                origin: e.origin,
                isTrusted: e.isTrusted,
                sourceIsOpener: e.source === window.opener,
            });
            e.source.postMessage({ token: 'tok-123' }, e.origin);
        });
        </script></body></html>"#,
        "https://app.test/oauth/start",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new(popup_tab_id.clone(), Some("tab-1".into()), Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    let popup_state: Value = serde_json::from_str(
        &popup
            .evaluate(
                r#"(() => {
                    const beforeName = window.name;
                    window.name = 'authRenamed';
                    return JSON.stringify({
                        beforeName,
                        afterName: window.name,
                        closed: window.closed,
                        openerPresent: window.opener !== null,
                        openerStable: window.opener === window.opener,
                        msgs: __popupMsgs,
                    });
                })()"#,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(popup_state["beforeName"], "authPopup");
    assert_eq!(popup_state["afterName"], "authRenamed");
    assert_eq!(popup_state["closed"], false);
    assert_eq!(popup_state["openerPresent"], true);
    assert_eq!(popup_state["openerStable"], true);
    assert_eq!(popup_state["msgs"].as_array().unwrap().len(), 1);
    assert_eq!(popup_state["msgs"][0]["data"]["step"], "init");
    assert_eq!(popup_state["msgs"][0]["origin"], "https://app.test");
    assert_eq!(popup_state["msgs"][0]["isTrusted"], true);
    assert_eq!(popup_state["msgs"][0]["sourceIsOpener"], true);
    assert_eq!(
        ctx.find_open_tab_by_name("authRenamed").as_deref(),
        Some(popup_tab_id.as_str())
    );

    // Opener drains popup's reply and verifies `event.source === popup`
    let reply_state: Value = serde_json::from_str(
        &opener
            .evaluate(
                r#"(() => {
                    __popup.focus();
                    __popup.blur();
                    const res = { inbox: __inbox, closedBefore: __popup.closed };
                    __popup.close();
                    res.closedAfter = __popup.closed;
                    return JSON.stringify(res);
                })()"#,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply_state["inbox"].as_array().unwrap().len(), 1);
    assert_eq!(reply_state["inbox"][0]["data"]["token"], "tok-123");
    assert_eq!(reply_state["inbox"][0]["origin"], "https://app.test");
    assert_eq!(reply_state["inbox"][0]["isTrusted"], true);
    assert_eq!(reply_state["inbox"][0]["sameAsPopup"], true);
    assert_eq!(reply_state["closedBefore"], false);
    assert_eq!(reply_state["closedAfter"], true);
    assert_eq!(popup.evaluate("String(window.closed)").unwrap(), "true");
    assert_eq!(
        cb.focuses.lock().unwrap().as_slice(),
        std::slice::from_ref(&popup_tab_id)
    );
    assert_eq!(
        cb.closes.lock().unwrap().as_slice(),
        std::slice::from_ref(&popup_tab_id)
    );

    // Test `noopener`, `noreferrer`, and `max_tabs` (3: tab-1 + np + nr)
    activate(&mut opener).await;
    let flags_res: Value = serde_json::from_str(
        &opener
            .evaluate(
                r#"JSON.stringify({
                    np: window.open('https://app.test/np', '_blank', 'width=500, noopener'),
                    nr: window.open('https://app.test/nr', '_blank', 'noreferrer=yes'),
                    overCap: window.open('https://app.test/over', '_blank'),
                })"#,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(flags_res["np"], Value::Null);
    assert_eq!(flags_res["nr"], Value::Null);
    assert_eq!(flags_res["overCap"], Value::Null);

    let opens_all = cb.opens.lock().unwrap().clone();
    assert_eq!(opens_all.len(), 4, "over-cap open must not invoke callback");
    assert!(opens_all[2].noopener && !opens_all[2].noreferrer);
    assert!(opens_all[3].noopener && opens_all[3].noreferrer);

    // Confirm noopener tab has `window.opener === null` and `window.close()` works
    let np_id = opens_all[2].target_tab_id.clone();
    let mut np_page = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "https://app.test/np",
        Some(profile),
        Some(client),
        TabContextBinding::new(np_id.clone(), None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    assert_eq!(
        np_page
            .evaluate(
                r#"(() => {
                    const hadOpener = window.opener !== null;
                    window.close();
                    return JSON.stringify({ hadOpener, closed: window.closed });
                })()"#,
            )
            .unwrap(),
        r#"{"hadOpener":false,"closed":true}"#
    );
    assert!(ctx.is_tab_closed(&np_id));
}

#[tokio::test]
async fn window_proxy_post_message_security_target_origin_transfer_and_brand_checks() {
    let ctx = SharedBrowserContext::new();
    let _ = ctx
        .register_tab("t-app".into(), None, "https://app.test/main", "")
        .unwrap();
    let _ = ctx
        .register_tab(
            "t-same".into(),
            Some("t-app".into()),
            "https://app.test/child",
            "sameTab",
        )
        .unwrap();
    let _ = ctx
        .register_tab(
            "t-partner".into(),
            Some("t-app".into()),
            "https://partner.test/widget",
            "partnerTab",
        )
        .unwrap();
    let _ = ctx
        .register_tab(
            "t-blank".into(),
            Some("t-app".into()),
            "about:blank",
            "blankTab",
        )
        .unwrap();

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).unwrap();

    let mut app = Page::from_html_with_tab_context(
        "<!doctype html><html><body><button id=\"act\">Go</button></body></html>",
        "https://app.test/main",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("t-app", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    let mut same = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__msgs = [];
        window.onmessage = (e) => __msgs.push({ data: e.data, origin: e.origin });
        </script></body></html>"#,
        "https://app.test/child",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("t-same", Some("t-app".into()), Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    let mut partner = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__msgs = [];
        globalThis.__errs = 0;
        window.addEventListener('message', (e) => {
            const payload = e.data instanceof ArrayBuffer
                ? Array.from(new Uint8Array(e.data))
                : e.data;
            __msgs.push({ payload, origin: e.origin, isTrusted: e.isTrusted });
        });
        window.addEventListener('messageerror', (e) => {
            if (e.isTrusted && e.source === window.opener) __errs++;
        });
        </script></body></html>"#,
        "https://partner.test/widget",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("t-partner", Some("t-app".into()), Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    let mut blank = Page::from_html_with_tab_context(
        r#"<!doctype html><html><body><script>
        globalThis.__msgs = [];
        window.addEventListener('message', (e) => __msgs.push(e.data));
        </script></body></html>"#,
        "about:blank",
        Some(profile),
        Some(client),
        TabContextBinding::new("t-blank", Some("t-app".into()), Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    // Acquire WindowProxies for existing named tabs (after user activation)
    activate(&mut app).await;
    let checks: Value = serde_json::from_str(
        &app.evaluate(
            r#"(() => {
                const pSame = window.open('', 'sameTab');
                const pPartner = window.open('', 'partnerTab');
                const pBlank = window.open('', 'blankTab');

                // Default "/" targetOrigin: allowed on same-origin, blocked on cross-origin & blank
                pSame.postMessage('slash-ok');
                pPartner.postMessage('slash-blocked', '/');
                pBlank.postMessage('slash-blank-blocked', '/');

                // Exact origin (with path normalized away) vs wrong origin
                pPartner.postMessage('exact-ok', 'https://partner.test/ignored/path');
                pPartner.postMessage('wrong-origin-blocked', 'https://wrong.test');

                // "*" wildcard reaches even opaque about:blank
                pBlank.postMessage('star-blank-ok', '*');

                // ArrayBuffer transfer (3-arg and options-object forms)
                const ab1 = new Uint8Array([10, 20, 30]).buffer;
                pPartner.postMessage(ab1, 'https://partner.test', [ab1]);
                const ab1Detached = ab1.byteLength === 0;

                const ab2 = new Uint8Array([40, 50]).buffer;
                pPartner.postMessage(ab2, { targetOrigin: '*', transfer: [ab2] });
                const ab2Detached = ab2.byteLength === 0;

                // Validation & brand checks
                const catchName = (fn) => { try { fn(); return ''; } catch (e) { return e.name; } };
                const badOrigin = catchName(() => pPartner.postMessage('x', 'not-a-url'));
                const emptyOrigin = catchName(() => pPartner.postMessage('x', ''));
                const cloneFn = catchName(() => pPartner.postMessage(() => {}, '*'));
                const cloneSym = catchName(() => pPartner.postMessage(Symbol('s'), '*'));
                const cloneProxy = catchName(() => pPartner.postMessage(pPartner, '*'));
                const badTransfer = catchName(() => pPartner.postMessage('x', '*', [{}]));
                const badThisMsg = catchName(() => pPartner.postMessage.call({}, 'x', '*'));
                const closedGetter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(pPartner), 'closed').get;
                const badThisClosed = catchName(() => closedGetter.call({}));
                const badCtor = catchName(() => new pPartner.constructor());
                const callViaWinPostMsg = (() => {
                    window.postMessage.call(pSame, 'via-call', '/');
                    return true;
                })();

                return JSON.stringify({
                    ab1Detached, ab2Detached,
                    badOrigin, emptyOrigin, cloneFn, cloneSym, cloneProxy,
                    badTransfer, badThisMsg, badThisClosed, badCtor, callViaWinPostMsg,
                });
            })()"#,
        )
        .unwrap(),
    )
    .unwrap();

    assert_eq!(checks["ab1Detached"], true);
    assert_eq!(checks["ab2Detached"], true);
    assert_eq!(checks["badOrigin"], "SyntaxError");
    assert_eq!(checks["emptyOrigin"], "SyntaxError");
    assert_eq!(checks["cloneFn"], "DataCloneError");
    assert_eq!(checks["cloneSym"], "DataCloneError");
    assert_eq!(checks["cloneProxy"], "DataCloneError");
    assert_eq!(checks["badTransfer"], "DataCloneError");
    assert_eq!(checks["badThisMsg"], "TypeError");
    assert_eq!(checks["badThisClosed"], "TypeError");
    assert_eq!(checks["badCtor"], "TypeError");
    assert_eq!(checks["callViaWinPostMsg"], true);

    // Same-origin tab received both `/` messages (via `window.onmessage` IDL handler)
    let same_msgs: Value =
        serde_json::from_str(&same.evaluate("JSON.stringify(__msgs)").unwrap()).unwrap();
    assert_eq!(same_msgs.as_array().unwrap().len(), 2);
    assert_eq!(same_msgs[0]["data"], "slash-ok");
    assert_eq!(same_msgs[1]["data"], "via-call");
    assert_eq!(same_msgs[0]["origin"], "https://app.test");

    // Partner tab received ONLY the exact-origin + 2 transferred buffers (NOT "/" or wrong origin)
    let partner_msgs: Value =
        serde_json::from_str(&partner.evaluate("JSON.stringify(__msgs)").unwrap()).unwrap();
    assert_eq!(partner_msgs.as_array().unwrap().len(), 3);
    assert_eq!(partner_msgs[0]["payload"], "exact-ok");
    assert_eq!(partner_msgs[0]["origin"], "https://app.test");
    assert_eq!(partner_msgs[0]["isTrusted"], true);
    assert_eq!(partner_msgs[1]["payload"], serde_json::json!([10, 20, 30]));
    assert_eq!(partner_msgs[2]["payload"], serde_json::json!([40, 50]));

    // Opaque about:blank received ONLY "*" message (NOT "/")
    assert_eq!(
        blank.evaluate("JSON.stringify(__msgs)").unwrap(),
        r#"["star-blank-ok"]"#
    );

    // Corrupt WindowMessage payload fires trusted `messageerror` with `e.source === window.opener`
    ctx.post_window_message(
        "t-app",
        "https://app.test",
        "t-partner",
        "https://partner.test",
        vec![0xff, 0x00, 0x01],
    );
    assert_eq!(partner.evaluate("String(__errs)").unwrap(), "1");

    // Setting `window.opener = undefined` or `null` overrides opener verbatim (no revert)
    assert_eq!(
        partner
            .evaluate(
                "window.opener = undefined; const u = window.opener === undefined; \
                 window.opener = null; JSON.stringify({ u, n: window.opener === null })"
            )
            .unwrap(),
        r#"{"u":true,"n":true}"#
    );
}

#[tokio::test]
async fn window_proxy_warm_reuse_gc_reclamation_and_standalone_compat() {
    // 1. Standalone unbound Page preserves exact legacy behavior
    let mut standalone = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(chrome_160_windows()),
    )
    .await
    .unwrap();
    let standalone_res: Value = serde_json::from_str(
        &standalone
            .evaluate(
                r#"(() => {
                    const opened = window.open('https://standalone.test/x');
                    window.close();
                    window.focus();
                    return JSON.stringify({
                        openedNull: opened === null,
                        openerNull: window.opener === null,
                        closedFalse: window.closed === false,
                    });
                })()"#,
            )
            .unwrap(),
    )
    .unwrap();
    assert_eq!(standalone_res["openedNull"], true);
    assert_eq!(standalone_res["openerNull"], true);
    assert_eq!(standalone_res["closedFalse"], true);

    // 2. Warm-reuse reset clears cached WindowProxy references and lets V8 GC
    //    reclaim cyclic WindowProxy graphs cleanly.
    let ctx = SharedBrowserContext::with_max_tabs(64);
    let _ = ctx
        .register_tab("root".into(), None, "https://gc.test/", "")
        .unwrap();
    let mut page = Page::from_html_with_tab_context(
        "<!doctype html><html><body><button id=\"act\">Go</button></body></html>",
        "https://gc.test/",
        Some(chrome_160_windows()),
        None,
        TabContextBinding::new("root", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    // Open 40 popups with cyclic JS back-references, then close them & reset.
    activate(&mut page).await;
    page.evaluate(
        r#"(() => {
            const arr = [];
            for (let i = 0; i < 40; i++) {
                const p = window.open('https://gc.test/p' + i, '_blank');
                p.__cycle = { self: p, win: window };
                arr.push(p);
                p.close();
            }
            globalThis.__held = arr;
            window.opener = undefined;
        })()"#,
    )
    .unwrap();
    assert_eq!(ctx.open_tab_count(), 1);

    // Drop JS references, run native warm-reuse reset, and pump GC
    page.evaluate("delete globalThis.__held;").unwrap();
    page.event_loop().runtime_mut().reset_webidl_for_reuse();
    for _ in 0..4 {
        page.event_loop().runtime_mut().collect_garbage();
    }
    let heap_after_first_gc = page.event_loop().runtime_mut().v8_heap_used_bytes();

    // Repeat a second 40-popup cyclic wave + reset + GC: heap must stay bounded
    activate(&mut page).await;
    page.evaluate(
        r#"(() => {
            const arr = [];
            for (let i = 0; i < 40; i++) {
                const p = window.open('https://gc.test/q' + i, '_blank');
                p.__cycle = { self: p, win: window, pad: 'x'.repeat(2048) };
                arr.push(p);
                p.close();
            }
            globalThis.__held = arr;
        })()"#,
    )
    .unwrap();
    page.evaluate("delete globalThis.__held;").unwrap();
    page.event_loop().runtime_mut().reset_webidl_for_reuse();
    for _ in 0..4 {
        page.event_loop().runtime_mut().collect_garbage();
    }
    let heap_after_second_gc = page.event_loop().runtime_mut().v8_heap_used_bytes();
    assert!(
        heap_after_second_gc <= heap_after_first_gc + 2 * 1024 * 1024,
        "cyclic WindowProxy graphs leaked across warm reuse (first={heap_after_first_gc}, second={heap_after_second_gc})"
    );
    assert_eq!(
        page.evaluate("String(window.opener === null)").unwrap(),
        "true",
        "reset_for_reuse must clear opener override"
    );
    // Re-opening a fresh popup after reset works cleanly
    activate(&mut page).await;
    let after_reset = page
        .evaluate(
            r#"(() => {
                const p = window.open('https://gc.test/fresh', '_blank');
                const ok = p !== null && p.closed === false;
                p.close();
                return String(ok && p.closed === true);
            })()"#,
        )
        .unwrap();
    assert_eq!(after_reset, "true");
}
