//! Native V8 Wave 2 Observer WebIDL integration tests:
//! - `MutationObserver`, `MutationRecord`, `WebKitMutationObserver` alias
//! - `ResizeObserver`, `ResizeObserverEntry`, `ResizeObserverSize`
//! - `IntersectionObserver`, `IntersectionObserverEntry`
//!
//! Covers WebIDL authenticity (`[native code]`, descriptors, `Illegal constructor`,
//! `Illegal invocation`, child iframe realms, Worker `is_worker` gating, zero
//! stealth hook leaks), WHATWG/W3C functional semantics, re-entrant JS safety
//! (zero `RefCell` panics), warm-reuse reset, full-GC cycle reclamation, and
//! exception-preservation / leaf-swap regressions.

mod edge_gc_tests;
mod functional_tests;

use chromia::Page;
use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::stealth::StealthProfile;
use deno_core::v8;
use std::time::Duration;

pub(crate) fn html(body: &str) -> String {
    format!("<!DOCTYPE html><html><head></head><body>{body}</body></html>")
}

pub(crate) async fn eval_async_json(body: &str, js_async_body: &str) -> serde_json::Value {
    let mut page = Page::from_html(&html(body), None::<StealthProfile>)
        .await
        .expect("page builds");
    let script = format!(
        "(async () => {{ {js_async_body} }})().then(\
            r => {{ globalThis.__res = JSON.stringify(r); }},\
            e => {{ globalThis.__res = JSON.stringify({{ __err: String(e), stack: e && e.stack }}); }}\
        );"
    );
    page.evaluate(&script).expect("evaluate script");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if matches!(
            page.evaluate("globalThis.__res !== undefined").as_deref(),
            Ok("true")
        ) || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page.evaluate("globalThis.__res").expect("read __res");
    let val: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid json `{raw}`: {e}"));
    if let Some(err) = val.get("__err") {
        panic!("async script rejected: {err} (raw: {raw})");
    }
    val
}

#[tokio::test]
async fn observer_webidl_authenticity_descriptors_child_realm_and_worker_gating() {
    let res = eval_async_json(
        r#"<div id="el"></div>"#,
        r#"
        const ctors = [
            'MutationObserver', 'MutationRecord',
            'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize',
            'IntersectionObserver', 'IntersectionObserverEntry',
        ];
        const info = {};
        for (const name of ctors) {
            const C = window[name];
            const desc = Object.getOwnPropertyDescriptor(window, name);
            let new0 = 'ok';
            try { new C(); } catch (e) { new0 = e.name + ': ' + e.message; }
            info[name] = {
                type: typeof C,
                toStr: Function.prototype.toString.call(C),
                len: C.length,
                tag: C.prototype[Symbol.toStringTag],
                enumerable: desc.enumerable,
                writable: desc.writable,
                configurable: desc.configurable,
                protoKeys: Object.getOwnPropertyNames(C.prototype).filter(k => k !== 'constructor').sort(),
                new0,
            };
        }

        // Illegal invocation checks on prototype methods & getters.
        const illegal = {};
        for (const [label, fn] of [
            ['mo.observe', () => MutationObserver.prototype.observe.call({}, document.body, { childList: true })],
            ['mo.disconnect', () => MutationObserver.prototype.disconnect.call({})],
            ['mo.takeRecords', () => MutationObserver.prototype.takeRecords.call({})],
            ['mr.type', () => Object.getOwnPropertyDescriptor(MutationRecord.prototype, 'type').get.call({})],
            ['ro.observe', () => ResizeObserver.prototype.observe.call({}, document.getElementById('el'))],
            ['ro.disconnect', () => ResizeObserver.prototype.disconnect.call({})],
            ['roe.target', () => Object.getOwnPropertyDescriptor(ResizeObserverEntry.prototype, 'target').get.call({})],
            ['ros.inlineSize', () => Object.getOwnPropertyDescriptor(ResizeObserverSize.prototype, 'inlineSize').get.call({})],
            ['io.observe', () => IntersectionObserver.prototype.observe.call({}, document.getElementById('el'))],
            ['io.rootMargin', () => Object.getOwnPropertyDescriptor(IntersectionObserver.prototype, 'rootMargin').get.call({})],
            ['ioe.isIntersecting', () => Object.getOwnPropertyDescriptor(IntersectionObserverEntry.prototype, 'isIntersecting').get.call({})],
        ]) {
            try { fn(); illegal[label] = 'no-throw'; } catch (e) { illegal[label] = e.name; }
        }

        // Subclassing genuine V8 API constructors must work cleanly.
        class CustomMO extends MutationObserver {}
        const subOk = new CustomMO(() => {}) instanceof MutationObserver;

        // Zero transient MO hook leaks on window.
        const winKeys = Object.getOwnPropertyNames(window);
        const hookLeaked = winKeys.includes('__bo_notify_mo') || winKeys.includes('__bo_bind_mo_notify');

        // Worker gating: NONE of the 7 Window-only Observer interfaces may exist in a Worker.
        const workerCode = `
            const names = [
                'MutationObserver', 'MutationRecord', 'WebKitMutationObserver',
                'ResizeObserver', 'ResizeObserverEntry', 'ResizeObserverSize',
                'IntersectionObserver', 'IntersectionObserverEntry',
            ];
            const present = names.filter(n => typeof self[n] !== 'undefined');
            self.postMessage(present);
        `;
        const blobUrl = URL.createObjectURL(new Blob([workerCode], { type: 'application/javascript' }));
        const workerPresent = await new Promise((resolve, reject) => {
            const w = new Worker(blobUrl);
            w.onmessage = (e) => { w.terminate(); resolve(e.data); };
            w.onerror = (e) => { w.terminate(); reject(new Error(e.message || 'worker err')); };
        });

        return {
            info,
            illegal,
            subOk,
            hookLeaked,
            webkitAliasSame: window.WebKitMutationObserver === window.MutationObserver,
            webkitAliasEnum: Object.getOwnPropertyDescriptor(window, 'WebKitMutationObserver').enumerable,
            workerPresent,
        };
        "#,
    )
    .await;

    assert_eq!(res["subOk"], true);
    assert_eq!(res["hookLeaked"], false);
    assert_eq!(res["webkitAliasSame"], true);
    assert_eq!(res["webkitAliasEnum"], false);
    assert_eq!(res["workerPresent"], serde_json::json!([]));

    let expected_lengths = [
        ("MutationObserver", 1),
        ("MutationRecord", 0),
        ("ResizeObserver", 1),
        ("ResizeObserverEntry", 0),
        ("ResizeObserverSize", 0),
        ("IntersectionObserver", 1),
        ("IntersectionObserverEntry", 0),
    ];
    for (name, len) in expected_lengths {
        let entry = &res["info"][name];
        assert_eq!(entry["type"], "function", "{name}");
        assert_eq!(
            entry["toStr"],
            format!("function {name}() {{ [native code] }}"),
            "{name} must be genuine native code"
        );
        assert_eq!(entry["len"], len, "{name}.length");
        assert_eq!(entry["tag"], name, "{name} Symbol.toStringTag");
        assert_eq!(entry["enumerable"], false, "{name} non-enumerable");
        assert_eq!(entry["writable"], true, "{name} writable");
        assert_eq!(entry["configurable"], true, "{name} configurable");
    }

    for non_ctor in [
        "MutationRecord",
        "ResizeObserverEntry",
        "ResizeObserverSize",
        "IntersectionObserverEntry",
    ] {
        let msg = res["info"][non_ctor]["new0"].as_str().unwrap_or("");
        assert!(
            msg.contains("Illegal constructor"),
            "{non_ctor} must throw Illegal constructor, got: {msg}"
        );
    }

    assert_eq!(
        res["info"]["MutationRecord"]["protoKeys"],
        serde_json::json!([
            "addedNodes",
            "attributeName",
            "attributeNamespace",
            "nextSibling",
            "oldValue",
            "previousSibling",
            "removedNodes",
            "target",
            "type"
        ])
    );
    assert_eq!(
        res["info"]["ResizeObserverEntry"]["protoKeys"],
        serde_json::json!([
            "borderBoxSize",
            "contentBoxSize",
            "contentRect",
            "devicePixelContentBoxSize",
            "target"
        ])
    );
    assert_eq!(
        res["info"]["IntersectionObserver"]["protoKeys"],
        serde_json::json!([
            "delay",
            "disconnect",
            "observe",
            "root",
            "rootMargin",
            "scrollMargin",
            "takeRecords",
            "thresholds",
            "trackVisibility",
            "unobserve"
        ])
    );
    assert_eq!(
        res["info"]["IntersectionObserverEntry"]["protoKeys"],
        serde_json::json!([
            "boundingClientRect",
            "intersectionRatio",
            "intersectionRect",
            "isIntersecting",
            "isVisible",
            "rootBounds",
            "target",
            "time"
        ])
    );

    for (k, v) in res["illegal"].as_object().unwrap() {
        assert_eq!(v, "TypeError", "{k} must throw TypeError on invalid this");
    }

    // Verify child iframe realm receives realm-distinct constructors + WebKitMutationObserver
    // and ZERO transient `__bo_notify_mo` / `__bo_bind_mo_notify` properties.
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            ..Default::default()
        },
    );
    let child_json = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        let (child_ctx_g, _) = create_child_realm(scope).expect("create_child_realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cs,
            r#"JSON.stringify({
                mo: typeof MutationObserver,
                webkitSame: WebKitMutationObserver === MutationObserver,
                ro: typeof ResizeObserver,
                io: typeof IntersectionObserver,
                hookLeak: ('__bo_notify_mo' in globalThis) || ('__bo_bind_mo_notify' in globalThis),
            })"#,
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        script.run(cs).unwrap().to_rust_string_lossy(cs)
    };
    let cv: serde_json::Value = serde_json::from_str(&child_json).unwrap();
    assert_eq!(cv["mo"], "function");
    assert_eq!(cv["webkitSame"], true);
    assert_eq!(cv["ro"], "function");
    assert_eq!(cv["io"], "function");
    assert_eq!(cv["hookLeak"], false);
}
