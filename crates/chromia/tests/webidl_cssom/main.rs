//! Native V8 Wave 3A CSSOM & CSSOM View integration tests:
//! - `CSSStyleDeclaration` (inline, computed, rule-backed)
//! - `StyleSheet`, `CSSStyleSheet`, `StyleSheetList`
//! - `CSSRule`, `CSSStyleRule`, `CSSRuleList`
//! - `MediaQueryList`, `MediaQueryListEvent`
//! - Native `window.getComputedStyle` & `window.matchMedia`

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
async fn cssom_webidl_authenticity_descriptors_child_realm_and_worker_gating() {
    let res = eval_async_json(
        r#"<style>.box { color: red; }</style>"#,
        r#"<div id="el" class="box" style="margin-top: 5px"></div>"#,
        None,
        r#"
        const ctors = [
            'CSSStyleDeclaration', 'StyleSheet', 'CSSStyleSheet', 'StyleSheetList',
            'CSSRule', 'CSSStyleRule', 'CSSRuleList',
            'MediaQueryList', 'MediaQueryListEvent',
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
                parentProto: Object.getPrototypeOf(C.prototype)?.constructor?.name ?? null,
                parentCtor: Object.getPrototypeOf(C)?.name ?? null,
                enumerable: desc.enumerable,
                writable: desc.writable,
                configurable: desc.configurable,
                new0,
            };
        }

        // CSSRule constants on both constructor and prototype.
        const ruleConsts = {
            ctorStyle: CSSRule.STYLE_RULE,
            protoStyle: CSSRule.prototype.STYLE_RULE,
            ctorMedia: CSSRule.MEDIA_RULE,
            ctorKeyframes: CSSRule.KEYFRAMES_RULE,
            ctorSupports: CSSRule.SUPPORTS_RULE,
            ctorFontFeature: CSSRule.FONT_FEATURE_VALUES_RULE,
        };

        // Illegal invocation checks on prototype methods & getters.
        const illegal = {};
        for (const [label, fn] of [
            ['style.cssText', () => Object.getOwnPropertyDescriptor(CSSStyleDeclaration.prototype, 'cssText').get.call({})],
            ['style.getPropertyValue', () => CSSStyleDeclaration.prototype.getPropertyValue.call({}, 'color')],
            ['ss.type', () => Object.getOwnPropertyDescriptor(StyleSheet.prototype, 'type').get.call({})],
            ['css.insertRule', () => CSSStyleSheet.prototype.insertRule.call({}, 'a {}')],
            ['ssl.item', () => StyleSheetList.prototype.item.call({}, 0)],
            ['rule.type', () => Object.getOwnPropertyDescriptor(CSSRule.prototype, 'type').get.call({})],
            ['sr.selectorText', () => Object.getOwnPropertyDescriptor(CSSStyleRule.prototype, 'selectorText').get.call({})],
            ['rl.item', () => CSSRuleList.prototype.item.call({}, 0)],
            ['mql.matches', () => Object.getOwnPropertyDescriptor(MediaQueryList.prototype, 'matches').get.call({})],
            ['mqle.media', () => Object.getOwnPropertyDescriptor(MediaQueryListEvent.prototype, 'media').get.call({})],
        ]) {
            try { fn(); illegal[label] = 'no-throw'; } catch (e) { illegal[label] = e.name; }
        }

        // Window globals: getComputedStyle & matchMedia.
        const gcsDesc = Object.getOwnPropertyDescriptor(window, 'getComputedStyle');
        const mmDesc = Object.getOwnPropertyDescriptor(window, 'matchMedia');
        const winFns = {
            gcsToStr: Function.prototype.toString.call(window.getComputedStyle),
            gcsLen: window.getComputedStyle.length,
            gcsEnum: gcsDesc.enumerable,
            gcsWr: gcsDesc.writable,
            gcsCfg: gcsDesc.configurable,
            mmToStr: Function.prototype.toString.call(window.matchMedia),
            mmLen: window.matchMedia.length,
            mmEnum: mmDesc.enumerable,
            mmWr: mmDesc.writable,
            mmCfg: mmDesc.configurable,
        };

        // Zero transient CSSOM factory hook leaks on window.
        const winKeys = Object.getOwnPropertyNames(window);
        const hookLeaked = winKeys.includes('__bo_cssom_factories') || winKeys.includes('__bo_bind_cssom_factories');

        // Subclassing genuine V8 constructors.
        class MySheet extends CSSStyleSheet {}
        class MyMqlEv extends MediaQueryListEvent {}
        const subOk = (new MySheet() instanceof CSSStyleSheet)
            && (new MySheet() instanceof StyleSheet)
            && (new MyMqlEv('change') instanceof MediaQueryListEvent)
            && (new MyMqlEv('change') instanceof Event);

        // Worker gating: NONE of the 9 Window-only CSSOM interfaces or helpers may exist in a Worker.
        const workerCode = `
            const names = [
                'CSSStyleDeclaration', 'StyleSheet', 'CSSStyleSheet', 'StyleSheetList',
                'CSSRule', 'CSSStyleRule', 'CSSRuleList',
                'MediaQueryList', 'MediaQueryListEvent',
                'getComputedStyle', 'matchMedia',
            ];
            self.postMessage(names.filter(n => typeof self[n] !== 'undefined'));
        `;
        const blobUrl = URL.createObjectURL(new Blob([workerCode], { type: 'application/javascript' }));
        const workerPresent = await new Promise((resolve, reject) => {
            const w = new Worker(blobUrl);
            w.onmessage = (e) => { w.terminate(); resolve(e.data); };
            w.onerror = (e) => { w.terminate(); reject(new Error(e.message || 'worker err')); };
        });

        return { info, ruleConsts, illegal, winFns, hookLeaked, subOk, workerPresent };
        "#,
    )
    .await;

    assert_eq!(res["hookLeaked"], false);
    assert_eq!(res["subOk"], true);
    assert_eq!(res["workerPresent"], serde_json::json!([]));

    let expected = [
        ("CSSStyleDeclaration", 0, "Object", "", true),
        ("StyleSheet", 0, "Object", "", true),
        ("CSSStyleSheet", 0, "StyleSheet", "StyleSheet", false),
        ("StyleSheetList", 0, "Object", "", true),
        ("CSSRule", 0, "Object", "", true),
        ("CSSStyleRule", 0, "CSSRule", "CSSRule", true),
        ("CSSRuleList", 0, "Object", "", true),
        ("MediaQueryList", 0, "EventTarget", "EventTarget", true),
        ("MediaQueryListEvent", 1, "Event", "Event", false),
    ];
    for (name, len, parent_proto, parent_ctor, is_illegal) in expected {
        let e = &res["info"][name];
        assert_eq!(e["type"], "function", "{name}");
        assert_eq!(
            e["toStr"],
            format!("function {name}() {{ [native code] }}"),
            "{name} must be native code"
        );
        assert_eq!(e["len"], len, "{name}.length");
        assert_eq!(e["tag"], name, "{name} toStringTag");
        assert_eq!(e["parentProto"], parent_proto, "{name} prototype parent");
        assert_eq!(e["parentCtor"], parent_ctor, "{name} ctor parent");
        assert_eq!(e["enumerable"], false, "{name} non-enumerable");
        assert_eq!(e["writable"], true, "{name} writable");
        assert_eq!(e["configurable"], true, "{name} configurable");
        let new0 = e["new0"].as_str().unwrap_or("");
        if is_illegal {
            assert!(
                new0.contains("Illegal constructor"),
                "{name} must throw Illegal constructor, got: {new0}"
            );
        }
    }

    assert_eq!(res["ruleConsts"]["ctorStyle"], 1);
    assert_eq!(res["ruleConsts"]["protoStyle"], 1);
    assert_eq!(res["ruleConsts"]["ctorMedia"], 4);
    assert_eq!(res["ruleConsts"]["ctorKeyframes"], 7);
    assert_eq!(res["ruleConsts"]["ctorSupports"], 12);
    assert_eq!(res["ruleConsts"]["ctorFontFeature"], 14);

    for (k, v) in res["illegal"].as_object().unwrap() {
        assert_eq!(v, "TypeError", "{k} must throw TypeError on invalid this");
    }

    assert_eq!(
        res["winFns"]["gcsToStr"],
        "function getComputedStyle() { [native code] }"
    );
    assert_eq!(res["winFns"]["gcsLen"], 1);
    assert_eq!(res["winFns"]["gcsEnum"], true);
    assert_eq!(res["winFns"]["gcsWr"], true);
    assert_eq!(res["winFns"]["gcsCfg"], true);
    assert_eq!(
        res["winFns"]["mmToStr"],
        "function matchMedia() { [native code] }"
    );
    assert_eq!(res["winFns"]["mmLen"], 1);
    assert_eq!(res["winFns"]["mmEnum"], true);
    assert_eq!(res["winFns"]["mmWr"], true);
    assert_eq!(res["winFns"]["mmCfg"], true);

    // Child iframe realm receives realm-distinct CSSOM ctors + helpers and zero factory leaks.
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
                css: typeof CSSStyleSheet,
                mql: typeof MediaQueryList,
                gcs: typeof getComputedStyle,
                mm: typeof matchMedia,
                mmOk: matchMedia('(min-width: 1px)').matches,
                hookLeak: ('__bo_cssom_factories' in globalThis) || ('__bo_bind_cssom_factories' in globalThis),
            })"#,
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        script.run(cs).unwrap().to_rust_string_lossy(cs)
    };
    let cv: serde_json::Value = serde_json::from_str(&child_json).unwrap();
    assert_eq!(cv["css"], "function");
    assert_eq!(cv["mql"], "function");
    assert_eq!(cv["gcs"], "function");
    assert_eq!(cv["mm"], "function");
    assert_eq!(cv["mmOk"], true);
    assert_eq!(cv["hookLeak"], false);
}
