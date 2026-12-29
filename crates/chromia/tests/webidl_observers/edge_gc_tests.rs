//! Re-entrancy, warm-reuse reset, full-GC cycle reclamation, and Round 1
//! rubber-duck regression tests for Wave 2 Observers.

use crate::{eval_async_json, html};
use chromia::Page;
use chromia::dom::Dom;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::StealthProfile;
use deno_core::{PollEventLoopOptions, v8};
use std::time::Duration;

#[tokio::test]
async fn observers_reentrancy_warm_reuse_and_cyclic_gc_reclamation() {
    // 1. Re-entrant JS callbacks & custom getters must never cause RefCell panics.
    let res = eval_async_json(
        r#"<div id="el"></div><div id="el2"></div>"#,
        r#"
        const el = document.getElementById('el');
        const el2 = document.getElementById('el2');

        // Re-entrant MutationObserver: attributeFilter iterator calls mo.disconnect(),
        // and callback mutates DOM + calls mo.takeRecords() + mo.disconnect().
        let moCalls = 0;
        let moCbTakeLen = -1;
        const mo = new MutationObserver((recs, o) => {
            moCalls++;
            el.setAttribute('data-re', 'inner');
            moCbTakeLen = o.takeRecords().length;
            o.disconnect();
        });
        mo.observe(el, {
            attributeFilter: {
                *[Symbol.iterator]() {
                    mo.disconnect();
                    yield 'data-re';
                },
            },
        });
        el.setAttribute('data-re', 'outer');

        // Re-entrant ResizeObserver & IntersectionObserver: `getBoundingClientRect`
        // mutates BOTH observers mid-delivery (unobserving `el2` & calling `takeRecords`).
        let roCalls = 0;
        const ro = new ResizeObserver((entries, o) => {
            roCalls += entries.length;
            o.disconnect();
        });
        let ioCalls = 0;
        const io = new IntersectionObserver((entries, o) => {
            ioCalls += entries.length;
            void o.rootMargin;
            void o.thresholds;
            o.disconnect();
        });
        el.getBoundingClientRect = () => {
            ro.unobserve(el2);
            io.takeRecords();
            io.unobserve(el2);
            return new DOMRect(0, 0, 50, 30);
        };
        ro.observe(el);
        ro.observe(el2);
        io.observe(el);
        io.observe(el2);

        await new Promise((r) => setTimeout(r, 0));
        return { moCalls, moCbTakeLen, roCalls, ioCalls };
        "#,
    )
    .await;

    assert_eq!(res["moCalls"], 1);
    assert_eq!(res["moCbTakeLen"], 1);
    assert_eq!(res["roCalls"], 1);
    assert_eq!(res["ioCalls"], 1);

    // 2. Warm reuse (`page.reset_for_reuse()`) clears stale observer registrations.
    let mut page = Page::from_html(&html(r#"<div id="w"></div>"#), None::<StealthProfile>)
        .await
        .expect("warm page");
    page.evaluate(
        r#"
        globalThis.__staleFired = 0;
        const w = document.getElementById('w');
        new MutationObserver(() => { globalThis.__staleFired++; }).observe(w, { attributes: true });
        new ResizeObserver(() => { globalThis.__staleFired++; }).observe(w);
        new IntersectionObserver(() => { globalThis.__staleFired++; }).observe(w);
        "#,
    )
    .unwrap();
    page.reset_for_reuse();
    page.reload_html(&html(r#"<div id="w"></div>"#), "about:blank");
    page.evaluate("document.getElementById('w').setAttribute('data-k', '1');")
        .unwrap();
    page.evaluate_async("void 0", Duration::from_millis(50))
        .await
        .ok();
    assert_eq!(
        page.evaluate(
            "typeof globalThis.__staleFired === 'undefined' || globalThis.__staleFired === 0"
        )
        .unwrap(),
        "true",
        "stale observers must not fire across warm page reuse"
    );

    // 3. Full-GC reclamation of 60 cyclic Observer graphs (zero v8::Global leaks).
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
                const el = document.createElement('div');
                const mo = new MutationObserver((recs, o) => { void el; void recs; void o; });
                mo.observe(el, { attributes: true, childList: true });
                el._mo = mo;
                mo._el = el;

                const ro = new ResizeObserver((entries, o) => { void el; void entries; void o; });
                ro.observe(el);
                el._ro = ro;
                ro._el = el;

                const root = document.createElement('section');
                const io = new IntersectionObserver((entries, o) => { void el; void root; void entries; void o; }, { root });
                io.observe(el);
                el._io = io;
                root._io = io;
                io._el = el;
            }
        })();
        "#,
        None,
    )
    .expect("allocate 60 cyclic observer graphs");

    // Let initial macrotask observer deliveries drain before triggering full GC.
    rt.inner()
        .run_event_loop(PollEventLoopOptions::default())
        .await
        .expect("drain observer macrotasks");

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
        "cyclic Observer graphs leaked across full GC: baseline={baseline}, after_gc={after_gc}"
    );
}

#[tokio::test]
async fn observers_exception_preservation_and_leaf_swap_reobserve_regressions() {
    let res = eval_async_json(
        r#"<div id="host"><span id="leaf">v0</span></div>"#,
        r#"
        const host = document.getElementById('host');
        const leaf = document.getElementById('leaf');
        const textNode = leaf.firstChild;

        function capture(fn) {
            try { fn(); return 'no-throw'; } catch (e) { return e.name + ':' + e.message; }
        }

        // #5: IntersectionObserver threshold / delay primitive & ToNumber exception propagation.
        const thresholdErrs = {
            symDirect: capture(() => new IntersectionObserver(() => {}, { threshold: Symbol('s') })),
            symArray: capture(() => new IntersectionObserver(() => {}, { threshold: [Symbol('s')] })),
            bigintDirect: capture(() => new IntersectionObserver(() => {}, { threshold: 1n })),
            valueOfThrow: capture(() => new IntersectionObserver(() => {}, {
                threshold: [{ valueOf() { throw new Error('boom-val'); } }],
            })),
            badIterProp: capture(() => new IntersectionObserver(() => {}, {
                threshold: { [Symbol.iterator]: 42 },
            })),
            badIterReturn: capture(() => new IntersectionObserver(() => {}, {
                threshold: { [Symbol.iterator]() { return 42; } },
            })),
            delaySym: capture(() => new IntersectionObserver(() => {}, { delay: Symbol('d') })),
        };

        // #7: Throwing getters on option dictionaries must propagate original JS error intact.
        const mo = new MutationObserver(() => {});
        const ro = new ResizeObserver(() => {});
        const getterErrs = {
            moChildList: capture(() => mo.observe(host, { get childList() { throw new Error('mo-cl-boom'); } })),
            moAttrFilter: capture(() => mo.observe(host, { get attributeFilter() { throw new Error('mo-af-boom'); } })),
            moAttrFilterBadIter: capture(() => mo.observe(host, {
                attributeFilter: { [Symbol.iterator]() { return 42; } },
            })),
            roBox: capture(() => ro.observe(host, { get box() { throw new Error('ro-box-boom'); } })),
            roBoxSym: capture(() => ro.observe(host, { box: Symbol('b') })),
            ioRoot: capture(() => new IntersectionObserver(() => {}, { get root() { throw new Error('io-root-boom'); } })),
            ioRootMargin: capture(() => new IntersectionObserver(() => {}, { get rootMargin() { throw new Error('io-rm-boom'); } })),
            ioScrollMargin: capture(() => new IntersectionObserver(() => {}, { get scrollMargin() { throw new Error('io-sm-boom'); } })),
            ioThreshold: capture(() => new IntersectionObserver(() => {}, { get threshold() { throw new Error('io-th-boom'); } })),
            ioTrackVis: capture(() => new IntersectionObserver(() => {}, { get trackVisibility() { throw new Error('io-tv-boom'); } })),
            ioDelay: capture(() => new IntersectionObserver(() => {}, { get delay() { throw new Error('io-delay-boom'); } })),
        };

        // #6A: Re-observing a Text node after `_swapLeafNode` replaces options in place
        // (no duplicate registration, and disabling `characterDataOldValue` yields `null`).
        const phase1 = [];
        const phase2 = [];
        let phase = 1;
        const moLeaf = new MutationObserver((recs) => {
            const dst = phase === 1 ? phase1 : phase2;
            for (const r of recs) {
                dst.push({
                    type: r.type,
                    oldValue: r.oldValue,
                    attrName: r.attributeName,
                    attrNs: r.attributeNamespace,
                });
            }
        });
        moLeaf.observe(textNode, { characterDataOldValue: true });
        textNode.nodeValue = 'v1'; // triggers _swapLeafNode -> new arena NodeId
        await Promise.resolve();
        await Promise.resolve();

        phase = 2;
        moLeaf.observe(textNode, { characterData: true, characterDataOldValue: false });
        textNode.nodeValue = 'v2';
        await Promise.resolve();
        await Promise.resolve();
        moLeaf.disconnect();

        // #6B: Attribute mutations keep `attributeNamespace === null` (not `"null"`).
        const attrRecs = [];
        const moAttr = new MutationObserver((recs) => {
            for (const r of recs) {
                attrRecs.push({
                    attrName: r.attributeName,
                    attrNsIsStrictNull: r.attributeNamespace === null,
                    attrNsType: typeof r.attributeNamespace,
                });
            }
        });
        moAttr.observe(leaf, { attributes: true });
        leaf.setAttribute('data-k', 'x');
        await Promise.resolve();
        await Promise.resolve();
        moAttr.disconnect();

        return { thresholdErrs, getterErrs, phase1, phase2, attrRecs };
        "#,
    )
    .await;

    // Verify #5.
    assert!(
        res["thresholdErrs"]["symDirect"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:"),
        "got {:?}",
        res["thresholdErrs"]["symDirect"]
    );
    assert!(
        res["thresholdErrs"]["symArray"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:"),
        "got {:?}",
        res["thresholdErrs"]["symArray"]
    );
    assert!(
        res["thresholdErrs"]["bigintDirect"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:"),
        "got {:?}",
        res["thresholdErrs"]["bigintDirect"]
    );
    assert_eq!(res["thresholdErrs"]["valueOfThrow"], "Error:boom-val");
    assert!(
        res["thresholdErrs"]["badIterProp"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert!(
        res["thresholdErrs"]["badIterReturn"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert!(
        res["thresholdErrs"]["delaySym"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );

    // Verify #7.
    assert_eq!(res["getterErrs"]["moChildList"], "Error:mo-cl-boom");
    assert_eq!(res["getterErrs"]["moAttrFilter"], "Error:mo-af-boom");
    assert!(
        res["getterErrs"]["moAttrFilterBadIter"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert_eq!(res["getterErrs"]["roBox"], "Error:ro-box-boom");
    assert!(
        res["getterErrs"]["roBoxSym"]
            .as_str()
            .unwrap()
            .starts_with("TypeError:")
    );
    assert_eq!(res["getterErrs"]["ioRoot"], "Error:io-root-boom");
    assert_eq!(res["getterErrs"]["ioRootMargin"], "Error:io-rm-boom");
    assert_eq!(res["getterErrs"]["ioScrollMargin"], "Error:io-sm-boom");
    assert_eq!(res["getterErrs"]["ioThreshold"], "Error:io-th-boom");
    assert_eq!(res["getterErrs"]["ioTrackVis"], "Error:io-tv-boom");
    assert_eq!(res["getterErrs"]["ioDelay"], "Error:io-delay-boom");

    // Verify #6A: single record per mutation, phase1 has oldValue="v0", phase2 has oldValue=null.
    let p1 = res["phase1"].as_array().unwrap();
    let p2 = res["phase2"].as_array().unwrap();
    assert_eq!(p1.len(), 1);
    assert_eq!(p1[0]["type"], "characterData");
    assert_eq!(p1[0]["oldValue"], "v0");
    assert!(p1[0]["attrName"].is_null());
    assert!(p1[0]["attrNs"].is_null());

    assert_eq!(
        p2.len(),
        1,
        "re-observing Text node after _swapLeafNode must replace in place, not duplicate"
    );
    assert_eq!(p2[0]["type"], "characterData");
    assert!(
        p2[0]["oldValue"].is_null(),
        "re-observed options with characterDataOldValue: false must deliver null oldValue, got {:?}",
        p2[0]["oldValue"]
    );

    // Verify #6B: strict JS `null` for `attributeNamespace`.
    let attr_recs = res["attrRecs"].as_array().unwrap();
    assert_eq!(attr_recs.len(), 1);
    assert_eq!(attr_recs[0]["attrName"], "data-k");
    assert_eq!(attr_recs[0]["attrNsIsStrictNull"], true);
    assert_eq!(attr_recs[0]["attrNsType"], "object");
}
