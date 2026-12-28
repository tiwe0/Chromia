//! Integration tests for Native WebIDL Wave 1 Foundation:
//! - `DOMException`, `Event`, `CustomEvent`, `ErrorEvent`, `MessageEvent`,
//!   `PromiseRejectionEvent`, `EventTarget`, `AbortController`, `AbortSignal`
//! - True native V8 API surface (`[native code]`, zero source leaks on
//!   `class extends`, WebIDL descriptor shapes, `Illegal invocation` brand checks)
//! - `WebIdlStore` GC finalizer reclamation & weak `AbortSignal.any` cleanup
//! - Genuine realm-distinct native constructors in child realms (`create_child_realm`)
//! - Warm-reuse listener clearing (`__cancelAllListeners` / `reset_for_reuse`).

use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl::{self, store::WebIdlStore};
use browser_oxide::Page;
use deno_core::{v8, JsRuntime, RuntimeOptions};
use std::time::Duration;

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
        panic!("compile failed for `{code}`: {msg}");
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
            panic!("eval failed for `{code}`: {msg}");
        }
    }
}

fn new_wave1_runtime() -> JsRuntime {
    let _tokio_guard = browser_oxide::js_runtime::runtime::ensure_tokio_context();
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
    }
    rt
}

#[test]
fn native_surface_descriptors_and_illegal_invocation_match_chrome() {
    let mut rt = new_wave1_runtime();

    let res = eval_v8(
        &mut rt,
        r#"(function() {
            const ctors = [
                ["DOMException", 0],
                ["Event", 1],
                ["CustomEvent", 1],
                ["ErrorEvent", 1],
                ["MessageEvent", 1],
                ["PromiseRejectionEvent", 2],
                ["EventTarget", 0],
                ["AbortController", 0],
                ["AbortSignal", 0],
            ];
            for (const [name, len] of ctors) {
                const C = globalThis[name];
                if (typeof C !== "function") return "missing:" + name;
                const ts = Function.prototype.toString.call(C);
                if (ts !== "function " + name + "() { [native code] }") {
                    return "bad-tostring:" + name + ":" + ts;
                }
                if (C.length !== len) return "bad-len:" + name + ":" + C.length;
                const gd = Object.getOwnPropertyDescriptor(globalThis, name);
                if (!gd || gd.enumerable !== false || !gd.writable || !gd.configurable) {
                    return "bad-global-desc:" + name;
                }
                const pd = Object.getOwnPropertyDescriptor(C, "prototype");
                if (!pd || pd.writable || pd.enumerable || pd.configurable) {
                    return "bad-proto-desc:" + name;
                }
                const tag = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
                if (!tag || tag.value !== name || tag.writable || tag.enumerable || !tag.configurable) {
                    return "bad-tag:" + name;
                }
                // Calling without `new` must throw TypeError.
                let threwNoNew = false;
                try { C(); } catch (e) { threwNoNew = e instanceof TypeError; }
                if (!threwNoNew) return "no-new-did-not-throw:" + name;
            }

            // Non-constructable method class-extends check: zero JS source leak!
            const methods = [
                Event.prototype.preventDefault,
                EventTarget.prototype.addEventListener,
                AbortController.prototype.abort,
                AbortSignal.prototype.throwIfAborted,
                AbortSignal.abort,
                Object.getOwnPropertyDescriptor(Event.prototype, "type").get,
                Object.getOwnPropertyDescriptor(DOMException.prototype, "name").get,
            ];
            for (const m of methods) {
                const s = Function.prototype.toString.call(m);
                if (!s.includes("[native code]")) return "method-not-native:" + s;
                let errMsg = "";
                try { eval("class K extends m {}"); } catch (e) { errMsg = String(e); }
                if (!errMsg.includes("[native code]") || errMsg.includes("function (") || errMsg.includes("=>")) {
                    return "source-leak:" + errMsg;
                }
            }

            // Prototype chains matching Chrome 148 (both prototype and constructor inheritance)
            if (Object.getPrototypeOf(DOMException.prototype) !== Error.prototype) return "domex-proto";
            if (Object.getPrototypeOf(DOMException) !== Function.prototype) return "domex-ctor-proto";
            if (Object.getPrototypeOf(CustomEvent.prototype) !== Event.prototype) return "ce-proto";
            if (Object.getPrototypeOf(CustomEvent) !== Event) return "ce-ctor-proto";
            if (Object.getPrototypeOf(ErrorEvent.prototype) !== Event.prototype) return "ee-proto";
            if (Object.getPrototypeOf(ErrorEvent) !== Event) return "ee-ctor-proto";
            if (Object.getPrototypeOf(MessageEvent.prototype) !== Event.prototype) return "me-proto";
            if (Object.getPrototypeOf(MessageEvent) !== Event) return "me-ctor-proto";
            if (Object.getPrototypeOf(PromiseRejectionEvent.prototype) !== Event.prototype) return "pre-proto";
            if (Object.getPrototypeOf(PromiseRejectionEvent) !== Event) return "pre-ctor-proto";
            if (Object.getPrototypeOf(AbortSignal.prototype) !== EventTarget.prototype) return "as-proto";
            if (Object.getPrototypeOf(AbortSignal) !== EventTarget) return "as-ctor-proto";

            // Illegal constructor for AbortSignal
            let threwIllegal = false;
            try { new AbortSignal(); } catch (e) { threwIllegal = e instanceof TypeError; }
            if (!threwIllegal) return "abort-signal-constructable";

            // Illegal invocation brand checks on {} and Object.create(proto)
            const badCalls = [
                () => Object.getOwnPropertyDescriptor(DOMException.prototype, "name").get.call({}),
                () => Object.getOwnPropertyDescriptor(Event.prototype, "type").get.call({}),
                () => Event.prototype.preventDefault.call({}),
                () => Object.getOwnPropertyDescriptor(CustomEvent.prototype, "detail").get.call(new Event("x")),
                () => EventTarget.prototype.addEventListener.call({}, "x", () => {}),
                () => EventTarget.prototype.addEventListener.call(Object.create(EventTarget.prototype), "x", () => {}),
                () => EventTarget.prototype.dispatchEvent.call({}, new Event("x")),
                () => AbortController.prototype.abort.call({}),
                () => AbortSignal.prototype.throwIfAborted.call({}),
                () => Object.getOwnPropertyDescriptor(AbortSignal.prototype, "aborted").get.call(new EventTarget()),
            ];
            for (let i = 0; i < badCalls.length; i++) {
                let ok = false;
                try { badCalls[i](); } catch (e) { ok = e instanceof TypeError; }
                if (!ok) return "no-illegal-invocation:" + i;
            }

            return "OK";
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn dom_exception_behavior_constants_and_subclassing() {
    let mut rt = new_wave1_runtime();
    let res = eval_v8(
        &mut rt,
        r#"(function() {
            const d0 = new DOMException();
            if (!(d0 instanceof DOMException) || !(d0 instanceof Error)) return "instanceof";
            if (d0.name !== "Error" || d0.message !== "" || d0.code !== 0) return "defaults";
            if (typeof d0.stack !== "string" || d0.stack.length === 0) return "missing-stack";

            const d1 = new DOMException("stopped", "AbortError");
            if (d1.name !== "AbortError" || d1.message !== "stopped" || d1.code !== 20) return "abort-err";
            if (Error.prototype.toString.call(d1) !== "AbortError: stopped") return "err-tostring";

            const d2 = new DOMException("slow", "TimeoutError");
            if (d2.code !== 23) return "timeout-code";

            const d3 = new DOMException("custom", "CustomName");
            if (d3.code !== 0) return "custom-code";

            if (DOMException.INDEX_SIZE_ERR !== 1 || DOMException.prototype.ABORT_ERR !== 20 || DOMException.DATA_CLONE_ERR !== 25) {
                return "constants";
            }
            const cd = Object.getOwnPropertyDescriptor(DOMException, "ABORT_ERR");
            if (!cd || cd.writable || !cd.enumerable || cd.configurable) return "const-desc";

            class MyDomErr extends DOMException {}
            const sub = new MyDomErr("hi", "SecurityError");
            if (!(sub instanceof MyDomErr) || !(sub instanceof DOMException) || sub.code !== 18) return "subclass";

            return "OK";
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn events_subclasses_and_event_target_semantics() {
    let mut rt = new_wave1_runtime();
    let res = eval_v8(
        &mut rt,
        r#"(function() {
            // Unforgeable isTrusted prototype getter (matches behavioral_polish.rs)
            const ev = new Event("click", { bubbles: true, cancelable: true, composed: true });
            if (Object.getOwnPropertyDescriptor(ev, "isTrusted") !== undefined) return "own-istrusted";
            if (ev.isTrusted !== false) return "istrusted-not-false";
            const forged = new Event("click", { [Symbol.for("__bo_trusted__")]: true });
            if (forged.isTrusted !== false) return "istrusted-forged";
            if (ev.type !== "click" || !ev.bubbles || !ev.cancelable || !ev.composed) return "ev-flags";
            if (ev.defaultPrevented !== false) return "ev-dp-init";
            ev.preventDefault();
            if (ev.defaultPrevented !== true || ev.returnValue !== false) return "ev-dp-after";

            // Non-cancelable event ignores preventDefault
            const nc = new Event("ping");
            nc.preventDefault();
            if (nc.defaultPrevented !== false) return "nc-dp";

            // CustomEvent, ErrorEvent, MessageEvent, PromiseRejectionEvent
            const ce = new CustomEvent("my", { detail: { a: 42 }, bubbles: true });
            if (!(ce instanceof Event) || ce.detail.a !== 42 || !ce.bubbles) return "ce";
            ce.initCustomEvent("my2", false, true, "hello");
            if (ce.type !== "my2" || ce.bubbles || !ce.cancelable || ce.detail !== "hello") return "ce-init";

            const ee = new ErrorEvent("error", { message: "boom", filename: "a.js", lineno: 7, colno: 3, error: new Error("e") });
            if (!(ee instanceof Event) || ee.message !== "boom" || ee.filename !== "a.js" || ee.lineno !== 7 || ee.colno !== 3 || !(ee.error instanceof Error)) return "ee";

            const me = new MessageEvent("message", { data: "hi", origin: "https://x.test", lastEventId: "1", ports: [1, 2] });
            if (!(me instanceof Event) || me.data !== "hi" || me.origin !== "https://x.test" || me.ports.length !== 2 || !Object.isFrozen(me.ports)) return "me";

            const p = Promise.resolve(1);
            const pre = new PromiseRejectionEvent("unhandledrejection", { promise: p, reason: "bad" });
            if (!(pre instanceof Event) || pre.promise !== p || pre.reason !== "bad") return "pre";
            let preThrew = false;
            try { new PromiseRejectionEvent("unhandledrejection", {}); } catch (e) { preThrew = e instanceof TypeError; }
            if (!preThrew) return "pre-missing-promise";

            // EventTarget: subclassing, dedupe, once, handleEvent, removal mid-dispatch, stopImmediatePropagation
            class Bus extends EventTarget {}
            const bus = new Bus();
            const log = [];
            const fnA = (e) => {
                log.push("A:" + e.eventPhase + ":" + (e.target === bus) + ":" + (e.currentTarget === bus));
                bus.removeEventListener("go", fnB);
                bus.addEventListener("go", () => log.push("LATE"));
            };
            const fnB = () => log.push("B");
            const objListener = { handleEvent(e) { log.push("OBJ:" + e.type); } };
            bus.addEventListener("go", fnA);
            bus.addEventListener("go", fnA); // duplicate ignored
            bus.addEventListener("go", fnB);
            bus.addEventListener("go", objListener, { once: true });
            bus.dispatchEvent(new Event("go"));
            bus.dispatchEvent(new Event("go"));
            if (log.join("|") !== "A:2:true:true|OBJ:go|A:2:true:true|LATE") {
                return "bad-log:" + log.join("|");
            }

            // stopImmediatePropagation + cancelable return value
            const t2 = new EventTarget();
            const hits = [];
            t2.addEventListener("x", (e) => { hits.push(1); e.preventDefault(); e.stopImmediatePropagation(); });
            t2.addEventListener("x", () => hits.push(2));
            const notCanceled = t2.dispatchEvent(new Event("x", { cancelable: true }));
            if (hits.join(",") !== "1" || notCanceled !== false) return "stop-imm";

            // Re-entrant dispatch of same Event throws DOMException(InvalidStateError)
            let reentrantErr = null;
            const t3 = new EventTarget();
            t3.addEventListener("loop", (e) => {
                try { t3.dispatchEvent(e); } catch (err) { reentrantErr = err; }
            });
            t3.dispatchEvent(new Event("loop"));
            if (!(reentrantErr instanceof DOMException) || reentrantErr.name !== "InvalidStateError") {
                return "reentrant:" + reentrantErr;
            }

            // Global window EventTarget dispatch
            let winHit = 0;
            addEventListener("ping", () => winHit++);
            dispatchEvent(new Event("ping"));
            if (winHit !== 1) return "win-hit:" + winHit;

            return "OK";
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn abort_controller_signal_any_and_listener_removal() {
    let mut rt = new_wave1_runtime();
    let res = eval_v8(
        &mut rt,
        r#"(function() {
            const ac = new AbortController();
            const sig = ac.signal;
            if (!(sig instanceof AbortSignal) || !(sig instanceof EventTarget)) return "sig-proto";
            if (ac.signal !== sig) return "sig-identity";
            if (sig.aborted !== false || sig.reason !== undefined) return "sig-init";
            sig.throwIfAborted(); // should not throw

            const fired = [];
            sig.onabort = (e) => fired.push("onabort:" + e.type);
            sig.addEventListener("abort", (e) => fired.push("ael:" + (e.target === sig)));

            // EventTarget addEventListener({ signal }) auto-removes on abort
            const target = new EventTarget();
            let pings = 0;
            target.addEventListener("ping", () => pings++, { signal: sig });
            target.dispatchEvent(new Event("ping"));
            if (pings !== 1) return "ping-before";

            ac.abort();
            ac.abort("ignored-second"); // idempotent
            if (!sig.aborted || !(sig.reason instanceof DOMException) || sig.reason.name !== "AbortError") {
                return "default-reason";
            }
            if (fired.join("|") !== "onabort:abort|ael:true") return "fired:" + fired.join("|");

            let threwReason = null;
            try { sig.throwIfAborted(); } catch (e) { threwReason = e; }
            if (threwReason !== sig.reason) return "throw-if-aborted";

            // Listener removed after abort; registering with already-aborted signal is no-op
            target.dispatchEvent(new Event("ping"));
            target.addEventListener("ping", () => pings++, { signal: sig });
            target.dispatchEvent(new Event("ping"));
            if (pings !== 1) return "ping-after:" + pings;

            // AbortSignal.abort(custom)
            const sAbort = AbortSignal.abort("custom-stop");
            if (!sAbort.aborted || sAbort.reason !== "custom-stop") return "static-abort";

            // AbortSignal.any (already aborted -> immediate first aborted reason)
            const sLive = new AbortController();
            const sAnyPre = AbortSignal.any([sLive.signal, sAbort, AbortSignal.abort("second")]);
            if (!sAnyPre.aborted || sAnyPre.reason !== "custom-stop") return "any-pre";

            // AbortSignal.any (live propagation)
            const ac1 = new AbortController();
            const ac2 = new AbortController();
            const composite = AbortSignal.any([ac1.signal, ac2.signal]);
            let compFired = 0;
            composite.addEventListener("abort", () => compFired++);
            if (composite.aborted) return "any-live-init";
            ac2.abort("from-2");
            ac1.abort("from-1");
            if (!composite.aborted || composite.reason !== "from-2" || compFired !== 1) {
                return "any-live:" + composite.reason + ":" + compFired;
            }

            // Invalid signal in AbortSignal.any throws TypeError
            let anyBad = false;
            try { AbortSignal.any([{}]); } catch (e) { anyBad = e instanceof TypeError; }
            if (!anyBad) return "any-bad";

            // Invalid timeout range throws TypeError
            let toBad = false;
            try { AbortSignal.timeout(-5); } catch (e) { toBad = e instanceof TypeError; }
            if (!toBad) return "timeout-neg";

            return "OK";
        })()"#,
    );
    assert_eq!(res, "OK");
}

#[test]
fn gc_finalizers_reclaim_native_objects_and_child_realms_are_distinct() {
    let mut rt = new_wave1_runtime();

    // Allocate 500 temporary native objects (including AbortSignal.any dependents
    // attached to a long-lived controller) and force GC.
    eval_v8(
        &mut rt,
        r#"(function() {
            globalThis.__longLived = new AbortController();
            for (let i = 0; i < 200; i++) {
                new DOMException("m" + i, "AbortError");
                new Event("e" + i);
                new EventTarget();
                AbortSignal.any([globalThis.__longLived.signal]);
            }
        })()"#,
    );

    let before_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        before_gc >= 50,
        "expected wrapped objects in WebIdlStore before GC, got {before_gc}"
    );

    for _ in 0..4 {
        rt.v8_isolate().low_memory_notification();
    }

    let after_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc < 20,
        "GC finalizers must reclaim dead native WebIDL instances (before={before_gc}, after={after_gc})"
    );

    // Child realm created via `create_child_realm` gets realm-distinct native constructors.
    let child_ok = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");

        // Compare parent vs child constructors directly via identity hash.
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);
        let mut distinct = true;
        for name in [
            "DOMException",
            "Event",
            "CustomEvent",
            "ErrorEvent",
            "MessageEvent",
            "PromiseRejectionEvent",
            "EventTarget",
            "AbortController",
            "AbortSignal",
        ] {
            let k = v8::String::new(scope, name).unwrap();
            let p_ctor = parent_global.get(scope, k.into()).unwrap();
            let c_ctor = child_global.get(scope, k.into()).unwrap();
            if p_ctor == c_ctor || !c_ctor.is_function() {
                distinct = false;
            }
        }

        // Evaluate inside child realm to verify Error.prototype linkage and [native code].
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cs,
            r#"(function() {
                const ex = new DOMException("child", "AbortError");
                const ac = new AbortController();
                ac.abort("x");
                return (ex instanceof Error)
                    && (Object.getPrototypeOf(DOMException.prototype) === Error.prototype)
                    && (ac.signal instanceof EventTarget)
                    && ac.signal.aborted
                    && Function.prototype.toString.call(EventTarget) === "function EventTarget() { [native code] }";
            })()"#,
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        let in_child = script.run(cs).unwrap().boolean_value(cs);
        distinct && in_child
    };
    assert!(
        child_ok,
        "child realm must receive realm-distinct native Wave 1 constructors"
    );
}

#[test]
fn cyclic_references_reclaim_under_gc_and_abort_any_flattens_across_gc() {
    let mut rt = new_wave1_runtime();

    // 1. Allocate cyclic reference graphs across EventTarget, AbortController/Signal,
    //    CustomEvent, ErrorEvent, MessageEvent, and PromiseRejectionEvent.
    eval_v8(
        &mut rt,
        r#"(function() {
            for (let i = 0; i < 120; i++) {
                const ac = new AbortController();
                const cyclicReason = { sig: ac.signal, ctrl: ac };
                ac.signal.onabort = () => ac.signal.reason;
                ac.signal.addEventListener("abort", () => ac.signal);
                if (i % 2 === 0) ac.abort(cyclicReason);

                const et = new EventTarget();
                et.addEventListener("x", () => et);
                et.addEventListener("y", { handleEvent() { return et; } });

                const detail = {};
                const ce = new CustomEvent("c", { detail });
                detail.self = ce;

                const errObj = {};
                const ee = new ErrorEvent("e", { error: errObj });
                errObj.self = ee;

                const msgData = {};
                const me = new MessageEvent("m", { data: msgData });
                msgData.self = me;

                const rej = {};
                const pre = new PromiseRejectionEvent("r", { promise: Promise.resolve(), reason: rej });
                rej.self = pre;
            }
        })()"#,
    );

    let before_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        before_gc >= 100,
        "expected cyclic native wrappers before GC, got {before_gc}"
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
        after_gc < 15,
        "cyclic JS references must NOT pin native wrappers (before={before_gc}, after={after_gc})"
    );

    // 2. AbortSignal.any must flatten intermediate dependent signals so GC'ing
    //    intermediate `s1` does not disconnect `s2` from root `ac.signal`, and
    //    must mark `s2` aborted BEFORE source listeners run (WHATWG DOM §3.2).
    eval_v8(
        &mut rt,
        r#"
        globalThis.__acRoot = new AbortController();
        globalThis.__s2 = (function() {
            let s1 = AbortSignal.any([globalThis.__acRoot.signal]);
            return AbortSignal.any([s1]);
        })();
        "#,
    );
    for _ in 0..4 {
        rt.v8_isolate().low_memory_notification();
    }
    let any_res = eval_v8(
        &mut rt,
        r#"(function() {
            let depAbortedInSrcListener = false;
            const order = [];
            globalThis.__acRoot.signal.addEventListener("abort", () => {
                depAbortedInSrcListener = globalThis.__s2.aborted && globalThis.__s2.reason === "boom";
                order.push("src");
            });
            globalThis.__s2.addEventListener("abort", () => {
                order.push("s2:" + globalThis.__s2.reason);
            });
            globalThis.__acRoot.abort("boom");
            if (!depAbortedInSrcListener) return "dep-not-aborted-before-src-event";
            if (!globalThis.__s2.aborted || globalThis.__s2.reason !== "boom") return "s2-not-aborted";
            if (order.join("|") !== "src|s2:boom") return "bad-order:" + order.join("|");
            return "OK";
        })()"#,
    );
    assert_eq!(any_res, "OK");
}

#[tokio::test]
async fn abort_signal_timeout_and_warm_reuse_in_page() {
    let mut page = Page::from_html(
        r#"<!doctype html><html><body><div id="p"><span id="c">hi</span></div></body></html>"#,
        None,
    )
    .await
    .unwrap();

    // Test AbortSignal.timeout(25) firing asynchronously through BrowserEventLoop.
    page.evaluate(
        r#"
        globalThis.__toFired = false;
        globalThis.__toName = "";
        const s = AbortSignal.timeout(25);
        s.addEventListener("abort", () => {
            globalThis.__toFired = s.aborted;
            globalThis.__toName = s.reason && s.reason.name || "";
        });
        "#,
    )
    .unwrap();

    let wait = browser_oxide::SpaWaitOptions {
        wait_for_function: Some("globalThis.__toFired === true".to_string()),
        ..Default::default()
    };
    page.wait_for_spa(&wait, Duration::from_secs(3))
        .await
        .expect("AbortSignal.timeout should fire abort event asynchronously");
    assert_eq!(
        page.evaluate("globalThis.__toName").unwrap(),
        "TimeoutError"
    );

    // Verify host EventTarget singletons (e.g. navigator.connection) work natively
    // and warm reuse clears window & host listeners cleanly.
    page.evaluate(
        r#"
        if (navigator.connection) {
            let connHit = 0;
            navigator.connection.addEventListener("change", () => connHit++);
            navigator.connection.dispatchEvent(new Event("change"));
            if (connHit !== 1) throw new Error("navigator.connection listener did not fire");
        }
        if (navigator.bluetooth) {
            let btHit = 0;
            navigator.bluetooth.addEventListener("availabilitychanged", () => btHit++);
            navigator.bluetooth.dispatchEvent(new Event("availabilitychanged"));
            if (btHit !== 1) throw new Error("navigator.bluetooth listener did not fire");
        }
        class UserSubEvent extends Event {}
        const subTs = Function.prototype.toString.call(UserSubEvent);
        if (subTs.includes("function Event()")) {
            throw new Error("JS subclass inherited Event _nativeTag: " + subTs);
        }
        if (Function.prototype.toString.call(PromiseRejectionEvent) !== "function PromiseRejectionEvent() { [native code] }") {
            throw new Error("PromiseRejectionEvent toString mismatch");
        }
        globalThis.__winCount = 0;
        window.addEventListener("custom-reuse", () => { globalThis.__winCount++; });
        window.dispatchEvent(new Event("custom-reuse"));
        "#,
    )
    .unwrap();
    assert_eq!(page.evaluate("globalThis.__winCount").unwrap(), "1");

    page.reset_for_reuse();
    page.evaluate(
        r#"
        globalThis.__winCount = 0;
        window.dispatchEvent(new Event("custom-reuse"));
        "#,
    )
    .unwrap();
    assert_eq!(
        page.evaluate("globalThis.__winCount").unwrap(),
        "0",
        "reset_for_reuse must clear global EventTarget listeners"
    );
}

#[test]
fn v8_158_runtime_version_and_es2025_2026_builtins() {
    let mut rt = new_wave1_runtime();
    let v8_ver = v8::V8::get_version();
    assert!(
        v8_ver.starts_with("15.8."),
        "expected V8 15.8.* (v8 158.x), got '{v8_ver}'"
    );

    let probe = eval_v8(
        &mut rt,
        r#"JSON.stringify({
            iteratorHelpers: typeof Iterator !== "undefined" && typeof Iterator.prototype.map === "function"
                && Iterator.from([1, 2, 3]).map((x) => x * 2).toArray().join(",") === "2,4,6",
            setMethods: typeof Set.prototype.union === "function"
                && [...new Set([1, 2]).union(new Set([2, 3]))].join(",") === "1,2,3",
            promiseTry: typeof Promise.try === "function",
            regexpEscape: typeof RegExp.escape === "function" && new RegExp(RegExp.escape("a+b")).test("a+b") && !new RegExp(RegExp.escape("a+b")).test("aab"),
            float16Array: typeof Float16Array === "function" && new Float16Array([1.5])[0] === 1.5,
            errorIsError: typeof Error.isError === "function" && Error.isError(new TypeError("x")) && !Error.isError({}),
            uint8Base64: typeof Uint8Array.fromBase64 === "function"
                && typeof Uint8Array.prototype.toBase64 === "function"
                && Uint8Array.fromBase64("SGk=").toBase64() === "SGk=",
            uint8Hex: typeof Uint8Array.fromHex === "function"
                && typeof Uint8Array.prototype.toHex === "function"
                && Uint8Array.fromHex("4f4b").toHex() === "4f4b",
            mathSumPrecise: typeof Math.sumPrecise === "function" && Math.sumPrecise([0.1, 0.2]) === 0.30000000000000004,
            mapGetOrInsert: typeof Map.prototype.getOrInsert === "function" && new Map().getOrInsert("k", 42) === 42,
            temporal: typeof Temporal !== "undefined" && Temporal.PlainDate.from("2026-12-28").year === 2026,
            explicitResourceMgmt: typeof DisposableStack === "function" && typeof AsyncDisposableStack === "function",
            arrayFromAsync: typeof Array.fromAsync === "function",
        })"#,
    );
    let v: serde_json::Value = serde_json::from_str(&probe).unwrap();
    assert_eq!(v["iteratorHelpers"], true);
    assert_eq!(v["setMethods"], true);
    assert_eq!(v["promiseTry"], true);
    assert_eq!(v["regexpEscape"], true);
    assert_eq!(v["float16Array"], true);
    assert_eq!(v["errorIsError"], true);
    assert_eq!(v["uint8Base64"], true);
    assert_eq!(v["uint8Hex"], true);
    assert_eq!(v["mathSumPrecise"], true);
    assert_eq!(v["mapGetOrInsert"], true);
    assert_eq!(v["temporal"], true);
    assert_eq!(v["explicitResourceMgmt"], true);
    assert_eq!(v["arrayFromAsync"], true);
}
