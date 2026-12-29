//! Integration tests for Wave 7 native V8 WebGL 1.0 & 2.0 (`webidl::webgl`):
//! - All 18 `[Exposed=(Window,Worker)]` interfaces, exact Chrome 148 prototype
//!   chains (`WebGL2RenderingContext` parent `None`, 11 `WebGLObject` handles,
//!   `WebGLContextEvent` inherits `Event`), 298 + 559 constants (including
//!   signed `TIMEOUT_IGNORED = -1`), 6 accessors, 138 + 226 methods, brand checks.
//! - Stealth GPU profile integration (`FIX-D2` WebGL1/WebGL2 split, macOS M3
//!   catalog, Firefox coherence, case-insensitive `getExtension`, typed arrays
//!   from `getParameter`, `WebGLShaderPrecisionFormat` instances).
//! - Real pixel rendering via `CanvasState` (`clearColor` + `clear` +
//!   `readPixels`), stateful shader/program/buffer/VAO/query/sampler/sync/TFO
//!   handles, `WEBGL_lose_context`, single-read `WebGLContextAttributes` &
//!   `WebGLContextEventInit` dictionary parsing.
//! - Child iframe realm parity, `reset_for_reuse`, and 100-graph cyclic GC
//!   reclamation (`WebIdlStore::live_count`).

use browser_oxide::js_runtime::extensions::canvas_ext::{canvas_extension, CanvasState};
use browser_oxide::js_runtime::extensions::stealth_ext::{stealth_extension, StealthState};
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::stealth::presets::chrome_148_macos;
use browser_oxide::stealth::StealthProfile;
use deno_core::{v8, JsRuntime, RuntimeOptions};

fn eval_str(rt: &mut JsRuntime, code: &str) -> String {
    let val = rt.execute_script("<test>", code.to_string()).unwrap();
    deno_core::scope!(scope, rt);
    let local = v8::Local::new(scope, val);
    local.to_rust_string_lossy(scope)
}

fn fresh_webgl_runtime(is_worker: bool, profile: Option<StealthProfile>) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![canvas_extension::init(), stealth_extension::init()],
        ..Default::default()
    });
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(CanvasState::new());
        st.put(StealthState::new_with_flags(profile, false, true));
    }
    {
        deno_core::scope!(scope, &mut rt);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::canvas::install(scope, is_worker);
        webidl::webgl::install(scope, is_worker);
        // Expose a test helper `__makeGL(canvas, isV2, attrs)` calling `new_webgl_context`.
        let global = scope.get_current_context().global(scope);
        let f = v8::Function::builder(make_gl_helper)
            .length(3)
            .constructor_behavior(v8::ConstructorBehavior::Throw)
            .build(scope)
            .unwrap();
        let k = v8::String::new(scope, "__makeGL").unwrap();
        global.set(scope, k.into(), f.into());
    }
    rt
}

fn make_gl_helper<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(canvas) = v8::Local::<v8::Object>::try_from(args.get(0)) else {
        rv.set_null();
        return;
    };
    let is_v2 = args.get(1).boolean_value(scope);
    let attrs = if args.length() >= 3 {
        Some(args.get(2))
    } else {
        None
    };
    if let Some(ctx) = webidl::webgl::new_webgl_context(scope, canvas, is_v2, attrs) {
        rv.set(ctx.into());
    } else {
        rv.set_null();
    }
}

#[tokio::test]
async fn surface_constants_hierarchy_window_worker_and_brand_checks() {
    let script = r#"(() => {
        const all18 = [
            'WebGLObject','WebGLRenderingContext','WebGL2RenderingContext',
            'WebGLActiveInfo','WebGLShaderPrecisionFormat','WebGLUniformLocation',
            'WebGLContextEvent','WebGLBuffer','WebGLFramebuffer','WebGLProgram',
            'WebGLQuery','WebGLRenderbuffer','WebGLSampler','WebGLShader',
            'WebGLSync','WebGLTexture','WebGLTransformFeedback','WebGLVertexArrayObject'
        ];
        for (const n of all18) {
            if (typeof globalThis[n] !== 'function') return 'missing:' + n;
            if (!Function.prototype.toString.call(globalThis[n]).includes('[native code]'))
                return 'not_native:' + n;
        }
        // WebGL2 does NOT inherit WebGL1 in Chrome 148
        if (Object.getPrototypeOf(WebGL2RenderingContext.prototype) !== Object.prototype)
            return 'gl2_parent';
        if (WebGLRenderingContext === WebGL2RenderingContext) return 'same_ctor';
        // All 11 handle subclasses inherit WebGLObject
        for (const h of all18.slice(7)) {
            if (Object.getPrototypeOf(globalThis[h].prototype) !== WebGLObject.prototype)
                return 'handle_parent:' + h;
        }
        // WebGLContextEvent inherits Event and is constructable (len 1)
        if (Object.getPrototypeOf(WebGLContextEvent.prototype) !== Event.prototype)
            return 'wce_parent';
        if (WebGLContextEvent.length !== 1) return 'wce_len';
        let wce0 = '';
        try { new WebGLContextEvent(); } catch (e) { wce0 = e.name; }
        if (wce0 !== 'TypeError') return 'wce_0arg:' + wce0;
        let smGets = 0;
        const ev = new WebGLContextEvent('webglcontextlost', {
            get statusMessage() { smGets++; return 'gpu reset'; },
            cancelable: true,
        });
        if (smGets !== 1 || ev.type !== 'webglcontextlost' || ev.statusMessage !== 'gpu reset' || !ev.cancelable)
            return 'wce_vals:' + smGets + ',' + ev.statusMessage;
        let throwOk = false;
        try { new WebGLContextEvent('x', { get statusMessage() { throw new RangeError('boom'); } }); }
        catch (e) { throwOk = e instanceof RangeError; }
        if (!throwOk) return 'wce_throw';

        // Illegal constructors throw TypeError
        for (const n of all18) {
            if (n === 'WebGLContextEvent') continue;
            let threw = false;
            try { new globalThis[n](); } catch (e) { threw = e instanceof TypeError; }
            if (!threw) return 'ctor_allowed:' + n;
        }

        // Exact Chrome 148 constant counts (298 on GL1, 559 on GL2 incl. TIMEOUT_IGNORED = -1)
        const countConsts = (obj) => Object.getOwnPropertyNames(obj)
            .filter(k => k !== 'length' && typeof Object.getOwnPropertyDescriptor(obj, k).value === 'number').length;
        const c1C = countConsts(WebGLRenderingContext);
        const c1P = countConsts(WebGLRenderingContext.prototype);
        const c2C = countConsts(WebGL2RenderingContext);
        const c2P = countConsts(WebGL2RenderingContext.prototype);
        if (c1C !== 298 || c1P !== 298 || c2C !== 559 || c2P !== 559)
            return `const_counts:${c1C},${c1P},${c2C},${c2P}`;
        const tdC = Object.getOwnPropertyDescriptor(WebGL2RenderingContext, 'TIMEOUT_IGNORED');
        const tdP = Object.getOwnPropertyDescriptor(WebGL2RenderingContext.prototype, 'TIMEOUT_IGNORED');
        if (!tdC || tdC.value !== -1 || tdC.writable || tdC.configurable || !tdC.enumerable)
            return 'timeout_ctor_desc';
        if (!tdP || tdP.value !== -1 || tdP.writable || tdP.configurable || !tdP.enumerable)
            return 'timeout_proto_desc';

        // Exact method counts (138 on GL1, 226 on GL2) & 6 accessors
        const countMethods = (p) => Object.getOwnPropertyNames(p)
            .filter(k => k !== 'constructor' && typeof Object.getOwnPropertyDescriptor(p, k).value === 'function').length;
        const m1 = countMethods(WebGLRenderingContext.prototype);
        const m2 = countMethods(WebGL2RenderingContext.prototype);
        if (m1 !== 138 || m2 !== 226) return `method_counts:${m1},${m2}`;

        // Cross-context brand checks (GL1 accessor rejects GL2 instance and vice versa)
        const c1 = { width: 100, height: 80 };
        const c2 = { width: 100, height: 80 };
        const gl1 = __makeGL(c1, false);
        const gl2 = __makeGL(c2, true);
        if (!(gl1 instanceof WebGLRenderingContext) || (gl1 instanceof WebGL2RenderingContext))
            return 'gl1_inst';
        if (!(gl2 instanceof WebGL2RenderingContext) || (gl2 instanceof WebGLRenderingContext))
            return 'gl2_inst';
        if (gl1.canvas !== c1 || gl2.canvas !== c2) return 'canvas_ref';
        if (Object.getOwnPropertyDescriptor(gl1, 'canvas') !== undefined) return 'own_canvas';
        const d1 = Object.getOwnPropertyDescriptor(WebGLRenderingContext.prototype, 'canvas');
        const d2 = Object.getOwnPropertyDescriptor(WebGL2RenderingContext.prototype, 'canvas');
        let cross1 = false, cross2 = false;
        try { d1.get.call(gl2); } catch (e) { cross1 = e instanceof TypeError; }
        try { d2.get.call(gl1); } catch (e) { cross2 = e instanceof TypeError; }
        if (!cross1 || !cross2) return 'cross_brand';
        return 'ok';
    })()"#;

    let mut win_rt = fresh_webgl_runtime(false, None);
    assert_eq!(eval_str(&mut win_rt, script), "ok");

    let mut wk_rt = fresh_webgl_runtime(true, None);
    assert_eq!(eval_str(&mut wk_rt, script), "ok");
}

#[tokio::test]
async fn stealth_fix_d2_surfaces_firefox_coherence_and_typed_parameters() {
    // 1. Default (no-profile) + macOS M3 stealth profile: FIX-D2 split
    for (label, profile) in [("default", None), ("macos_m3", Some(chrome_148_macos()))] {
        let mut rt = fresh_webgl_runtime(false, profile);
        let res = eval_str(
            &mut rt,
            r#"(() => {
                const gl1 = __makeGL({ width: 120, height: 60 }, false);
                const gl2 = __makeGL({ width: 120, height: 60 }, true);
                const v1 = gl1.getParameter(gl1.VERSION);
                const v2 = gl2.getParameter(gl2.VERSION);
                const e1 = gl1.getSupportedExtensions();
                const e2 = gl2.getSupportedExtensions();
                if (v1 !== 'WebGL 1.0 (OpenGL ES 2.0 Chromium)') return 'v1:' + v1;
                if (v2 !== 'WebGL 2.0 (OpenGL ES 3.0 Chromium)') return 'v2:' + v2;
                if (e1.includes('EXT_color_buffer_float') || e1.includes('OES_draw_buffers_indexed'))
                    return 'e1_leak';
                if (!e1.includes('OES_texture_float') || !e1.includes('ANGLE_instanced_arrays'))
                    return 'e1_missing';
                if (!e2.includes('EXT_color_buffer_float')) return 'e2_missing';
                if (gl1.getExtension('EXT_color_buffer_float') !== null) return 'ext1_leak';
                if (gl2.getExtension('EXT_color_buffer_float') === null) return 'ext2_miss';

                // Case-insensitive extension lookup
                const dbg = gl1.getExtension('webgl_debug_renderer_info');
                if (!dbg || dbg.UNMASKED_VENDOR_WEBGL !== 0x9245) return 'dbg_ext';
                const uVend = gl1.getParameter(dbg.UNMASKED_VENDOR_WEBGL);
                const uRend = gl1.getParameter(dbg.UNMASKED_RENDERER_WEBGL);
                if (!uVend.startsWith('Google Inc.') || !uRend.includes('ANGLE'))
                    return 'unmasked:' + uVend + '|' + uRend;

                // TypedArray return types matching Chrome 148
                const vp = gl1.getParameter(gl1.VIEWPORT);
                const mvd = gl1.getParameter(gl1.MAX_VIEWPORT_DIMS);
                const alw = gl1.getParameter(gl1.ALIASED_LINE_WIDTH_RANGE);
                const aps = gl1.getParameter(gl1.ALIASED_POINT_SIZE_RANGE);
                if (!(vp instanceof Int32Array) || Array.from(vp).join(',') !== '0,0,120,60')
                    return 'vp:' + Object.prototype.toString.call(vp);
                if (!(mvd instanceof Int32Array) || Array.from(mvd).join(',') !== '16384,16384')
                    return 'mvd';
                if (!(alw instanceof Float32Array) || Array.from(alw).join(',') !== '1,1')
                    return 'alw';
                if (!(aps instanceof Float32Array) || aps[0] !== 1 || aps[1] !== 511)
                    return 'aps';

                // Shader precision returns genuine WebGLShaderPrecisionFormat
                const hf = gl1.getShaderPrecisionFormat(gl1.FRAGMENT_SHADER, gl1.HIGH_FLOAT);
                const hi = gl1.getShaderPrecisionFormat(gl1.FRAGMENT_SHADER, gl1.HIGH_INT);
                if (!(hf instanceof WebGLShaderPrecisionFormat)) return 'hf_inst';
                if (hf.rangeMin !== 127 || hf.rangeMax !== 127 || hf.precision !== 23) return 'hf_vals';
                if (hi.rangeMin !== 31 || hi.rangeMax !== 30 || hi.precision !== 0) return 'hi_vals';
                return 'ok';
            })()"#,
        );
        assert_eq!(res, "ok", "profile={label}");
    }

    // 2. Firefox UA coherence: Mozilla identity without Chromium suffix
    let mut ff_profile = chrome_148_macos();
    ff_profile.user_agent =
        "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:136.0) Gecko/20100101 Firefox/136.0"
            .to_string();
    let mut ff_rt = fresh_webgl_runtime(false, Some(ff_profile));
    let ff_res = eval_str(
        &mut ff_rt,
        r#"(() => {
            const gl1 = __makeGL({ width: 10, height: 10 }, false);
            const gl2 = __makeGL({ width: 10, height: 10 }, true);
            const dbg = gl1.getExtension('WEBGL_debug_renderer_info');
            if (gl1.getParameter(gl1.VENDOR) !== 'Mozilla') return 'ff_vend';
            if (gl1.getParameter(gl1.RENDERER) !== 'Mozilla') return 'ff_rend';
            if (gl1.getParameter(dbg.UNMASKED_RENDERER_WEBGL) !== 'Mozilla') return 'ff_urend';
            if (gl1.getParameter(gl1.VERSION) !== 'WebGL 1.0') return 'ff_v1:' + gl1.getParameter(gl1.VERSION);
            if (gl2.getParameter(gl2.VERSION) !== 'WebGL 2.0') return 'ff_v2:' + gl2.getParameter(gl2.VERSION);
            return 'ok';
        })()"#,
    );
    assert_eq!(ff_res, "ok");
}

#[tokio::test]
async fn pixel_readback_handles_state_machine_and_context_loss() {
    let mut rt = fresh_webgl_runtime(false, None);
    let res = eval_str(
        &mut rt,
        r#"(() => {
            // Single-read WebGLContextAttributes + throwing getter propagation
            let aGets = 0;
            const gl = __makeGL({ width: 16, height: 16 }, true, {
                get alpha() { aGets++; return false; },
                stencil: true,
                powerPreference: 'high-performance',
            });
            if (aGets !== 1) return 'attr_gets:' + aGets;
            const attrs = gl.getContextAttributes();
            if (attrs.alpha !== false || attrs.stencil !== true || attrs.powerPreference !== 'high-performance')
                return 'attrs:' + JSON.stringify(attrs);

            let attrThrow = false;
            try { __makeGL({ width: 4, height: 4 }, false, { get depth() { throw new URIError('bad'); } }); }
            catch (e) { attrThrow = e instanceof URIError; }
            if (!attrThrow) return 'attr_throw';

            // viewport() updates VIEWPORT without mutating drawingBufferWidth
            gl.viewport(2, 3, 8, 9);
            if (gl.drawingBufferWidth !== 16 || gl.drawingBufferHeight !== 16) return 'db_mutated';
            if (Array.from(gl.getParameter(gl.VIEWPORT)).join(',') !== '2,3,8,9') return 'vp_set';

            // Color space accessors & drawingBufferFormat
            if (gl.drawingBufferColorSpace !== 'srgb' || gl.drawingBufferFormat !== 0x8058)
                return 'cs_default';
            gl.drawingBufferColorSpace = 'display-p3';
            gl.drawingBufferColorSpace = 'invalid';
            if (gl.drawingBufferColorSpace !== 'display-p3') return 'cs_set';

            // Real CanvasState clearColor + clear + readPixels
            gl.clearColor(1, 0, 0, 1);
            gl.clear(gl.COLOR_BUFFER_BIT);
            const px = new Uint8Array(4);
            gl.readPixels(4, 4, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
            if (px[0] < 240 || px[1] > 15 || px[2] > 15 || px[3] < 240)
                return 'px:' + Array.from(px).join(',');

            // Stateful shader / program / buffer / VAO / query / sampler / sync / TFO handles
            const vs = gl.createShader(gl.VERTEX_SHADER);
            if (!(vs instanceof WebGLShader) || !(vs instanceof WebGLObject) || !gl.isShader(vs))
                return 'vs';
            gl.shaderSource(vs, 'void main() {}');
            gl.compileShader(vs);
            if (gl.getShaderSource(vs) !== 'void main() {}' || !gl.getShaderParameter(vs, gl.COMPILE_STATUS))
                return 'vs_compile';
            const prog = gl.createProgram();
            gl.attachShader(prog, vs);
            gl.linkProgram(prog);
            gl.useProgram(prog);
            if (gl.getParameter(gl.CURRENT_PROGRAM) !== prog || !gl.getProgramParameter(prog, gl.LINK_STATUS))
                return 'prog';
            const loc = gl.getUniformLocation(prog, 'u_mvp');
            if (!(loc instanceof WebGLUniformLocation)) return 'loc';

            const buf = gl.createBuffer();
            gl.bindBuffer(gl.ARRAY_BUFFER, buf);
            gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(12), gl.STATIC_DRAW);
            if (gl.getParameter(gl.ARRAY_BUFFER_BINDING) !== buf) return 'buf_bind';
            if (gl.getBufferParameter(gl.ARRAY_BUFFER, gl.BUFFER_SIZE) !== 48) return 'buf_size';
            gl.deleteBuffer(buf);
            if (gl.isBuffer(buf)) return 'buf_del';

            const vao = gl.createVertexArray();
            gl.bindVertexArray(vao);
            if (!(vao instanceof WebGLVertexArrayObject) || gl.getParameter(gl.VERTEX_ARRAY_BINDING) !== vao)
                return 'vao';
            const q = gl.createQuery();
            const s = gl.createSampler();
            const sy = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
            const tf = gl.createTransformFeedback();
            if (!(q instanceof WebGLQuery) || !(s instanceof WebGLSampler)
                || !(sy instanceof WebGLSync) || !(tf instanceof WebGLTransformFeedback))
                return 'gl2_handles';
            if (gl.clientWaitSync(sy, 0, 0) !== gl.ALREADY_SIGNALED) return 'sync_wait';

            // WEBGL_lose_context toggles context_lost
            const lc = gl.getExtension('WEBGL_lose_context');
            lc.loseContext();
            if (!gl.isContextLost() || gl.getParameter(gl.VERSION) !== null) return 'lost';
            lc.restoreContext();
            if (gl.isContextLost() || gl.getParameter(gl.VERSION) === null) return 'restored';

            // Round 1 regression #5: OffscreenCanvas resize invalidates old CanvasState ID;
            // drawingBufferWidth/Height, clear(), and readPixels() must re-sync live.
            const oc = new OffscreenCanvas(16, 16);
            const ogg = oc.getContext('webgl2');
            if (ogg.drawingBufferWidth !== 16 || ogg.drawingBufferHeight !== 16) return 'oc_init';
            oc.width = 24;
            oc.height = 12;
            if (ogg.drawingBufferWidth !== 24 || ogg.drawingBufferHeight !== 12) return 'oc_resized';
            ogg.clearColor(0, 1, 0, 1);
            ogg.clear(ogg.COLOR_BUFFER_BIT);
            const rpx = new Uint8Array(4);
            ogg.readPixels(20, 10, 1, 1, ogg.RGBA, ogg.UNSIGNED_BYTE, rpx);
            if (rpx[0] > 15 || rpx[1] < 240 || rpx[2] > 15 || rpx[3] < 240)
                return 'oc_px:' + Array.from(rpx).join(',');
            // Explicit drawingBufferStorage override is respected even after canvas resize
            ogg.drawingBufferStorage(ogg.RGBA8, 10, 8);
            oc.width = 40;
            if (ogg.drawingBufferWidth !== 10 || ogg.drawingBufferHeight !== 8) return 'dbs_override';

            // Round 1 regression #7a: bottom-up row flip in readPixels (top=RED, bottom=BLUE)
            const oc2 = new OffscreenCanvas(4, 4);
            const c2d = oc2.getContext('2d');
            c2d.fillStyle = 'rgba(255,0,0,1)';
            c2d.fillRect(0, 0, 4, 2);
            c2d.fillStyle = 'rgba(0,0,255,1)';
            c2d.fillRect(0, 2, 4, 2);
            const glFlip = __makeGL(oc2, false);
            const fp = new Uint8Array(4 * 4 * 4);
            glFlip.readPixels(0, 0, 4, 4, glFlip.RGBA, glFlip.UNSIGNED_BYTE, fp);
            // WebGL row 0 (bottom) must be BLUE; row 3 (top) must be RED
            const botOff = 0, topOff = 3 * 4 * 4;
            if (fp[botOff] > 15 || fp[botOff + 2] < 240)
                return 'flip_bot:' + Array.from(fp.slice(botOff, botOff + 4)).join(',');
            if (fp[topOff] < 240 || fp[topOff + 2] > 15)
                return 'flip_top:' + Array.from(fp.slice(topOff, topOff + 4)).join(',');

            // Round 1 regression #7b: throwing valueOf / Symbol propagates without mutating GL state
            glFlip.clearColor(0.25, 0.5, 0.75, 1.0);
            let valThrew = false;
            try { glFlip.clearColor({ valueOf() { throw new RangeError('bad-cc'); } }, 0, 0, 0); }
            catch (e) { valThrew = e instanceof RangeError; }
            if (!valThrew || Math.abs(glFlip.getParameter(glFlip.COLOR_CLEAR_VALUE)[0] - 0.25) > 0.01)
                return 'cc_throw';
            let symThrew = false;
            try { glFlip.viewport(0, 0, Symbol(), 10); } catch (e) { symThrew = e instanceof TypeError; }
            if (!symThrew) return 'vp_sym';

            // Round 1 regression #6: shader/program delete reclaims slots & caps oversized source
            const bigShader = gl.createShader(gl.VERTEX_SHADER);
            gl.getError();
            gl.shaderSource(bigShader, 'a'.repeat(1024 * 1024 + 16));
            if (gl.getError() !== gl.OUT_OF_MEMORY || gl.getShaderSource(bigShader) !== '')
                return 'big_shader';
            gl.shaderSource(bigShader, 'void main(){}');
            gl.deleteShader(bigShader);
            if (gl.isShader(bigShader) || gl.getShaderSource(bigShader) !== null) return 'del_shader';

            // Round 1 regression #8: deleting bound program/tex/FBO/RBO/VAO/TFO clears *_BINDING
            const p2 = gl.createProgram(); gl.useProgram(p2); gl.deleteProgram(p2);
            const t2 = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t2); gl.deleteTexture(t2);
            const f2 = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, f2); gl.deleteFramebuffer(f2);
            const r2 = gl.createRenderbuffer(); gl.bindRenderbuffer(gl.RENDERBUFFER, r2); gl.deleteRenderbuffer(r2);
            const v2 = gl.createVertexArray(); gl.bindVertexArray(v2); gl.deleteVertexArray(v2);
            const tf2 = gl.createTransformFeedback(); gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, tf2); gl.deleteTransformFeedback(tf2);
            if (gl.getParameter(gl.CURRENT_PROGRAM) !== null
                || gl.getParameter(gl.TEXTURE_BINDING_2D) !== null
                || gl.getParameter(gl.FRAMEBUFFER_BINDING) !== null
                || gl.getParameter(gl.RENDERBUFFER_BINDING) !== null
                || gl.getParameter(gl.VERTEX_ARRAY_BINDING) !== null
                || gl.getParameter(gl.TRANSFORM_FEEDBACK_BINDING) !== null)
                return 'unbind_on_delete';
            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn child_realm_reset_and_cyclic_gc_reclamation() {
    let mut rt = fresh_webgl_runtime(false, None);

    // Child iframe realm gets distinct constructors + TIMEOUT_IGNORED = -1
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
    let child_res = eval_str(
        &mut rt,
        r#"(() => {
            const cw = globalThis.__child;
            if (cw.WebGLRenderingContext === globalThis.WebGLRenderingContext) return 'same_gl1';
            if (cw.WebGL2RenderingContext === globalThis.WebGL2RenderingContext) return 'same_gl2';
            if (cw.WebGL2RenderingContext.TIMEOUT_IGNORED !== -1) return 'child_timeout';
            if (cw.WebGL2RenderingContext.prototype.TIMEOUT_IGNORED !== -1) return 'child_timeout_p';
            const cev = new cw.WebGLContextEvent('webglcontextlost', { statusMessage: 'child' });
            if (!(cev instanceof cw.WebGLContextEvent) || cev.statusMessage !== 'child') return 'child_ev';
            return 'ok';
        })()"#,
    );
    assert_eq!(child_res, "ok");
    drop(child_ctx_guard);

    // Warm-reuse reset
    {
        deno_core::scope!(scope, &mut rt);
        webidl::webgl::reset_for_reuse(scope);
    }

    // 100 cyclic graphs (canvas <-> gl <-> bound program/buffer/VAO) must all reclaim under GC
    rt.execute_script("<gc-clean>", "delete globalThis.__child;")
        .unwrap();
    let baseline = {
        let iso = rt.v8_isolate();
        iso.low_memory_notification();
        deno_core::scope!(scope, &mut rt);
        WebIdlStore::live_count(scope)
    };
    rt.execute_script(
        "<gc-prep>",
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const canvas = { width: 8, height: 8 };
                const gl = __makeGL(canvas, true);
                canvas.gl = gl;
                const p = gl.createProgram();
                const b = gl.createBuffer();
                const v = gl.createVertexArray();
                gl.useProgram(p);
                gl.bindBuffer(gl.ARRAY_BUFFER, b);
                gl.bindVertexArray(v);
                p.back = gl; b.back = gl; v.back = gl;
            }
        })()"#,
    )
    .unwrap();

    let live_after = {
        let iso = rt.v8_isolate();
        iso.low_memory_notification();
        iso.low_memory_notification();
        deno_core::scope!(scope, &mut rt);
        WebIdlStore::live_count(scope)
    };
    assert_eq!(
        live_after, baseline,
        "all 100 cyclic WebGL context/handle graphs must be reclaimed (live={live_after}, baseline={baseline})"
    );
}
