//! Functional, re-entrancy, warm-reuse, and cyclic GC tests for all 8 native
//! `Performance*` WebIDL interfaces.

use crate::{eval_async_json, eval_json};
use browser_oxide::js_runtime::webidl;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use deno_core::{v8, JsRuntime, RuntimeOptions};
use serde_json::Value;

#[tokio::test]
async fn performance_surface_zero_own_props_and_event_counts() {
    let res = eval_json(
        r#"
        const ownKeys = Object.getOwnPropertyNames(performance);
        const to = performance.timeOrigin;
        const nv = performance.now();
        const dn = Date.now();
        const mem1 = performance.memory;
        const mem2 = performance.memory;
        let rtbfCalled = false;
        const handler = () => { rtbfCalled = true; };
        performance.onresourcetimingbufferfull = handler;
        const rtbfMatches = performance.onresourcetimingbufferfull === handler;
        performance.onresourcetimingbufferfull = null;
        const rtbfCleared = performance.onresourcetimingbufferfull === null;
        let etDispatched = false;
        performance.addEventListener('customperf', () => { etDispatched = true; });
        performance.dispatchEvent(new Event('customperf'));
        const nav = performance.getEntriesByType('navigation')[0];
        const resList = performance.getEntriesByType('resource');
        const paintList = performance.getEntriesByType('paint');
        const pj = performance.toJSON();
        return {
            ownKeys,
            isPerf: performance instanceof Performance,
            isET: performance instanceof EventTarget,
            driftAbs: Math.abs(to + nv - dn),
            timeOriginConst: performance.timeOrigin === to,
            memLimit: mem1.jsHeapSizeLimit,
            memQuantized: (mem1.totalJSHeapSize % 100000 === 0) && (mem1.usedJSHeapSize % 100000 === 0),
            memStable: mem1.totalJSHeapSize === mem2.totalJSHeapSize && mem1.usedJSHeapSize === mem2.usedJSHeapSize,
            eventCountsSize: performance.eventCounts.size,
            eventCountsFirst10: Array.from(performance.eventCounts.keys()).slice(0, 10),
            eventCountsClick: performance.eventCounts.get('click'),
            rtbfMatches,
            rtbfCleared,
            etDispatched,
            navIsClass: nav instanceof PerformanceNavigationTiming && nav instanceof PerformanceResourceTiming && nav instanceof PerformanceEntry,
            navJsonType: nav.toJSON().type,
            resIsClass: resList.length >= 3 && resList[0] instanceof PerformanceResourceTiming,
            paintLen: paintList.length,
            paintIsClass: paintList[0] instanceof PerformanceEntry,
            toJsonKeys: Object.keys(pj),
        };
        "#,
    )
    .await;

    assert_eq!(res["ownKeys"], serde_json::json!([]));
    assert_eq!(res["isPerf"], true);
    assert_eq!(res["isET"], true);
    assert!(
        res["driftAbs"].as_f64().unwrap() < 15.0,
        "timeOrigin drift too large: {res:#}"
    );
    assert_eq!(res["timeOriginConst"], true);
    assert_eq!(res["memLimit"], 4294705152u64);
    assert_eq!(res["memQuantized"], true);
    assert_eq!(res["memStable"], true);
    assert_eq!(res["eventCountsSize"], 36);
    assert_eq!(
        res["eventCountsFirst10"],
        serde_json::json!([
            "pointerdown",
            "touchend",
            "input",
            "keydown",
            "mouseleave",
            "mouseenter",
            "drop",
            "beforeinput",
            "pointerenter",
            "dragend"
        ])
    );
    assert_eq!(res["eventCountsClick"], 0);
    assert_eq!(res["rtbfMatches"], true);
    assert_eq!(res["rtbfCleared"], true);
    assert_eq!(res["etDispatched"], true);
    assert_eq!(res["navIsClass"], true);
    assert_eq!(res["navJsonType"], "navigate");
    assert_eq!(res["resIsClass"], true);
    assert_eq!(res["paintLen"], 2);
    assert_eq!(res["paintIsClass"], true);
    assert_eq!(
        res["toJsonKeys"],
        serde_json::json!(["timeOrigin", "timing", "navigation"])
    );
}

#[tokio::test]
async fn performance_user_timing_l3_marks_measures_and_clear() {
    let res = eval_json(
        r#"
        const origDetail = { nested: [1, 2] };
        const detached = new PerformanceMark('detached', { startTime: 4.5, detail: origDetail });
        origDetail.nested.push(99);
        const detachedNotInTimeline = performance.getEntriesByName('detached', 'mark').length === 0;
        const detachedDetailCloned = detached.detail.nested.length === 2;

        let negStartThrew = false;
        try { new PerformanceMark('bad', { startTime: -1 }); }
        catch (e) { negStartThrew = e instanceof TypeError; }

        const m1 = performance.mark('a', { startTime: 10.0, detail: { step: 1 } });
        const m2 = performance.mark('b', { startTime: 25.5, detail: 'done' });
        const ms1 = performance.measure('span_ab', 'a', 'b');
        const ms2 = performance.measure('span_opts', { start: 'a', duration: 7.5, detail: { k: 'v' } });

        let missingMarkErr = null;
        try { performance.measure('bad', 'no_such_mark'); }
        catch (e) { missingMarkErr = [e instanceof DOMException, e.name]; }

        let conflictErr = false;
        try { performance.measure('bad2', { start: 1, duration: 2, end: 3 }); }
        catch (e) { conflictErr = e instanceof TypeError; }

        const beforeClearMarks = performance.getEntriesByType('mark').length;
        performance.clearMarks('a');
        const afterClearOneMark = performance.getEntriesByType('mark').map(e => e.name);
        performance.clearMarks();
        const afterClearAllMarks = performance.getEntriesByType('mark').length;

        const beforeClearMeasures = performance.getEntriesByType('measure').length;
        performance.clearMeasures('span_ab');
        const afterClearOneMeasure = performance.getEntriesByType('measure').map(e => e.name);
        performance.clearMeasures();
        const afterClearAllMeasures = performance.getEntriesByType('measure').length;

        performance.clearResourceTimings();
        const resAfterClear = performance.getEntriesByType('resource').length;

        return {
            detachedNotInTimeline,
            detachedDetailCloned,
            negStartThrew,
            m1Check: [m1 instanceof PerformanceMark, m1.startTime, m1.duration, m1.detail.step],
            m2Detail: m2.detail,
            ms1Check: [ms1 instanceof PerformanceMeasure, ms1.startTime, ms1.duration, ms1.detail],
            ms2Check: [ms2.startTime, ms2.duration, ms2.detail.k, ms2.toJSON().detail.k],
            missingMarkErr,
            conflictErr,
            beforeClearMarks,
            afterClearOneMark,
            afterClearAllMarks,
            beforeClearMeasures,
            afterClearOneMeasure,
            afterClearAllMeasures,
            resAfterClear,
        };
        "#,
    )
    .await;

    assert_eq!(res["detachedNotInTimeline"], true);
    assert_eq!(res["detachedDetailCloned"], true);
    assert_eq!(res["negStartThrew"], true);
    assert_eq!(res["m1Check"], serde_json::json!([true, 10, 0, 1]));
    assert_eq!(res["m2Detail"], "done");
    assert_eq!(res["ms1Check"], serde_json::json!([true, 10, 15.5, null]));
    assert_eq!(res["ms2Check"], serde_json::json!([10, 7.5, "v", "v"]));
    assert_eq!(
        res["missingMarkErr"],
        serde_json::json!([true, "SyntaxError"])
    );
    assert_eq!(res["conflictErr"], true);
    assert_eq!(res["beforeClearMarks"], 2);
    assert_eq!(res["afterClearOneMark"], serde_json::json!(["b"]));
    assert_eq!(res["afterClearAllMarks"], 0);
    assert_eq!(res["beforeClearMeasures"], 2);
    assert_eq!(
        res["afterClearOneMeasure"],
        serde_json::json!(["span_opts"])
    );
    assert_eq!(res["afterClearAllMeasures"], 0);
    assert_eq!(res["resAfterClear"], 0);
}

#[tokio::test]
async fn performance_observer_microtask_buffered_and_reentrancy() {
    let res = eval_async_json(
        r#"
        performance.mark('pre_existing', { startTime: 3.0 });

        // 1. Live observation + re-entrant mark & disconnect inside callback
        const seen = [];
        const liveDone = new Promise((resolve) => {
            const po = new PerformanceObserver((list, observer) => {
                const isList = list instanceof PerformanceObserverEntryList;
                const isObs = observer === po;
                const names = list.getEntries().map(e => e.name);
                const onlyMarks = list.getEntriesByType('mark').map(e => e.name);
                const named = list.getEntriesByName('m_live', 'mark').length;
                seen.push({ isList, isObs, names, onlyMarks, named });
                // Re-entrant operations inside callback must not panic on RefCell borrows
                performance.mark('reentrant_after_disconnect');
                observer.disconnect();
                resolve(true);
            });
            po.observe({ entryTypes: ['mark', 'measure'] });
            performance.mark('m_live', { startTime: 5.0 });
            performance.measure('ms_live', { start: 5.0, duration: 2.0 });
        });
        await liveDone;

        // 2. Buffered observation of pre-existing marks
        const bufferedSeen = await new Promise((resolve) => {
            const po = new PerformanceObserver((list, obs) => {
                obs.disconnect();
                resolve(list.getEntriesByType('mark').map(e => e.name));
            });
            po.observe({ type: 'mark', buffered: true });
        });

        // 3. takeRecords() drains synchronously before microtask
        const poTake = new PerformanceObserver(() => {});
        poTake.observe({ type: 'mark' });
        performance.mark('sync_drain');
        const drained = poTake.takeRecords().map(e => e.name);
        poTake.disconnect();

        return { seen, bufferedSeen, drained };
        "#,
    )
    .await;

    assert_eq!(res["seen"].as_array().unwrap().len(), 1);
    assert_eq!(res["seen"][0]["isList"], true);
    assert_eq!(res["seen"][0]["isObs"], true);
    assert_eq!(
        res["seen"][0]["names"],
        serde_json::json!(["m_live", "ms_live"])
    );
    assert_eq!(res["seen"][0]["onlyMarks"], serde_json::json!(["m_live"]));
    assert_eq!(res["seen"][0]["named"], 1);
    let buf: Vec<&str> = res["bufferedSeen"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(buf.contains(&"pre_existing"), "bufferedSeen={buf:?}");
    assert!(buf.contains(&"m_live"), "bufferedSeen={buf:?}");
    assert_eq!(res["drained"], serde_json::json!(["sync_drain"]));
}

#[tokio::test]
async fn performance_cyclic_gc_reclamation_and_warm_reuse_reset() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);

    // Baseline live native handle count after installation.
    fn run_js<'s>(scope: &mut v8::PinScope<'s, '_>, code: &str) -> v8::Local<'s, v8::Value> {
        let s = v8::String::new(scope, code).unwrap();
        let sc = v8::Script::compile(scope, s, None).unwrap();
        sc.run(scope).unwrap()
    }

    scope.low_memory_notification();
    let baseline = WebIdlStore::live_count(scope);

    // Create 150 cyclic PerformanceObservers (callback captures observer,
    // observer owns callback in v8::Private) + 150 PerformanceMarks with
    // cyclic detail objects, then drop all JS references.
    run_js(
        scope,
        r#"(() => {
            for (let i = 0; i < 150; i++) {
                let po;
                po = new PerformanceObserver((list) => { void po; void list; });
                po.observe({ type: 'mark' });
                po.disconnect();
                const d = {};
                d.self = d;
                const mk = new PerformanceMark('gc_' + i, { startTime: i, detail: d });
                d.mark = mk;
            }
            performance.mark('warm_m', { detail: { keep: 1 } });
            performance.measure('warm_ms', 'warm_m');
        })()"#,
    );

    assert!(
        WebIdlStore::live_count(scope) > baseline + 100,
        "expected wrapped handles before GC"
    );

    // Verify warm-reuse reset clears timeline marks, measures, and observers.
    webidl::reset_for_reuse(scope);
    let after_reset = run_js(
        scope,
        "performance.getEntriesByType('mark').length === 0 && performance.getEntriesByType('measure').length === 0",
    );
    assert!(after_reset.boolean_value(scope));

    // Request GC and verify cyclic PerformanceObserver / PerformanceMark handles
    // are reclaimed (zero v8::Global GC-cycle roots).
    for _ in 0..4 {
        scope.low_memory_notification();
    }
    let after_gc = WebIdlStore::live_count(scope);
    assert!(
        after_gc <= baseline + 5,
        "cyclic Performance handles leaked: baseline={baseline}, after_gc={after_gc}"
    );

    // Regression (#254 P1-8): re-observing an active PerformanceObserver with
    // empty/unsupported entryTypes must evict it from the active registry so GC
    // reclaims it without requiring explicit disconnect().
    run_js(
        scope,
        r#"(() => {
            for (let i = 0; i < 80; i++) {
                let po;
                po = new PerformanceObserver((list) => { void po; void list; });
                po.observe({ entryTypes: ['mark'] });
                po.observe({ entryTypes: i % 2 === 0 ? [] : ['not-a-real-type'] });
            }
        })()"#,
    );
    for _ in 0..4 {
        scope.low_memory_notification();
    }
    let after_reobs_gc = WebIdlStore::live_count(scope);
    assert!(
        after_reobs_gc <= baseline + 5,
        "re-observed empty-entryTypes PerformanceObserver leaked: baseline={baseline}, after={after_reobs_gc}"
    );

    // Regression (#254 P2-9): warm-reuse reset must clear native Performance
    // state AND restore globalThis.performance even when page JS shadowed it.
    run_js(
        scope,
        r#"(() => {
            performance.mark('before_shadow', { detail: { x: 1 } });
            performance.measure('before_shadow_ms', 'before_shadow');
            globalThis.performance = { fake: true };
        })()"#,
    );
    webidl::reset_for_reuse(scope);
    let restored = run_js(
        scope,
        r#"(() => {
            return (performance instanceof Performance)
                && performance.fake === undefined
                && performance.getEntriesByType('mark').length === 0
                && performance.getEntriesByType('measure').length === 0;
        })()"#,
    );
    assert!(
        restored.boolean_value(scope),
        "reset_for_reuse failed to clear/restore shadowed window.performance"
    );
}

#[tokio::test]
async fn performance_exception_propagation_and_non_finite_guards() {
    let res = eval_json(
        r#"
        const catchMsg = (fn) => {
            try { fn(); return 'NO_THROW'; }
            catch (e) { return `${e.name}:${e.message}`; }
        };
        const markStartBoom = catchMsg(() => new PerformanceMark('m', { get startTime() { throw new Error('boom1'); } }));
        const markDetailBoom = catchMsg(() => performance.mark('m', { get detail() { throw new Error('boom2'); } }));
        const measureDurBoom = catchMsg(() => performance.measure('ms', { get duration() { throw new Error('boom3'); } }));
        const poGetterBoom = catchMsg(() => new PerformanceObserver(() => {}).observe({ get entryTypes() { throw new Error('boom4'); } }));
        const nanDur = catchMsg(() => performance.measure('ms', { start: 0, duration: NaN }));
        const infDur = catchMsg(() => performance.measure('ms', { start: 0, duration: Infinity }));

        // setResourceTimingBufferSize(Symbol()) must throw TypeError without overwriting existing limit
        performance.setResourceTimingBufferSize(2);
        const symBufErr = catchMsg(() => performance.setResourceTimingBufferSize(Symbol()));
        const resCountAfterSym = performance.getEntriesByType('resource').length;

        return {
            markStartBoom,
            markDetailBoom,
            measureDurBoom,
            poGetterBoom,
            nanDur,
            infDur,
            symBufErr,
            resCountAfterSym,
        };
        "#,
    )
    .await;

    assert_eq!(res["markStartBoom"], "Error:boom1");
    assert_eq!(res["markDetailBoom"], "Error:boom2");
    assert_eq!(res["measureDurBoom"], "Error:boom3");
    assert_eq!(res["poGetterBoom"], "Error:boom4");
    assert!(
        res["nanDur"].as_str().unwrap().starts_with("TypeError:"),
        "expected TypeError for NaN duration: {res:#}"
    );
    assert!(
        res["infDur"].as_str().unwrap().starts_with("TypeError:"),
        "expected TypeError for Infinity duration: {res:#}"
    );
    assert!(
        res["symBufErr"].as_str().unwrap().starts_with("TypeError:"),
        "expected TypeError for Symbol buffer size: {res:#}"
    );
    assert_eq!(res["resCountAfterSym"], 2);
}
