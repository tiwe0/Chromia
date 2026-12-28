//! Exception propagation, warm-reuse cache reset, and cyclic full-GC
//! reclamation tests for Wave 3A CSSOM interfaces.

use crate::{eval_async_json, html};
use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::StealthProfile;
use browser_oxide::Page;
use deno_core::v8;

#[tokio::test]
async fn cssom_exception_preservation_warm_reuse_and_cyclic_gc() {
    // 1. Throwing getters & Symbol coercions propagate original JS exceptions intact.
    let res = eval_async_json(
        "",
        r#"<div id="d"></div>"#,
        None,
        r#"
        function cap(fn) {
            try { fn(); return 'no-throw'; } catch (e) { return e.name + ':' + e.message; }
        }
        const el = document.getElementById('d');
        const sheet = new CSSStyleSheet();

        let replaceSymErr = 'no-throw';
        try { await sheet.replace(Symbol('r')); } catch (e) { replaceSymErr = e.name; }

        let replace0Err = 'no-throw';
        try { await sheet.replace(); } catch (e) { replace0Err = e.name; }

        return {
            ssBaseUrl: cap(() => new CSSStyleSheet({ get baseURL() { throw new Error('ss-url'); } })),
            ssMedia: cap(() => new CSSStyleSheet({ get media() { throw new Error('ss-media'); } })),
            ssDisabled: cap(() => new CSSStyleSheet({ get disabled() { throw new Error('ss-dis'); } })),
            mqleBubbles: cap(() => new MediaQueryListEvent('change', { get bubbles() { throw new Error('ev-bub'); } })),
            mqleMedia: cap(() => new MediaQueryListEvent('change', { get media() { throw new Error('ev-med'); } })),
            mqleMatches: cap(() => new MediaQueryListEvent('change', { get matches() { throw new Error('ev-mat'); } })),
            mm0: cap(() => matchMedia()),
            mmSym: cap(() => matchMedia(Symbol('q'))),
            styleSetSym: cap(() => el.style.setProperty(Symbol('p'), '1')),
            insertSym: cap(() => sheet.insertRule(Symbol('i'))),
            replaceSymErr,
            replace0Err,
        };
        "#,
    )
    .await;

    assert_eq!(res["ssBaseUrl"], "Error:ss-url");
    assert_eq!(res["ssMedia"], "Error:ss-media");
    assert_eq!(res["ssDisabled"], "Error:ss-dis");
    assert_eq!(res["mqleBubbles"], "Error:ev-bub");
    assert_eq!(res["mqleMedia"], "Error:ev-med");
    assert_eq!(res["mqleMatches"], "Error:ev-mat");
    assert!(res["mm0"].as_str().unwrap().starts_with("TypeError:"));
    assert!(res["mmSym"].as_str().unwrap().starts_with("TypeError:"));
    assert!(res["styleSetSym"]
        .as_str()
        .unwrap()
        .starts_with("TypeError:"));
    assert!(res["insertSym"].as_str().unwrap().starts_with("TypeError:"));
    assert_eq!(res["replaceSymErr"], "TypeError");
    assert_eq!(res["replace0Err"], "TypeError");

    // 2. Warm reuse (`page.reset_for_reuse()`) clears cached StyleSheetList & computed styles.
    let mut page = Page::from_html(
        &html(
            r#"<style>#box { color: red; }</style>"#,
            r#"<div id="box"></div>"#,
        ),
        None::<StealthProfile>,
    )
    .await
    .expect("warm page");
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('box')).color")
            .unwrap(),
        "red"
    );
    assert_eq!(page.evaluate("document.styleSheets.length").unwrap(), "1");

    // Shadow/delete window.getComputedStyle & window.matchMedia on Page 1;
    // reset_for_reuse must restore both genuine native functions on Page 2.
    page.evaluate(
        r#"
        window.getComputedStyle = () => ({ color: 'poisoned' });
        delete window.matchMedia;
        "#,
    )
    .unwrap();

    page.reset_for_reuse();
    page.reload_html(
        &html(
            r#"<style>#box { color: teal; }</style><style>.extra { display: flex; }</style>"#,
            r#"<div id="box" class="extra"></div>"#,
        ),
        "about:blank",
    );
    assert_eq!(
        page.evaluate("Function.prototype.toString.call(window.getComputedStyle)")
            .unwrap(),
        "function getComputedStyle() { [native code] }"
    );
    assert_eq!(
        page.evaluate("Function.prototype.toString.call(window.matchMedia)")
            .unwrap(),
        "function matchMedia() { [native code] }"
    );
    assert_eq!(
        page.evaluate("matchMedia('(min-width: 1px)').matches")
            .unwrap(),
        "true"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('box')).color")
            .unwrap(),
        "teal"
    );
    assert_eq!(
        page.evaluate("getComputedStyle(document.getElementById('box')).display")
            .unwrap(),
        "flex"
    );
    assert_eq!(page.evaluate("document.styleSheets.length").unwrap(), "2");

    // 3. Full-GC reclamation of 60 cyclic CSSOM graphs (zero v8::Global leaks).
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            ..Default::default()
        },
    );
    let baseline = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.perform_microtask_checkpoint();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };

    rt.execute_script(
        r#"
        (() => {
            for (let i = 0; i < 60; i++) {
                const s = new CSSStyleSheet({ media: 'screen' });
                s.insertRule('.c' + i + ' { color: red; }');
                const r = s.cssRules[0];
                const st = r.style;
                const m = s.media;
                s._r = r;
                r._s = s;
                st._s = s;
                m._s = s;

                const mql = matchMedia('(min-width: 10px)');
                mql.onchange = (e) => { void mql; void e; };
                mql.addEventListener('change', (e) => { void mql; void e; });
                const ev = new MediaQueryListEvent('change', { media: mql.media, matches: true });
                ev._mql = mql;
                mql._ev = ev;
            }
        })();
        "#,
        None,
    )
    .expect("allocate 60 cyclic CSSOM graphs");

    let after_gc = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.perform_microtask_checkpoint();
        for _ in 0..4 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };

    assert!(
        after_gc <= baseline + 10,
        "cyclic CSSOM graphs leaked across full GC: baseline={baseline}, after_gc={after_gc}"
    );
}
