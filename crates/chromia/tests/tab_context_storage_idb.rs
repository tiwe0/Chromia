//! Step 0 Tier B integration tests for `SharedBrowserContext`, cross-tab
//! `localStorage` + `StorageEvent`, per-tab `sessionStorage` isolation,
//! origin-shared `IndexedDB`, unified multi-tab persistence, and `TabInbox`
//! lifecycle / DoS bounds.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use chromia::Page;
use chromia::net::HttpClient;
use chromia::stealth::presets::chrome_160_windows;
use chromia::tab_context::{
    CrossTabEvent, MAX_TAB_INBOX_EVENTS, SharedBrowserContext, TabContextBinding, TabHostCallbacks,
    WindowOpenRequest,
};
use serde_json::Value;

const STORAGE_LISTENER_HTML: &str = r#"<!doctype html><html><body><script>
globalThis.__storageEvents = [];
window.addEventListener('storage', (e) => {
    globalThis.__storageEvents.push({
        isTrusted: e.isTrusted,
        key: e.key,
        oldValue: e.oldValue,
        newValue: e.newValue,
        url: e.url,
        sameArea: e.storageArea === window.localStorage,
        isStorageEvent: e instanceof StorageEvent,
    });
});
</script></body></html>"#;

#[tokio::test]
async fn cross_tab_local_storage_events_and_session_storage_isolation() {
    let ctx = SharedBrowserContext::new();
    let _inbox_a = ctx
        .register_tab("tab-a".into(), None, "https://app.test/page1", "")
        .expect("register tab-a");
    let _inbox_b = ctx
        .register_tab("tab-b".into(), None, "https://app.test/page2", "")
        .expect("register tab-b");
    let _inbox_c = ctx
        .register_tab("tab-c".into(), None, "https://other.test/page", "")
        .expect("register tab-c");

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).expect("http client");

    let mut page_a = Page::from_html_with_tab_context(
        STORAGE_LISTENER_HTML,
        "https://app.test/page1",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-a", None, Arc::clone(&ctx)),
    )
    .await
    .expect("page_a");
    let mut page_b = Page::from_html_with_tab_context(
        STORAGE_LISTENER_HTML,
        "https://app.test/page2",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-b", None, Arc::clone(&ctx)),
    )
    .await
    .expect("page_b");
    let mut page_c = Page::from_html_with_tab_context(
        STORAGE_LISTENER_HTML,
        "https://other.test/page",
        Some(profile),
        Some(client),
        TabContextBinding::new("tab-c", None, Arc::clone(&ctx)),
    )
    .await
    .expect("page_c");

    // 1. sessionStorage stays strictly per-tab even on the same origin
    page_a
        .evaluate("sessionStorage.setItem('sess', 'only-a')")
        .unwrap();
    page_b
        .evaluate("sessionStorage.setItem('sess', 'only-b')")
        .unwrap();
    assert_eq!(
        page_a.evaluate("sessionStorage.getItem('sess')").unwrap(),
        "only-a"
    );
    assert_eq!(
        page_b.evaluate("sessionStorage.getItem('sess')").unwrap(),
        "only-b"
    );

    // 2. localStorage mutations on Tab A immediately reflect in Tab B, fire
    //    StorageEvent on Tab B ONLY (not Tab A, not cross-origin Tab C), and
    //    suppress no-op same-value writes.
    page_a
        .evaluate(
            r#"
            localStorage.setItem('token', 'v1');
            localStorage.setItem('token', 'v1'); // unchanged -> no event
            localStorage.setItem('token', 'v2');
            localStorage.removeItem('token');
            localStorage.setItem('keep', 'yes');
            localStorage.clear();
            "#,
        )
        .unwrap();

    // Tab A must NEVER receive its own StorageEvent (WHATWG HTML §11.2.3)
    assert_eq!(
        page_a
            .evaluate("JSON.stringify(globalThis.__storageEvents)")
            .unwrap(),
        "[]"
    );

    // Tab C (different origin) receives nothing and sees empty localStorage
    assert_eq!(
        page_c
            .evaluate(
                "JSON.stringify({ len: localStorage.length, evs: globalThis.__storageEvents })"
            )
            .unwrap(),
        r#"{"len":0,"evs":[]}"#
    );

    // Tab B drains and sees all 5 real mutations in exact order
    let raw_b = page_b
        .evaluate("JSON.stringify(globalThis.__storageEvents)")
        .unwrap();
    let evs_b: Vec<Value> = serde_json::from_str(&raw_b).expect("events JSON");
    assert_eq!(evs_b.len(), 5, "expected 5 StorageEvents, got: {raw_b}");
    assert_eq!(evs_b[0]["key"], "token");
    assert_eq!(evs_b[0]["oldValue"], Value::Null);
    assert_eq!(evs_b[0]["newValue"], "v1");
    assert_eq!(evs_b[0]["url"], "https://app.test/page1");
    assert_eq!(evs_b[0]["isTrusted"], true);
    assert_eq!(evs_b[0]["sameArea"], true);
    assert_eq!(evs_b[0]["isStorageEvent"], true);

    assert_eq!(evs_b[1]["oldValue"], "v1");
    assert_eq!(evs_b[1]["newValue"], "v2");

    assert_eq!(evs_b[2]["key"], "token");
    assert_eq!(evs_b[2]["oldValue"], "v2");
    assert_eq!(evs_b[2]["newValue"], Value::Null);

    assert_eq!(evs_b[3]["key"], "keep");
    assert_eq!(evs_b[3]["newValue"], "yes");

    assert_eq!(evs_b[4]["key"], Value::Null);
    assert_eq!(evs_b[4]["oldValue"], Value::Null);
    assert_eq!(evs_b[4]["newValue"], Value::Null);

    // Tab B writes via property setter -> Tab A sees it immediately & receives event
    page_b.evaluate("localStorage.theme = 'dark';").unwrap();
    assert_eq!(
        page_a.evaluate("localStorage.getItem('theme')").unwrap(),
        "dark"
    );
    let raw_a = page_a
        .evaluate("JSON.stringify(globalThis.__storageEvents)")
        .unwrap();
    let evs_a: Vec<Value> = serde_json::from_str(&raw_a).expect("events_a JSON");
    assert_eq!(evs_a.len(), 1);
    assert_eq!(evs_a[0]["key"], "theme");
    assert_eq!(evs_a[0]["newValue"], "dark");
    assert_eq!(evs_a[0]["url"], "https://app.test/page2");
}

#[tokio::test]
async fn cross_tab_indexed_db_sharing_origin_isolation_and_unified_persistence() {
    let ctx = SharedBrowserContext::new();
    let _ = ctx
        .register_tab("tab-1".into(), None, "https://shop.test/a", "")
        .unwrap();
    let _ = ctx
        .register_tab("tab-2".into(), None, "https://shop.test/b", "")
        .unwrap();
    let _ = ctx
        .register_tab("tab-3".into(), None, "https://other.test/", "")
        .unwrap();

    let profile = chrome_160_windows();
    let client = HttpClient::new(&profile).unwrap();

    let mut tab1 = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "https://shop.test/a",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-1", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    let mut tab2 = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "https://shop.test/b",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-2", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();
    let mut tab3 = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "https://other.test/",
        Some(profile.clone()),
        Some(client.clone()),
        TabContextBinding::new("tab-3", None, Arc::clone(&ctx)),
    )
    .await
    .unwrap();

    // Tab 1 writes to IndexedDB + localStorage on https://shop.test
    tab1.evaluate(
        r#"
        localStorage.setItem('cart', '2');
        globalThis.__done = false;
        const req = indexedDB.open('shop_db', 1);
        req.onupgradeneeded = (e) => {
            const db = e.target.result;
            db.createObjectStore('items', { keyPath: 'id' });
        };
        req.onsuccess = (e) => {
            const db = e.target.result;
            const tx = db.transaction('items', 'readwrite');
            tx.objectStore('items').put({ id: 'sku-1', qty: 3 });
            tx.oncomplete = () => { globalThis.__done = true; };
        };
        "#,
    )
    .unwrap();
    let _ = tab1
        .event_loop()
        .run_until_idle(Duration::from_secs(2))
        .await;
    assert_eq!(tab1.evaluate("String(globalThis.__done)").unwrap(), "true");

    // Tab 2 on same origin reads Tab 1's IndexedDB record live & adds another!
    tab2.evaluate(
        r#"
        globalThis.__readVal = null;
        const req = indexedDB.open('shop_db', 1);
        req.onsuccess = (e) => {
            const db = e.target.result;
            const tx = db.transaction('items', 'readwrite');
            const st = tx.objectStore('items');
            st.get('sku-1').onsuccess = (ev) => {
                globalThis.__readVal = ev.target.result;
            };
            st.put({ id: 'sku-2', qty: 5 });
        };
        "#,
    )
    .unwrap();
    let _ = tab2
        .event_loop()
        .run_until_idle(Duration::from_secs(2))
        .await;
    let read_raw = tab2
        .evaluate("JSON.stringify(globalThis.__readVal)")
        .unwrap();
    let read_v: Value = serde_json::from_str(&read_raw).unwrap();
    assert_eq!(read_v["id"], "sku-1");
    assert_eq!(read_v["qty"], 3);

    // Tab 3 on https://other.test sees zero databases from https://shop.test
    tab3.evaluate(
        r#"
        localStorage.setItem('otherKey', 'hello');
        globalThis.__dbs = null;
        indexedDB.databases().then((list) => { globalThis.__dbs = list; });
        "#,
    )
    .unwrap();
    let _ = tab3
        .event_loop()
        .run_until_idle(Duration::from_secs(2))
        .await;
    assert_eq!(
        tab3.evaluate("JSON.stringify(globalThis.__dbs)").unwrap(),
        "[]"
    );

    // Unified export captures BOTH origins' localStorage + shop.test IndexedDB
    let exported = ctx.export_persisted_state(&client).await;
    assert_eq!(
        exported
            .local_storage
            .get("https://shop.test")
            .and_then(|m| m.get("cart"))
            .map(String::as_str),
        Some("2")
    );
    assert_eq!(
        exported
            .local_storage
            .get("https://other.test")
            .and_then(|m| m.get("otherKey"))
            .map(String::as_str),
        Some("hello")
    );
    assert!(exported.indexed_db.contains_key("https://shop.test"));
    assert!(!exported.indexed_db.contains_key("https://other.test"));

    // Import into a brand-new SharedBrowserContext and verify live hydration
    let ctx2 = SharedBrowserContext::new();
    let client2 = HttpClient::new(&profile).unwrap();
    ctx2.import_persisted_state(&client2, &exported)
        .await
        .expect("import_persisted_state");
    let _ = ctx2
        .register_tab("fresh-1".into(), None, "https://shop.test/c", "")
        .unwrap();
    let mut fresh = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "https://shop.test/c",
        Some(profile),
        Some(client2),
        TabContextBinding::new("fresh-1", None, Arc::clone(&ctx2)),
    )
    .await
    .unwrap();
    assert_eq!(fresh.evaluate("localStorage.getItem('cart')").unwrap(), "2");
    fresh
        .evaluate(
            r#"
            globalThis.__sku2 = null;
            const req = indexedDB.open('shop_db', 1);
            req.onsuccess = (e) => {
                const tx = e.target.result.transaction('items', 'readonly');
                tx.objectStore('items').get('sku-2').onsuccess = (ev) => {
                    globalThis.__sku2 = ev.target.result;
                };
            };
            "#,
        )
        .unwrap();
    let _ = fresh
        .event_loop()
        .run_until_idle(Duration::from_secs(2))
        .await;
    let sku2: Value =
        serde_json::from_str(&fresh.evaluate("JSON.stringify(globalThis.__sku2)").unwrap())
            .unwrap();
    assert_eq!(sku2["id"], "sku-2");
    assert_eq!(sku2["qty"], 5);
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
async fn tab_context_max_tabs_named_reuse_inbox_bounds_and_callbacks() {
    let ctx = SharedBrowserContext::with_max_tabs(2);
    let cb = Arc::new(RecordingCallbacks::default());
    ctx.set_host_callbacks(cb.clone());

    let inbox1 = ctx
        .register_tab("tab-1".into(), None, "https://a.test/", "main")
        .expect("tab-1");
    assert_eq!(ctx.open_tab_count(), 1);

    // Pre-allocate second tab via request_open_tab (named "popup")
    let popup_id = ctx
        .request_open_tab(
            "tab-1",
            "https://a.test",
            "https://a.test/auth",
            "popup",
            false,
            false,
        )
        .expect("tab-2 allocated");
    assert_eq!(ctx.open_tab_count(), 2);
    assert_eq!(
        ctx.get_inbox(&popup_id).unwrap().opener_tab_id().as_deref(),
        Some("tab-1")
    );

    // Third distinct tab rejected by max_tabs=2
    assert!(
        ctx.request_open_tab(
            "tab-1",
            "https://a.test",
            "https://a.test/third",
            "_blank",
            false,
            false
        )
        .is_none()
    );

    // Named target reuse succeeds even at max_tabs=2 without prematurely
    // mutating the reused tab's live TabInbox URL/origin before navigation runs.
    let reused = ctx
        .request_open_tab(
            "tab-1",
            "https://a.test",
            "https://b.test/auth2",
            "popup",
            false,
            false,
        )
        .expect("reused popup");
    assert_eq!(reused, popup_id);
    assert!(cb.opens.lock().unwrap().last().unwrap().reused_existing);
    assert_eq!(
        ctx.get_inbox(&popup_id).unwrap().url(),
        "https://a.test/auth"
    );
    assert_eq!(ctx.get_inbox(&popup_id).unwrap().origin(), "https://a.test");

    // Focus & close callbacks
    ctx.request_focus_tab(&popup_id);
    assert_eq!(
        cb.focuses.lock().unwrap().as_slice(),
        std::slice::from_ref(&popup_id)
    );

    // Inbox bounded eviction at MAX_TAB_INBOX_EVENTS
    for i in 0..(MAX_TAB_INBOX_EVENTS + 25) {
        inbox1.push(CrossTabEvent::Storage {
            origin: "https://a.test".into(),
            url: "https://a.test/auth".into(),
            key: Some(format!("k{i}")),
            old_value: None,
            new_value: Some("v".into()),
        });
    }
    let drained = inbox1.drain();
    assert_eq!(drained.len(), MAX_TAB_INBOX_EVENTS);
    assert!(!inbox1.has_pending());

    // Close frees slot and notifies remaining tab
    ctx.request_close_tab(&popup_id);
    assert!(ctx.is_tab_closed(&popup_id));
    assert_eq!(ctx.open_tab_count(), 1);
    assert_eq!(
        cb.closes.lock().unwrap().as_slice(),
        std::slice::from_ref(&popup_id)
    );

    // Reopening with noopener sets opener_tab_id == None
    let noopen = ctx
        .request_open_tab(
            "tab-1",
            "https://a.test",
            "https://a.test/new",
            "_blank",
            true,
            false,
        )
        .expect("slot freed");
    assert_eq!(ctx.get_inbox(&noopen).unwrap().opener_tab_id(), None);

    // Opaque origins ("null") never broadcast storage/channel events across tabs
    let opaque_ctx = SharedBrowserContext::new();
    let _o1 = opaque_ctx
        .register_tab("o1".into(), None, "about:blank", "")
        .unwrap();
    let o2 = opaque_ctx
        .register_tab("o2".into(), None, "about:blank", "")
        .unwrap();
    opaque_ctx.broadcast_storage_event(
        "o1",
        "null",
        "about:blank",
        Some("k".into()),
        None,
        Some("v".into()),
    );
    opaque_ctx.broadcast_channel_message("o1", "null", "chan", b"hi".to_vec());
    assert!(!o2.has_pending());

    // WHATWG HTML §7.3.6: `noopener` with an existing target name MUST NOT
    // hijack/reuse the named tab, and must clear opener + window.name.
    let noopen_ctx = SharedBrowserContext::with_max_tabs(4);
    let noopen_cb = Arc::new(RecordingCallbacks::default());
    noopen_ctx.set_host_callbacks(noopen_cb.clone());
    noopen_ctx
        .register_tab("tab-1".into(), None, "https://a.test/", "main")
        .unwrap();
    let named_id = noopen_ctx
        .request_open_tab(
            "tab-1",
            "https://a.test",
            "https://a.test/auth",
            "authPopup",
            false,
            false,
        )
        .unwrap();
    let isolated_id = noopen_ctx
        .request_open_tab(
            "tab-1",
            "https://a.test",
            "https://untrusted.test/",
            "authPopup",
            true,
            false,
        )
        .unwrap();
    assert_ne!(isolated_id, named_id);
    assert!(
        !noopen_cb
            .opens
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .reused_existing
    );
    assert_eq!(
        noopen_cb.opens.lock().unwrap().last().unwrap().target_name,
        ""
    );
    let isolated_inbox = noopen_ctx.get_inbox(&isolated_id).unwrap();
    assert_eq!(isolated_inbox.opener_tab_id(), None);
    assert_eq!(isolated_inbox.name(), "");
    assert_eq!(
        noopen_ctx
            .get_inbox(&named_id)
            .unwrap()
            .opener_tab_id()
            .as_deref(),
        Some("tab-1")
    );
}

#[tokio::test]
async fn cross_tab_drain_stops_on_close_and_skips_tab_closed_count() {
    let ctx = SharedBrowserContext::new();
    let inbox1 = ctx
        .register_tab("tab-1".into(), None, "https://shop.test/a", "")
        .unwrap();
    let _inbox2 = ctx
        .register_tab("tab-2".into(), None, "https://shop.test/b", "")
        .unwrap();
    let _inbox3 = ctx
        .register_tab("tab-3".into(), None, "https://shop.test/c", "")
        .unwrap();

    let html = r#"<!doctype html><html><body><script>
        window.__seen = [];
        window.addEventListener('storage', (e) => {
            window.__seen.push(e.key);
            window.close();
        });
    </script></body></html>"#;

    let mut page1 = Page::from_html_with_tab_context(
        html,
        "https://shop.test/a",
        None,
        None,
        TabContextBinding::new("tab-1", None, Arc::clone(&ctx)),
    )
    .await
    .expect("tab-1");
    let mut page3 = Page::from_html_with_tab_context(
        "<!doctype html><html><body></body></html>",
        "https://shop.test/c",
        None,
        None,
        TabContextBinding::new("tab-3", None, Arc::clone(&ctx)),
    )
    .await
    .expect("tab-3");

    // Enqueue two storage events into tab-1; the first handler calls window.close(),
    // so the second event MUST NOT be dispatched.
    for key in ["k1", "k2"] {
        inbox1.push(CrossTabEvent::Storage {
            origin: "https://shop.test".into(),
            url: "https://shop.test/b".into(),
            key: Some(key.into()),
            old_value: None,
            new_value: Some("v".into()),
        });
    }
    let dispatched = page1.drain_cross_tab_events();
    assert_eq!(dispatched, 1);
    assert!(ctx.is_tab_closed("tab-1"));
    assert_eq!(
        page1.evaluate("JSON.stringify(window.__seen)").unwrap(),
        r#"["k1"]"#
    );

    // Sibling TabClosed notifications must not inflate dispatched event count.
    ctx.mark_tab_closed("tab-2");
    assert_eq!(page3.drain_cross_tab_events(), 0);
}
