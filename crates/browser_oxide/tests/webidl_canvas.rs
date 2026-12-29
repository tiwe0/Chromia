//! Integration tests for Wave 7 native WebIDL Canvas 2D & OffscreenCanvas
//! interfaces (`CanvasRenderingContext2D`, `CanvasGradient`, `CanvasPattern`,
//! `TextMetrics`, `ImageData`, `OffscreenCanvas`,
//! `OffscreenCanvasRenderingContext2D`, `ImageBitmapRenderingContext`) plus
//! `HTMLCanvasElement` native bindings, `structuredClone(ImageData)`,
//! Worker exposure, child iframe realms, and cyclic GC reclamation.

use browser_oxide::js_runtime::extensions::canvas_ext::{canvas_extension, CanvasState};
use browser_oxide::js_runtime::extensions::stealth_ext::{stealth_extension, StealthState};
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::stealth::StealthProfile;
use browser_oxide::Page;
use deno_core::{v8, JsRuntime, RuntimeOptions};

async fn eval_json(script: &str) -> serde_json::Value {
    let html = format!(
        r#"<!doctype html><html><body><div id="out"></div><script>
        (async () => {{
            try {{
                const res = await (async () => {{ {script} }})();
                document.getElementById('out').textContent = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                document.getElementById('out').textContent = JSON.stringify({{
                    ok: false,
                    name: e && e.name,
                    message: e && e.message,
                    stack: e && e.stack,
                }});
            }}
        }})();
        </script></body></html>"#
    );
    let mut page = Page::from_html(&html, None::<StealthProfile>)
        .await
        .expect("Page::from_html failed");
    let raw = page
        .text_of("#out")
        .expect("missing #out result text from script");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("invalid JSON in #out");
    assert_eq!(parsed["ok"], true, "JS threw unexpected error: {parsed:#}");
    parsed["value"].clone()
}

#[tokio::test]
async fn canvas_webidl_surface_brands_and_descriptors() {
    let v = eval_json(
        r#"
        const ifaces = [
            ['CanvasRenderingContext2D', 0, true],
            ['CanvasGradient', 0, true],
            ['CanvasPattern', 0, true],
            ['TextMetrics', 0, true],
            ['ImageData', 2, false],
            ['OffscreenCanvas', 2, false],
            ['OffscreenCanvasRenderingContext2D', 0, true],
            ['ImageBitmapRenderingContext', 0, true],
        ];
        const surface = {};
        for (const [name, len, illegal] of ifaces) {
            const C = globalThis[name];
            const gd = Object.getOwnPropertyDescriptor(globalThis, name);
            let threwIllegal = false;
            if (illegal) {
                try { new C(); } catch (e) { threwIllegal = e instanceof TypeError; }
            }
            surface[name] = {
                fn: typeof C === 'function',
                len: C && C.length === len,
                nonEnum: gd && gd.enumerable === false && gd.configurable === true && gd.writable === true,
                native: C && Function.prototype.toString.call(C).includes('[native code]'),
                tag: C && C.prototype[Symbol.toStringTag] === name,
                illegalOk: !illegal || threwIllegal,
            };
        }

        const c = document.createElement('canvas');
        const ctx = c.getContext('2d');
        const oc = new OffscreenCanvas(32, 24);
        const octx = oc.getContext('2d');
        const ocBmp = new OffscreenCanvas(16, 16);
        const bctx = ocBmp.getContext('bitmaprenderer');

        let cross2dThrew = false;
        try {
            Object.getOwnPropertyDescriptor(CanvasRenderingContext2D.prototype, 'canvas').get.call(octx);
        } catch (e) { cross2dThrew = e instanceof TypeError; }

        let crossOffThrew = false;
        try {
            Object.getOwnPropertyDescriptor(OffscreenCanvasRenderingContext2D.prototype, 'canvas').get.call(ctx);
        } catch (e) { crossOffThrew = e instanceof TypeError; }

        let badHtmlCtx = false;
        try { HTMLCanvasElement.prototype.getContext.call({}, '2d'); } catch (e) {
            badHtmlCtx = e instanceof TypeError && e.message.includes('Illegal invocation');
        }

        return {
            surface,
            ctxIs2d: ctx instanceof CanvasRenderingContext2D && !(ctx instanceof OffscreenCanvasRenderingContext2D),
            octxIsOff: octx instanceof OffscreenCanvasRenderingContext2D && !(octx instanceof CanvasRenderingContext2D),
            ocIsEventTarget: oc instanceof EventTarget && Object.getPrototypeOf(OffscreenCanvas) === EventTarget,
            bctxIsBmp: bctx instanceof ImageBitmapRenderingContext && bctx.canvas === ocBmp,
            cross2dThrew,
            crossOffThrew,
            badHtmlCtx,
            htmlNative: ['width', 'height', 'getContext', 'toDataURL', 'toBlob', 'transferControlToOffscreen'].every((k) => {
                const d = Object.getOwnPropertyDescriptor(HTMLCanvasElement.prototype, k);
                const fn = d && (d.value || d.get);
                return Boolean(d && d.enumerable === true && d.configurable === true
                    && typeof fn === 'function'
                    && Function.prototype.toString.call(fn).includes('[native code]'));
            }),
        };
        "#,
    )
    .await;

    for name in [
        "CanvasRenderingContext2D",
        "CanvasGradient",
        "CanvasPattern",
        "TextMetrics",
        "ImageData",
        "OffscreenCanvas",
        "OffscreenCanvasRenderingContext2D",
        "ImageBitmapRenderingContext",
    ] {
        let entry = &v["surface"][name];
        assert_eq!(entry["fn"], true, "{name}: {entry:#}");
        assert_eq!(entry["len"], true, "{name}: {entry:#}");
        assert_eq!(entry["nonEnum"], true, "{name}: {entry:#}");
        assert_eq!(entry["native"], true, "{name}: {entry:#}");
        assert_eq!(entry["tag"], true, "{name}: {entry:#}");
        assert_eq!(entry["illegalOk"], true, "{name}: {entry:#}");
    }
    assert_eq!(v["ctxIs2d"], true, "{v:#}");
    assert_eq!(v["octxIsOff"], true, "{v:#}");
    assert_eq!(v["ocIsEventTarget"], true, "{v:#}");
    assert_eq!(v["bctxIsBmp"], true, "{v:#}");
    assert_eq!(v["cross2dThrew"], true, "{v:#}");
    assert_eq!(v["crossOffThrew"], true, "{v:#}");
    assert_eq!(v["badHtmlCtx"], true, "{v:#}");
    assert_eq!(v["htmlNative"], true, "{v:#}");
}

#[tokio::test]
async fn canvas_2d_drawing_gradients_patterns_paths_text_and_draw_image() {
    let v = eval_json(
        r#"
        const c = document.createElement('canvas');
        c.width = 80;
        c.height = 60;
        const ctx = c.getContext('2d');

        // Linear, radial, conic gradients + addColorStop validation
        const lg = ctx.createLinearGradient(0, 0, 80, 0);
        lg.addColorStop(0, '#ff0000');
        lg.addColorStop(1, '#0000ff');
        let badStopOffset = null;
        try { lg.addColorStop(1.5, 'red'); } catch (e) { badStopOffset = e.name; }
        let badStopColor = null;
        try { lg.addColorStop(0.5, 'not-a-color-xyz'); } catch (e) { badStopColor = e.name; }

        ctx.fillStyle = lg;
        const gradStyleSame = ctx.fillStyle === lg;
        ctx.fillRect(0, 0, 80, 60);
        const leftPx = ctx.getImageData(2, 30, 1, 1).data;
        const rightPx = ctx.getImageData(77, 30, 1, 1).data;

        // Save/restore preserves CanvasGradient object reference
        ctx.save();
        ctx.fillStyle = '#00ff00';
        const innerStyle = ctx.fillStyle;
        ctx.restore();
        const restoredGradSame = ctx.fillStyle === lg;

        // Conic & radial gradients are native CanvasGradient instances
        const rg = ctx.createRadialGradient(20, 20, 2, 20, 20, 20);
        const cg = ctx.createConicGradient(0, 40, 30);

        // Path2D fill + hit-testing (isPointInPath / isPointInStroke)
        ctx.reset();
        const p = new Path2D();
        p.rect(10, 10, 30, 30);
        ctx.fillStyle = '#00aa44';
        ctx.fill(p);
        const pathPx = ctx.getImageData(20, 20, 1, 1).data;
        const inPath = ctx.isPointInPath(p, 20, 20);
        const outPath = ctx.isPointInPath(p, 2, 2);
        ctx.lineWidth = 4;
        const onStroke = ctx.isPointInStroke(p, 10, 20);
        const offStroke = ctx.isPointInStroke(p, 20, 20);

        // CanvasPattern + setTransform + invalid repetition SyntaxError
        const tile = new OffscreenCanvas(4, 4);
        const tctx = tile.getContext('2d');
        tctx.fillStyle = '#ff00ff';
        tctx.fillRect(0, 0, 4, 4);
        const pat = ctx.createPattern(tile, 'repeat');
        pat.setTransform(new DOMMatrix().scale(2, 2));
        let badRep = null;
        try { ctx.createPattern(tile, 'diagonal'); } catch (e) { badRep = e.name; }
        ctx.fillStyle = pat;
        const patStyleSame = ctx.fillStyle === pat;
        ctx.fillRect(0, 0, 16, 16);
        const patPx = ctx.getImageData(8, 8, 1, 1).data;

        // drawImage from OffscreenCanvas with 5-arg scaling
        const dst = document.createElement('canvas');
        dst.width = 20;
        dst.height = 20;
        const dctx = dst.getContext('2d');
        dctx.drawImage(tile, 2, 2, 10, 10);
        const drawnPx = dctx.getImageData(6, 6, 1, 1).data;

        // Native TextMetrics + OS-installed-font micro-delta vs generic baseline
        ctx.font = '16px sans-serif';
        const tmGeneric = ctx.measureText('Hello World');
        ctx.font = '16px Arial';
        const tmArial = ctx.measureText('Hello World');

        return {
            gradInstances: lg instanceof CanvasGradient && rg instanceof CanvasGradient && cg instanceof CanvasGradient,
            patInstance: pat instanceof CanvasPattern,
            tmInstance: tmGeneric instanceof TextMetrics && tmArial instanceof TextMetrics,
            badStopOffset,
            badStopColor,
            badRep,
            gradStyleSame,
            innerStyle,
            restoredGradSame,
            patStyleSame,
            gradLeftRed: leftPx[0] > leftPx[2],
            gradRightBlue: rightPx[2] > rightPx[0],
            pathFillGreen: pathPx[1] > 150 && pathPx[3] === 255,
            inPath,
            outPath,
            onStroke,
            offStroke,
            patMagenta: patPx[0] > 200 && patPx[2] > 200,
            drawnMagenta: drawnPx[0] > 200 && drawnPx[2] > 200,
            tmFieldsOk: typeof tmArial.width === 'number'
                && typeof tmArial.actualBoundingBoxLeft === 'number'
                && typeof tmArial.actualBoundingBoxRight === 'number'
                && typeof tmArial.actualBoundingBoxAscent === 'number'
                && typeof tmArial.actualBoundingBoxDescent === 'number'
                && typeof tmArial.fontBoundingBoxAscent === 'number'
                && typeof tmArial.fontBoundingBoxDescent === 'number'
                && typeof tmArial.emHeightAscent === 'number'
                && typeof tmArial.emHeightDescent === 'number'
                && typeof tmArial.hangingBaseline === 'number'
                && typeof tmArial.alphabeticBaseline === 'number'
                && typeof tmArial.ideographicBaseline === 'number',
            arialDeltaActive: tmArial.width !== tmGeneric.width && tmArial.width > tmGeneric.width,
        };
        "#,
    )
    .await;

    assert_eq!(v["gradInstances"], true, "{v:#}");
    assert_eq!(v["patInstance"], true, "{v:#}");
    assert_eq!(v["tmInstance"], true, "{v:#}");
    assert_eq!(v["badStopOffset"], "IndexSizeError", "{v:#}");
    assert_eq!(v["badStopColor"], "SyntaxError", "{v:#}");
    assert_eq!(v["badRep"], "SyntaxError", "{v:#}");
    assert_eq!(v["gradStyleSame"], true, "{v:#}");
    assert_eq!(v["innerStyle"], "#00ff00", "{v:#}");
    assert_eq!(v["restoredGradSame"], true, "{v:#}");
    assert_eq!(v["patStyleSame"], true, "{v:#}");
    assert_eq!(v["gradLeftRed"], true, "{v:#}");
    assert_eq!(v["gradRightBlue"], true, "{v:#}");
    assert_eq!(v["pathFillGreen"], true, "{v:#}");
    assert_eq!(v["inPath"], true, "{v:#}");
    assert_eq!(v["outPath"], false, "{v:#}");
    assert_eq!(v["onStroke"], true, "{v:#}");
    assert_eq!(v["offStroke"], false, "{v:#}");
    assert_eq!(v["patMagenta"], true, "{v:#}");
    assert_eq!(v["drawnMagenta"], true, "{v:#}");
    assert_eq!(v["tmFieldsOk"], true, "{v:#}");
    assert_eq!(v["arialDeltaActive"], true, "{v:#}");
}

#[tokio::test]
async fn image_data_structured_clone_and_bitmap_roundtrip() {
    let v = eval_json(
        r#"
        const id1 = new ImageData(4, 3);
        id1.data[0] = 12; id1.data[1] = 34; id1.data[2] = 56; id1.data[3] = 255;

        const cloned = structuredClone(id1);
        cloned.data[0] = 99;

        const raw = new Uint8ClampedArray([10, 20, 30, 255, 40, 50, 60, 255]);
        const id2 = new ImageData(raw, 2, 1, { colorSpace: 'display-p3' });
        const clonedP3 = structuredClone(id2);

        // createImageBitmap works directly on native ImageData
        const bmp = await createImageBitmap(id1);

        // Error cases
        let zeroErr = null;
        try { new ImageData(0, 4); } catch (e) { zeroErr = e.name; }
        let badArrErr = null;
        try { new ImageData(new Uint8Array(16), 2, 2); } catch (e) { badArrErr = e.name; }
        let badHeightErr = null;
        try { new ImageData(new Uint8ClampedArray(16), 2, 3); } catch (e) { badHeightErr = e.name; }

        // transferToImageBitmap + ImageBitmapRenderingContext.transferFromImageBitmap
        const srcOc = new OffscreenCanvas(8, 8);
        const sctx = srcOc.getContext('2d');
        sctx.fillStyle = '#0000ff';
        sctx.fillRect(0, 0, 8, 8);
        const transferredBmp = srcOc.transferToImageBitmap();
        const bmpIsNative = transferredBmp instanceof ImageBitmap
            && transferredBmp.width === 8 && transferredBmp.height === 8;

        const dstOc = new OffscreenCanvas(8, 8);
        const bctx = dstOc.getContext('bitmaprenderer');
        bctx.transferFromImageBitmap(transferredBmp);
        const detachedAfterTransfer = transferredBmp.width === 0 && transferredBmp.height === 0;
        const blobAfterTransfer = await dstOc.convertToBlob();
        const blobBytes = new Uint8Array(await blobAfterTransfer.arrayBuffer());
        const pngMagic = blobBytes[0] === 0x89 && blobBytes[1] === 0x50
            && blobBytes[2] === 0x4e && blobBytes[3] === 0x47;

        // HTMLCanvasElement.toBlob async microtask + transferControlToOffscreen
        const hc = document.createElement('canvas');
        hc.width = 12; hc.height = 12;
        const hctx = hc.getContext('2d');
        hctx.fillStyle = '#ff0000';
        hctx.fillRect(0, 0, 12, 12);
        let syncFlag = true;
        const toBlobRes = await new Promise((resolve) => {
            hc.toBlob(async (b) => {
                const bytes = new Uint8Array(await b.arrayBuffer());
                resolve({
                    wasAsync: !syncFlag,
                    isBlob: b instanceof Blob,
                    type: b.type,
                    png: bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47,
                });
            }, 'image/png');
            syncFlag = false;
        });

        const hc2 = document.createElement('canvas');
        hc2.width = 18; hc2.height = 14;
        const transferredOc = hc2.transferControlToOffscreen();
        let doubleTransferErr = null;
        try { hc2.transferControlToOffscreen(); } catch (e) { doubleTransferErr = e.name; }
        let ctxAfterTransferErr = null;
        try { hc2.getContext('2d'); } catch (e) { ctxAfterTransferErr = e.name; }

        return {
            cloneOk: cloned instanceof ImageData && cloned !== id1
                && cloned.width === 4 && cloned.height === 3
                && id1.data[0] === 12 && cloned.data[0] === 99 && cloned.data[1] === 34
                && cloned.colorSpace === 'srgb',
            wrapsRaw: id2.data === raw && id2.colorSpace === 'display-p3'
                && clonedP3.colorSpace === 'display-p3' && clonedP3.data[4] === 40,
            bitmapFromId: bmp instanceof ImageBitmap && bmp.width === 4 && bmp.height === 3,
            zeroErr,
            badArrErr,
            badHeightErr,
            bmpIsNative,
            detachedAfterTransfer,
            pngMagic,
            toBlobRes,
            transferredOcOk: transferredOc instanceof OffscreenCanvas
                && transferredOc.width === 18 && transferredOc.height === 14,
            doubleTransferErr,
            ctxAfterTransferErr,
        };
        "#,
    )
    .await;

    assert_eq!(v["cloneOk"], true, "{v:#}");
    assert_eq!(v["wrapsRaw"], true, "{v:#}");
    assert_eq!(v["bitmapFromId"], true, "{v:#}");
    assert_eq!(v["zeroErr"], "IndexSizeError", "{v:#}");
    assert_eq!(v["badArrErr"], "TypeError", "{v:#}");
    assert_eq!(v["badHeightErr"], "IndexSizeError", "{v:#}");
    assert_eq!(v["bmpIsNative"], true, "{v:#}");
    assert_eq!(v["detachedAfterTransfer"], true, "{v:#}");
    assert_eq!(v["pngMagic"], true, "{v:#}");
    assert_eq!(v["toBlobRes"]["wasAsync"], true, "{v:#}");
    assert_eq!(v["toBlobRes"]["isBlob"], true, "{v:#}");
    assert_eq!(v["toBlobRes"]["type"], "image/png", "{v:#}");
    assert_eq!(v["toBlobRes"]["png"], true, "{v:#}");
    assert_eq!(v["transferredOcOk"], true, "{v:#}");
    assert_eq!(v["doubleTransferErr"], "InvalidStateError", "{v:#}");
    assert_eq!(v["ctxAfterTransferErr"], "InvalidStateError", "{v:#}");
}

#[tokio::test]
async fn canvas_worker_exposure_and_structured_clone() {
    let v = eval_json(
        r#"
        const workerSrc = `
            self.onmessage = async () => {
                const oc = new OffscreenCanvas(16, 16);
                const ctx = oc.getContext('2d');
                ctx.fillStyle = '#123456';
                ctx.fillRect(0, 0, 16, 16);
                const id = ctx.getImageData(4, 4, 1, 1);
                const cloned = structuredClone(id);
                const blob = await oc.convertToBlob();
                self.postMessage({
                    noWin2d: typeof CanvasRenderingContext2D === 'undefined',
                    hasOff2d: typeof OffscreenCanvasRenderingContext2D === 'function',
                    isOff2d: ctx instanceof OffscreenCanvasRenderingContext2D,
                    hasImageData: typeof ImageData === 'function' && id instanceof ImageData,
                    hasGrad: typeof CanvasGradient === 'function',
                    hasPat: typeof CanvasPattern === 'function',
                    hasTm: typeof TextMetrics === 'function',
                    hasBmpCtx: typeof ImageBitmapRenderingContext === 'function',
                    pxOk: cloned.data[0] === 0x12 && cloned.data[1] === 0x34 && cloned.data[2] === 0x56,
                    blobSize: blob.size > 20,
                });
            };
        `;
        const w = new Worker(URL.createObjectURL(new Blob([workerSrc])));
        const workerRes = await new Promise((resolve) => {
            w.onmessage = (e) => resolve(e.data);
            setTimeout(() => w.postMessage('go'), 50);
        });
        w.terminate();
        return { workerRes };
        "#,
    )
    .await;

    assert_eq!(v["workerRes"]["noWin2d"], true, "{v:#}");
    assert_eq!(v["workerRes"]["hasOff2d"], true, "{v:#}");
    assert_eq!(v["workerRes"]["isOff2d"], true, "{v:#}");
    assert_eq!(v["workerRes"]["hasImageData"], true, "{v:#}");
    assert_eq!(v["workerRes"]["hasGrad"], true, "{v:#}");
    assert_eq!(v["workerRes"]["hasPat"], true, "{v:#}");
    assert_eq!(v["workerRes"]["hasTm"], true, "{v:#}");
    assert_eq!(v["workerRes"]["hasBmpCtx"], true, "{v:#}");
    assert_eq!(v["workerRes"]["pxOk"], true, "{v:#}");
    assert_eq!(v["workerRes"]["blobSize"], true, "{v:#}");
}

#[tokio::test]
async fn canvas_child_realm_reset_and_cyclic_gc_reclamation() {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![canvas_extension::init(), stealth_extension::init()],
        ..Default::default()
    });
    rt.op_state().borrow_mut().put(CanvasState::new());
    rt.op_state().borrow_mut().put(StealthState::new(None));
    {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, false);
        webidl::install_wave4(scope, false);
        webidl::install_wave5(scope, false);
        webidl::install_wave7(scope, false);
    }

    // 1. Child iframe realm gets realm-distinct constructors & brands
    let child_ctx_guard = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let (child_ctx, child_global) = create_child_realm(scope).expect("create_child_realm");
        let main_global = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__child").unwrap();
        let cg = v8::Local::new(scope, &child_global);
        main_global.set(scope, k.into(), cg.into());
        child_ctx
    };
    let child_ok: String = {
        let val = rt
            .execute_script(
                "<child-check>",
                r#"(() => {
                    const cw = globalThis.__child;
                    if (cw.ImageData === globalThis.ImageData) return 'same_id';
                    if (cw.OffscreenCanvas === globalThis.OffscreenCanvas) return 'same_oc';
                    if (cw.CanvasRenderingContext2D === globalThis.CanvasRenderingContext2D) return 'same_2d';
                    if (cw.OffscreenCanvasRenderingContext2D === globalThis.OffscreenCanvasRenderingContext2D) return 'same_off2d';
                    if (cw.CanvasGradient === globalThis.CanvasGradient) return 'same_grad';
                    if (cw.TextMetrics === globalThis.TextMetrics) return 'same_tm';
                    const cid = new cw.ImageData(2, 2);
                    if (!(cid instanceof cw.ImageData) || (cid instanceof globalThis.ImageData)) return 'bad_brand';
                    const coc = new cw.OffscreenCanvas(8, 8);
                    const cctx = coc.getContext('2d');
                    if (!(cctx instanceof cw.OffscreenCanvasRenderingContext2D)) return 'bad_off2d';
                    if (cctx.canvas !== coc) return 'bad_canvas_ref';
                    return 'ok';
                })()"#,
            )
            .expect("child check script");
        deno_core::scope!(scope, &mut rt);
        let local = v8::Local::new(scope, val);
        local.to_rust_string_lossy(scope)
    };
    assert_eq!(child_ok, "ok");
    drop(child_ctx_guard);

    // 2. Warm-reuse reset drops CanvasState allocations cleanly
    {
        deno_core::scope!(scope, &mut rt);
        webidl::canvas::reset_for_reuse(scope);
    }

    // Measure baseline live WebIDL singletons (e.g. `performance`, `crypto`)
    // after child-realm teardown before allocating the 100 cyclic graphs.
    rt.execute_script("<gc-baseline>", "delete globalThis.__child;")
        .expect("delete child global");
    let baseline_live = {
        let iso = rt.v8_isolate();
        iso.low_memory_notification();
        iso.low_memory_notification();
        deno_core::scope!(scope, &mut rt);
        WebIdlStore::live_count(scope)
    };

    // 3. 100 cyclic Canvas/Context/Gradient/Pattern/ImageData/TextMetrics/Bitmap graphs reclaim completely
    rt.execute_script(
        "<gc-cycles>",
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const oc = new OffscreenCanvas(16, 16);
                const ctx = oc.getContext('2d');
                const g = ctx.createLinearGradient(0, 0, 16, 16);
                g.addColorStop(0, '#ff0000');
                g.addColorStop(1, '#0000ff');
                ctx.fillStyle = g;
                ctx.save();
                ctx.fillRect(0, 0, 16, 16);
                const pat = ctx.createPattern(oc, 'repeat');
                ctx.strokeStyle = pat;
                const tm = ctx.measureText('GC');
                const id = ctx.getImageData(0, 0, 4, 4);
                ctx.restore();
                oc._cycle = ctx;
                g._cycle = oc;
                pat._cycle = ctx;
                tm._cycle = oc;
                id._cycle = g;

                const oc2 = new OffscreenCanvas(8, 8);
                const bctx = oc2.getContext('bitmaprenderer');
                oc2._cycle = bctx;
            }
        })()"#,
    )
    .expect("cyclic gc prep");

    let live_after = {
        let iso = rt.v8_isolate();
        iso.low_memory_notification();
        iso.low_memory_notification();
        deno_core::scope!(scope, &mut rt);
        WebIdlStore::live_count(scope)
    };
    assert_eq!(
        live_after, baseline_live,
        "all 100 cyclic Canvas2D/Offscreen/Gradient/Pattern/ImageData graphs must reclaim (baseline={baseline_live}, live={live_after})"
    );
}

#[tokio::test]
async fn canvas_round1_review_regressions() {
    let v = eval_json(
        r#"
        // 1. putImageData i32::MIN dirtyWidth/dirtyHeight (no overflow panic) + negative-offset clipping
        const c = document.createElement('canvas');
        c.width = 4; c.height = 4;
        const ctx = c.getContext('2d');
        const img = new ImageData(4, 4);
        // Left half red (x=0..1), right half blue (x=2..3)
        for (let y = 0; y < 4; y++) {
            for (let x = 0; x < 4; x++) {
                const i = (y * 4 + x) * 4;
                img.data[i] = x < 2 ? 255 : 0;
                img.data[i + 2] = x >= 2 ? 255 : 0;
                img.data[i + 3] = 255;
            }
        }
        ctx.putImageData(img, 0, 0, 0, 0, -2147483648, 1);
        ctx.putImageData(img, 0, 0, 0, 0, 1, -2147483648);
        const minDirtyNoop = ctx.getImageData(0, 0, 1, 1).data[3] === 0;

        ctx.putImageData(img, -2, -2);
        const putNegTopLeft = Array.from(ctx.getImageData(0, 0, 1, 1).data);
        const putNegBeyond = Array.from(ctx.getImageData(2, 0, 1, 1).data);

        // drawImage with negative dx crops left prefix instead of shifting red to (0,0)
        const src = new OffscreenCanvas(4, 4);
        const sctx = src.getContext('2d');
        sctx.fillStyle = '#ff0000'; sctx.fillRect(0, 0, 2, 4);
        sctx.fillStyle = '#0000ff'; sctx.fillRect(2, 0, 2, 4);
        ctx.clearRect(0, 0, 4, 4);
        ctx.drawImage(src, -2, 0);
        const drawNegTopLeft = Array.from(ctx.getImageData(0, 0, 1, 1).data);
        const drawNegBeyond = Array.from(ctx.getImageData(2, 0, 1, 1).data);

        // 2. Throwing option getters in getContext('2d', opts) propagate cleanly without latching context
        const cOpt = document.createElement('canvas');
        let htmlOptErr = null;
        try {
            cOpt.getContext('2d', { get alpha() { throw new Error('boom-html'); } });
        } catch (e) { htmlOptErr = e.message; }
        const ocOpt = new OffscreenCanvas(8, 8);
        let offOptErr = null;
        try {
            ocOpt.getContext('2d', { get willReadFrequently() { throw new Error('boom-off'); } });
        } catch (e) { offOptErr = e.message; }
        const stillCanGetAfterErr = cOpt.getContext('2d') instanceof CanvasRenderingContext2D
            && ocOpt.getContext('2d') instanceof OffscreenCanvasRenderingContext2D;

        // 3. drawImage / createPattern reject arbitrary DOM Elements like <div> with TypeError
        const div = document.createElement('div');
        let drawDivErr = null;
        try { ctx.drawImage(div, 0, 0); } catch (e) { drawDivErr = e.name; }
        let patDivErr = null;
        try { ctx.createPattern(div, 'repeat'); } catch (e) { patDivErr = e.name; }

        // 4. Setting width/height after transferControlToOffscreen throws InvalidStateError & leaves dims intact
        const ct = document.createElement('canvas');
        ct.width = 24; ct.height = 18;
        ct.transferControlToOffscreen();
        let setWAfterTransfer = null;
        try { ct.width = 99; } catch (e) { setWAfterTransfer = e.name; }
        let setHAfterTransfer = null;
        try { ct.height = 99; } catch (e) { setHAfterTransfer = e.name; }

        return {
            minDirtyNoop,
            putNegBlueAtOrigin: putNegTopLeft[0] === 0 && putNegTopLeft[2] === 255 && putNegTopLeft[3] === 255,
            putNegBeyondClear: putNegBeyond[3] === 0,
            drawNegBlueAtOrigin: drawNegTopLeft[0] === 0 && drawNegTopLeft[2] === 255 && drawNegTopLeft[3] === 255,
            drawNegBeyondClear: drawNegBeyond[3] === 0,
            htmlOptErr,
            offOptErr,
            stillCanGetAfterErr,
            drawDivErr,
            patDivErr,
            setWAfterTransfer,
            setHAfterTransfer,
            dimsUnchanged: ct.width === 24 && ct.height === 18,
        };
        "#,
    )
    .await;

    assert_eq!(v["minDirtyNoop"], true, "{v:#}");
    assert_eq!(v["putNegBlueAtOrigin"], true, "{v:#}");
    assert_eq!(v["putNegBeyondClear"], true, "{v:#}");
    assert_eq!(v["drawNegBlueAtOrigin"], true, "{v:#}");
    assert_eq!(v["drawNegBeyondClear"], true, "{v:#}");
    assert_eq!(v["htmlOptErr"], "boom-html", "{v:#}");
    assert_eq!(v["offOptErr"], "boom-off", "{v:#}");
    assert_eq!(v["stillCanGetAfterErr"], true, "{v:#}");
    assert_eq!(v["drawDivErr"], "TypeError", "{v:#}");
    assert_eq!(v["patDivErr"], "TypeError", "{v:#}");
    assert_eq!(v["setWAfterTransfer"], "InvalidStateError", "{v:#}");
    assert_eq!(v["setHAfterTransfer"], "InvalidStateError", "{v:#}");
    assert_eq!(v["dimsUnchanged"], true, "{v:#}");
}
