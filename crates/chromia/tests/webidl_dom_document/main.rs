//! Native V8 Wave 3B Core DOM Tree integration tests (owned by `proxy-gateway`):
//! - `HTMLElement`, `SVGElement`, `HTMLTemplateElement`, `HTMLIFrameElement`
//! - `Document` (constructable), `HTMLDocument` (illegal ctor)
//! - Canonical `[LegacyUnforgeable]` `window.document`

mod document_tests;
mod elements_tests;
mod iframe_doc_tests;

use chromia::Page;
use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::runtime::{BrowserRuntimeOptions, create_worker_runtime};
use chromia::stealth::{StealthProfile, presets};
use deno_core::v8;
use std::time::Duration;

pub(crate) fn html(head: &str, body: &str) -> String {
    format!("<!DOCTYPE html><html><head>{head}</head><body>{body}</body></html>")
}

pub(crate) async fn eval_async_json(
    head: &str,
    body: &str,
    profile: Option<StealthProfile>,
    js_async_body: &str,
) -> serde_json::Value {
    let mut page = Page::from_html(&html(head, body), profile)
        .await
        .expect("page builds");
    let script = format!(
        "(async () => {{ {js_async_body} }})().then(\
            r => {{ globalThis.__res = JSON.stringify(r); }},\
            e => {{ globalThis.__res = JSON.stringify({{ __err: String(e), stack: e && e.stack }}); }}\
        );"
    );
    page.evaluate(&script).expect("evaluate script");
    page.evaluate_async("void 0", Duration::from_millis(80))
        .await
        .ok();
    let raw = page.evaluate("globalThis.__res").expect("read __res");
    let val: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid json `{raw}`: {e}"));
    if let Some(err) = val.get("__err") {
        panic!("async script rejected: {err} (raw: {raw})");
    }
    val
}

#[tokio::test]
async fn dom_document_webidl_authenticity_descriptors_child_realm_and_worker_gating() {
    let res = eval_async_json(
        "",
        r#"<div id="d"></div>"#,
        None,
        r#"
        const ctors = [
            'HTMLElement', 'SVGElement',
            'HTMLTemplateElement', 'HTMLIFrameElement',
            'Document', 'HTMLDocument',
        ];
        const info = {};
        for (const name of ctors) {
            const C = window[name];
            const desc = Object.getOwnPropertyDescriptor(window, name);
            let new0 = 'ok';
            let instInfo = null;
            try {
                const inst = new C();
                instInfo = {
                    nodeType: inst.nodeType,
                    nodeName: inst.nodeName,
                    isDoc: inst instanceof Document,
                    isHtmlDoc: inst instanceof HTMLDocument,
                    defaultView: inst.defaultView,
                    location: inst.location,
                    url: inst.URL,
                };
            } catch (e) {
                new0 = e.name + ': ' + e.message;
            }
            info[name] = {
                type: typeof C,
                toStr: Function.prototype.toString.call(C),
                len: C.length,
                tag: C.prototype[Symbol.toStringTag],
                parentProto: Object.getPrototypeOf(C.prototype)?.constructor?.name ?? null,
                parentCtor: Object.getPrototypeOf(C)?.name ?? null,
                enumerable: desc.enumerable,
                writable: desc.writable,
                configurable: desc.configurable,
                new0,
                instInfo,
            };
        }

        // Canonical [LegacyUnforgeable] window.document
        const docDesc = Object.getOwnPropertyDescriptor(window, 'document');
        const htmlDocOwnKeys = Object.getOwnPropertyNames(HTMLDocument.prototype);
        const winDoc = {
            enumerable: docDesc.enumerable,
            configurable: docDesc.configurable,
            hasGet: typeof docDesc.get === 'function',
            getToStr: Function.prototype.toString.call(docDesc.get),
            setIsUndef: docDesc.set === undefined,
            sameObj: window.document === document,
            isHtmlDoc: document instanceof HTMLDocument,
            isDoc: document instanceof Document,
            isNode: document instanceof Node,
            isEventTarget: document instanceof EventTarget,
            toStrTag: Object.prototype.toString.call(document),
            defaultViewIsWin: document.defaultView === window,
            locIsWinLoc: document.location === window.location,
            htmlDocOwnKeys,
        };

        // Illegal invocation checks on prototype getters/methods across all 6 interfaces.
        const illegal = {};
        for (const [label, fn] of [
            ['html.title', () => Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'title').get.call({})],
            ['html.innerText', () => Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'innerText').get.call({})],
            ['html.focus', () => HTMLElement.prototype.focus.call({})],
            ['svg.ownerSVGElement', () => Object.getOwnPropertyDescriptor(SVGElement.prototype, 'ownerSVGElement').get.call({})],
            ['svg.getBBox', () => SVGGraphicsElement.prototype.getBBox.call({})],
            ['tpl.content', () => Object.getOwnPropertyDescriptor(HTMLTemplateElement.prototype, 'content').get.call({})],
            ['iframe.sandbox', () => Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'sandbox').get.call({})],
            ['doc.createElement', () => Document.prototype.createElement.call({}, 'div')],
            ['doc.body', () => Object.getOwnPropertyDescriptor(Document.prototype, 'body').get.call({})],
            ['doc.cookie', () => Object.getOwnPropertyDescriptor(Document.prototype, 'cookie').get.call({})],
            ['doc.write', () => Document.prototype.write.call({}, 'x')],
        ]) {
            try { fn(); illegal[label] = 'no-throw'; } catch (e) { illegal[label] = e.name; }
        }

        // Cross-interface illegal invocation: calling HTMLTemplateElement getter on plain div.
        let crossErr = 'no-throw';
        try {
            Object.getOwnPropertyDescriptor(HTMLTemplateElement.prototype, 'content').get.call(document.getElementById('d'));
        } catch (e) {
            crossErr = e.name;
        }

        return { info, winDoc, illegal, crossErr };
        "#,
    )
    .await;

    let expected_chains = [
        ("HTMLElement", "Element", false),
        ("SVGElement", "Element", false),
        ("HTMLTemplateElement", "HTMLElement", false),
        ("HTMLIFrameElement", "HTMLElement", false),
        ("Document", "Node", true),
        ("HTMLDocument", "Document", false),
    ];
    for (name, parent, constructable) in expected_chains {
        let entry = &res["info"][name];
        assert_eq!(entry["type"], "function", "{name} typeof");
        assert_eq!(
            entry["toStr"],
            format!("function {name}() {{ [native code] }}"),
            "{name} toString"
        );
        assert_eq!(entry["len"], 0, "{name}.length");
        assert_eq!(entry["tag"], name, "{name}[Symbol.toStringTag]");
        assert_eq!(entry["parentProto"], parent, "{name}.prototype chain");
        assert_eq!(entry["parentCtor"], parent, "{name} ctor chain");
        assert_eq!(entry["enumerable"], false, "{name} enumerable");
        assert_eq!(entry["writable"], true, "{name} writable");
        assert_eq!(entry["configurable"], true, "{name} configurable");
        if constructable {
            assert_eq!(entry["new0"], "ok", "new Document() must succeed");
            assert_eq!(entry["instInfo"]["nodeType"], 9);
            assert_eq!(entry["instInfo"]["nodeName"], "#document");
            assert_eq!(entry["instInfo"]["isDoc"], true);
            assert_eq!(entry["instInfo"]["isHtmlDoc"], false);
            assert!(entry["instInfo"]["defaultView"].is_null());
            assert!(entry["instInfo"]["location"].is_null());
            assert_eq!(entry["instInfo"]["url"], "about:blank");
        } else {
            let err = entry["new0"].as_str().unwrap_or("");
            assert!(
                err.starts_with("TypeError:") && err.contains("Illegal constructor"),
                "expected Illegal constructor for {name}, got {err}"
            );
        }
    }

    assert_eq!(res["winDoc"]["enumerable"], true);
    assert_eq!(res["winDoc"]["configurable"], false);
    assert_eq!(res["winDoc"]["hasGet"], true);
    assert_eq!(
        res["winDoc"]["getToStr"],
        "function get document() { [native code] }"
    );
    assert_eq!(res["winDoc"]["setIsUndef"], true);
    assert_eq!(res["winDoc"]["sameObj"], true);
    assert_eq!(res["winDoc"]["isHtmlDoc"], true);
    assert_eq!(res["winDoc"]["isDoc"], true);
    assert_eq!(res["winDoc"]["isNode"], true);
    assert_eq!(res["winDoc"]["isEventTarget"], true);
    assert_eq!(res["winDoc"]["toStrTag"], "[object HTMLDocument]");
    assert_eq!(res["winDoc"]["defaultViewIsWin"], true);
    assert_eq!(res["winDoc"]["locIsWinLoc"], true);
    assert_eq!(
        res["winDoc"]["htmlDocOwnKeys"],
        serde_json::json!(["constructor"])
    );

    for (k, v) in res["illegal"].as_object().unwrap() {
        assert_eq!(v, "TypeError", "illegal invocation {k}");
    }
    assert_eq!(res["crossErr"], "TypeError");

    // Child realm distinctness: create_child_realm gets distinct constructors/prototypes
    // and does NOT lock down `document` as non-configurable before iframe mount.
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            ..Default::default()
        },
    );
    {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        let main_global = scope.get_current_context().global(scope);
        let (child_ctx_g, _) = create_child_realm(scope).expect("create_child_realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = child_ctx.global(scope);
        for name in [
            "HTMLElement",
            "SVGElement",
            "HTMLTemplateElement",
            "HTMLIFrameElement",
            "Document",
            "HTMLDocument",
        ] {
            let k = v8::String::new(scope, name).unwrap();
            let mv = main_global.get(scope, k.into()).unwrap();
            let cv = child_global.get(scope, k.into()).unwrap();
            assert!(mv.is_function(), "main {name} missing");
            assert!(cv.is_function(), "child {name} missing");
            assert!(!mv.strict_equals(cv), "{name} must be realm-distinct");
        }
        // Child realm `document` is not pre-locked non-configurable so iframe
        // mounting via op_set_child_realm_prop("document", ...) succeeds.
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let doc_k = v8::String::new(cs, "document").unwrap();
        let custom_doc = v8::Object::new(cs);
        assert!(
            child_global
                .set(cs, doc_k.into(), custom_doc.into())
                .unwrap_or(false)
        );
    }

    // Worker realm gating: NONE of the 6 Window-only DOM interfaces exist in Workers.
    let mut worker_rt = create_worker_runtime(Some(presets::chrome_160_macos()), false);
    let val = worker_rt
        .execute_script(
            "<worker-dom-doc>",
            r#"JSON.stringify([
                typeof HTMLElement,
                typeof SVGElement,
                typeof HTMLTemplateElement,
                typeof HTMLIFrameElement,
                typeof Document,
                typeof HTMLDocument,
                typeof document,
            ])"#,
        )
        .expect("worker eval");
    let worker_check = {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), &ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };
    assert_eq!(
        worker_check,
        r#"["undefined","undefined","undefined","undefined","undefined","undefined","undefined"]"#
    );
}
