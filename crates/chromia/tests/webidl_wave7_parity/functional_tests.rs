//! Deep functional Wave 7 tests:
//! - Full WebGPU lifecycle (`GPU`, `GPUAdapter`, `GPUSupportedLimits`,
//!   `GPUSupportedFeatures`, `WGSLLanguageFeatures`, `GPUDevice`, `GPUBuffer`,
//!   `GPUTexture`, `GPUShaderModule`, `GPUCommandEncoder`, `GPUCanvasContext`,
//!   constructable errors/events, `device.destroy()` -> `device.lost`, MobileIOS gating)
//! - Canvas2D / OffscreenCanvas / `structuredClone(new ImageData(...))` /
//!   WebGL 1 & 2 / Fonts / Media / WebRTC end-to-end smoke
//! - Real V8 startup snapshot restore, warm reuse, and 100-graph cyclic GC

use super::{eval_async_json, new_secure_runtime};
use chromia::Page;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::snapshot::get_snapshot;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::presets::{chrome_160_windows, iphone_15_pro_safari_18};
use deno_core::v8;
use serde_json::Value;

#[tokio::test]
async fn wave7_webgpu_end_to_end_and_ios_gating() {
    let res = eval_async_json(
        r#"
        const gpu = navigator.gpu;
        const fmt = gpu.getPreferredCanvasFormat();
        const wgslList = Array.from(gpu.wgslLanguageFeatures);
        const wgslIterEq = WGSLLanguageFeatures.prototype[Symbol.iterator] === WGSLLanguageFeatures.prototype.values;
        const featIterEq = GPUSupportedFeatures.prototype[Symbol.iterator] === GPUSupportedFeatures.prototype.values;

        const adapter = await gpu.requestAdapter({ powerPreference: 'high-performance' });
        const limitsOwnKeys = Object.keys(adapter.limits).length;
        const maxTex2D = adapter.limits.maxTextureDimension2D;
        const maxStorageFrag = adapter.limits.maxStorageBuffersInFragmentStage;
        const featHas = adapter.features.has('shader-f16');
        const featSize = adapter.features.size;
        let forEachCount = 0;
        adapter.features.forEach(() => { forEachCount++; });

        const device = await adapter.requestDevice({ label: 'dev-main' });
        const buf = device.createBuffer({
            label: 'vbo',
            size: 64,
            usage: GPUBufferUsage.MAP_WRITE | GPUBufferUsage.COPY_SRC,
            mappedAtCreation: true,
        });
        const mappedAb = buf.getMappedRange();
        const subAb = buf.getMappedRange(0, 16);
        new Uint8Array(mappedAb)[0] = 42;
        const mappedStateBefore = buf.mapState;
        // Double mapAsync while already mapped must reject with OperationError
        let doubleMapErr = '';
        try { await buf.mapAsync(GPUMapMode.READ); } catch (e) { doubleMapErr = e.name; }
        // Throwing mode coercion in mapAsync must reject Promise (not sync throw)
        let badModeRejected = false;
        try { await buf.mapAsync({ valueOf() { throw new RangeError('bad-mode'); } }); }
        catch (e) { badModeRejected = e instanceof RangeError; }
        // Negative / NaN / throwing getMappedRange args must throw RangeError / propagate
        let negRangeThrew = false;
        try { buf.getMappedRange(-1); } catch (e) { negRangeThrew = e instanceof RangeError; }
        let nanRangeThrew = false;
        try { buf.getMappedRange(NaN); } catch (e) { nanRangeThrew = e instanceof RangeError; }
        let throwRangeProp = false;
        try { buf.getMappedRange({ valueOf() { throw new SyntaxError('boom-off'); } }); }
        catch (e) { throwRangeProp = e instanceof SyntaxError; }

        buf.unmap();
        const unmappedState = buf.mapState;
        const detachedAfterUnmap = mappedAb.detached === true && mappedAb.byteLength === 0
            && subAb.detached === true && subAb.byteLength === 0;
        await buf.mapAsync(GPUMapMode.READ);
        const remappedAb = buf.getMappedRange();
        const remappedState = buf.mapState;
        buf.destroy();
        const detachedAfterDestroy = remappedAb.detached === true && remappedAb.byteLength === 0;

        // Throwing getters in read_opt_label and parse_extent_3d must propagate cleanly
        let labelThrowProp = false;
        try { device.createCommandEncoder().beginRenderPass({ get label() { throw new URIError('bad-label'); } }); }
        catch (e) { labelThrowProp = e instanceof URIError; }
        let extentThrowProp = false;
        try { device.createTexture({ size: [{ valueOf() { throw new EvalError('bad-dim'); } }], format: 'rgba8unorm', usage: 1 }); }
        catch (e) { extentThrowProp = e instanceof EvalError; }

        const tex = device.createTexture({
            size: [32, 16, 1],
            format: 'rgba8unorm',
            usage: GPUTextureUsage.TEXTURE_BINDING | GPUTextureUsage.RENDER_ATTACHMENT,
        });
        const view = tex.createView({ label: 'v0' });

        const sm = device.createShaderModule({ code: '@compute @workgroup_size(1) fn main() {}' });
        const compInfo = await sm.getCompilationInfo();
        const compMsgsFrozen = Object.isFrozen(compInfo.messages) && compInfo.messages.length === 0;

        const enc = device.createCommandEncoder({ label: 'enc0' });
        const rp = enc.beginRenderPass({ colorAttachments: [] });
        rp.setViewport(0, 0, 32, 16, 0, 1);
        rp.draw(3);
        rp.end();
        const cp = enc.beginComputePass();
        cp.dispatchWorkgroups(1);
        cp.end();
        const cb = enc.finish({ label: 'cb0' });
        device.queue.submit([cb]);
        await device.queue.onSubmittedWorkDone();

        device.pushErrorScope('validation');
        const scopeErr = await device.popErrorScope();
        let emptyScopeErrName = '';
        try { await device.popErrorScope(); } catch (e) { emptyScopeErrName = e.name; }

        // GPUCanvasContext on HTMLCanvasElement
        const canvas = document.getElementById('c');
        const ctx = canvas.getContext('webgpu');
        const cfgBefore = ctx.getConfiguration();
        ctx.configure({ device, format: fmt });
        const cfgAfter = ctx.getConfiguration();
        const curTex = ctx.getCurrentTexture();
        ctx.unconfigure();
        const cfgAfterUnconfig = ctx.getConfiguration();

        // Constructable WebGPU errors & events
        const ve = new GPUValidationError('bad-shader');
        const oom = new GPUOutOfMemoryError('oom');
        const ie = new GPUInternalError('internal');
        const pe = new GPUPipelineError('pipe-fail', { reason: 'validation' });
        const uee = new GPUUncapturedErrorEvent('uncapturederror', { error: ve });

        // device.destroy() resolves device.lost with GPUDeviceLostInfo
        device.destroy();
        const lostInfo = await device.lost;

        return {
            fmtValid: fmt === 'bgra8unorm' || fmt === 'rgba8unorm',
            wgslOk: wgslList.includes('packed_4x8_integer_dot_product') && wgslIterEq && featIterEq,
            limitsOk: limitsOwnKeys === 0 && maxTex2D === 16384 && maxStorageFrag === 8,
            featOk: featHas && featSize > 0 && forEachCount === featSize,
            bufOk: buf instanceof GPUBuffer && buf.label === 'vbo' && mappedStateBefore === 'mapped'
                && unmappedState === 'unmapped' && remappedState === 'mapped'
                && detachedAfterUnmap && detachedAfterDestroy
                && doubleMapErr === 'OperationError' && badModeRejected
                && negRangeThrew && nanRangeThrew && throwRangeProp
                && labelThrowProp && extentThrowProp,
            texOk: tex instanceof GPUTexture && tex.width === 32 && tex.height === 16
                && view instanceof GPUTextureView && view.label === 'v0',
            compMsgsFrozen,
            encOk: enc instanceof GPUCommandEncoder && cb instanceof GPUCommandBuffer && cb.label === 'cb0',
            scopeOk: scopeErr === null && emptyScopeErrName === 'OperationError',
            ctxOk: ctx instanceof GPUCanvasContext && ctx.canvas === canvas
                && cfgBefore === null && cfgAfter && cfgAfter.device === device && cfgAfter.format === fmt
                && curTex instanceof GPUTexture && curTex.width === 64 && curTex.height === 48
                && cfgAfterUnconfig === null,
            errOk: ve instanceof GPUError && ve.message === 'bad-shader'
                && oom instanceof GPUError && ie instanceof GPUError
                && pe instanceof DOMException && pe.name === 'GPUPipelineError' && pe.reason === 'validation'
                && uee instanceof Event && uee.error === ve,
            lostOk: lostInfo instanceof GPUDeviceLostInfo && lostInfo.reason === 'destroyed',
        };
        "#,
    )
    .await;
    assert_eq!(res["fmtValid"], true, "res: {res:#}");
    assert_eq!(res["wgslOk"], true, "res: {res:#}");
    assert_eq!(res["limitsOk"], true, "res: {res:#}");
    assert_eq!(res["featOk"], true, "res: {res:#}");
    assert_eq!(res["bufOk"], true, "res: {res:#}");
    assert_eq!(res["texOk"], true, "res: {res:#}");
    assert_eq!(res["compMsgsFrozen"], true, "res: {res:#}");
    assert_eq!(res["encOk"], true, "res: {res:#}");
    assert_eq!(res["scopeOk"], true, "res: {res:#}");
    assert_eq!(res["ctxOk"], true, "res: {res:#}");
    assert_eq!(res["errOk"], true, "res: {res:#}");
    assert_eq!(res["lostOk"], true, "res: {res:#}");

    // MobileIOS profile hides WebGPU (navigator.gpu + all 40 WebGPU globals)
    let mut ios_page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/ios",
        iphone_15_pro_safari_18(),
    )
    .await
    .expect("build ios page");
    let ios_raw = ios_page
        .evaluate(
            "JSON.stringify({ navGpu: typeof navigator.gpu, gpuInNav: 'gpu' in navigator, ctorGpu: typeof GPU, nsBuf: typeof GPUBufferUsage })",
        )
        .expect("eval ios check");
    let ios: Value = serde_json::from_str(&ios_raw).expect("parse ios JSON");
    assert_eq!(ios["navGpu"], "undefined", "ios: {ios:#}");
    assert_eq!(ios["gpuInNav"], false, "ios: {ios:#}");
    assert_eq!(ios["ctorGpu"], "undefined", "ios: {ios:#}");
    assert_eq!(ios["nsBuf"], "undefined", "ios: {ios:#}");
}

#[tokio::test]
async fn wave7_canvas_webgl_fonts_media_rtc_smoke() {
    let res = eval_async_json(
        r#"
        // 1. Canvas2D + ImageData structuredClone + createImageBitmap + OffscreenCanvas
        const c = document.getElementById('c');
        const ctx = c.getContext('2d');
        ctx.fillStyle = '#ff0000';
        ctx.fillRect(0, 0, 16, 16);
        const img = ctx.getImageData(0, 0, 4, 4);
        const clonedImg = structuredClone(img);
        const bmp = await createImageBitmap(img);
        const oc = new OffscreenCanvas(32, 32);
        const octx = oc.getContext('2d');
        octx.fillRect(0, 0, 10, 10);
        const oBlob = await oc.convertToBlob();

        // 2. WebGL 1 & 2
        const cgl1 = document.createElement('canvas');
        const gl1 = cgl1.getContext('webgl');
        const cgl2 = document.createElement('canvas');
        const gl2 = cgl2.getContext('webgl2');

        // 3. Fonts (blank document starts with size === 0 like Chrome; add() increments size)
        const blankFontsSize = document.fonts.size;
        const ff = new FontFace('TestFont', 'local("Arial")');
        await ff.load();
        document.fonts.add(ff);
        const fontCheckOk = document.fonts.check('14px Arial');

        // 4. Media & WebRTC
        const msSupported = MediaSource.isTypeSupported('video/mp4');
        const devices = await navigator.mediaDevices.enumerateDevices();
        const capInfo = await navigator.mediaCapabilities.decodingInfo({
            type: 'file',
            video: { contentType: 'video/mp4', width: 1280, height: 720, bitrate: 1000000, framerate: 30 },
        });
        navigator.mediaSession.metadata = new MediaMetadata({ title: 'Track 1', artist: 'Band' });
        const pc = new RTCPeerConnection();
        const dc = pc.createDataChannel('chat');
        const offer = await pc.createOffer();
        pc.close();

        return {
            canvasOk: ctx instanceof CanvasRenderingContext2D && ctx.canvas === c
                && img instanceof ImageData && clonedImg instanceof ImageData
                && clonedImg.width === 4 && clonedImg.data[0] === img.data[0]
                && bmp instanceof ImageBitmap && bmp.width === 4
                && octx instanceof OffscreenCanvasRenderingContext2D && oBlob instanceof Blob,
            webglOk: gl1 instanceof WebGLRenderingContext && gl2 instanceof WebGL2RenderingContext
                && typeof gl1.getParameter(gl1.VENDOR) === 'string',
            fontsOk: ff instanceof FontFace && ff.status === 'loaded' && fontCheckOk
                && blankFontsSize === 0 && document.fonts.size === 1,
            mediaRtcOk: msSupported && Array.isArray(devices)
                && capInfo && capInfo.supported === true
                && navigator.mediaSession.metadata instanceof MediaMetadata
                && navigator.mediaSession.metadata.title === 'Track 1'
                && dc instanceof RTCDataChannel && dc.label === 'chat'
                && offer && offer.type === 'offer',
        };
        "#,
    )
    .await;
    assert_eq!(res["canvasOk"], true, "res: {res:#}");
    assert_eq!(res["webglOk"], true, "res: {res:#}");
    assert_eq!(res["fontsOk"], true, "res: {res:#}");
    assert_eq!(res["mediaRtcOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave7_snapshot_restore_warm_reuse_and_100_graph_cyclic_gc() {
    // 1. Warm reuse resets cached navigator.gpu and preserves native surface
    let mut page = Page::with_profile(
        "<!doctype html><html><body><canvas id='c' width='32' height='32'></canvas></body></html>",
        "https://example.com/p1",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    page.evaluate("globalThis.__oldGpu = navigator.gpu; navigator.gpu._dirty = 1;")
        .expect("touch gpu");
    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body><canvas id='c' width='32' height='32'></canvas></body></html>",
        "https://example.com/p2",
    );
    let post_raw = page
        .evaluate(
            "JSON.stringify({ gpuOk: navigator.gpu instanceof GPU, clean: navigator.gpu._dirty === undefined, nsSame: GPUBufferUsage.STORAGE === 128 })",
        )
        .expect("read post-reuse");
    let post: Value = serde_json::from_str(&post_raw).expect("parse post-reuse");
    assert_eq!(post["gpuOk"], true, "post: {post:#}");
    assert_eq!(post["clean"], true, "post: {post:#}");
    assert_eq!(post["nsSame"], true, "post: {post:#}");
    drop(page);

    // 2. Real V8 startup snapshot restore preserves Wave 7 native surface
    let snap = get_snapshot();
    let dom = chromia::html_parser::parse_html(
        "<!doctype html><html><body><canvas id='c' width='32' height='32'></canvas></body></html>",
    );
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
                ctx2dOk: document.getElementById('c').getContext('2d') instanceof CanvasRenderingContext2D,
                gpuOk: navigator.gpu instanceof GPU,
                mdOk: navigator.mediaDevices instanceof MediaDevices,
                msOk: navigator.mediaSession instanceof MediaSession,
                mcOk: navigator.mediaCapabilities instanceof MediaCapabilities,
                fontsOk: document.fonts && document.fonts[Symbol.toStringTag] === 'FontFaceSet',
                noHookLeak: !('__bo_get_gpu' in globalThis) && !('__bo_bind_gpu' in globalThis)
                    && !('__bo_gpu_set_secure' in globalThis),
            })"#,
            None,
        )
        .expect("eval snapshot check");
    let snap_res: Value = serde_json::from_str(&snap_raw).expect("parse snap JSON");
    assert_eq!(snap_res["ctx2dOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["gpuOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["mdOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["msOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["mcOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["fontsOk"], true, "snap: {snap_res:#}");
    assert_eq!(snap_res["noHookLeak"], true, "snap: {snap_res:#}");
    drop(snap_rt);

    // 3. 100-graph cyclic GC reclamation across Wave 7 wrappers
    let mut rt = new_secure_runtime("<!doctype html><html><body></body></html>");
    let count_live = |rt: &mut BrowserJsRuntime| {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let baseline = count_live(&mut rt);
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const img = new ImageData(2, 2);
                const oc = new OffscreenCanvas(4, 4);
                const gctx = oc.getContext('webgpu');
                const ff = new FontFace('F' + i, 'local("Arial")');
                const ve = new GPUValidationError('err-' + i);
                const uee = new GPUUncapturedErrorEvent('uncapturederror', { error: ve });
                const pe = new GPUPipelineError('p', { reason: 'validation' });
                const cyc = [img, oc, gctx, ff, ve, uee, pe];
                oc._cyc = cyc;
                gctx._cyc = cyc;
                ve._cyc = cyc;
                uee._cyc = cyc;
                pe._cyc = cyc;
            }
        })()"#,
        None,
    )
    .expect("alloc 100 cyclic Wave 7 graphs");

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
        peak >= baseline + 600,
        "expected substantial live Wave 7 wrappers (baseline={baseline}, peak={peak})"
    );
    assert!(
        after_gc <= baseline + 25,
        "Wave 7 cyclic wrappers leaked after GC (baseline={baseline}, peak={peak}, after={after_gc})"
    );
}
