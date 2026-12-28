//! Composition (`tee`, `pipeTo`, `pipeThrough`, `values` / `for await`),
//! Fetch `Response.clone()` interop, child iframe realm distinctness,
//! `DedicatedWorkerGlobalScope` availability, and 100-graph cyclic GC tests.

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
async fn tee_values_for_await_and_fetch_response_clone_interop() {
    let mut page = page_with_html("<!doctype html><html><body></body></html>").await;
    let out = eval_async_json(
        &mut page,
        r#"
        // 1. tee() delivers identical chunks to both branches
        const src = new ReadableStream({
            start(c) { c.enqueue('one'); c.enqueue('two'); c.enqueue('three'); c.close(); }
        });
        const [b1, b2] = src.tee();
        const collect = async (s) => {
            const out = [];
            for await (const ch of s) out.push(ch);
            return out;
        };
        const [arr1, arr2] = await Promise.all([collect(b1), collect(b2)]);

        // 2. tee() canceling one branch keeps other alive; canceling both cancels source
        let teeCancelReasons = null;
        const src2 = new ReadableStream({
            start(c) { c.enqueue('x'); c.enqueue('y'); },
            cancel(reason) { teeCancelReasons = reason; }
        });
        const [t1, t2] = src2.tee();
        const pCancel1 = t1.cancel('r1');
        const stillNull = teeCancelReasons === null;
        const tr2 = t2.getReader();
        const oneFromT2 = (await tr2.read()).value;
        tr2.releaseLock();
        await Promise.all([pCancel1, t2.cancel('r2')]);

        // 3. values({ preventCancel: true }) vs default cancel on early break
        let canceledDefault = false;
        const sDef = new ReadableStream({
            start(c) { c.enqueue(1); c.enqueue(2); c.enqueue(3); },
            cancel() { canceledDefault = true; }
        });
        for await (const v of sDef) { if (v === 1) break; }

        let canceledPrevent = false;
        const sPrev = new ReadableStream({
            start(c) { c.enqueue(10); c.enqueue(20); c.enqueue(30); c.close(); },
            cancel() { canceledPrevent = true; }
        });
        for await (const v of sPrev.values({ preventCancel: true })) {
            if (v === 10) break;
        }
        const restAfterPrevent = await collect(sPrev);

        // 4. Wave 1 Fetch Response.clone() streaming interop (uses native ReadableStream.tee())
        const enc = new TextEncoder();
        const bodyStream = new ReadableStream({
            start(c) {
                c.enqueue(enc.encode('hello '));
                c.enqueue(enc.encode('world'));
                c.close();
            }
        });
        const resp = new Response(bodyStream);
        const cloned = resp.clone();
        const [txt1, txt2] = await Promise.all([resp.text(), cloned.text()]);

        // 5. Round 1 regression (#8b): tee_on_error settles already-canceled branch's cancel() Promise
        let errSrcCtl = null;
        const errSrc = new ReadableStream({ start(c) { errSrcCtl = c; } });
        const [eb1, eb2] = errSrc.tee();
        const pCancelEb1 = eb1.cancel('early-cancel');
        errSrcCtl.error(new Error('tee-source-boom'));
        const cancelEb1Settled = (await pCancelEb1) === undefined;
        let eb2ErrMsg = '';
        try { await eb2.getReader().read(); } catch (e) { eb2ErrMsg = e.message; }

        return {
            teeBothOk: arr1.join(',') === 'one,two,three' && arr2.join(',') === 'one,two,three',
            stillNull,
            oneFromT2Ok: oneFromT2 === 'x',
            teeReasonsOk: Array.isArray(teeCancelReasons)
                && teeCancelReasons[0] === 'r1' && teeCancelReasons[1] === 'r2',
            canceledDefault,
            preventKeptAlive: !canceledPrevent && !sPrev.locked
                && restAfterPrevent.join(',') === '20,30',
            fetchCloneOk: txt1 === 'hello world' && txt2 === 'hello world',
            cancelEb1Settled,
            eb2ErrOk: eb2ErrMsg === 'tee-source-boom',
        };
        "#,
    )
    .await;

    for (k, v) in out.as_object().unwrap() {
        assert_eq!(v, true, "tee/values/fetch check {k} failed: {out}");
    }
}

#[tokio::test]
async fn pipe_to_abort_signal_and_pipe_through_compression_chain() {
    let mut page = page_with_html("<!doctype html><html><body></body></html>").await;
    let out = eval_async_json(
        &mut page,
        r#"
        // 1. pipeTo normal + preventClose
        const sink1 = [];
        let sink1Closed = false;
        const ws1 = new WritableStream({
            write(ch) { sink1.push(ch); },
            close() { sink1Closed = true; }
        });
        const rs1 = new ReadableStream({
            start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); }
        });
        await rs1.pipeTo(ws1);

        let sink2Closed = false;
        const sink2 = [];
        const ws2 = new WritableStream({
            write(ch) { sink2.push(ch); },
            close() { sink2Closed = true; }
        });
        const rs2 = new ReadableStream({
            start(c) { c.enqueue('k'); c.close(); }
        });
        await rs2.pipeTo(ws2, { preventClose: true });
        const ws2Unlocked = !ws2.locked;

        // 2. pipeTo with pre-aborted AbortSignal
        const ac = new AbortController();
        ac.abort('stop-pipe');
        let abortedDest = null;
        let canceledSrc = null;
        const rsAbort = new ReadableStream({
            start(c) { c.enqueue('never'); },
            cancel(r) { canceledSrc = r; }
        });
        const wsAbort = new WritableStream({
            abort(r) { abortedDest = r; }
        });
        let pipeAbortErr = null;
        try {
            await rsAbort.pipeTo(wsAbort, { signal: ac.signal });
        } catch (e) {
            pipeAbortErr = e;
        }

        // 3. pipeTo invalid dest rejects asynchronously (never throws sync)
        let invalidDestRejected = false;
        try {
            await new ReadableStream().pipeTo({});
        } catch (e) {
            invalidDestRejected = e instanceof TypeError;
        }

        // 4. Full pipeline: ReadableStream -> TransformStream -> CompressionStream -> DecompressionStream
        const rawBytes = new TextEncoder().encode('Wave 4 native streams pipeline! '.repeat(20));
        const input = new ReadableStream({
            start(c) {
                c.enqueue(rawBytes.subarray(0, 100));
                c.enqueue(rawBytes.subarray(100));
                c.close();
            }
        });
        const upperPass = new TransformStream({
            transform(chunk, controller) {
                controller.enqueue(chunk);
            }
        });
        const roundTripStream = input
            .pipeThrough(upperPass)
            .pipeThrough(new CompressionStream('gzip'))
            .pipeThrough(new DecompressionStream('gzip'));

        const parts = [];
        let totalLen = 0;
        for await (const chunk of roundTripStream) {
            parts.push(chunk);
            totalLen += chunk.byteLength;
        }
        const merged = new Uint8Array(totalLen);
        let pos = 0;
        for (const p of parts) {
            merged.set(p, pos);
            pos += p.byteLength;
        }
        const roundTripStr = new TextDecoder().decode(merged);

        // 5. Round 1 regressions (#7 & #8a):
        //    (a) Throwing StreamPipeOptions getters propagate exact error in pipeTo & pipeThrough
        //    (b) pipeThrough evaluates options getters exactly once
        //    (c) pipeTo rejects with `undefined` when source errors with `undefined`
        const sentinel = new RangeError('opt-getter-boom');
        let pipeToOptErr = null;
        try {
            await new ReadableStream().pipeTo(new WritableStream(), {
                get preventClose() { throw sentinel; }
            });
        } catch (e) {
            pipeToOptErr = e;
        }
        let pipeThroughOptErr = null;
        try {
            new ReadableStream().pipeThrough(new TransformStream(), {
                get signal() { throw sentinel; }
            });
        } catch (e) {
            pipeThroughOptErr = e;
        }
        let getterHits = 0;
        const countedOpts = {
            get preventClose() { getterHits++; return false; },
            get preventAbort() { getterHits++; return false; },
            get preventCancel() { getterHits++; return false; },
            get signal() { getterHits++; return undefined; },
        };
        const outCounted = new ReadableStream({ start(c) { c.close(); } })
            .pipeThrough(new TransformStream(), countedOpts);
        for await (const _ of outCounted) {}

        let undefErrRejected = false;
        let undefErrVal = 'not-undef';
        const rsUndefErr = new ReadableStream({
            start(c) { c.error(undefined); }
        });
        try {
            await rsUndefErr.pipeTo(new WritableStream());
        } catch (e) {
            undefErrRejected = true;
            undefErrVal = e;
        }

        return {
            pipe1Ok: sink1.join(',') === 'a,b' && sink1Closed && !rs1.locked && !ws1.locked,
            preventCloseOk: sink2.join(',') === 'k' && !sink2Closed && ws2Unlocked,
            abortOk: pipeAbortErr === 'stop-pipe' && abortedDest === 'stop-pipe'
                && canceledSrc === 'stop-pipe' && !rsAbort.locked && !wsAbort.locked,
            invalidDestRejected,
            pipelineOk: roundTripStr === 'Wave 4 native streams pipeline! '.repeat(20),
            pipeToGetterPreserved: pipeToOptErr === sentinel,
            pipeThroughGetterPreserved: pipeThroughOptErr === sentinel,
            pipeThroughEvaluatedOnce: getterHits === 4,
            pipeToUndefErrRejected: undefErrRejected && undefErrVal === undefined,
        };
        "#,
    )
    .await;

    for (k, v) in out.as_object().unwrap() {
        assert_eq!(v, true, "pipe check {k} failed: {out}");
    }
}

#[tokio::test]
async fn child_realm_worker_exposure_and_cyclic_gc_reclamation() {
    // 1. Child realm distinctness + [Symbol.asyncIterator] context hook
    let mut rt_realm = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            stealth_profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        },
    );
    let child_ok = {
        let main_ctx = rt_realm.inner().main_context();
        v8::scope_with_context!(scope, rt_realm.inner().v8_isolate(), &main_ctx);
        let main_global = scope.get_current_context().global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let same_realm_async_iter = {
            let cs = &mut v8::ContextScope::new(scope, child_ctx);
            let src = v8::String::new(
                cs,
                "ReadableStream.prototype[Symbol.asyncIterator] === ReadableStream.prototype.values \
                 && ReadableStream.toString().includes('[native code]')",
            )
            .unwrap();
            let script = v8::Script::compile(cs, src, None).unwrap();
            script.run(cs).map(|v| v.boolean_value(cs)).unwrap_or(false)
        };
        let all_distinct = [
            "ReadableStream",
            "ReadableStreamDefaultReader",
            "ReadableStreamBYOBReader",
            "ReadableStreamDefaultController",
            "ReadableByteStreamController",
            "ReadableStreamBYOBRequest",
            "ByteLengthQueuingStrategy",
            "CountQueuingStrategy",
        ]
        .iter()
        .all(|name| {
            let k = v8::String::new(scope, name).unwrap();
            let m = main_global.get(scope, k.into()).unwrap();
            let c = child_global.get(scope, k.into()).unwrap();
            m.is_function() && c.is_function() && !m.strict_equals(c)
        });
        same_realm_async_iter && all_distinct
    };
    assert!(
        child_ok,
        "child realm must expose distinct native ReadableStream/QueuingStrategy ctors and [Symbol.asyncIterator]"
    );

    // 2. DedicatedWorkerGlobalScope exposes all 8 owned interfaces ([Exposed=(Window,Worker)])
    let mut worker_rt = create_worker_runtime(Some(presets::chrome_160_macos()), true);
    let val = worker_rt
        .execute_script(
            "<worker-readable-streams>",
            r#"JSON.stringify({
                rs: typeof ReadableStream === 'function' && ReadableStream.toString().includes('[native code]'),
                rdr: typeof ReadableStreamDefaultReader === 'function',
                byobRdr: typeof ReadableStreamBYOBReader === 'function',
                ctl: typeof ReadableStreamDefaultController === 'function',
                byteCtl: typeof ReadableByteStreamController === 'function',
                byobReq: typeof ReadableStreamBYOBRequest === 'function',
                blqs: typeof ByteLengthQueuingStrategy === 'function',
                cqs: typeof CountQueuingStrategy === 'function',
                asyncIter: ReadableStream.prototype[Symbol.asyncIterator] === ReadableStream.prototype.values,
                canConstruct: (new ReadableStream({ start(c) { c.enqueue(1); c.close(); } })).locked === false
                    && (new ReadableStream({ type: 'bytes' })).getReader({ mode: 'byob' }) instanceof ReadableStreamBYOBReader,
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

    // 3. 100 cyclic graphs across ReadableStream / DefaultReader / BYOBReader / tee / strategies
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
                let ctl = null;
                const rs = new ReadableStream({
                    start(c) { ctl = c; },
                    pull() { return rs; }
                });
                const rdr = rs.getReader();
                rs._cyc = [rdr, ctl];
                rdr._rs = rs;
                ctl._rs = rs;

                let bctl = null;
                const bs = new ReadableStream({
                    type: 'bytes',
                    autoAllocateChunkSize: 16,
                    start(c) { bctl = c; }
                });
                const br = bs.getReader({ mode: 'byob' });
                bs._cyc = [br, bctl];
                br._bs = bs;

                const ts = new ReadableStream({ start(c) { c.enqueue(i); } });
                const [b1, b2] = ts.tee();
                b1._peer = b2;
                b2._peer = b1;

                const s1 = new ByteLengthQueuingStrategy({ highWaterMark: 4 });
                const s2 = new CountQueuingStrategy({ highWaterMark: 4 });
                s1._p = s2;
                s2._p = s1;
            }
        })()"#,
        Some("<readable-streams-gc-cycles>"),
    )
    .expect("gc cycle script");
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
        "expected 100 cyclic ReadableStream graphs to be reclaimed \
         (baseline={baseline}, after_gc={after_gc})"
    );
}
