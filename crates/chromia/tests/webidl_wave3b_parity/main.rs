//! Native WebIDL Wave 3B parity, Window/Worker exposure, child-realm identity,
//! and Core DOM / React 19 / Svelte 5 / GC test suite (all 17 Window-only
//! Core DOM interfaces).

mod chrome_diff;
mod dom_tests;

use chromia::Page;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE3B_INTERFACES_JS: &str = r#"[
    'Node', 'Attr', 'NamedNodeMap',
    'CharacterData', 'Text', 'Comment',
    'DocumentType', 'DocumentFragment', 'ShadowRoot',
    'Element', 'DOMStringMap',
    'HTMLElement', 'SVGElement',
    'Document', 'HTMLDocument',
    'HTMLTemplateElement', 'HTMLIFrameElement'
]"#;

pub(crate) async fn eval_json(script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><head><title>W3B</title><style>.box{color:rgb(1,2,3)}</style></head>\
         <body><div id='box' class='a b' data-user-id='42' disabled='' style='width:120px;height:40px'>hello</div></body></html>",
        "https://example.com/app?q=1#top",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='box'>hello</div></body></html>",
        "https://example.com/app?q=1#top",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let script = format!(
        r#"(async () => {{
            try {{
                const res = await (async () => {{ {async_body} }})();
                globalThis.__probeOut = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__probeOut = JSON.stringify({{
                    ok: false,
                    err: String(e && e.stack ? e.stack : e),
                }});
            }}
        }})()"#
    );
    page.evaluate(&script).expect("kick async probe");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if page
            .evaluate("typeof globalThis.__probeOut === 'string'")
            .unwrap_or_default()
            == "true"
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page
        .evaluate("globalThis.__probeOut || 'null'")
        .expect("read probe result");
    let envelope: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"));
    assert_eq!(
        envelope["ok"],
        Value::Bool(true),
        "async probe threw: {envelope}"
    );
    envelope["value"].clone()
}

// ============================================================================
// Offline Wave 3B Native Surface Audit (all 17 Window-only Core DOM interfaces)
// ============================================================================

#[tokio::test]
async fn wave3b_all_17_constructors_and_methods_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE3B_INTERFACES_JS};
        const problems = [];
        for (const n of names) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ problems.push(n + ':not-function'); continue; }}
            const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable) {{
                problems.push(n + ':bad-global-desc:' + JSON.stringify(gDesc));
            }}
            const ctorStr = Function.prototype.toString.call(C);
            if (ctorStr !== `function ${{n}}() {{ [native code] }}`) {{
                problems.push(n + ':ctor-toString:' + ctorStr);
            }}
            const p = C.prototype;
            if (!p) {{ problems.push(n + ':missing-prototype'); continue; }}
            const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
            if (!tagDesc || tagDesc.value !== n || tagDesc.writable !== false
                || tagDesc.enumerable !== false || tagDesc.configurable !== true) {{
                problems.push(n + ':bad-toStringTag:' + JSON.stringify(tagDesc));
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    const ms = Function.prototype.toString.call(d.value);
                    if (ms !== `function ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:method-toString:${{ms}}`);
                    }}
                }}
                if (typeof d.get === 'function') {{
                    const gs = Function.prototype.toString.call(d.get);
                    if (gs !== `function get ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:get-toString:${{gs}}`);
                    }}
                }}
                if (typeof d.set === 'function') {{
                    const ss = Function.prototype.toString.call(d.set);
                    if (ss !== `function set ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:set-toString:${{ss}}`);
                    }}
                }}
            }}
        }}
        // Verify unforgeable native `window.document`
        const docDesc = Object.getOwnPropertyDescriptor(globalThis, 'document');
        if (!docDesc || typeof docDesc.get !== 'function' || docDesc.enumerable !== true || docDesc.configurable !== false) {{
            problems.push('window.document:bad-desc:' + JSON.stringify(docDesc));
        }} else {{
            const gs = Function.prototype.toString.call(docDesc.get);
            if (gs !== 'function get document() {{ [native code] }}') {{
                problems.push('window.document:getter-toString:' + gs);
            }}
        }}
        if (!(document instanceof HTMLDocument && document instanceof Document && document instanceof Node && document instanceof EventTarget)) {{
            problems.push('document:bad-instanceof');
        }}
        if (Object.getOwnPropertyDescriptor(document, 'createElement') !== undefined) {{
            problems.push('document:own-createElement-shadow');
        }}
        // Zero transient bootstrap hook leaks on globalThis
        for (const leak of [
            '__bo_bind_dom_hooks', '__bo_bind_dom_hooks_deferred',
            '__bo_notify_mo', '__bo_bind_mo_notify',
            '__bo_make_dom_token_list', '__bo_bind_make_dom_token_list',
            '__bo_make_node_list', '__bo_bind_make_node_list',
            '__bo_make_html_collection', '__bo_bind_make_html_collection',
            '__bo_cssom_factories', '__bo_bind_cssom_factories',
        ]) {{
            if (leak in globalThis) problems.push('leaked-hook:' + leak);
        }}
        return {{ count: names.length, problems }};
        "#
    );
    // Audit on a clean BrowserJsRuntime so Page's DevTools `document.cookie`
    // instrumentation does not mask the native `Document.prototype.cookie`
    // getter/setter.
    let dom = chromia::html_parser::parse_html("<!doctype html><html><body></body></html>");
    let mut rt = chromia::js_runtime::BrowserJsRuntime::new(dom);
    let raw = rt
        .execute_script(&format!("JSON.stringify((() => {{ {script} }})())"), None)
        .expect("eval surface audit");
    let res: Value = serde_json::from_str(&raw).expect("parse JSON");
    assert_eq!(res["count"], 17);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");

    // Also confirm `Page::with_profile` preserves native `document` without
    // own `createElement` shadow or leaked bootstrap hooks.
    let page_res = eval_json(
        r#"
        return {
            noOwnCreateElement: Object.getOwnPropertyDescriptor(document, 'createElement') === undefined,
            noHookLeak: !('__bo_bind_dom_hooks' in globalThis) && !('__bo_bind_dom_hooks_deferred' in globalThis),
            videoCanPlay: typeof document.createElement('video').canPlayType === 'function',
        };
        "#,
    )
    .await;
    assert_eq!(
        page_res["noOwnCreateElement"], true,
        "page_res: {page_res:#}"
    );
    assert_eq!(page_res["noHookLeak"], true, "page_res: {page_res:#}");
    assert_eq!(page_res["videoCanPlay"], true, "page_res: {page_res:#}");
}

#[tokio::test]
async fn wave3b_zero_js_source_leak_via_class_extends() {
    let script = format!(
        r#"
        const names = {WAVE3B_INTERFACES_JS};
        const leaks = [];
        const checkNonCtor = (label, fn) => {{
            try {{
                globalThis.__extTarget = fn;
                eval('class __Sub extends globalThis.__extTarget {{}}');
                leaks.push(label + ':unexpectedly-constructable');
            }} catch (e) {{
                const msg = String(e && e.message || '');
                if (!msg.includes('[native code]') || msg.includes('=>')
                    || msg.includes('_chromia') || msg.includes('WeakMap')
                    || msg.includes('ops.')) {{
                    leaks.push(label + ':source-leak:' + msg);
                }}
            }} finally {{
                delete globalThis.__extTarget;
            }}
        }};
        for (const n of names) {{
            const p = globalThis[n].prototype;
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    checkNonCtor(`${{n}}.prototype.${{k}}`, d.value);
                    break;
                }}
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.get === 'function') {{
                    checkNonCtor(`${{n}}.prototype.get_${{k}}`, d.get);
                    break;
                }}
            }}
        }}
        // Constructable interfaces must support genuine `class extends` subclassing.
        class MyText extends Text {{}}
        class MyComment extends Comment {{}}
        class MyFrag extends DocumentFragment {{}}
        class MyDoc extends Document {{}}
        return {{
            leaks,
            subText: new MyText('abc').data === 'abc',
            subComment: new MyComment('cmt').data === 'cmt',
            subFrag: new MyFrag() instanceof DocumentFragment,
            subDoc: new MyDoc() instanceof Document,
        }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["leaks"], serde_json::json!([]), "source leaks: {res:#}");
    assert_eq!(res["subText"], true);
    assert_eq!(res["subComment"], true);
    assert_eq!(res["subFrag"], true);
    assert_eq!(res["subDoc"], true);
}

#[tokio::test]
async fn wave3b_prototype_chains_and_brand_checks() {
    let script = r#"
        const edge = (Sub, Sup) =>
            Object.getPrototypeOf(Sub.prototype) === Sup.prototype
            && Object.getPrototypeOf(Sub) === Sup;
        const chains = {
            node: edge(Node, EventTarget),
            attr: edge(Attr, Node),
            charData: edge(CharacterData, Node),
            text: edge(Text, CharacterData),
            comment: edge(Comment, CharacterData),
            doctype: edge(DocumentType, Node),
            frag: edge(DocumentFragment, Node),
            shadow: edge(ShadowRoot, DocumentFragment),
            element: edge(Element, Node),
            htmlEl: edge(HTMLElement, Element),
            svgEl: edge(SVGElement, Element),
            doc: edge(Document, Node),
            htmlDoc: edge(HTMLDocument, Document),
            tpl: edge(HTMLTemplateElement, HTMLElement),
            iframe: edge(HTMLIFrameElement, HTMLElement),
        };
        const nonConstructables = [
            'Node', 'Attr', 'NamedNodeMap', 'CharacterData', 'DocumentType',
            'ShadowRoot', 'Element', 'DOMStringMap', 'HTMLElement',
            'SVGElement', 'HTMLDocument', 'HTMLTemplateElement', 'HTMLIFrameElement',
        ];
        const illegalCtorOk = {};
        for (const n of nonConstructables) {
            try { new globalThis[n](); illegalCtorOk[n] = false; }
            catch (e) { illegalCtorOk[n] = e instanceof TypeError; }
        }
        const brandChecks = {};
        const checkBrand = (label, fn) => {
            try { fn(); brandChecks[label] = false; }
            catch (e) { brandChecks[label] = e instanceof TypeError; }
        };
        checkBrand('Node.nodeType', () => Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get.call({}));
        checkBrand('Attr.value', () => Object.getOwnPropertyDescriptor(Attr.prototype, 'value').get.call({}));
        checkBrand('NamedNodeMap.length', () => Object.getOwnPropertyDescriptor(NamedNodeMap.prototype, 'length').get.call({}));
        checkBrand('CharacterData.data', () => Object.getOwnPropertyDescriptor(CharacterData.prototype, 'data').get.call({}));
        checkBrand('ShadowRoot.mode', () => Object.getOwnPropertyDescriptor(ShadowRoot.prototype, 'mode').get.call({}));
        checkBrand('Element.tagName', () => Object.getOwnPropertyDescriptor(Element.prototype, 'tagName').get.call({}));
        checkBrand('HTMLElement.innerText', () => Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'innerText').get.call({}));
        checkBrand('SVGGraphicsElement.getBBox', () => SVGGraphicsElement.prototype.getBBox.call({}));
        checkBrand('Document.createElement', () => Document.prototype.createElement.call({}, 'div'));
        checkBrand('HTMLTemplateElement.content', () => Object.getOwnPropertyDescriptor(HTMLTemplateElement.prototype, 'content').get.call({}));
        checkBrand('HTMLIFrameElement.contentWindow', () => Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'contentWindow').get.call({}));
        return { chains, illegalCtorOk, brandChecks };
    "#;
    let res = eval_json(script).await;
    for (k, v) in res["chains"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "chain failed for {k}: {res:#}");
    }
    for (k, v) in res["illegalCtorOk"].as_object().unwrap() {
        assert_eq!(
            v,
            &Value::Bool(true),
            "illegal ctor check failed for {k}: {res:#}"
        );
    }
    for (k, v) in res["brandChecks"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "brand check failed for {k}: {res:#}");
    }
}

#[tokio::test]
async fn wave3b_child_realms_expose_all_17_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);
    webidl::install_wave3a(scope, false);
    webidl::install_wave3b(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_17: &[&str] = &[
        "Node",
        "Attr",
        "NamedNodeMap",
        "CharacterData",
        "Text",
        "Comment",
        "DocumentType",
        "DocumentFragment",
        "ShadowRoot",
        "Element",
        "DOMStringMap",
        "HTMLElement",
        "SVGElement",
        "Document",
        "HTMLDocument",
        "HTMLTemplateElement",
        "HTMLIFrameElement",
    ];
    for &name in ALL_17 {
        let k = v8::String::new(scope, name).unwrap();
        let p_ctor = parent_global.get(scope, k.into()).unwrap();
        let c_ctor = child_global.get(scope, k.into()).unwrap();
        assert!(c_ctor.is_function(), "child realm missing {name}");
        assert_ne!(p_ctor, c_ctor, "child realm {name} must be realm-distinct");
    }

    let cs = &mut v8::ContextScope::new(scope, child_ctx);
    let probe = v8::String::new(
        cs,
        r#"(() => {
            const t = new Text('child');
            const c = new Comment('note');
            const f = new DocumentFragment();
            return (t instanceof Text) && (t instanceof CharacterData) && (t instanceof Node)
                && (c instanceof Comment) && (f instanceof DocumentFragment)
                && Node.ELEMENT_NODE === 1 && Node.COMMENT_NODE === 8;
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 3B native operations failed"
    );
}

#[tokio::test]
async fn wave3b_worker_isolation_excludes_all_17_window_only_interfaces() {
    let script = format!(
        r#"
        const workerSrc = `
            const expectedAbsent = {WAVE3B_INTERFACES_JS}.concat(['document']);
            const leaked = expectedAbsent.filter(n => typeof self[n] !== 'undefined');
            postMessage(JSON.stringify({{ checked: expectedAbsent.length, leaked }}));
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], {{ type: 'text/javascript' }}));
        return await new Promise((resolve, reject) => {{
            const w = new Worker(url);
            w.onmessage = (e) => {{
                w.terminate();
                URL.revokeObjectURL(url);
                resolve(JSON.parse(e.data));
            }};
            w.onerror = (e) => reject(e);
        }});
        "#
    );
    let res = eval_async_json(&script).await;
    assert_eq!(res["checked"], 18);
    assert_eq!(
        res["leaked"],
        serde_json::json!([]),
        "worker leaked Window-only Wave 3B interfaces: {res:#}"
    );
}
