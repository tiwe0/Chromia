//! Wave 10 Slice B tests (`webidl::stealth_cleanup` + `native_fns` + retired
//! `__bo_*_set_secure` hooks):
//! - Zero-JS `get_js_global_symbol` + native `Function.prototype.toString` in
//!   Window, Worker, and child iframe realms (including Proxy re-entrancy guard)
//! - Native `Symbol.for('__chromia_behavior_rand__')` and
//!   `Symbol.for('__chromia_keystroke_schedule__')` slots
//! - Native `run_cleanup` (`Deno` / internal global purging, zero legacy
//!   `__bo_*_set_secure` hooks, `[SecureContext]` sweep, iOS 13+
//!   `DeviceMotionEvent`/`DeviceOrientationEvent.requestPermission`)
//! - Native `v8::Private`-backed `__markGlobalsBaseline` / `__resetPageGlobals`
//!   (deletes page string & symbol keys, preserves engine `window.onerror`,
//!   restores mutated `window.onscroll`/`document.onclick`, idempotent on
//!   double `run_cleanup`, zero `v8::Global` leaks under 100-cycle GC).

use chromia::dom::Dom;
use chromia::js_runtime::extensions::canvas_ext::{canvas_extension, CanvasState};
use chromia::js_runtime::extensions::console_ext::console_extension;
use chromia::js_runtime::extensions::crypto_ext::crypto_extension;
use chromia::js_runtime::extensions::dom_ext::dom_extension;
use chromia::js_runtime::extensions::fetch_ext::{fetch_extension, FetchState};
use chromia::js_runtime::extensions::input_ext::{input_extension, BehaviorRngState};
use chromia::js_runtime::extensions::layout_ext::layout_extension;
use chromia::js_runtime::extensions::nav_ext::{nav_extension, NavSignal};
use chromia::js_runtime::extensions::perf_ext::{perf_extension, PerfState};
use chromia::js_runtime::extensions::stealth_ext::{stealth_extension, StealthState};
use chromia::js_runtime::extensions::timer_ext::{timer_extension, TimerState};
use chromia::js_runtime::extensions::webgl_ext::{webgl_extension, WebGLState};
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::state::DomState;
use chromia::js_runtime::webidl;
use chromia::stealth::{presets, DeviceClass, StealthProfile};
use deno_core::{v8, JsRuntime, RuntimeOptions};
use serde_json::Value;

fn make_runtime(profile: Option<StealthProfile>, is_worker: bool, is_secure: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![
            console_extension::init(),
            crypto_extension::init(),
            dom_extension::init(),
            timer_extension::init(),
            stealth_extension::init(),
            fetch_extension::init(),
            canvas_extension::init(),
            layout_extension::init(),
            webgl_extension::init(),
            perf_extension::init(),
            nav_extension::init(),
            input_extension::init(),
        ],
        ..Default::default()
    });
    let dom_state = DomState::new(Dom::new())
        .with_base_url(url::Url::parse("https://example.test/app").unwrap());
    rt.op_state().borrow_mut().put(dom_state);
    rt.op_state().borrow_mut().put(TimerState::new());
    rt.op_state().borrow_mut().put(PerfState::new());
    rt.op_state().borrow_mut().put(NavSignal::new());
    rt.op_state()
        .borrow_mut()
        .put(StealthState::new_with_flags(profile, false, is_secure));
    rt.op_state().borrow_mut().put(FetchState::new(None));
    rt.op_state().borrow_mut().put(CanvasState::new());
    rt.op_state().borrow_mut().put(WebGLState::new());
    rt.op_state()
        .borrow_mut()
        .put(BehaviorRngState::new(123456));

    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
        webidl::install_wave3b(scope, is_worker);
        webidl::install_wave4(scope, is_worker);
        webidl::install_wave5(scope, is_worker);
        webidl::install_wave6(scope, is_worker);
        webidl::install_wave7(scope, is_worker);
        webidl::install_wave8(scope, is_worker);
        webidl::install_wave9(scope, is_worker);
        webidl::install_wave10(scope, is_worker);
        webidl::stealth_cleanup::run_cleanup(scope, is_worker);
    }
    rt
}

fn eval_json(rt: &mut JsRuntime, script: &str) -> Value {
    let wrapped = format!("JSON.stringify((() => {{ {script} }})())");
    let global = rt.execute_script("<test>", wrapped).expect("eval script");
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let local = v8::Local::new(scope, global);
    let s = local
        .to_string(scope)
        .expect("json string")
        .to_rust_string_lossy(scope);
    serde_json::from_str(&s).unwrap_or_else(|e| panic!("invalid JSON {s:?}: {e}"))
}

async fn eval_async_json(rt: &mut JsRuntime, body: &str) -> Value {
    let wrapped = format!(
        "globalThis.__res = null; globalThis.__err = null; \
         (async () => {{ {body} }})().then( \
           v => {{ globalThis.__res = JSON.stringify(v); }}, \
           e => {{ globalThis.__err = String(e && e.stack ? e.stack : e); }} \
         );"
    );
    rt.execute_script("<async>", wrapped).expect("kick async");
    let _ = rt
        .run_event_loop(deno_core::PollEventLoopOptions::default())
        .await;
    let err = eval_json(rt, "return globalThis.__err;");
    assert!(err.is_null(), "async test threw: {err}");
    let raw = eval_json(rt, "return globalThis.__res;");
    let s = raw.as_str().expect("async __res string");
    serde_json::from_str(s).unwrap_or_else(|e| panic!("invalid async JSON {s:?}: {e}"))
}

#[tokio::test]
async fn stealth_slots_fp_tostring_and_internal_purge_window_worker_and_iframe() {
    let mut win = make_runtime(Some(presets::chrome_160_windows()), false, true);
    let _child_ctx = {
        let ctx = win.main_context();
        v8::scope_with_context!(scope, win.v8_isolate(), &ctx);
        let (cctx, cglob) = create_child_realm(scope).expect("child realm");
        let cw = v8::Local::new(scope, &cglob);
        let g = scope.get_current_context().global(scope);
        let k = v8::String::new(scope, "__cw").unwrap();
        let _ = g.set(scope, k.into(), cw.into());
        cctx
    };

    let v = eval_json(
        &mut win,
        r#"
        const symTag = Symbol.for('__chromia_native__');
        function customWrapped() { return 42; }
        Object.defineProperty(customWrapped, symTag, { value: 'customWrapped', configurable: true });
        const taggedStr = Function.prototype.toString.call(customWrapped);
        const childTaggedStr = globalThis.__cw.Function.prototype.toString.call(customWrapped);
        const toStrSelf = Function.prototype.toString.call(Function.prototype.toString);
        let nonCtor = false;
        try { new Function.prototype.toString(); } catch (e) { nonCtor = e instanceof TypeError; }

        // Hostile Proxy trap recursing into Function.prototype.toString must not stack-overflow
        const pxy = new Proxy(function targetFn() {}, {
            getOwnPropertyDescriptor(t, p) {
                Function.prototype.toString.call(t);
                return Reflect.getOwnPropertyDescriptor(t, p);
            }
        });
        const pxyStr = Function.prototype.toString.call(pxy);

        // Behavior RNG & keystroke schedule slots survive Deno purge
        const randFn = globalThis[Symbol.for('__chromia_behavior_rand__')];
        const r1 = randFn(), r2 = randFn(), r3 = randFn();
        const ksFn = globalThis[Symbol.for('__chromia_keystroke_schedule__')];
        const sch = ksFn('ab1 ', 60);
        const ksMonotonic = sch.length === 4 && sch.every((s, i) =>
            s.up_ms > s.down_ms && (i === 0 || s.down_ms >= sch[i - 1].up_ms - 1e-4)
        );

        const purged = [
            'Deno', 'ops', '_maskFunction', '_maskAsNative', '_nativeTag',
            '__bo_crypto_set_secure', '__bo_storage_set_secure',
            '__bo_gpu_set_secure', '__bo_bind_mo_notify', '__bo_mark_trusted'
        ].every(k => !(k in globalThis));

        const noIosStatic = !('requestPermission' in DeviceMotionEvent)
            && !('requestPermission' in DeviceOrientationEvent);

        return {
            taggedStr, childTaggedStr, toStrSelf, nonCtor, pxyStr,
            randOk: r1 >= 0 && r1 < 1 && r2 >= 0 && r2 < 1 && !(r1 === r2 && r2 === r3),
            ksMonotonic,
            ksCodes: sch.map(s => s.code),
            purged,
            noIosStatic,
        };
        "#,
    );
    assert_eq!(v["taggedStr"], "function customWrapped() { [native code] }");
    assert_eq!(
        v["childTaggedStr"],
        "function customWrapped() { [native code] }"
    );
    assert_eq!(v["toStrSelf"], "function toString() { [native code] }");
    assert_eq!(v["nonCtor"], true);
    assert!(v["pxyStr"].as_str().unwrap().contains("[native code]"));
    assert_eq!(v["randOk"], true);
    assert_eq!(v["ksMonotonic"], true);
    assert_eq!(
        v["ksCodes"],
        serde_json::json!(["KeyA", "KeyB", "Digit1", "Space"])
    );
    assert_eq!(v["purged"], true);
    assert_eq!(v["noIosStatic"], true);
    drop(win);

    // Worker realm also gets native Function.prototype.toString + stealth slots + Deno purge
    let mut wrk = make_runtime(Some(presets::chrome_160_windows()), true, true);
    let w = eval_json(
        &mut wrk,
        r#"
        const symTag = Symbol.for('__chromia_native__');
        function wf() {}
        Object.defineProperty(wf, symTag, { value: 'wf', configurable: true });
        return {
            wfStr: Function.prototype.toString.call(wf),
            noDeno: !('Deno' in globalThis),
            noLegacyHooks: !('__bo_crypto_set_secure' in globalThis)
                && !('__bo_storage_set_secure' in globalThis)
                && !('__bo_gpu_set_secure' in globalThis),
            hasRand: typeof globalThis[Symbol.for('__chromia_behavior_rand__')] === 'function',
        };
        "#,
    );
    assert_eq!(w["wfStr"], "function wf() { [native code] }");
    assert_eq!(w["noDeno"], true);
    assert_eq!(w["noLegacyHooks"], true);
    assert_eq!(w["hasRand"], true);
}

#[tokio::test]
async fn ios_device_permissions_and_globals_baseline_reaper_warm_reuse() {
    let mut ios_profile = presets::chrome_160_macos();
    ios_profile.device_class = DeviceClass::MobileIOS;
    let mut rt = make_runtime(Some(ios_profile), false, true);

    let ios = eval_async_json(
        &mut rt,
        r#"
        const m = await DeviceMotionEvent.requestPermission();
        const o = await DeviceOrientationEvent.requestPermission();
        const nativeStr = Function.prototype.toString.call(DeviceMotionEvent.requestPermission);
        return { m, o, nativeStr };
        "#,
    )
    .await;
    assert_eq!(ios["m"], "denied");
    assert_eq!(ios["o"], "denied");
    assert_eq!(
        ios["nativeStr"],
        "function requestPermission() { [native code] }"
    );

    // Engine installs window.onerror then re-marks baseline; page adds globals & handlers
    let res = eval_json(
        &mut rt,
        r#"
        const engineOnError = () => 'engine';
        globalThis.onerror = engineOnError;
        globalThis.__markGlobalsBaseline();

        // Simulate page activity
        globalThis.__PAGE_LEAK_1 = { big: new Uint8Array(64) };
        const pageSym = Symbol('page_sym');
        globalThis[pageSym] = 'sym_leak';
        globalThis.onscroll = () => 'page_scroll';
        document.onclick = () => 'doc_click';

        // Re-running cleanup must NOT wipe the already-marked baseline!
        const removed = globalThis.__resetPageGlobals();
        return {
            removed,
            leakGone: !('__PAGE_LEAK_1' in globalThis),
            symGone: !(pageSym in globalThis),
            engineOnErrorKept: globalThis.onerror === engineOnError,
            scrollNulled: globalThis.onscroll === null,
            docClickNulled: document.onclick === null,
        };
        "#,
    );
    assert!(res["removed"].as_u64().unwrap() >= 2);
    assert_eq!(res["leakGone"], true);
    assert_eq!(res["symGone"], true);
    assert_eq!(res["engineOnErrorKept"], true);
    assert_eq!(res["scrollNulled"], true);
    assert_eq!(res["docClickNulled"], true);

    // Calling run_cleanup a second time must NOT clobber the existing baseline!
    let _ = eval_json(&mut rt, "globalThis.__PAGE_LEAK_2 = 99; return true;");
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::stealth_cleanup::run_cleanup(scope, false);
    }
    let after_second = eval_json(
        &mut rt,
        r#"
        const removed = globalThis.__resetPageGlobals();
        return { removed, leak2Gone: !('__PAGE_LEAK_2' in globalThis) };
        "#,
    );
    assert!(after_second["removed"].as_u64().unwrap() >= 1);
    assert_eq!(after_second["leak2Gone"], true);

    // Switching away from MobileIOS + reset_for_reuse strips iOS-only statics
    {
        rt.op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .profile = Some(presets::chrome_160_windows());
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::stealth_cleanup::reset_for_reuse(scope);
    }
    let desk = eval_json(
        &mut rt,
        "return !('requestPermission' in DeviceMotionEvent) && !('requestPermission' in DeviceOrientationEvent);",
    );
    assert_eq!(desk, true);

    // 100-cycle warm-reuse baseline + page leak + reset GC check (zero v8::Global retention)
    let baseline_live = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::store::WebIdlStore::live_count(scope)
    };
    let cycles_ok = eval_json(
        &mut rt,
        r#"
        let totalRemoved = 0;
        for (let i = 0; i < 100; i++) {
            globalThis['__leak_' + i] = new EventTarget();
            globalThis.onscroll = () => i;
            document.onclick = () => i;
            totalRemoved += globalThis.__resetPageGlobals();
        }
        return totalRemoved >= 100 && globalThis.onscroll === null && document.onclick === null;
        "#,
    );
    assert_eq!(cycles_ok, true);
    for _ in 0..4 {
        rt.v8_isolate().low_memory_notification();
    }
    let after_gc_live = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::store::WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc_live <= baseline_live + 4,
        "100 warm-reuse baseline/reset cycles leaked native handles (before={baseline_live}, after={after_gc_live})"
    );
}
