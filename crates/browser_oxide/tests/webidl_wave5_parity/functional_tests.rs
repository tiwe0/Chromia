//! Deep functional Wave 5 tests:
//! - `structuredClone` (cycles, transfers, `DataCloneError`, Wave 1–5 `[Serializable]` host objects)
//! - `atob`/`btoa` forgiving base64 & `ImageBitmap`/`createImageBitmap`
//! - Native `console`, timers (`setTimeout`/`setInterval` unref/`rAF`/`rIC`), warm-reuse timer cancel
//! - All 29 native UI/DOM Event interfaces & dispatch
//! - V8 startup snapshot restore & 100-graph cyclic GC reclamation

use super::{eval_async_json, eval_json, new_clean_runtime};
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::snapshot::get_snapshot;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::Page;
use deno_core::v8;
use serde_json::Value;
use std::time::Duration;

#[tokio::test]
async fn wave5_structured_clone_cycles_transfer_and_webidl_serializables() {
    let res = eval_async_json(
        r#"
        // 1. Cycles, sparse arrays, built-in collections, TypedArrays, DataView, Error, BigInt
        const cyc = { name: 'root', arr: [1, , 3], bi: 12345678901234567890n };
        cyc.self = cyc;
        const m = new Map([['k', cyc]]);
        const s = new Set([10, 20]);
        const d = new Date(1700000000000);
        const r = /foo[0-9]+/gi;
        const u8 = new Uint8Array([1, 2, 3, 4]);
        const dv = new DataView(u8.buffer, 1, 2);
        const err = new TypeError('boom');
        const c1 = structuredClone({ cyc, m, s, d, r, u8, dv, err });
        const cycleOk = c1.cyc !== cyc && c1.cyc.self === c1.cyc
            && c1.m.get('k') === c1.cyc && c1.s.has(20)
            && c1.d instanceof Date && c1.d.getTime() === 1700000000000
            && c1.r instanceof RegExp && c1.r.source === 'foo[0-9]+' && c1.r.flags === 'gi'
            && c1.u8 instanceof Uint8Array && c1.u8.buffer !== u8.buffer
            && c1.dv instanceof DataView && c1.dv.getUint8(0) === 2 && c1.dv.getUint8(1) === 3
            && c1.err instanceof TypeError && c1.err.message === 'boom'
            && c1.cyc.bi === 12345678901234567890n
            && !(1 in c1.cyc.arr) && c1.cyc.arr.length === 3;

        // 2. Transfer list detachment
        const ab = new ArrayBuffer(8);
        new Uint8Array(ab).set([9, 8, 7, 6, 5, 4, 3, 2]);
        const abCloned = structuredClone(ab, { transfer: [ab] });
        const transferOk = ab.byteLength === 0 && abCloned.byteLength === 8
            && new Uint8Array(abCloned)[0] === 9 && new Uint8Array(abCloned)[7] === 2;

        // 3. DataCloneError on non-clonables (function, Symbol, DOM Element)
        const checkCloneErr = (val) => {
            try { structuredClone(val); return false; }
            catch (e) { return e instanceof DOMException && e.name === 'DataCloneError'; }
        };
        const nonCloneOk = checkCloneErr(() => {})
            && checkCloneErr(Symbol('x'))
            && checkCloneErr(document.createElement('div'));

        // 4. Native Wave 1–5 [Serializable] host objects
        const de = new DOMException('bad', 'SyntaxError');
        const dr = new DOMRect(1, 2, 3, 4);
        const drRo = new DOMRectReadOnly(5, 6, 7, 8);
        const dp = new DOMPoint(1, 2, 3, 4);
        const dpRo = new DOMPointReadOnly(5, 6, 7, 8);
        const dm = new DOMMatrix([2, 0, 0, 3, 10, 20]);
        const dmRo = new DOMMatrixReadOnly([1, 0, 0, 1, 4, 5]);
        const dq = new DOMQuad({ x: 1, y: 2 }, { x: 3, y: 4 }, { x: 5, y: 6 }, { x: 7, y: 8 });
        const blob = new Blob(['hello-blob'], { type: 'text/plain' });
        const file = new File(['hello-file'], 'f.txt', { type: 'text/plain', lastModified: 12345 });
        const key = await crypto.subtle.generateKey(
            { name: 'AES-GCM', length: 256 },
            true,
            ['encrypt', 'decrypt']
        );
        const bmp = await createImageBitmap(new ImageData(4, 3));

        const host = structuredClone({ de, dr, drRo, dp, dpRo, dm, dmRo, dq, blob, file, key, bmp });
        const blobText = await host.blob.text();
        const fileText = await host.file.text();
        const hostOk = host.de instanceof DOMException && host.de.name === 'SyntaxError' && host.de.message === 'bad'
            && host.dr instanceof DOMRect && host.dr.x === 1 && host.dr.height === 4
            && host.drRo instanceof DOMRectReadOnly && !(host.drRo instanceof DOMRect) && host.drRo.width === 7
            && host.dp instanceof DOMPoint && host.dp.z === 3
            && host.dpRo instanceof DOMPointReadOnly && !(host.dpRo instanceof DOMPoint) && host.dpRo.y === 6
            && host.dm instanceof DOMMatrix && host.dm.a === 2 && host.dm.f === 20
            && host.dmRo instanceof DOMMatrixReadOnly && !(host.dmRo instanceof DOMMatrix) && host.dmRo.e === 4
            && host.dq instanceof DOMQuad && host.dq.p1.x === 1 && host.dq.p4.y === 8
            && host.blob instanceof Blob && blobText === 'hello-blob' && host.blob.type === 'text/plain'
            && host.file instanceof File && fileText === 'hello-file' && host.file.name === 'f.txt'
            && host.key instanceof CryptoKey && host.key.type === 'secret' && host.key.algorithm.name === 'AES-GCM'
            && host.bmp instanceof ImageBitmap && host.bmp.width === 4 && host.bmp.height === 3;
        bmp.close();
        host.bmp.close();

        return { cycleOk, transferOk, nonCloneOk, hostOk };
        "#,
    )
    .await;
    assert_eq!(res["cycleOk"], true, "res: {res:#}");
    assert_eq!(res["transferOk"], true, "res: {res:#}");
    assert_eq!(res["nonCloneOk"], true, "res: {res:#}");
    assert_eq!(res["hostOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave5_atob_btoa_and_image_bitmap() {
    let res = eval_async_json(
        r#"
        // Latin-1 full 0..=255 roundtrip + forgiving whitespace/unpadded base64
        let latin1 = '';
        for (let i = 0; i < 256; i++) latin1 += String.fromCharCode(i);
        const roundtripOk = atob(btoa(latin1)) === latin1;
        const forgivingOk = atob('  SGVs\t\n bG8 \r ') === 'Hello'
            && atob('SGVsbG8') === 'Hello'
            && atob('') === ''
            && btoa('') === '';

        const isInvalidChar = (fn) => {
            try { fn(); return false; }
            catch (e) { return e instanceof DOMException && e.name === 'InvalidCharacterError'; }
        };
        const errorsOk = isInvalidChar(() => btoa('\u0100'))
            && isInvalidChar(() => atob('a'))
            && isInvalidChar(() => atob('===='))
            && isInvalidChar(() => atob('ab$d'));

        // createImageBitmap across ImageData, HTMLCanvasElement, OffscreenCanvas, Blob, ImageBitmap + crop
        const b1 = await createImageBitmap(new ImageData(20, 12));
        const cv = document.createElement('canvas');
        cv.width = 30;
        cv.height = 18;
        const b2 = await createImageBitmap(cv);
        const off = new OffscreenCanvas(14, 9);
        const offCtx = off.getContext('2d');
        offCtx.fillStyle = '#ff0000';
        offCtx.fillRect(0, 0, 14, 9);
        const b3 = await createImageBitmap(off);
        const b4 = await createImageBitmap(b1, 2, 2, 8, 6);
        const pngBlob = await off.convertToBlob({ type: 'image/png' });
        const b5 = await createImageBitmap(pngBlob);
        const sizesOk = b1 instanceof ImageBitmap && b1.width === 20 && b1.height === 12
            && b2.width === 30 && b2.height === 18
            && b3.width === 14 && b3.height === 9
            && b4.width === 8 && b4.height === 6
            && b5 instanceof ImageBitmap && b5.width === 14 && b5.height === 9;
        b1.close();
        const closeOk = b1.width === 0 && b1.height === 0;
        b2.close(); b3.close(); b4.close(); b5.close();

        return { roundtripOk, forgivingOk, errorsOk, sizesOk, closeOk };
        "#,
    )
    .await;
    assert_eq!(res["roundtripOk"], true, "res: {res:#}");
    assert_eq!(res["forgivingOk"], true, "res: {res:#}");
    assert_eq!(res["errorsOk"], true, "res: {res:#}");
    assert_eq!(res["sizesOk"], true, "res: {res:#}");
    assert_eq!(res["closeOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave5_console_timers_interval_unref_raf_and_warm_reuse() {
    let mut page = Page::with_profile(
        r#"<!doctype html><html><body><script>
            console.log('w5-log', 42, { ok: true });
            console.info('w5-info');
            console.warn('w5-warn');
            console.error('w5-err');
            console.debug('w5-dbg');
            console.assert(true, 'should-not-log');
            console.assert(false, 'w5-assert-fail');
            console.count('c'); console.count('c'); console.countReset('c');
            console.group('g'); console.groupCollapsed('g2'); console.groupEnd(); console.groupEnd();
            console.time('t'); console.timeLog('t'); console.timeEnd('t');
            console.table([{ a: 1 }]); console.dir({ x: 1 }); console.dirxml(document.body);
            console.trace('tr'); console.clear();

            window.__out = { micro: false, to: false, cleared: true, ivCount: 0, rafTs: -1, ricOk: false };
            queueMicrotask(() => { window.__out.micro = true; });
            setTimeout((a, b) => { window.__out.to = (a + b === 3); }, 10, 1, 2);
            const badId = setTimeout(() => { window.__out.cleared = false; }, 10);
            clearTimeout(badId);
            // Unclosed setInterval must run at least once AND NOT pin run_until_idle forever
            setInterval(() => { window.__out.ivCount++; }, 25);
            const cRaf = requestAnimationFrame(() => { window.__out.cleared = false; });
            cancelAnimationFrame(cRaf);
            requestAnimationFrame((ts) => { window.__out.rafTs = ts; });
            requestIdleCallback((dl) => {
                window.__out.ricOk = (dl instanceof IdleDeadline)
                    && dl.didTimeout === false
                    && typeof dl.timeRemaining() === 'number'
                    && dl.timeRemaining() >= 0;
            });
        </script></body></html>"#,
        "https://example.com/timers",
        chrome_160_windows(),
    )
    .await
    .expect("build page");

    let start = std::time::Instant::now();
    let _ = page.evaluate_async("void 0", Duration::from_secs(4)).await;
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "idle setInterval pinned run_until_idle ({elapsed:?})"
    );

    let raw = page
        .evaluate("JSON.stringify(window.__out)")
        .expect("read __out");
    let out: Value = serde_json::from_str(&raw).expect("parse __out");
    assert_eq!(out["micro"], true, "out: {out:#}");
    assert_eq!(out["to"], true, "out: {out:#}");
    assert_eq!(out["cleared"], true, "out: {out:#}");
    assert!(out["ivCount"].as_u64().unwrap_or(0) >= 1, "out: {out:#}");
    assert!(out["rafTs"].as_f64().unwrap_or(-1.0) >= 0.0, "out: {out:#}");
    assert_eq!(out["ricOk"], true, "out: {out:#}");

    // Warm-reuse timer cancellation: pending timer from page 1 must never fire on page 2
    page.evaluate(
        "window.__leakedTimer = false; setTimeout(() => { window.__leakedTimer = true; }, 40);",
    )
    .expect("schedule pre-reuse timer");
    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body><p>page2</p></body></html>",
        "https://example.com/timers2",
    );
    let _ = page
        .evaluate_async("void 0", Duration::from_millis(120))
        .await;
    let leaked = page
        .evaluate("Boolean(window.__leakedTimer)")
        .expect("read leaked flag");
    assert_eq!(
        leaked, "false",
        "pre-reuse timer leaked across reset_for_reuse"
    );
}

#[tokio::test]
async fn wave5_ui_and_dom_events_functional_and_trusted_dispatch() {
    let res = eval_json(
        r#"
        const div = document.createElement('div');
        document.body.appendChild(div);
        const rel = document.createElement('span');

        const ui = new UIEvent('resize', { detail: 2, view: window, bubbles: true });
        const mouse = new MouseEvent('click', {
            bubbles: true, cancelable: true, clientX: 11, clientY: 22,
            screenX: 111, screenY: 222, button: 1, buttons: 4,
            ctrlKey: true, shiftKey: true, relatedTarget: rel,
        });
        const ptr = new PointerEvent('pointerdown', {
            pointerId: 7, width: 5, height: 6, pressure: 0.5,
            pointerType: 'pen', isPrimary: true, clientX: 33,
        });
        const wh = new WheelEvent('wheel', { deltaX: 1, deltaY: -120, deltaZ: 0, deltaMode: WheelEvent.DOM_DELTA_PIXEL });
        const drag = new DragEvent('drop', { bubbles: true });
        const key = new KeyboardEvent('keydown', {
            key: 'Enter', code: 'Enter', location: KeyboardEvent.DOM_KEY_LOCATION_STANDARD,
            altKey: true, repeat: true, keyCode: 13,
        });
        const inp = new InputEvent('input', { data: 'a', inputType: 'insertText', isComposing: false });
        const foc = new FocusEvent('focus', { relatedTarget: rel });
        const comp = new CompositionEvent('compositionupdate', { data: '漢' });
        const touch = new Touch({ identifier: 1, target: div, clientX: 4, clientY: 5 });
        const te = new TouchEvent('touchstart', { touches: [touch], changedTouches: [touch] });

        const anim = new AnimationEvent('animationend', { animationName: 'fade', elapsedTime: 0.5 });
        const trans = new TransitionEvent('transitionend', { propertyName: 'opacity', elapsedTime: 0.25 });
        const clip = new ClipboardEvent('copy');
        const hash = new HashChangeEvent('hashchange', { oldURL: 'https://a/#1', newURL: 'https://a/#2' });
        const pop = new PopStateEvent('popstate', { state: { p: 1 } });
        const pageT = new PageTransitionEvent('pageshow', { persisted: true });
        const prog = new ProgressEvent('progress', { lengthComputable: true, loaded: 50, total: 100 });
        const close = new CloseEvent('close', { code: 1001, reason: 'bye', wasClean: true });
        const sub = new SubmitEvent('submit', { submitter: div });
        const fd = new FormData();
        fd.append('k', 'v');
        const fde = new FormDataEvent('formdata', { formData: fd });
        const spv = new SecurityPolicyViolationEvent('securitypolicyviolation', {
            blockedURI: 'https://evil.test', violatedDirective: 'script-src', statusCode: 200,
        });
        const tog = new ToggleEvent('toggle', { oldState: 'closed', newState: 'open' });
        let buIllegal = false;
        try { new BeforeUnloadEvent('beforeunload'); } catch (e) { buIllegal = e instanceof TypeError; }
        const buDesc = Object.getOwnPropertyDescriptor(BeforeUnloadEvent.prototype, 'returnValue');
        const dm = new DeviceMotionEvent('devicemotion', { interval: 16 });
        const doEv = new DeviceOrientationEvent('deviceorientation', { alpha: 10, beta: 20, gamma: 30, absolute: true });

        let bubbled = false;
        let wasTrusted = true;
        document.body.addEventListener('click', (e) => { bubbled = (e === mouse); wasTrusted = e.isTrusted; });
        div.dispatchEvent(mouse);

        return {
            uiOk: ui.detail === 2 && ui.view === window,
            mouseOk: mouse.clientX === 11 && mouse.clientY === 22 && mouse.relatedTarget === rel
                && mouse.getModifierState('Control') && mouse.getModifierState('Shift') && !mouse.getModifierState('Alt')
                && bubbled && wasTrusted === false,
            ptrOk: ptr.pointerId === 7 && ptr.pointerType === 'pen' && ptr.pressure === 0.5
                && Array.isArray(ptr.getCoalescedEvents()) && Array.isArray(ptr.getPredictedEvents()),
            wheelOk: wh.deltaY === -120 && WheelEvent.DOM_DELTA_PIXEL === 0
                && WheelEvent.DOM_DELTA_LINE === 1 && WheelEvent.DOM_DELTA_PAGE === 2,
            dragOk: drag instanceof MouseEvent && drag.dataTransfer === null,
            keyOk: key.key === 'Enter' && key.code === 'Enter' && key.repeat === true
                && key.getModifierState('Alt') && KeyboardEvent.DOM_KEY_LOCATION_NUMPAD === 3,
            inpFocCompOk: inp.data === 'a' && inp.inputType === 'insertText'
                && Array.isArray(inp.getTargetRanges()) && foc.relatedTarget === rel && comp.data === '漢',
            touchOk: touch.identifier === 1 && touch.target === div && te.touches instanceof TouchList
                && te.touches.length === 1 && te.touches.item(0) === touch,
            miscOk: anim.animationName === 'fade' && trans.propertyName === 'opacity'
                && clip instanceof Event && hash.newURL === 'https://a/#2'
                && pop.state.p === 1 && pageT.persisted === true
                && prog.lengthComputable === true && prog.loaded === 50 && prog.total === 100
                && close.code === 1001 && close.reason === 'bye' && close.wasClean === true
                && sub.submitter === div && fde.formData === fd
                && spv.blockedURI === 'https://evil.test' && spv.statusCode === 200
                && tog.oldState === 'closed' && tog.newState === 'open'
                && buIllegal && typeof buDesc?.get === 'function' && typeof buDesc?.set === 'function'
                && dm.interval === 16
                && doEv.alpha === 10 && doEv.absolute === true,
        };
        "#,
    )
    .await;
    assert_eq!(res["uiOk"], true, "res: {res:#}");
    assert_eq!(res["mouseOk"], true, "res: {res:#}");
    assert_eq!(res["ptrOk"], true, "res: {res:#}");
    assert_eq!(res["wheelOk"], true, "res: {res:#}");
    assert_eq!(res["dragOk"], true, "res: {res:#}");
    assert_eq!(res["keyOk"], true, "res: {res:#}");
    assert_eq!(res["inpFocCompOk"], true, "res: {res:#}");
    assert_eq!(res["touchOk"], true, "res: {res:#}");
    assert_eq!(res["miscOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave5_snapshot_restore_and_100_graph_cyclic_gc_reclamation() {
    // 1. Real V8 startup snapshot build + restore preserves all Wave 5 native APIs
    let snap = get_snapshot();
    let dom = browser_oxide::html_parser::parse_html("<!doctype html><html><body></body></html>");
    let mut snap_rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            startup_snapshot: Some(snap),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let snap_raw = snap_rt
        .execute_script(
            r#"JSON.stringify({
                uiNative: Function.prototype.toString.call(UIEvent) === 'function UIEvent() { [native code] }',
                mouseNative: Function.prototype.toString.call(MouseEvent) === 'function MouseEvent() { [native code] }',
                bmpNative: Function.prototype.toString.call(ImageBitmap) === 'function ImageBitmap() { [native code] }',
                scNative: Function.prototype.toString.call(structuredClone) === 'function structuredClone() { [native code] }',
                stNative: Function.prototype.toString.call(setTimeout) === 'function setTimeout() { [native code] }',
                atobOk: atob(btoa('snap-w5')) === 'snap-w5',
                cloneOk: structuredClone({ a: 1 }).a === 1,
                consoleOk: Function.prototype.toString.call(console.log) === 'function log() { [native code] }',
                noHookLeak: !('__bo_wire_serialize' in globalThis)
                    && !('__bo_wire_deserialize' in globalThis)
                    && !('__bo_bind_wire_serialize' in globalThis)
                    && !('__bo_bind_wire_deserialize' in globalThis),
            })"#,
            None,
        )
        .expect("eval snapshot check");
    let snap_res: Value = serde_json::from_str(&snap_raw).expect("parse snap JSON");
    assert_eq!(snap_res["uiNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["mouseNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["bmpNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["scNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["stNative"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["atobOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["cloneOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["consoleOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["noHookLeak"], true, "snap: {snap_res:#}");
    drop(snap_rt);

    // 2. 100-graph cyclic GC reclamation across Wave 5 events + timers + DOM back-refs
    let mut rt = new_clean_runtime("<!doctype html><html><body></body></html>");
    let count_live = |rt: &mut BrowserJsRuntime| {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let baseline = count_live(&mut rt);
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const target = document.createElement('div');
                const me = new MouseEvent('click', { relatedTarget: target });
                const pe = new PointerEvent('pointermove', { relatedTarget: target });
                const fe = new FocusEvent('focus', { relatedTarget: target });
                const ke = new KeyboardEvent('keydown', { key: 'x' });
                const se = new SubmitEvent('submit', { submitter: target });
                const t = new Touch({ identifier: i, target });
                const te = new TouchEvent('touchstart', { touches: [t] });
                const ce = new CloseEvent('close', { code: 1000 });
                const pr = new ProgressEvent('progress', { loaded: i, total: 100 });
                const tg = new ToggleEvent('toggle', { oldState: 'closed', newState: 'open' });
                const cyc = [target, me, pe, fe, ke, se, t, te, ce, pr, tg];
                target._cyc = cyc;
                me._cyc = cyc;
                fe._cyc = cyc;
                te._cyc = cyc;
                const tid = setTimeout(() => cyc.length, 60000);
                clearTimeout(tid);
            }
        })()"#,
        None,
    )
    .expect("alloc 100 cyclic Wave 5 graphs");

    let peak = count_live(&mut rt);
    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        scope.perform_microtask_checkpoint();
    }
    for _ in 0..6 {
        rt.collect_garbage();
    }
    let after_gc = count_live(&mut rt);
    assert!(
        peak >= baseline + 900,
        "expected substantial live Wave 5 wrappers (baseline={baseline}, peak={peak})"
    );
    assert!(
        after_gc <= baseline + 20,
        "Wave 5 cyclic wrappers leaked after GC (baseline={baseline}, peak={peak}, after={after_gc})"
    );
}
