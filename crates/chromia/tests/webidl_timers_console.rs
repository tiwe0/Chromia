//! Integration tests for Wave 5 native V8 `console` and Timers
//! (`setTimeout`, `setInterval`, `clearTimeout`, `clearInterval`,
//! `queueMicrotask`, `requestAnimationFrame`, `cancelAnimationFrame`,
//! `webkitRequestAnimationFrame`, `webkitCancelAnimationFrame`,
//! `requestIdleCallback`, `cancelIdleCallback`, `IdleDeadline`,
//! `__bgSetTimeout`, `__cancelAllTimers`).
//!
//! Runs directly against bare `deno_core::JsRuntime` with ONLY native WebIDL
//! installed (zero JS bootstraps!) to verify genuine native V8 semantics,
//! Chrome 148 descriptors, G9 / svebaa anti-bot safety, `fe84b18` unref rules,
//! warm-reuse cleanup, Worker exposure, child iframe realms, and cyclic GC.

use chromia::dom::Dom;
use chromia::js_runtime::extensions::console_ext::console_extension;
use chromia::js_runtime::extensions::timer_ext::{TimerState, timer_extension};
use chromia::js_runtime::internal_state::InternalPageState;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::{ConsoleLevel, DomState};
use chromia::js_runtime::webidl;
use deno_core::{JsRuntime, PollEventLoopOptions, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Instant;

fn make_native_runtime(is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![console_extension::init(), timer_extension::init()],
        ..Default::default()
    });
    {
        let op_state = rt.op_state();
        let mut borrowed = op_state.borrow_mut();
        borrowed.put(DomState::new(Dom::new()));
        borrowed.put(TimerState::new());
        borrowed.put(InternalPageState::default());
    }
    let ctx = rt.main_context();
    {
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave5(scope, is_worker);
    }
    rt
}

fn eval_json(rt: &mut JsRuntime, code: &str) -> Value {
    let global = rt.execute_script("<test>", code.to_string()).unwrap();
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let local = v8::Local::new(scope, global);
    let s = local
        .to_string(scope)
        .map(|v| v.to_rust_string_lossy(scope))
        .unwrap_or_default();
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON ({e}): {s}"))
}

#[tokio::test]
async fn console_native_shape_formatting_and_svebaa_safety() {
    let mut rt = make_native_runtime(false);

    let v = eval_json(
        &mut rt,
        r#"JSON.stringify((() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const cDesc = Object.getOwnPropertyDescriptor(globalThis, 'console');
            const tagDesc = Object.getOwnPropertyDescriptor(console, Symbol.toStringTag);
            const cp = Object.getPrototypeOf(console);
            const names = [
                'log', 'info', 'debug', 'warn', 'error', 'trace', 'assert',
                'count', 'countReset', 'time', 'timeLog', 'timeEnd',
                'group', 'groupCollapsed', 'groupEnd', 'clear',
                'dir', 'dirxml', 'table', 'timeStamp', 'profile', 'profileEnd'
            ];
            const allNative = names.every((k) => {
                const d = Object.getOwnPropertyDescriptor(console, k);
                return d && d.enumerable && d.configurable && d.writable
                    && typeof d.value === 'function' && d.value.length === 0
                    && !('prototype' in d.value)
                    && Function.prototype.toString.call(d.value) === `function ${k}() { [native code] }`
                    && errName(() => new d.value()) === 'TypeError';
            });

            // G9 / svebaa anti-bot traps: NEVER invoke Error.stack getter or Proxy ownKeys!
            let stackGetterFired = false;
            const errTrap = new Error('probe');
            Object.defineProperty(errTrap, 'stack', {
                configurable: true,
                get() { stackGetterFired = true; return 'trap'; }
            });
            console.debug(errTrap);
            console.log(errTrap);
            console.error(errTrap);

            let proxyOwnKeysFired = false;
            const proxyProto = new Proxy({}, {
                ownKeys() { proxyOwnKeysFired = true; return []; }
            });
            const objWithProxyProto = Object.create(proxyProto);
            console.groupEnd(objWithProxyProto);
            console.log(objWithProxyProto);
            console.dir(objWithProxyProto);

            let objGetterFired = false;
            const objWithGetter = { a: 1 };
            Object.defineProperty(objWithGetter, 'secret', {
                enumerable: true,
                get() { objGetterFired = true; return 999; }
            });
            console.log(objWithGetter);

            // Cyclic object must not throw or overflow
            const cyc = { x: 1 };
            cyc.self = cyc;
            console.log(cyc);

            // Native DOMException logs name & message without firing planted own getter
            let domExGetterFired = false;
            const dex = new DOMException('missing-node', 'NotFoundError');
            Object.defineProperty(dex, 'name', {
                configurable: true,
                get() { domExGetterFired = true; return 'TRAPPED'; }
            });
            console.error(dex);

            // Functional calls
            console.log('hello', 42, true, null, undefined);
            console.warn('warn-msg');
            console.error('err-msg');
            console.assert(true, 'should-not-log');
            console.assert(false, 'assert-boom');
            console.count('hit');
            console.count('hit');
            console.countReset('hit');
            console.count('hit');
            console.time('t1');
            console.timeLog('t1', 'mid');
            console.timeEnd('t1');
            console.group('g1');
            console.groupEnd();

            return {
                cDesc: { e: cDesc.enumerable, c: cDesc.configurable, w: cDesc.writable },
                tagDesc: { v: tagDesc.value, e: tagDesc.enumerable, c: tagDesc.configurable, w: tagDesc.writable },
                protoChain: cp !== Object.prototype && Object.getPrototypeOf(cp) === Object.prototype,
                allNative,
                stackGetterFired,
                proxyOwnKeysFired,
                objGetterFired,
                domExGetterFired,
            };
        })())"#,
    );

    assert_eq!(
        v,
        serde_json::json!({
            "cDesc": { "e": false, "c": true, "w": true },
            "tagDesc": { "v": "console", "e": false, "c": true, "w": false },
            "protoChain": true,
            "allNative": true,
            "stackGetterFired": false,
            "proxyOwnKeysFired": false,
            "objGetterFired": false,
            "domExGetterFired": false,
        })
    );

    let logs = {
        let op_state = rt.op_state();
        let mut borrowed = op_state.borrow_mut();
        borrowed.borrow_mut::<DomState>().take_console_output()
    };
    let rendered: Vec<(ConsoleLevel, String)> = logs
        .into_iter()
        .map(|m| (m.level, m.args.join(" ")))
        .collect();
    assert!(
        rendered
            .iter()
            .any(|(l, t)| *l == ConsoleLevel::Log && t.contains("hello") && t.contains("42"))
    );
    assert!(
        rendered
            .iter()
            .any(|(l, t)| *l == ConsoleLevel::Warn && t.contains("warn-msg"))
    );
    assert!(
        rendered
            .iter()
            .any(|(l, t)| *l == ConsoleLevel::Error && t.contains("err-msg"))
    );
    assert!(rendered.iter().any(|(l, t)| *l == ConsoleLevel::Error
        && t.contains("Assertion failed")
        && t.contains("assert-boom")));
    assert!(!rendered.iter().any(|(_, t)| t.contains("should-not-log")));
    assert!(rendered.iter().any(|(l, t)| *l == ConsoleLevel::Error
        && t.contains("NotFoundError")
        && t.contains("missing-node")));
    assert!(
        rendered
            .iter()
            .any(|(l, t)| *l == ConsoleLevel::Log && t == "hit: 2")
    );
    assert!(
        rendered
            .iter()
            .any(|(l, t)| *l == ConsoleLevel::Log && t.starts_with("t1:") && t.contains("ms"))
    );

    // Warm-reuse reset clears console counters & timers cleanly
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::reset_for_reuse(scope);
    }
    let _ = rt.execute_script("<test>", "console.count('hit')").unwrap();
    let after_reset = {
        let op_state = rt.op_state();
        let mut borrowed = op_state.borrow_mut();
        borrowed.borrow_mut::<DomState>().take_console_output()
    };
    assert_eq!(after_reset.last().unwrap().args[0], "hit: 1");
}

#[tokio::test]
async fn timers_native_shape_execution_unref_and_warm_reuse() {
    let mut rt = make_native_runtime(false);

    // 1. Native descriptors, arities, non-constructability, IdleDeadline, RAF jitter
    let shape = eval_json(
        &mut rt,
        r#"JSON.stringify((() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const specs = [
                ['setTimeout', 1], ['setInterval', 1],
                ['clearTimeout', 0], ['clearInterval', 0],
                ['queueMicrotask', 1],
                ['requestAnimationFrame', 1], ['cancelAnimationFrame', 1],
                ['webkitRequestAnimationFrame', 1], ['webkitCancelAnimationFrame', 1],
                ['requestIdleCallback', 1], ['cancelIdleCallback', 1],
            ];
            const allMatch = specs.every(([k, len]) => {
                const d = Object.getOwnPropertyDescriptor(globalThis, k);
                return d && d.enumerable && d.configurable && d.writable
                    && typeof d.value === 'function' && d.value.length === len
                    && !('prototype' in d.value)
                    && Function.prototype.toString.call(d.value) === `function ${k}() { [native code] }`
                    && errName(() => new d.value(() => {})) === 'TypeError';
            });
            return {
                allMatch,
                distinctClear: clearTimeout !== clearInterval,
                internalHidden: !('__bgSetTimeout' in globalThis)
                    && !('__cancelAllTimers' in globalThis)
                    && !(Symbol.for('__chromia_raf_jitter_ms__') in globalThis),
                idleCtorNative: Function.prototype.toString.call(IdleDeadline) === 'function IdleDeadline() { [native code] }',
                idleIllegal: errName(() => new IdleDeadline()),
                idleBrand: errName(() => IdleDeadline.prototype.timeRemaining.call({})),
                stNoArg: errName(() => setTimeout()),
                qmBadArg: errName(() => queueMicrotask(123)),
                rafBadArg: errName(() => requestAnimationFrame(123)),
            };
        })())"#,
    );
    assert_eq!(shape["allMatch"], true);
    assert_eq!(shape["distinctClear"], true);
    assert_eq!(shape["internalHidden"], true);
    assert_eq!(shape["idleCtorNative"], true);
    assert_eq!(shape["idleIllegal"], "TypeError");
    assert_eq!(shape["idleBrand"], "TypeError");
    assert_eq!(shape["stNoArg"], "TypeError");
    assert_eq!(shape["qmBadArg"], "TypeError");
    assert_eq!(shape["rafBadArg"], "TypeError");

    // Sample RAF Gaussian cadence jitter (1000 samples) natively in Rust
    let samples: Vec<f64> = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        (0..1000)
            .map(|_| webidl::timers::sample_raf_jitter_ms(scope))
            .collect()
    };
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    let stddev =
        (samples.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / samples.len() as f64).sqrt();
    let min = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let max = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!((mean - 16.67).abs() < 0.25, "mean={mean}");
    assert!(stddev > 0.2, "stddev={stddev}");
    assert!(min >= 1.0);
    assert!(max < 33.0);

    // 2. Delete Deno (simulating post-cleanup) and verify all timers still run
    rt.execute_script(
        "<test>",
        r#"
        delete globalThis.Deno;
        globalThis.__log = [];
        queueMicrotask(() => __log.push('microtask'));
        const cancelledId = setTimeout(() => __log.push('BAD-cancelled'), 5);
        clearTimeout(cancelledId);
        setTimeout((a, b) => __log.push('timeout:' + a + ':' + b), 5, 'x', 9);
        setTimeout('__log.push("str-cb")', 5);

        let ivCount = 0;
        const iv = setInterval(() => {
            ivCount++;
            __log.push('iv:' + ivCount);
            if (ivCount >= 2) clearInterval(iv);
        }, 5);

        // Unref'ed infinite interval (tick 0 fires, subsequent ticks unref'ed!)
        globalThis.__infCount = 0;
        setInterval(() => { globalThis.__infCount++; }, 10);

        // Long timer (>= 2000ms) and native schedule_bg_timeout must be unref'ed and NOT pin loop
        setTimeout(() => __log.push('BAD-60s'), 60000);
        globalThis.__bgCb = () => __log.push('BAD-bg');

        // rAF & cancelled rAF
        const badRaf = requestAnimationFrame(() => __log.push('BAD-raf'));
        cancelAnimationFrame(badRaf);
        requestAnimationFrame((ts) => __log.push('raf:' + (typeof ts === 'number')));

        // rIC & cancelled rIC with genuine IdleDeadline
        const badRic = requestIdleCallback(() => __log.push('BAD-ric'));
        cancelIdleCallback(badRic);
        requestIdleCallback((dl) => {
            __log.push('ric:' + (dl instanceof IdleDeadline) + ':' + dl.didTimeout + ':' + (dl.timeRemaining() >= 0 && dl.timeRemaining() <= 50));
        });
        "#,
    )
    .unwrap();
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        let g = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__bgCb").unwrap();
        let cb = g
            .get(scope, k.into())
            .and_then(|v| v8::Local::<v8::Function>::try_from(v).ok())
            .unwrap();
        webidl::timers::schedule_bg_timeout(scope, cb, 60_000);
    }

    let start = Instant::now();
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs() < 2,
        "unref'ed long timer / recurring interval pinned event loop ({elapsed:?})"
    );

    let res = eval_json(
        &mut rt,
        "JSON.stringify({ log: __log, infCount: __infCount })",
    );
    let log: Vec<String> = res["log"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    assert_eq!(log[0], "microtask", "microtask must run first: {log:?}");
    assert!(log.iter().any(|s| s == "timeout:x:9"), "{log:?}");
    assert!(log.iter().any(|s| s == "str-cb"), "{log:?}");
    assert!(log.iter().any(|s| s == "iv:1"), "{log:?}");
    assert!(log.iter().any(|s| s == "raf:true"), "{log:?}");
    assert!(log.iter().any(|s| s == "ric:true:false:true"), "{log:?}");
    assert!(!log.iter().any(|s| s.starts_with("BAD-")), "{log:?}");
    assert!(
        res["infCount"].as_u64().unwrap() >= 1,
        "tick 0 of short setInterval must fire: {res}"
    );

    // 3. Warm-reuse cancellation prevents all in-flight timers/rAF/rIC from firing
    rt.execute_script(
        "<test>",
        r#"
        globalThis.__postReset = [];
        setTimeout(() => __postReset.push('to'), 10);
        setInterval(() => __postReset.push('iv'), 10);
        requestAnimationFrame(() => __postReset.push('raf'));
        requestIdleCallback(() => __postReset.push('ric'));
        "#,
    )
    .unwrap();
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::timers::cancel_all_timers_native(scope);
    }
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    let post = eval_json(&mut rt, "JSON.stringify(__postReset)");
    assert_eq!(post, serde_json::json!([]));
}

#[tokio::test]
async fn worker_exposure_child_realm_and_gc_reclamation() {
    // 1. Worker scope: console + timers + queueMicrotask + rAF/cAF present;
    //    webkit*AnimationFrame / rIC / cIC / IdleDeadline absent (Chrome 148).
    let mut worker_rt = make_native_runtime(true);
    let wv = eval_json(
        &mut worker_rt,
        r#"JSON.stringify({
            hasConsole: typeof console === 'object' && typeof console.log === 'function',
            hasST: typeof setTimeout === 'function',
            hasSI: typeof setInterval === 'function',
            hasCT: typeof clearTimeout === 'function',
            hasCI: typeof clearInterval === 'function',
            hasQM: typeof queueMicrotask === 'function',
            hasRAF: typeof requestAnimationFrame === 'function',
            hasCAF: typeof cancelAnimationFrame === 'function',
            hasWebkitRAF: typeof webkitRequestAnimationFrame !== 'undefined',
            hasRIC: typeof requestIdleCallback !== 'undefined',
            hasCIC: typeof cancelIdleCallback !== 'undefined',
            hasIdleDeadline: typeof IdleDeadline !== 'undefined',
        })"#,
    );
    assert_eq!(
        wv,
        serde_json::json!({
            "hasConsole": true, "hasST": true, "hasSI": true,
            "hasCT": true, "hasCI": true, "hasQM": true,
            "hasRAF": true, "hasCAF": true, "hasWebkitRAF": false,
            "hasRIC": false, "hasCIC": false, "hasIdleDeadline": false,
        })
    );

    // 2. Child iframe realm created AFTER `delete globalThis.Deno` inherits native timer ops
    let mut rt = make_native_runtime(false);
    rt.execute_script("<test>", "delete globalThis.Deno;")
        .unwrap();
    let child_ctx_global = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let (child_ctx, child_global) = create_child_realm(scope).expect("create child realm");
        let main_global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__child").unwrap();
        let cg = v8::Local::new(scope, &child_global);
        main_global.set(scope, k.into(), cg.into());
        child_ctx
    };
    let realm_check = eval_json(
        &mut rt,
        r#"JSON.stringify({
            distinctConsole: __child.console !== console,
            distinctST: __child.setTimeout !== setTimeout,
            distinctIdle: __child.IdleDeadline !== IdleDeadline,
            childConsoleNative: Function.prototype.toString.call(__child.console.log) === 'function log() { [native code] }',
        })"#,
    );
    assert_eq!(
        realm_check,
        serde_json::json!({
            "distinctConsole": true,
            "distinctST": true,
            "distinctIdle": true,
            "childConsoleNative": true,
        })
    );
    rt.execute_script(
        "<test>",
        r#"
        globalThis.__childFired = false;
        __child.setTimeout(() => { globalThis.__childFired = true; }, 5);
        "#,
    )
    .unwrap();
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    assert_eq!(eval_json(&mut rt, "JSON.stringify(__childFired)"), true);
    drop(child_ctx_global);

    // 3. 100-cycle GC reclamation: scheduling + cancelling cyclic closures leaves 0 live objects
    rt.execute_script(
        "<test>",
        r#"
        for (let i = 0; i < 100; i++) {
            const et = new EventTarget();
            const id = setTimeout(() => { void et; }, 50000);
            et.__id = id;
            clearTimeout(id);
            const rid = requestAnimationFrame(() => { void et; });
            cancelAnimationFrame(rid);
            const iid = requestIdleCallback(() => { void et; });
            cancelIdleCallback(iid);
        }
        "#,
    )
    .unwrap();
    let live_after_gc = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        scope.low_memory_notification();
        scope.low_memory_notification();
        chromia::js_runtime::webidl::store::WebIdlStore::live_count(scope)
    };
    assert!(
        live_after_gc < 15,
        "expected cyclic cancelled timer closures to be GC-reclaimed (live_count={live_after_gc})"
    );
}

#[tokio::test]
async fn set_interval_throwing_callback_continues_and_cleans_up_on_clear() {
    let mut rt = make_native_runtime(false);
    // Keep subsequent interval ticks ref'ed so run_event_loop awaits tick 2.
    rt.op_state()
        .borrow_mut()
        .borrow_mut::<InternalPageState>()
        .keep_long_timers_refed = true;
    rt.execute_script(
        "<test>",
        r#"
        delete globalThis.Deno;
        globalThis.__throwTicks = 0;
        const iv1 = setInterval(() => {
            globalThis.__throwTicks++;
            if (globalThis.__throwTicks === 1) {
                throw new Error('tick1-boom');
            }
            if (globalThis.__throwTicks >= 2) {
                clearInterval(iv1);
            }
        }, 5);

        // Cancel-then-throw must immediately clean up PRIV_TIMER_CBS & TimerState.pending.
        globalThis.__clearThenThrowRan = false;
        const iv2 = setInterval(() => {
            globalThis.__clearThenThrowRan = true;
            clearInterval(iv2);
            throw new Error('after-clear-boom');
        }, 5);
        "#,
    )
    .unwrap();

    // Drain until all intervals have fired and cleared (collecting any rethrown rejections).
    let mut saw_error = false;
    for _ in 0..8 {
        if rt
            .run_event_loop(PollEventLoopOptions::default())
            .await
            .is_err()
        {
            saw_error = true;
        }
        let ticks = eval_json(&mut rt, "JSON.stringify(__throwTicks)")
            .as_u64()
            .unwrap_or(0);
        if ticks >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    let summary = eval_json(
        &mut rt,
        "JSON.stringify({ ticks: __throwTicks, clearThenThrow: __clearThenThrowRan })",
    );
    assert!(saw_error, "throwing interval callback must propagate error");
    assert_eq!(
        summary,
        serde_json::json!({ "ticks": 2, "clearThenThrow": true }),
        "HTML §8.6: throwing in tick 1 of setInterval must NOT kill tick 2"
    );

    let pending_len = {
        let op_state = rt.op_state();
        let borrowed = op_state.borrow();
        borrowed.borrow::<TimerState>().pending.len()
    };
    assert_eq!(
        pending_len, 0,
        "TimerState.pending must be empty after cleared/throwing intervals"
    );
}
