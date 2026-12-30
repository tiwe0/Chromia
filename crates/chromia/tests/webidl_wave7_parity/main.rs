//! Native WebIDL Wave 7 parity: all 98 Graphics & Media interfaces
//! (`InterfaceId 174..=271`: 97 global constructors + `[NoInterfaceObject]`
//! `FontFaceSet`), 2 legacy aliases (`webkitMediaStream`,
//! `webkitRTCPeerConnection`), 5 frozen WebGPU namespaces, `navigator.{gpu,
//! mediaDevices, mediaSession, mediaCapabilities}`, `document.fonts` /
//! `self.fonts`, `[SecureContext]` gating, Window vs DedicatedWorker exposure,
//! child-realm distinctness, functional tests, snapshot restore, cyclic GC,
//! and Chrome 148 differential parity.

mod chrome_diff;
mod functional_tests;

use chromia::Page;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::webidl;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE7_WORKER_INTERFACES_JS: &str = r#"[
    'CanvasGradient', 'CanvasPattern', 'TextMetrics', 'ImageData',
    'OffscreenCanvas', 'OffscreenCanvasRenderingContext2D', 'ImageBitmapRenderingContext',
    'WebGLObject', 'WebGLRenderingContext', 'WebGL2RenderingContext',
    'WebGLActiveInfo', 'WebGLShaderPrecisionFormat', 'WebGLUniformLocation', 'WebGLContextEvent',
    'WebGLBuffer', 'WebGLFramebuffer', 'WebGLProgram', 'WebGLQuery', 'WebGLRenderbuffer',
    'WebGLSampler', 'WebGLShader', 'WebGLSync', 'WebGLTexture',
    'WebGLTransformFeedback', 'WebGLVertexArrayObject',
    'FontFace',
    'MediaSource', 'MediaSourceHandle', 'SourceBuffer', 'SourceBufferList', 'MediaCapabilities',
    'RTCDataChannel',
    'GPU', 'GPUAdapter', 'GPUAdapterInfo', 'GPUDevice', 'GPUQueue',
    'GPUSupportedLimits', 'GPUSupportedFeatures', 'WGSLLanguageFeatures',
    'GPUCanvasContext', 'GPUDeviceLostInfo', 'GPUError',
    'GPUValidationError', 'GPUOutOfMemoryError', 'GPUInternalError',
    'GPUUncapturedErrorEvent', 'GPUPipelineError',
    'GPUCompilationInfo', 'GPUCompilationMessage',
    'GPUBuffer', 'GPUTexture', 'GPUTextureView', 'GPUSampler',
    'GPUBindGroupLayout', 'GPUPipelineLayout', 'GPUBindGroup',
    'GPUShaderModule', 'GPUComputePipeline', 'GPURenderPipeline',
    'GPUCommandBuffer', 'GPUCommandEncoder', 'GPURenderPassEncoder',
    'GPUComputePassEncoder', 'GPURenderBundle', 'GPURenderBundleEncoder',
    'GPUQuerySet'
]"#;

pub(crate) const WAVE7_WINDOW_ONLY_INTERFACES_JS: &str = r#"[
    'CanvasRenderingContext2D',
    'FontFaceSetLoadEvent',
    'MediaStream', 'MediaStreamTrack', 'MediaStreamEvent', 'MediaRecorder', 'BlobEvent',
    'MediaSession', 'MediaMetadata', 'MediaDevices', 'MediaDeviceInfo', 'InputDeviceInfo',
    'TimeRanges', 'MediaError',
    'RTCPeerConnection', 'RTCSessionDescription', 'RTCIceCandidate',
    'RTCPeerConnectionIceEvent', 'RTCDataChannelEvent', 'RTCTrackEvent',
    'RTCRtpSender', 'RTCRtpReceiver', 'RTCRtpTransceiver', 'RTCStatsReport',
    'RTCError', 'RTCErrorEvent', 'RTCSctpTransport', 'RTCDtlsTransport',
    'RTCIceTransport', 'RTCCertificate'
]"#;

pub(crate) const WAVE7_WEBGPU_NAMESPACES_JS: &str = r#"[
    'GPUBufferUsage', 'GPUMapMode', 'GPUTextureUsage', 'GPUShaderStage', 'GPUColorWrite'
]"#;

pub(crate) async fn eval_json_at_url(url: &str, script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><canvas id='c' width='64' height='48'></canvas></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_json(script_body: &str) -> Value {
    eval_json_at_url("https://example.com/app", script_body).await
}

pub(crate) async fn eval_async_json_at_url(url: &str, async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><canvas id='c' width='64' height='48'></canvas></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let script = format!(
        r#"(async () => {{
            try {{
                const res = await (async () => {{ {async_body} }})();
                globalThis.__probeOut = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__probeOut = JSON.stringify({{
                    ok: false,
                    err: String(e && e.stack ? e.stack : e),
                }});
            }}
        }})()"#
    );
    page.evaluate(&script).expect("kick async probe");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if page
            .evaluate("typeof globalThis.__probeOut === 'string'")
            .unwrap_or_default()
            == "true"
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let raw = page
        .evaluate("globalThis.__probeOut || 'null'")
        .expect("read probe result");
    let envelope: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"));
    assert_eq!(
        envelope["ok"],
        Value::Bool(true),
        "async probe threw: {envelope}"
    );
    envelope["value"].clone()
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    eval_async_json_at_url("https://example.com/app", async_body).await
}

pub(crate) fn new_secure_runtime(html: &str) -> BrowserJsRuntime {
    let dom = chromia::html_parser::parse_html(html);
    BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            is_secure_context: true,
            ..Default::default()
        },
    )
}

#[tokio::test]
async fn wave7_all_97_globals_2_aliases_5_namespaces_and_fontfaceset_are_native_code() {
    let script = format!(
        r#"
        const workerIfaces = {WAVE7_WORKER_INTERFACES_JS};
        const windowOnly = {WAVE7_WINDOW_ONLY_INTERFACES_JS};
        const all97 = [...workerIfaces, ...windowOnly];
        const problems = [];
        for (const n of all97) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ problems.push(n + ':not-function'); continue; }}
            const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable) {{
                problems.push(n + ':bad-global-desc');
            }}
            const ctorStr = Function.prototype.toString.call(C);
            if (ctorStr !== `function ${{n}}() {{ [native code] }}`) {{
                problems.push(n + ':ctor-toString:' + ctorStr);
            }}
            const p = C.prototype;
            if (!p) {{ problems.push(n + ':missing-prototype'); continue; }}
            const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
            if (!tagDesc || tagDesc.value !== n || tagDesc.writable !== false
                || tagDesc.enumerable !== false || tagDesc.configurable !== true) {{
                problems.push(n + ':bad-toStringTag');
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    const ms = Function.prototype.toString.call(d.value);
                    if (ms !== `function ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:method-toString:${{ms}}`);
                    }}
                }}
                if (typeof d.get === 'function') {{
                    const gs = Function.prototype.toString.call(d.get);
                    if (gs !== `function get ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:get-toString:${{gs}}`);
                    }}
                }}
                if (typeof d.set === 'function') {{
                    const ss = Function.prototype.toString.call(d.set);
                    if (ss !== `function set ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:set-toString:${{ss}}`);
                    }}
                }}
            }}
        }}
        // FontFaceSet is [NoInterfaceObject]
        if ('FontFaceSet' in globalThis) problems.push('FontFaceSet:leaked-global');
        if (!document.fonts || document.fonts[Symbol.toStringTag] !== 'FontFaceSet'
            || !(document.fonts instanceof EventTarget)) {{
            problems.push('document.fonts:bad-shape');
        }}
        // Legacy aliases
        if (globalThis.webkitMediaStream !== globalThis.MediaStream) problems.push('alias:webkitMediaStream');
        if (globalThis.webkitRTCPeerConnection !== globalThis.RTCPeerConnection) problems.push('alias:webkitRTCPeerConnection');
        // 5 WebGPU namespaces
        for (const ns of {WAVE7_WEBGPU_NAMESPACES_JS}) {{
            const o = globalThis[ns];
            const d = Object.getOwnPropertyDescriptor(globalThis, ns);
            if (!o || typeof o !== 'object' || o[Symbol.toStringTag] !== ns
                || !d || d.enumerable !== false || !d.writable || !d.configurable) {{
                problems.push('ns:' + ns);
            }}
        }}
        if (GPUBufferUsage.MAP_READ !== 1 || GPUBufferUsage.QUERY_RESOLVE !== 512
            || GPUMapMode.READ !== 1 || GPUMapMode.WRITE !== 2
            || GPUTextureUsage.TRANSIENT_ATTACHMENT !== 32
            || GPUShaderStage.COMPUTE !== 4 || GPUColorWrite.ALL !== 15) {{
            problems.push('ns:bad-values');
        }}
        // Navigator singletons & zero hook leaks
        if (!(navigator.gpu instanceof GPU) || navigator.gpu !== navigator.gpu) problems.push('navigator.gpu');
        if (!(navigator.mediaDevices instanceof MediaDevices)) problems.push('navigator.mediaDevices');
        if (!(navigator.mediaSession instanceof MediaSession)) problems.push('navigator.mediaSession');
        if (!(navigator.mediaCapabilities instanceof MediaCapabilities)) problems.push('navigator.mediaCapabilities');
        for (const h of [
            '__bo_get_gpu', '__bo_bind_gpu', '__bo_gpu_set_secure',
            '__bo_get_media_devices', '__bo_bind_media_devices',
            '__bo_get_media_session', '__bo_bind_media_session',
            '__bo_get_media_capabilities', '__bo_bind_media_capabilities',
            '__bo_media_set_secure',
        ]) {{
            if (h in globalThis) problems.push('leaked-hook:' + h);
        }}
        return {{ count: all97.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 97);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");
}

#[tokio::test]
async fn wave7_prototype_chains_illegal_ctors_and_brand_checks() {
    let res = eval_async_json(
        r#"
        const expectedParents = {
            CanvasRenderingContext2D: Object,
            OffscreenCanvasRenderingContext2D: Object,
            OffscreenCanvas: EventTarget,
            ImageData: Object,
            WebGLObject: Object,
            WebGLRenderingContext: Object,
            WebGL2RenderingContext: Object,
            WebGLContextEvent: Event,
            WebGLBuffer: WebGLObject,
            WebGLFramebuffer: WebGLObject,
            WebGLProgram: WebGLObject,
            WebGLQuery: WebGLObject,
            WebGLRenderbuffer: WebGLObject,
            WebGLSampler: WebGLObject,
            WebGLShader: WebGLObject,
            WebGLSync: WebGLObject,
            WebGLTexture: WebGLObject,
            WebGLTransformFeedback: WebGLObject,
            WebGLVertexArrayObject: WebGLObject,
            FontFace: Object,
            FontFaceSetLoadEvent: Event,
            MediaSource: EventTarget,
            SourceBuffer: EventTarget,
            SourceBufferList: EventTarget,
            MediaStream: EventTarget,
            MediaStreamTrack: EventTarget,
            MediaStreamEvent: Event,
            MediaRecorder: EventTarget,
            BlobEvent: Event,
            MediaDevices: EventTarget,
            InputDeviceInfo: MediaDeviceInfo,
            RTCDataChannel: EventTarget,
            RTCPeerConnection: EventTarget,
            RTCPeerConnectionIceEvent: Event,
            RTCDataChannelEvent: Event,
            RTCTrackEvent: Event,
            RTCError: DOMException,
            RTCErrorEvent: Event,
            RTCSctpTransport: EventTarget,
            RTCDtlsTransport: EventTarget,
            RTCIceTransport: EventTarget,
            GPU: Object,
            GPUAdapter: Object,
            GPUAdapterInfo: Object,
            GPUDevice: EventTarget,
            GPUQueue: Object,
            GPUError: Object,
            GPUValidationError: GPUError,
            GPUOutOfMemoryError: GPUError,
            GPUInternalError: GPUError,
            GPUUncapturedErrorEvent: Event,
            GPUPipelineError: DOMException,
        };
        const chainErrors = [];
        for (const [name, parent] of Object.entries(expectedParents)) {
            const C = globalThis[name];
            if (Object.getPrototypeOf(C.prototype) !== parent.prototype) {
                chainErrors.push(name + ':proto-parent');
            }
            const expectedCtorProto = parent === Object ? Function.prototype : parent;
            if (Object.getPrototypeOf(C) !== expectedCtorProto) {
                chainErrors.push(name + ':ctor-parent');
            }
        }
        const illegalCtors = [
            'CanvasRenderingContext2D', 'OffscreenCanvasRenderingContext2D',
            'CanvasGradient', 'CanvasPattern', 'TextMetrics', 'ImageBitmapRenderingContext',
            'WebGLObject', 'WebGLRenderingContext', 'WebGL2RenderingContext', 'WebGLBuffer',
            'MediaDevices', 'MediaDeviceInfo', 'MediaSession', 'MediaCapabilities',
            'GPU', 'GPUAdapter', 'GPUAdapterInfo', 'GPUDevice', 'GPUQueue',
            'GPUSupportedLimits', 'GPUSupportedFeatures', 'WGSLLanguageFeatures',
            'GPUCanvasContext', 'GPUDeviceLostInfo', 'GPUError',
            'GPUBuffer', 'GPUTexture', 'GPUCommandEncoder', 'GPUQuerySet',
        ];
        const illegalErrors = [];
        for (const n of illegalCtors) {
            try { new globalThis[n](); illegalErrors.push(n + ':did-not-throw'); }
            catch (e) { if (!(e instanceof TypeError)) illegalErrors.push(n + ':' + e.name); }
        }
        const rejectTypeErr = async (fn) => {
            try { await fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const asyncBrandsOk = (await rejectTypeErr(() => GPU.prototype.requestAdapter.call({})))
            && (await rejectTypeErr(() => GPUAdapter.prototype.requestDevice.call({})))
            && (await rejectTypeErr(() => GPUDevice.prototype.popErrorScope.call({})))
            && (await rejectTypeErr(() => GPUQueue.prototype.onSubmittedWorkDone.call({})))
            && (await rejectTypeErr(() => GPUBuffer.prototype.mapAsync.call({}, 1)))
            && (await rejectTypeErr(() => GPUShaderModule.prototype.getCompilationInfo.call({})));
        let syncBrandsOk = true;
        for (const fn of [
            () => Object.getOwnPropertyDescriptor(GPUSupportedLimits.prototype, 'maxTextureDimension2D').get.call({}),
            () => Object.getOwnPropertyDescriptor(GPUError.prototype, 'message').get.call({}),
            () => GPUCanvasContext.prototype.getConfiguration.call({}),
        ]) {
            try { fn(); syncBrandsOk = false; } catch (e) { if (!(e instanceof TypeError)) syncBrandsOk = false; }
        }
        return { chainErrors, illegalErrors, asyncBrandsOk, syncBrandsOk };
        "#,
    )
    .await;
    assert_eq!(res["chainErrors"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["illegalErrors"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["asyncBrandsOk"], true, "res: {res:#}");
    assert_eq!(res["syncBrandsOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave7_insecure_context_hides_secure_only_apis() {
    let res = eval_json_at_url(
        "http://example.com/insecure",
        r#"
        const secureOnly = [
            'MediaDevices', 'MediaDeviceInfo',
            'GPU', 'GPUAdapter', 'GPUAdapterInfo', 'GPUDevice', 'GPUQueue',
            'GPUSupportedLimits', 'GPUSupportedFeatures', 'WGSLLanguageFeatures',
            'GPUCanvasContext', 'GPUDeviceLostInfo', 'GPUError',
            'GPUValidationError', 'GPUOutOfMemoryError', 'GPUInternalError',
            'GPUUncapturedErrorEvent', 'GPUPipelineError',
            'GPUCompilationInfo', 'GPUCompilationMessage',
            'GPUBuffer', 'GPUTexture', 'GPUTextureView', 'GPUSampler',
            'GPUBindGroupLayout', 'GPUPipelineLayout', 'GPUBindGroup',
            'GPUShaderModule', 'GPUComputePipeline', 'GPURenderPipeline',
            'GPUCommandBuffer', 'GPUCommandEncoder', 'GPURenderPassEncoder',
            'GPUComputePassEncoder', 'GPURenderBundle', 'GPURenderBundleEncoder',
            'GPUQuerySet',
            'GPUBufferUsage', 'GPUMapMode', 'GPUTextureUsage', 'GPUShaderStage', 'GPUColorWrite',
        ];
        const leakedSecure = secureOnly.filter(n => n in globalThis);
        const nonSecurePresent = [
            'CanvasRenderingContext2D', 'OffscreenCanvas', 'ImageData',
            'WebGLRenderingContext', 'WebGL2RenderingContext',
            'FontFace', 'MediaSource', 'MediaRecorder', 'MediaStream',
            'InputDeviceInfo', 'RTCPeerConnection', 'RTCDataChannel',
        ].every(n => typeof globalThis[n] === 'function');
        return {
            isSecure: globalThis.isSecureContext,
            leakedSecure,
            navGpuUndef: navigator.gpu === undefined && !('gpu' in navigator),
            navMediaDevicesUndef: navigator.mediaDevices === undefined && !('mediaDevices' in navigator),
            nonSecurePresent,
        };
        "#,
    )
    .await;
    assert_eq!(res["isSecure"], false, "res: {res:#}");
    assert_eq!(res["leakedSecure"], serde_json::json!([]), "res: {res:#}");
    assert_eq!(res["navGpuUndef"], true, "res: {res:#}");
    assert_eq!(res["navMediaDevicesUndef"], true, "res: {res:#}");
    assert_eq!(res["nonSecurePresent"], true, "res: {res:#}");
}

#[tokio::test]
async fn wave7_worker_exposure_and_window_only_exclusion() {
    let script = format!(
        r#"
        const workerSrc = `
            (async () => {{
                const expectedIfaces = {WAVE7_WORKER_INTERFACES_JS};
                const excludedIfaces = [
                    ...{WAVE7_WINDOW_ONLY_INTERFACES_JS},
                    'FontFaceSet', 'webkitMediaStream', 'webkitRTCPeerConnection',
                ];
                const missingIfaces = expectedIfaces.filter(n => typeof self[n] !== 'function');
                const nonNativeIfaces = expectedIfaces.filter(n =>
                    typeof self[n] === 'function'
                    && Function.prototype.toString.call(self[n]) !== 'function ' + n + '() {{ [native code] }}'
                );
                const leakedWindowOnly = excludedIfaces.filter(n => n in self);
                const missingNs = {WAVE7_WEBGPU_NAMESPACES_JS}.filter(n => typeof self[n] !== 'object');

                const oc = new OffscreenCanvas(16, 16);
                const ctx2d = oc.getContext('2d');
                const ocGpu = new OffscreenCanvas(16, 16);
                const ctxGpu = ocGpu.getContext('webgpu');
                const adapter = await navigator.gpu.requestAdapter();
                const device = await adapter.requestDevice();

                postMessage(JSON.stringify({{
                    missingIfaces,
                    nonNativeIfaces,
                    leakedWindowOnly,
                    missingNs,
                    ctx2dOk: ctx2d instanceof OffscreenCanvasRenderingContext2D,
                    ctxGpuOk: ctxGpu instanceof GPUCanvasContext && ctxGpu.canvas === ocGpu,
                    gpuOk: self.navigator.gpu instanceof GPU && device instanceof GPUDevice,
                    fontsOk: self.fonts && self.fonts[Symbol.toStringTag] === 'FontFaceSet',
                    noHookLeak: !('__bo_get_gpu' in self) && !('__bo_bind_gpu' in self),
                }}));
            }})().catch(e => postMessage(JSON.stringify({{ err: String(e && e.stack || e) }})));
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], {{ type: 'text/javascript' }}));
        return await new Promise((resolve, reject) => {{
            const w = new Worker(url);
            w.onmessage = (e) => {{
                w.terminate();
                URL.revokeObjectURL(url);
                resolve(JSON.parse(e.data));
            }};
            w.onerror = (e) => reject(e);
        }});
        "#
    );
    let res = eval_async_json(&script).await;
    assert_eq!(res["err"], Value::Null, "worker threw: {res:#}");
    assert_eq!(
        res["missingIfaces"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(
        res["nonNativeIfaces"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(
        res["leakedWindowOnly"],
        serde_json::json!([]),
        "worker: {res:#}"
    );
    assert_eq!(res["missingNs"], serde_json::json!([]), "worker: {res:#}");
    assert_eq!(res["ctx2dOk"], true, "worker: {res:#}");
    assert_eq!(res["ctxGpuOk"], true, "worker: {res:#}");
    assert_eq!(res["gpuOk"], true, "worker: {res:#}");
    assert_eq!(res["fontsOk"], true, "worker: {res:#}");
    assert_eq!(res["noHookLeak"], true, "worker: {res:#}");
}

#[tokio::test]
async fn wave7_child_realms_expose_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);
    webidl::install_wave5(scope, false);
    webidl::install_wave7(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const SAMPLE: &[&str] = &[
        "CanvasRenderingContext2D",
        "OffscreenCanvas",
        "ImageData",
        "WebGLRenderingContext",
        "WebGL2RenderingContext",
        "WebGLObject",
        "FontFace",
        "MediaSource",
        "MediaRecorder",
        "RTCPeerConnection",
        "RTCDataChannel",
        "GPU",
        "GPUAdapter",
        "GPUDevice",
        "GPUValidationError",
        "GPUPipelineError",
        "GPUUncapturedErrorEvent",
        "GPUBuffer",
        "GPUTexture",
    ];
    for &name in SAMPLE {
        let k = v8::String::new(scope, name).unwrap();
        let p_ctor = parent_global.get(scope, k.into()).unwrap();
        let c_ctor = child_global.get(scope, k.into()).unwrap();
        assert!(c_ctor.is_function(), "child realm missing {name}");
        assert_ne!(p_ctor, c_ctor, "child realm {name} must be realm-distinct");
    }
    let ffs_k = v8::String::new(scope, "FontFaceSet").unwrap();
    assert!(
        child_global
            .get(scope, ffs_k.into())
            .unwrap()
            .is_undefined(),
        "FontFaceSet must remain [NoInterfaceObject] in child realms"
    );

    let cs = &mut v8::ContextScope::new(scope, child_ctx);
    let probe = v8::String::new(
        cs,
        r#"(() => {
            const img = new ImageData(4, 4);
            const oc = new OffscreenCanvas(8, 8);
            const ve = new GPUValidationError('bad');
            const pe = new GPUPipelineError('pipe', { reason: 'validation' });
            const uee = new GPUUncapturedErrorEvent('uncapturederror', { error: ve });
            return (img instanceof ImageData) && img.data.length === 64
                && (oc instanceof OffscreenCanvas)
                && (ve instanceof GPUValidationError) && (ve instanceof GPUError)
                && (pe instanceof GPUPipelineError) && (pe instanceof DOMException) && pe.reason === 'validation'
                && (uee instanceof GPUUncapturedErrorEvent) && (uee instanceof Event) && uee.error === ve
                && GPUBufferUsage.STORAGE === 128 && GPUTextureUsage.TRANSIENT_ATTACHMENT === 32;
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 7 operations failed"
    );
}
