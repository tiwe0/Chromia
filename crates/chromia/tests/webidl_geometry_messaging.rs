//! Integration tests for Native WebIDL Wave 2 Geometry (7 interfaces +
//! Window-only `WebKitCSSMatrix` alias) and Channel Messaging (`MessageChannel`,
//! `MessagePort`).

use chromia::Page;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl::{self, store::WebIdlStore};
use chromia::stealth::StealthProfile;
use deno_core::{JsRuntime, PollEventLoopOptions, RuntimeOptions, v8};
use std::time::Duration;

fn new_wave2_runtime(is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
    }
    rt
}

fn eval_v8(rt: &mut JsRuntime, code: &str) -> String {
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let src = v8::String::new(scope, code).unwrap();
    v8::tc_scope!(let tc, scope);
    let Some(script) = v8::Script::compile(tc, src, None) else {
        let msg = tc
            .exception()
            .and_then(|e| e.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "compile error".to_string());
        panic!("compile failed: {msg}");
    };
    match script.run(tc) {
        Some(v) => v
            .to_string(tc)
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_default(),
        None => {
            let msg = tc
                .exception()
                .and_then(|e| e.to_string(tc))
                .map(|s| s.to_rust_string_lossy(tc))
                .unwrap_or_else(|| "runtime error".to_string());
            panic!("runtime error: {msg}");
        }
    }
}

#[tokio::test]
async fn dom_rect_and_dom_rect_readonly_spec() {
    let mut rt = new_wave2_runtime(false);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            const ro = new DOMRectReadOnly(10, 20, -30, -40);
            const r = new DOMRect(1, 2, 3, 4);
            r.x = 10; r.y = 20; r.width = -30; r.height = -40;
            const fromRo = DOMRectReadOnly.fromRect({ x: 5, y: 6, width: 7, height: 8 });
            const fromMut = DOMRect.fromRect(ro);
            const nanR = new DOMRectReadOnly(1, NaN, 5, 10);
            let roMutIgnored = false;
            try { (() => { 'use strict'; ro.x = 999; })(); } catch (e) { roMutIgnored = e instanceof TypeError; }
            return {
                roJson: ro.toJSON(),
                rJson: r.toJSON(),
                roInst: (ro instanceof DOMRectReadOnly) && !(ro instanceof DOMRect),
                rInst: (r instanceof DOMRect) && (r instanceof DOMRectReadOnly),
                ctorChain: Object.getPrototypeOf(DOMRect) === DOMRectReadOnly,
                fromRoInst: (fromRo instanceof DOMRectReadOnly) && !(fromRo instanceof DOMRect),
                fromMutInst: (fromMut instanceof DOMRect) && fromMut.left === -20,
                nanTop: Number.isNaN(nanR.top) && Number.isNaN(nanR.bottom) && nanR.left === 1,
                roMutIgnored,
                roStill10: ro.x === 10,
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected_neg = serde_json::json!({
        "x": 10, "y": 20, "width": -30, "height": -40,
        "top": -20, "right": 10, "bottom": 20, "left": -20
    });
    assert_eq!(v["roJson"], expected_neg);
    assert_eq!(v["rJson"], expected_neg);
    assert_eq!(v["roInst"], true);
    assert_eq!(v["rInst"], true);
    assert_eq!(v["ctorChain"], true);
    assert_eq!(v["fromRoInst"], true);
    assert_eq!(v["fromMutInst"], true);
    assert_eq!(v["nanTop"], true);
    assert_eq!(v["roMutIgnored"], true);
    assert_eq!(v["roStill10"], true);
}

#[tokio::test]
async fn dom_point_and_dom_quad_spec() {
    let mut rt = new_wave2_runtime(false);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            const p0 = new DOMPointReadOnly();
            const p1 = new DOMPoint(1, 2, 3, 4);
            p1.x = 10; p1.w = 1;
            const m = new DOMMatrix().translate(5, -2, 1).scale(2, 3, 1);
            const tp = p1.matrixTransform(m);
            const tpDict = p0.matrixTransform({ a: 1, d: 1, e: 7, f: 9 });
            const fromP = DOMPoint.fromPoint({ x: 3, y: 4 });

            const q = new DOMQuad({ x: 1, y: 2 }, { x: 5, y: 2 }, { x: 5, y: 8 }, { x: 1, y: 8 });
            const sameP1 = q.p1 === q.p1;
            const p1IsMutablePoint = q.p1 instanceof DOMPoint;
            const bounds1 = q.getBounds();
            q.p1.x = -3;
            q.p3.y = 12;
            const bounds2 = q.getBounds();
            const qRect = DOMQuad.fromRect({ x: 10, y: 20, width: 30, height: 40 });
            const qCopy = DOMQuad.fromQuad(qRect);

            return {
                p0Json: p0.toJSON(),
                ctorChain: Object.getPrototypeOf(DOMPoint) === DOMPointReadOnly,
                tpJson: tp.toJSON(),
                tpIsDomPoint: tp instanceof DOMPoint,
                tpDictJson: tpDict.toJSON(),
                fromPJson: fromP.toJSON(),
                sameP1,
                p1IsMutablePoint,
                bounds1IsRect: bounds1 instanceof DOMRect,
                bounds1: bounds1.toJSON(),
                bounds2: bounds2.toJSON(),
                qRectBounds: qRect.getBounds().toJSON(),
                qCopyJson: qCopy.toJSON(),
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["p0Json"],
        serde_json::json!({ "x": 0, "y": 0, "z": 0, "w": 1 })
    );
    assert_eq!(v["ctorChain"], true);
    assert_eq!(v["tpIsDomPoint"], true);
    assert_eq!(
        v["tpJson"],
        serde_json::json!({ "x": 25, "y": 4, "z": 4, "w": 1 })
    );
    assert_eq!(
        v["tpDictJson"],
        serde_json::json!({ "x": 7, "y": 9, "z": 0, "w": 1 })
    );
    assert_eq!(
        v["fromPJson"],
        serde_json::json!({ "x": 3, "y": 4, "z": 0, "w": 1 })
    );
    assert_eq!(v["sameP1"], true);
    assert_eq!(v["p1IsMutablePoint"], true);
    assert_eq!(v["bounds1IsRect"], true);
    assert_eq!(
        v["bounds1"],
        serde_json::json!({ "x": 1, "y": 2, "width": 4, "height": 6, "top": 2, "right": 5, "bottom": 8, "left": 1 })
    );
    assert_eq!(
        v["bounds2"],
        serde_json::json!({ "x": -3, "y": 2, "width": 8, "height": 10, "top": 2, "right": 5, "bottom": 12, "left": -3 })
    );
    assert_eq!(
        v["qRectBounds"],
        serde_json::json!({ "x": 10, "y": 20, "width": 30, "height": 40, "top": 20, "right": 40, "bottom": 60, "left": 10 })
    );
    assert_eq!(v["qCopyJson"]["p3"]["x"], 40);
    assert_eq!(v["qCopyJson"]["p3"]["y"], 60);
}

#[tokio::test]
async fn dom_matrix_2d_3d_css_parsing_and_reentrancy() {
    let mut rt = new_wave2_runtime(false);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            const mCss = new DOMMatrix('translate(10px, 20px) scale(2)');
            const m3d = new DOMMatrix().translate(1, 2, 3);
            const mEmpty = new DOMMatrix('');
            const mNone = new DOMMatrix('none');
            const mSeq6 = new DOMMatrix([2, 0, 0, 3, 4, 5]);
            const mRo = new DOMMatrixReadOnly([1, 0, 0, 1, 10, 20]);
            const mRoTranslated = mRo.translate(5, 6);

            let syntaxErr = false;
            try { new DOMMatrix('notATransform(1)'); }
            catch (e) { syntaxErr = (e instanceof DOMException) && e.name === 'SyntaxError'; }

            let badSeqErr = false;
            try { new DOMMatrix([1, 2, 3]); }
            catch (e) { badSeqErr = e instanceof TypeError; }

            // Mutable *Self chaining + 2D -> 3D transition + inverse roundtrip
            const mut = new DOMMatrix();
            const sameThis = mut.translateSelf(10, 20).scaleSelf(2, 4) === mut;
            const inv = mut.inverse();
            const back = mut.multiply(inv);
            const pt = mut.transformPoint({ x: 3, y: 5 });

            // Singular inversion produces NaN + InvalidStateError on toString
            const sing = new DOMMatrix([0, 0, 0, 0, 0, 0]).invertSelf();
            let invalidStateErr = false;
            try { sing.toString(); }
            catch (e) { invalidStateErr = (e instanceof DOMException) && e.name === 'InvalidStateError'; }

            // TypedArray roundtrip
            const f64 = mSeq6.toFloat64Array();
            const f32 = mSeq6.toFloat32Array();
            const fromF64 = DOMMatrix.fromFloat64Array(f64);
            const fromF32 = DOMMatrixReadOnly.fromFloat32Array(f32);

            // Setting a 3D entry flips is2D = false
            const flip3d = new DOMMatrix();
            const was2d = flip3d.is2D;
            flip3d.m33 = 2;
            const now2d = flip3d.is2D;

            // Re-entrant valueOf inside translateSelf must not panic RefCell
            const reent = new DOMMatrix();
            reent.translateSelf({ valueOf() { void reent.m11; return 7; } }, 9);

            // setMatrixValue
            const smv = new DOMMatrix();
            smv.setMatrixValue('scale(3, 5) translate(1px, 2px)');

            // Chrome 148 exact quadrant rotations, scale vs scaleNonUniform, init validation
            const rot90 = new DOMMatrix().rotate(90).toString();
            const scale1 = new DOMMatrix().scale(2).toString();
            const scaleNU = new DOMMatrix().scaleNonUniform(2).toString();
            const scaleOrig = new DOMMatrix().scale(2, 3, 1, 10, 20, 0).toString();
            let conflictErr = false;
            try { DOMMatrix.fromMatrix({ a: 2, m11: 3 }); }
            catch (e) { conflictErr = e instanceof TypeError; }
            let is2dConflictErr = false;
            try { DOMMatrix.fromMatrix({ is2D: true, m33: 2 }); }
            catch (e) { is2dConflictErr = e instanceof TypeError; }
            const negZeroOk = DOMMatrix.fromMatrix({ a: 0, m11: -0 }).a === 0;
            const nanEqOk = Number.isNaN(DOMMatrix.fromMatrix({ a: NaN, m11: NaN }).a);

            return {
                cssStr: mCss.toString(),
                cssIs2D: mCss.is2D,
                m3dStr: m3d.toString(),
                m3dIs2D: m3d.is2D,
                emptyId: mEmpty.isIdentity && mNone.isIdentity,
                roUnchanged: mRo.e === 10 && mRo.f === 20,
                roTranslated: [mRoTranslated instanceof DOMMatrix, mRoTranslated.e, mRoTranslated.f],
                syntaxErr,
                badSeqErr,
                sameThis,
                backIsIdentity: back.isIdentity,
                ptJson: pt.toJSON(),
                singNan: Number.isNaN(sing.a) && !sing.is2D,
                invalidStateErr,
                f64Ok: f64 instanceof Float64Array && f64.length === 16 && fromF64.e === 4 && fromF64.f === 5,
                f32Ok: f32 instanceof Float32Array && f32.length === 16 && !(fromF32 instanceof DOMMatrix) && fromF32.e === 4,
                was2d,
                now2d,
                reentPos: [reent.e, reent.f],
                smvStr: smv.toString(),
                rot90,
                scale1,
                scaleNU,
                scaleOrig,
                conflictErr,
                is2dConflictErr,
                negZeroOk,
                nanEqOk,
                webkitAlias: WebKitCSSMatrix === DOMMatrix,
                ctorChain: Object.getPrototypeOf(DOMMatrix) === DOMMatrixReadOnly,
                jsonKeys: Object.keys(new DOMMatrix().toJSON()).length,
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["cssStr"], "matrix(2, 0, 0, 2, 10, 20)");
    assert_eq!(v["cssIs2D"], true);
    assert_eq!(
        v["m3dStr"],
        "matrix3d(1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 1, 2, 3, 1)"
    );
    assert_eq!(v["m3dIs2D"], false);
    assert_eq!(v["emptyId"], true);
    assert_eq!(v["roUnchanged"], true);
    assert_eq!(v["roTranslated"], serde_json::json!([true, 15, 26]));
    assert_eq!(v["syntaxErr"], true);
    assert_eq!(v["badSeqErr"], true);
    assert_eq!(v["sameThis"], true);
    assert_eq!(v["backIsIdentity"], true);
    assert_eq!(
        v["ptJson"],
        serde_json::json!({ "x": 16, "y": 40, "z": 0, "w": 1 })
    );
    assert_eq!(v["singNan"], true);
    assert_eq!(v["invalidStateErr"], true);
    assert_eq!(v["f64Ok"], true);
    assert_eq!(v["f32Ok"], true);
    assert_eq!(v["was2d"], true);
    assert_eq!(v["now2d"], false);
    assert_eq!(v["reentPos"], serde_json::json!([7, 9]));
    assert_eq!(v["smvStr"], "matrix(3, 0, 0, 5, 3, 10)");
    assert_eq!(v["rot90"], "matrix(0, 1, -1, 0, 0, 0)");
    assert_eq!(v["scale1"], "matrix(2, 0, 0, 2, 0, 0)");
    assert_eq!(v["scaleNU"], "matrix(2, 0, 0, 1, 0, 0)");
    assert_eq!(v["scaleOrig"], "matrix(2, 0, 0, 3, -10, -40)");
    assert_eq!(v["conflictErr"], true);
    assert_eq!(v["is2dConflictErr"], true);
    assert_eq!(v["negZeroOk"], true);
    assert_eq!(v["nanEqOk"], true);
    assert_eq!(v["webkitAlias"], true);
    assert_eq!(v["ctorChain"], true);
    assert_eq!(v["jsonKeys"], 24);
}

#[tokio::test]
async fn message_channel_bare_runtime_entanglement_queue_and_close() {
    let mut rt = new_wave2_runtime(false);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            let illegalCtor = false;
            try { new MessagePort(); }
            catch (e) { illegalCtor = (e instanceof TypeError) && e.message.includes('Illegal constructor'); }

            const ch = new MessageChannel();
            const samePorts = ch.port1 === ch.port1 && ch.port2 === ch.port2 && ch.port1 !== ch.port2;
            const protoOk = (ch.port1 instanceof MessagePort) && (ch.port1 instanceof EventTarget)
                && Object.getPrototypeOf(MessagePort) === EventTarget;
            const noOwnProps = Object.getOwnPropertyNames(ch).length === 0
                && Object.getOwnPropertyNames(ch.port1).length === 0;

            const log = globalThis.log = [];
            ch.port1.postMessage('first');
            ch.port1.postMessage('second');
            const preStartCount = log.length;
            ch.port2.addEventListener('message', (e) => log.push('ael:' + e.data));
            const afterAelCount = log.length;
            ch.port2.onmessage = (e) => log.push('on:' + e.data);
            ch.port2.start(); // idempotent

            // Close stops subsequent delivery in both directions
            ch.port1.close();
            ch.port1.postMessage('dropped-1');
            ch.port2.postMessage('dropped-2');

            // onmessageerror getter/setter + EventHandler object-vs-primitive coercion
            const errFn = () => {};
            ch.port2.onmessageerror = errFn;
            const errGetterOk = ch.port2.onmessageerror === errFn;
            const objHandler = {};
            ch.port2.onmessageerror = objHandler;
            const objHandlerOk = ch.port2.onmessageerror === objHandler;
            ch.port2.onmessageerror = 123;
            const numClearsOk = ch.port2.onmessageerror === null;

            // HTML §9.5.3: setting onmessage = null still enables/flushes the port queue!
            const ch2 = new MessageChannel();
            const nullLog = globalThis.nullLog = [];
            ch2.port2.addEventListener('message', (e) => nullLog.push(e.data));
            ch2.port1.postMessage('flushed-by-null');
            ch2.port2.onmessage = null;

            let postZeroArgErr = false;
            try { ch2.port1.postMessage(); }
            catch (e) { postZeroArgErr = e instanceof TypeError; }

            return {
                illegalCtor,
                samePorts,
                protoOk,
                noOwnProps,
                preStartCount,
                afterAelCount,
                errGetterOk,
                objHandlerOk,
                numClearsOk,
                postZeroArgErr,
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["illegalCtor"], true);
    assert_eq!(v["samePorts"], true);
    assert_eq!(v["protoOk"], true);
    assert_eq!(v["noOwnProps"], true);
    assert_eq!(v["preStartCount"], 0);
    assert_eq!(v["afterAelCount"], 0);
    assert_eq!(v["errGetterOk"], true);
    assert_eq!(v["objHandlerOk"], true);
    assert_eq!(v["numClearsOk"], true);
    assert_eq!(v["postZeroArgErr"], true);

    // Each message is a task.
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    let log = eval_v8(&mut rt, "JSON.stringify(log)");
    assert_eq!(log, r#"["on:first","ael:first","on:second","ael:second"]"#);
    assert_eq!(
        eval_v8(&mut rt, "JSON.stringify(nullLog)"),
        r#"["flushed-by-null"]"#
    );
}

#[tokio::test]
async fn message_channel_macrotask_yield_and_structured_clone_in_page() {
    let mut page = Page::from_html(
        "<html><body><div>hi</div></body></html>",
        None::<StealthProfile>,
    )
    .await
    .expect("page builds");

    let page_native = page
        .evaluate(
            r#"JSON.stringify((() => {
                const fpToStr = Function.prototype.toString;
                const names = [
                    'DOMRectReadOnly', 'DOMRect', 'DOMPointReadOnly', 'DOMPoint',
                    'DOMMatrixReadOnly', 'DOMMatrix', 'DOMQuad',
                    'MessageChannel', 'MessagePort'
                ];
                const allNative = names.every(n =>
                    fpToStr.call(globalThis[n]) === `function ${n}() { [native code] }`
                    && Object.getOwnPropertyDescriptor(globalThis, n).enumerable === false
                );
                let mpIllegal = false;
                try { new MessagePort(); }
                catch (e) { mpIllegal = e instanceof TypeError && e.message.includes('Illegal constructor'); }
                let dataCloneErr = false;
                try { new MessageChannel().port1.postMessage(() => {}); }
                catch (e) { dataCloneErr = e && e.name === 'DataCloneError'; }
                const bcr = document.body.getBoundingClientRect();
                const ch = new MessageChannel();
                return {
                    allNative,
                    webkitAlias: WebKitCSSMatrix === DOMMatrix,
                    chains: Object.getPrototypeOf(DOMRect) === DOMRectReadOnly
                        && Object.getPrototypeOf(DOMPoint) === DOMPointReadOnly
                        && Object.getPrototypeOf(DOMMatrix) === DOMMatrixReadOnly
                        && Object.getPrototypeOf(MessagePort) === EventTarget,
                    mpIllegal,
                    dataCloneErr,
                    bcrNative: (bcr instanceof DOMRect) && (bcr instanceof DOMRectReadOnly),
                    chNoOwn: Object.getOwnPropertyNames(ch).length === 0
                        && Object.getOwnPropertyNames(ch.port1).length === 0,
                    cssMatrix: new DOMMatrix('translate(4px, 6px) scale(2)').toString(),
                };
            })())"#,
        )
        .expect("check page native geometry & messaging");
    let pn: serde_json::Value = serde_json::from_str(&page_native).unwrap();
    assert_eq!(pn["allNative"], true, "page_native={page_native}");
    assert_eq!(pn["webkitAlias"], true);
    assert_eq!(pn["chains"], true);
    assert_eq!(pn["mpIllegal"], true);
    assert_eq!(pn["dataCloneErr"], true);
    assert_eq!(pn["bcrNative"], true);
    assert_eq!(pn["chNoOwn"], true);
    assert_eq!(pn["cssMatrix"], "matrix(2, 0, 0, 2, 4, 6)");

    page.evaluate(
        r#"(() => {
            globalThis.__mc = { events: [], syncFired: false };
            const ch = new MessageChannel();
            globalThis.__mc.ch = ch;
            const payload = { nested: { count: 1 } };

            ch.port2.onmessage = (e) => {
                globalThis.__mc.events.push(e.data.nested.count);
                if (globalThis.__mc.events.length === 1) {
                    // Closing inside first handler must cancel subsequent queued delivery.
                    ch.port2.close();
                }
            };
            ch.port1.postMessage(payload);
            // Mutate original object immediately: structuredClone must isolate delivered copy.
            payload.nested.count = 999;
            ch.port1.postMessage({ nested: { count: 2 } });
            // Must NOT fire synchronously (React 18 concurrent scheduler macrotask invariant).
            globalThis.__mc.syncFired = globalThis.__mc.events.length > 0;
        })()"#,
    )
    .expect("setup channel");

    for _ in 0..10 {
        let _ = page
            .event_loop()
            .run_until_idle(Duration::from_millis(10))
            .await;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let out = page
        .evaluate("JSON.stringify({ syncFired: globalThis.__mc.syncFired, events: globalThis.__mc.events })")
        .expect("read result");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v["syncFired"], false,
        "postMessage must yield via macrotask"
    );
    assert_eq!(
        v["events"],
        serde_json::json!([1]),
        "first message must receive cloned value 1 and close() must drop second message"
    );
}

#[tokio::test]
async fn native_surface_worker_exposure_child_realm_and_cyclic_gc() {
    // 1. Worker exposure: all 9 Geometry + Messaging interfaces present, WebKitCSSMatrix absent!
    let mut worker_rt = new_wave2_runtime(true);
    let worker_ok = eval_v8(
        &mut worker_rt,
        r#"(() => {
            const exposed = [
                'DOMRectReadOnly', 'DOMRect', 'DOMPointReadOnly', 'DOMPoint',
                'DOMMatrixReadOnly', 'DOMMatrix', 'DOMQuad',
                'MessageChannel', 'MessagePort'
            ];
            return exposed.every(n => typeof globalThis[n] === 'function')
                && typeof globalThis.WebKitCSSMatrix === 'undefined';
        })()"#,
    );
    assert_eq!(
        worker_ok, "true",
        "Worker must expose all 9 Geometry/Messaging interfaces without WebKitCSSMatrix"
    );

    // 2. Window native surface, brand checks, subclassing, child realm, and cyclic GC.
    let mut rt = new_wave2_runtime(false);
    let surface_ok = eval_v8(
        &mut rt,
        r#"(() => {
            const fpToStr = Function.prototype.toString;
            const names = [
                'DOMRectReadOnly', 'DOMRect', 'DOMPointReadOnly', 'DOMPoint',
                'DOMMatrixReadOnly', 'DOMMatrix', 'DOMQuad',
                'MessageChannel', 'MessagePort'
            ];
            const allNative = names.every(n =>
                fpToStr.call(globalThis[n]) === `function ${n}() { [native code] }`
                && Object.getOwnPropertyDescriptor(globalThis, n).enumerable === false
                && Object.getOwnPropertyDescriptor(globalThis[n].prototype, Symbol.toStringTag).value === n
            );
            const illegal = (fn) => { try { fn(); return false; } catch (e) { return e instanceof TypeError; } };
            const brandOk = illegal(() => Object.getOwnPropertyDescriptor(DOMRectReadOnly.prototype, 'x').get.call({}))
                && illegal(() => Object.getOwnPropertyDescriptor(DOMPointReadOnly.prototype, 'x').get.call({}))
                && illegal(() => Object.getOwnPropertyDescriptor(DOMMatrixReadOnly.prototype, 'a').get.call({}))
                && illegal(() => DOMQuad.prototype.getBounds.call({}))
                && illegal(() => Object.getOwnPropertyDescriptor(MessageChannel.prototype, 'port1').get.call({}))
                && illegal(() => MessagePort.prototype.start.call({}));

            let extMsg = '';
            try { eval('class __K extends DOMMatrix.prototype.translateSelf {}'); }
            catch (e) { extMsg = String(e.message); }
            const noLeak = !extMsg.includes('=>') && !extMsg.includes('{ return');

            return allNative && brandOk && noLeak && WebKitCSSMatrix === DOMMatrix;
        })()"#,
    );
    assert_eq!(surface_ok, "true");

    // 3. Cyclic GC reclamation: 60 cyclic MessageChannels + 60 DOMQuads + 60 DOMMatrices.
    let before_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        let code = v8::String::new(
            scope,
            r#"(() => {
                for (let i = 0; i < 60; i++) {
                    const ch = new MessageChannel();
                    ch.port1.onmessage = () => ch.port2;
                    ch.port2.onmessage = () => ch.port1;
                    ch.port1.addEventListener('message', () => ch);
                    const q = new DOMQuad({ x: i }, { x: i + 1 }, { x: i + 2 }, { x: i + 3 });
                    q.p1._back = q;
                    new DOMMatrix().translateSelf(i, i);
                }
            })()"#,
        )
        .unwrap();
        let script = v8::Script::compile(scope, code, None).unwrap();
        script.run(scope).unwrap();
        WebIdlStore::live_count(scope)
    };
    assert!(
        before_gc >= 300,
        "expected >=300 wrapped Geometry/Messaging objects before GC, got {before_gc}"
    );

    for _ in 0..5 {
        rt.v8_isolate().low_memory_notification();
    }
    let after_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc < 20,
        "cyclic MessageChannel/MessagePort/DOMQuad/DOMMatrix graphs must be GC-reclaimed (before={before_gc}, after={after_gc})"
    );

    // 4. Child realm distinctness via create_child_realm.
    let child_ok = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = [
            "DOMRectReadOnly",
            "DOMRect",
            "DOMPointReadOnly",
            "DOMPoint",
            "DOMMatrixReadOnly",
            "DOMMatrix",
            "WebKitCSSMatrix",
            "DOMQuad",
            "MessageChannel",
            "MessagePort",
        ]
        .iter()
        .all(|name| {
            let k = v8::String::new(scope, name).unwrap();
            let p = parent_global.get(scope, k.into()).unwrap();
            let c = child_global.get(scope, k.into()).unwrap();
            p != c && c.is_function()
        });

        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cs,
            "WebKitCSSMatrix === DOMMatrix && new DOMMatrix('translate(3px, 4px)').e === 3 && (new MessageChannel().port1 instanceof EventTarget)",
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        distinct && script.run(cs).unwrap().boolean_value(cs)
    };
    assert!(
        child_ok,
        "child realm must receive realm-distinct Geometry & Messaging constructors"
    );
}
