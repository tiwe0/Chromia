//! Tests for `WritableStream`, `WritableStreamDefaultWriter`,
//! `WritableStreamDefaultController` (native Wave 1 `AbortSignal` + HWM
//! backpressure), descriptors, brand checks, Worker exposure, child realms,
//! and cyclic GC reclamation.

use crate::{eval_async_json, page_with_html};
use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::runtime::{create_worker_runtime, BrowserRuntimeOptions};
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets;
use deno_core::v8;
use serde_json::Value;

#[tokio::test]
async fn descriptors_brand_checks_and_chrome_parity() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;
    let v = eval_async_json(
        &mut page,
        r#"
        function errName(fn) {
            try { fn(); return 'OK'; } catch (e) { return e.name + ': ' + e.message; }
        }
        const expected = {
            WritableStream: 0,
            WritableStreamDefaultWriter: 1,
            WritableStreamDefaultController: 0,
            TransformStream: 0,
            TransformStreamDefaultController: 0,
            CompressionStream: 1,
            DecompressionStream: 1,
        };
        const ctors = {};
        for (const [name, len] of Object.entries(expected)) {
            const C = globalThis[name];
            const gd = Object.getOwnPropertyDescriptor(globalThis, name);
            const tag = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
            ctors[name] = {
                isFn: typeof C === 'function',
                len: C.length,
                expectedLen: len,
                native: C.toString().includes('[native code]'),
                gd: { w: gd.writable, e: gd.enumerable, c: gd.configurable },
                tag: { v: tag.value, w: tag.writable, e: tag.enumerable, c: tag.configurable },
                zeroArgErr: errName(() => new C()),
            };
        }

        const getters = {
            wsLocked: typeof Object.getOwnPropertyDescriptor(WritableStream.prototype, 'locked').get === 'function',
            wswClosed: typeof Object.getOwnPropertyDescriptor(WritableStreamDefaultWriter.prototype, 'closed').get === 'function',
            wswDesired: typeof Object.getOwnPropertyDescriptor(WritableStreamDefaultWriter.prototype, 'desiredSize').get === 'function',
            wswReady: typeof Object.getOwnPropertyDescriptor(WritableStreamDefaultWriter.prototype, 'ready').get === 'function',
            wscSignal: typeof Object.getOwnPropertyDescriptor(WritableStreamDefaultController.prototype, 'signal').get === 'function',
            tsReadable: typeof Object.getOwnPropertyDescriptor(TransformStream.prototype, 'readable').get === 'function',
            tsWritable: typeof Object.getOwnPropertyDescriptor(TransformStream.prototype, 'writable').get === 'function',
            tscDesired: typeof Object.getOwnPropertyDescriptor(TransformStreamDefaultController.prototype, 'desiredSize').get === 'function',
            csReadable: typeof Object.getOwnPropertyDescriptor(CompressionStream.prototype, 'readable').get === 'function',
            csWritable: typeof Object.getOwnPropertyDescriptor(CompressionStream.prototype, 'writable').get === 'function',
            dsReadable: typeof Object.getOwnPropertyDescriptor(DecompressionStream.prototype, 'readable').get === 'function',
            dsWritable: typeof Object.getOwnPropertyDescriptor(DecompressionStream.prototype, 'writable').get === 'function',
        };

        const brand = {
            wsLocked: errName(() => Object.getOwnPropertyDescriptor(WritableStream.prototype, 'locked').get.call({})),
            wswWrite: errName(() => WritableStreamDefaultWriter.prototype.write.call({}, 'x')),
            wscError: errName(() => WritableStreamDefaultController.prototype.error.call({}, 'x')),
            tsReadable: errName(() => Object.getOwnPropertyDescriptor(TransformStream.prototype, 'readable').get.call({})),
            tscEnqueue: errName(() => TransformStreamDefaultController.prototype.enqueue.call({}, 'x')),
            csReadable: errName(() => Object.getOwnPropertyDescriptor(CompressionStream.prototype, 'readable').get.call({})),
            dsWritable: errName(() => Object.getOwnPropertyDescriptor(DecompressionStream.prototype, 'writable').get.call({})),
        };

        return { ctors, getters, brand };
        "#,
    )
    .await;

    for name in [
        "WritableStream",
        "WritableStreamDefaultWriter",
        "WritableStreamDefaultController",
        "TransformStream",
        "TransformStreamDefaultController",
        "CompressionStream",
        "DecompressionStream",
    ] {
        assert_eq!(v["ctors"][name]["isFn"], true, "{name}");
        assert_eq!(
            v["ctors"][name]["len"], v["ctors"][name]["expectedLen"],
            "{name} length"
        );
        assert_eq!(v["ctors"][name]["native"], true, "{name}");
        assert_eq!(
            v["ctors"][name]["gd"],
            serde_json::json!({ "w": true, "e": false, "c": true })
        );
        assert_eq!(
            v["ctors"][name]["tag"],
            serde_json::json!({ "v": name, "w": false, "e": false, "c": true })
        );
    }
    assert_eq!(v["ctors"]["WritableStream"]["zeroArgErr"], "OK");
    assert_eq!(v["ctors"]["TransformStream"]["zeroArgErr"], "OK");
    for name in [
        "WritableStreamDefaultWriter",
        "WritableStreamDefaultController",
        "TransformStreamDefaultController",
        "CompressionStream",
        "DecompressionStream",
    ] {
        assert!(
            v["ctors"][name]["zeroArgErr"]
                .as_str()
                .unwrap()
                .starts_with("TypeError:"),
            "{name}: {}",
            v["ctors"][name]["zeroArgErr"]
        );
    }
    for (k, val) in v["getters"].as_object().unwrap() {
        assert_eq!(val, true, "getter {k}");
    }
    for (k, val) in v["brand"].as_object().unwrap() {
        assert!(
            val.as_str().unwrap().contains("Illegal invocation"),
            "brand {k}: {val}"
        );
    }
}

#[tokio::test]
async fn writable_stream_hwm_backpressure_abort_signal_and_errors() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;
    let v = eval_async_json(
        &mut page,
        r#"
        function errName(fn) {
            try { fn(); return 'OK'; } catch (e) { return e.name; }
        }
        async function rejectName(p) {
            try { await p; return 'OK'; } catch (e) { return e && e.name ? e.name : String(e); }
        }

        // 1. HWM backpressure with pending async sink write + CountQueuingStrategy({ highWaterMark: 1 })
        let finishFirstWrite = null;
        const written = [];
        let capturedCtrl = null;
        const ws = new WritableStream({
            start(c) { capturedCtrl = c; },
            write(chunk) {
                written.push(chunk);
                if (chunk === 'a') {
                    return new Promise((res) => { finishFirstWrite = res; });
                }
            },
            close() { written.push('DONE'); },
        }, new CountQueuingStrategy({ highWaterMark: 1 }));

        const w = ws.getWriter();
        const locked = ws.locked;
        const lockedCloseErr = await rejectName(ws.close());
        const lockedAbortErr = await rejectName(ws.abort('x'));
        const desiredBefore = w.desiredSize;
        const pA = w.write('a');
        const desiredDuring = w.desiredSize;
        let readyResolved = false;
        const readyP = w.ready.then(() => { readyResolved = true; });
        await Promise.resolve();
        await Promise.resolve();
        const readyStillPending = !readyResolved;
        finishFirstWrite();
        await pA;
        await readyP;
        const desiredAfter = w.desiredSize;
        await w.write('b');
        await w.close();
        await w.closed;

        // 2. releaseLock() + re-acquire writer
        const ws2 = new WritableStream({ write(c) { written.push('2:' + c); } });
        const w2a = ws2.getWriter();
        w2a.releaseLock();
        const unlockedAfterRelease = !ws2.locked;
        const releasedWriteErr = await rejectName(w2a.write('nope'));
        const w2b = ws2.getWriter();
        await w2b.write('ok');
        await w2b.close();

        // 3. WritableStreamDefaultController.signal (Wave 1 native AbortSignal) + abort()
        let sig = null;
        let abortEvents = 0;
        let abortSinkReason = null;
        const ws3 = new WritableStream({
            start(c) {
                sig = c.signal;
                sig.addEventListener('abort', () => { abortEvents++; });
            },
            abort(reason) { abortSinkReason = reason; },
        });
        const sigIsAbortSignal = sig instanceof AbortSignal;
        const sigBefore = sig.aborted;
        await ws3.abort('stop-now');
        const sigAfter = sig.aborted;
        const sigReason = sig.reason;

        // 4. controller.error(err) rejects subsequent writes & writer.closed
        let ctrl4 = null;
        const ws4 = new WritableStream({ start(c) { ctrl4 = c; } });
        const w4 = ws4.getWriter();
        ctrl4.error(new RangeError('boom4'));
        const err4Write = await rejectName(w4.write('x'));
        const err4Closed = await rejectName(w4.closed);

        // 5. Validation errors
        const badTypeErr = errName(() => new WritableStream({ type: 'bytes' }));
        const badHwmErr = errName(() => new WritableStream({}, { highWaterMark: -1 }));

        return {
            ctrlIsWsc: capturedCtrl instanceof WritableStreamDefaultController,
            locked,
            lockedCloseErr,
            lockedAbortErr,
            desiredBefore,
            desiredDuring,
            readyStillPending,
            readyResolved,
            desiredAfter,
            written,
            unlockedAfterRelease,
            releasedWriteErr,
            sigIsAbortSignal,
            sigBefore,
            sigAfter,
            sigReason,
            abortEvents,
            abortSinkReason,
            err4Write,
            err4Closed,
            badTypeErr,
            badHwmErr,
        };
        "#,
    )
    .await;

    assert_eq!(v["ctrlIsWsc"], true);
    assert_eq!(v["locked"], true);
    assert_eq!(v["lockedCloseErr"], "TypeError");
    assert_eq!(v["lockedAbortErr"], "TypeError");
    assert_eq!(v["desiredBefore"], 1);
    assert_eq!(v["desiredDuring"], 0);
    assert_eq!(v["readyStillPending"], true);
    assert_eq!(v["readyResolved"], true);
    assert_eq!(v["desiredAfter"], 1);
    assert_eq!(v["written"], serde_json::json!(["a", "b", "DONE", "2:ok"]));
    assert_eq!(v["unlockedAfterRelease"], true);
    assert_eq!(v["releasedWriteErr"], "TypeError");
    assert_eq!(v["sigIsAbortSignal"], true);
    assert_eq!(v["sigBefore"], false);
    assert_eq!(v["sigAfter"], true);
    assert_eq!(v["sigReason"], "stop-now");
    assert_eq!(v["abortEvents"], 1);
    assert_eq!(v["abortSinkReason"], "stop-now");
    assert_eq!(v["err4Write"], "RangeError");
    assert_eq!(v["err4Closed"], "RangeError");
    assert_eq!(v["badTypeErr"], "RangeError");
    assert_eq!(v["badHwmErr"], "RangeError");
}

#[tokio::test]
async fn streams_worker_exposure_child_realm_and_cyclic_gc() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;

    // 1. Child iframe realm has distinct native constructors for all 7 interfaces
    let child_ok = {
        let rt = page.event_loop().runtime_mut().inner();
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (_child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_global = v8::Local::new(scope, &child_global_g);

        [
            "WritableStream",
            "WritableStreamDefaultWriter",
            "WritableStreamDefaultController",
            "TransformStream",
            "TransformStreamDefaultController",
            "CompressionStream",
            "DecompressionStream",
        ]
        .into_iter()
        .all(|name| {
            let k = v8::String::new(scope, name).unwrap();
            let pv = parent_global.get(scope, k.into()).unwrap();
            let cv = child_global.get(scope, k.into()).unwrap();
            pv.is_function() && cv.is_function() && !pv.strict_equals(cv)
        })
    };
    assert!(
        child_ok,
        "child realm must expose distinct Wave 4 stream ctors"
    );

    // 2. DedicatedWorkerGlobalScope exposes all 7 interfaces (Window+Worker)
    let mut worker_rt = create_worker_runtime(Some(presets::chrome_160_macos()), true);
    let val = worker_rt
        .execute_script(
            "<worker-streams>",
            r#"JSON.stringify({
                ws: typeof WritableStream === 'function' && WritableStream.toString().includes('[native code]'),
                wsw: typeof WritableStreamDefaultWriter === 'function',
                wsc: typeof WritableStreamDefaultController === 'function',
                ts: typeof TransformStream === 'function' && TransformStream.toString().includes('[native code]'),
                tsc: typeof TransformStreamDefaultController === 'function',
                cs: typeof CompressionStream === 'function' && CompressionStream.toString().includes('[native code]'),
                ds: typeof DecompressionStream === 'function' && DecompressionStream.toString().includes('[native code]'),
                canConstruct: (new CompressionStream('gzip')).readable instanceof ReadableStream
                    && (new DecompressionStream('deflate')).writable instanceof WritableStream,
            })"#,
        )
        .expect("worker script");
    let raw = {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), &ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for (k, v) in parsed.as_object().unwrap() {
        assert_eq!(v, true, "worker check {k} failed: {parsed}");
    }

    // 3. 100 cyclic graphs across WritableStream / TransformStream / CompressionStream
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            stealth_profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        },
    );
    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };

    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                let ctrl = null;
                const ws = new WritableStream({ start(c) { ctrl = c; } });
                const w = ws.getWriter();
                ws._cyc = [w, ctrl, ctrl.signal];
                w._ws = ws;
                ctrl._ws = ws;
                const ts = new TransformStream();
                ts._cyc = [ts.readable, ts.writable];
                ts.readable._ts = ts;
                const cs = new CompressionStream('gzip');
                const ds = new DecompressionStream('gzip');
                cs._ds = ds;
                ds._cs = cs;
            }
        })()"#,
        Some("<streams-gc-cycles>"),
    )
    .expect("cycle script");
    rt.inner().v8_isolate().perform_microtask_checkpoint();

    for _ in 0..5 {
        rt.collect_garbage();
    }

    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "expected 100 cyclic Writable/Transform/Compression stream graphs to be reclaimed \
         (baseline={baseline}, after_gc={after_gc})"
    );
}

#[tokio::test]
async fn writable_abort_while_erroring_and_duplicate_abort() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;
    let v = eval_async_json(
        &mut page,
        r#"
        async function settle(p) {
            try { await p; return { ok: true }; }
            catch (e) { return { ok: false, name: e && e.name ? e.name : String(e), msg: e && e.message ? e.message : String(e) }; }
        }

        // 1. Duplicate abort() while a write is in flight returns the same Promise and never orphans p1
        let finishWrite1 = null;
        const abortReasons1 = [];
        const ws1 = new WritableStream({
            write() { return new Promise((res) => { finishWrite1 = res; }); },
            abort(reason) { abortReasons1.push(reason); },
        });
        const w1 = ws1.getWriter();
        const wp1 = w1.write('chunk1');
        while (!finishWrite1) await Promise.resolve();
        const a1 = w1.abort('r1');
        const a2 = w1.abort('r2');
        const sameAbortPromise1 = a1 === a2;
        finishWrite1();
        await wp1;
        const resA1 = await settle(a1);
        const resA2 = await settle(a2);
        const resClosed1 = await settle(w1.closed);

        // 2. controller.error(boom) -> Erroring, then writer.abort('r2') & writer.abort('r3'):
        //    must preserve storedError ('boom'), skip sink.abort, and reject abort Promise with 'boom'
        let finishWrite2 = null;
        let ctrl2 = null;
        let abortCalls2 = 0;
        const ws2 = new WritableStream({
            start(c) { ctrl2 = c; },
            write() { return new Promise((res) => { finishWrite2 = res; }); },
            abort() { abortCalls2++; },
        });
        const w2 = ws2.getWriter();
        const wp2 = w2.write('chunk2');
        while (!finishWrite2) await Promise.resolve();
        ctrl2.error(new RangeError('boom'));
        const b1 = w2.abort('r2');
        const b2 = w2.abort('r3');
        const sameAbortPromise2 = b1 === b2;
        finishWrite2();
        await wp2;
        const resB1 = await settle(b1);
        const resB2 = await settle(b2);
        const resClosed2 = await settle(w2.closed);

        return {
            sameAbortPromise1,
            abortReasons1,
            resA1,
            resA2,
            resClosed1,
            sameAbortPromise2,
            abortCalls2,
            resB1,
            resB2,
            resClosed2,
        };
        "#,
    )
    .await;

    assert_eq!(v["sameAbortPromise1"], true);
    assert_eq!(v["abortReasons1"], serde_json::json!(["r1"]));
    assert_eq!(v["resA1"]["ok"], true);
    assert_eq!(v["resA2"]["ok"], true);
    assert_eq!(v["resClosed1"]["ok"], false);
    assert_eq!(v["resClosed1"]["name"], "r1");

    assert_eq!(v["sameAbortPromise2"], true);
    assert_eq!(v["abortCalls2"], 0);
    assert_eq!(v["resB1"]["ok"], false);
    assert_eq!(v["resB1"]["name"], "RangeError");
    assert_eq!(v["resB1"]["msg"], "boom");
    assert_eq!(v["resB2"]["name"], "RangeError");
    assert_eq!(v["resClosed2"]["name"], "RangeError");
    assert_eq!(v["resClosed2"]["msg"], "boom");
}
