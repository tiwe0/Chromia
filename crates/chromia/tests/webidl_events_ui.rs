//! Comprehensive integration tests for Wave 5 native V8 UI & DOM `Event`
//! subclasses (`webidl::events_ui`).
//!
//! Covers all 29 native interfaces:
//! - Exact Chrome 148 prototype/constructor inheritance chains, `[native code]`
//!   signatures, `Symbol.toStringTag`, constructor `.length`, illegal
//!   constructors, and WebIDL `Illegal invocation` receiver brand checks.
//! - Window vs DedicatedWorker exposure (`ProgressEvent`, `CloseEvent`,
//!   `SecurityPolicyViolationEvent` exposed in Worker; 26 Window-only UI/DOM
//!   event interfaces strictly absent in Worker).
//! - Full constructor semantics, dictionary validation, exception propagation,
//!   `getModifierState`, `initUIEvent`/`initMouseEvent`/`initKeyboardEvent`/
//!   `initCompositionEvent`, `PointerEvent` spherical tilt conversion,
//!   `TouchList` indexing/iteration, `FormDataEvent`/`SubmitEvent`/
//!   `ToggleEvent`/`SecurityPolicyViolationEvent`/`DeviceMotionEvent` parity.
//! - Trusted event compatibility (`__bo_mark_trusted` + DOM dispatch).
//! - Child iframe realm distinctness & cross-realm `UIEvent.view`.
//! - 100-graph cyclic GC reclamation (`WebIdlStore::live_count`).

use chromia::Page;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use deno_core::{JsRuntime, RuntimeOptions, v8};

fn eval_str(rt: &mut JsRuntime, code: &str) -> String {
    let val = rt.execute_script("<test>", code.to_string()).unwrap();
    deno_core::scope!(scope, rt);
    let local = v8::Local::new(scope, val);
    local.to_rust_string_lossy(scope)
}

fn fresh_native_window_rt() -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    {
        deno_core::scope!(scope, &mut rt);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, false);
        webidl::install_wave3a(scope, false);
        webidl::install_wave3b(scope, false);
        webidl::install_wave4(scope, false);
        webidl::events_ui::install(scope, false);
    }
    rt
}

#[tokio::test]
async fn all_29_interfaces_inheritance_descriptors_and_brand_checks() {
    let mut rt = fresh_native_window_rt();
    let res = eval_str(
        &mut rt,
        r#"(() => {
            const expected = [
                ['ProgressEvent', 'Event', 1],
                ['CloseEvent', 'Event', 1],
                ['SecurityPolicyViolationEvent', 'Event', 1],
                ['UIEvent', 'Event', 1],
                ['MouseEvent', 'UIEvent', 1],
                ['PointerEvent', 'MouseEvent', 1],
                ['WheelEvent', 'MouseEvent', 1],
                ['DragEvent', 'MouseEvent', 1],
                ['KeyboardEvent', 'UIEvent', 1],
                ['InputEvent', 'UIEvent', 1],
                ['FocusEvent', 'UIEvent', 1],
                ['CompositionEvent', 'UIEvent', 1],
                ['Touch', null, 1],
                ['TouchList', null, 0],
                ['TouchEvent', 'UIEvent', 1],
                ['AnimationEvent', 'Event', 1],
                ['TransitionEvent', 'Event', 1],
                ['ClipboardEvent', 'Event', 1],
                ['HashChangeEvent', 'Event', 1],
                ['PopStateEvent', 'Event', 1],
                ['PageTransitionEvent', 'Event', 1],
                ['SubmitEvent', 'Event', 1],
                ['FormDataEvent', 'Event', 2],
                ['ToggleEvent', 'Event', 1],
                ['BeforeUnloadEvent', 'Event', 0],
                ['DeviceMotionEvent', 'Event', 1],
                ['DeviceMotionEventAcceleration', null, 0],
                ['DeviceMotionEventRotationRate', null, 0],
                ['DeviceOrientationEvent', 'Event', 1],
            ];
            for (const [name, parent, len] of expected) {
                const C = globalThis[name];
                if (typeof C !== 'function') return 'missing:' + name;
                if (C.length !== len) return 'len:' + name + ':' + C.length;
                if (!Function.prototype.toString.call(C).includes('[native code]'))
                    return 'not_native:' + name;
                if (C.prototype[Symbol.toStringTag] !== name)
                    return 'tag:' + name;
                const gDesc = Object.getOwnPropertyDescriptor(globalThis, name);
                if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable)
                    return 'gdesc:' + name;
                if (parent !== null) {
                    const P = globalThis[parent];
                    if (Object.getPrototypeOf(C.prototype) !== P.prototype)
                        return 'protoParent:' + name;
                    if (Object.getPrototypeOf(C) !== P)
                        return 'ctorParent:' + name;
                } else {
                    if (Object.getPrototypeOf(C.prototype) !== Object.prototype)
                        return 'rootProto:' + name;
                    if (Object.getPrototypeOf(C) !== Function.prototype)
                        return 'rootCtor:' + name;
                }
                // Call without `new` must throw TypeError
                let threwNoNew = false;
                try { C('x'); } catch (e) { threwNoNew = e instanceof TypeError; }
                if (!threwNoNew) return 'noNew:' + name;
            }
            // Illegal constructors
            for (const name of ['TouchList', 'BeforeUnloadEvent', 'DeviceMotionEventAcceleration', 'DeviceMotionEventRotationRate']) {
                let threw = false;
                try { new globalThis[name](); } catch (e) { threw = e instanceof TypeError; }
                if (!threw) return 'illegalCtor:' + name;
            }
            // Brand check on prototype getters & methods
            for (const [name, prop] of [
                ['UIEvent', 'detail'],
                ['MouseEvent', 'clientX'],
                ['PointerEvent', 'pointerId'],
                ['WheelEvent', 'deltaY'],
                ['DragEvent', 'dataTransfer'],
                ['KeyboardEvent', 'key'],
                ['InputEvent', 'inputType'],
                ['FocusEvent', 'relatedTarget'],
                ['CompositionEvent', 'data'],
                ['Touch', 'identifier'],
                ['TouchList', 'length'],
                ['TouchEvent', 'touches'],
                ['ProgressEvent', 'loaded'],
                ['CloseEvent', 'code'],
                ['SecurityPolicyViolationEvent', 'blockedURI'],
                ['AnimationEvent', 'animationName'],
                ['TransitionEvent', 'propertyName'],
                ['ClipboardEvent', 'clipboardData'],
                ['HashChangeEvent', 'oldURL'],
                ['PopStateEvent', 'state'],
                ['PageTransitionEvent', 'persisted'],
                ['SubmitEvent', 'submitter'],
                ['FormDataEvent', 'formData'],
                ['ToggleEvent', 'oldState'],
                ['BeforeUnloadEvent', 'returnValue'],
                ['DeviceMotionEvent', 'interval'],
                ['DeviceMotionEventAcceleration', 'x'],
                ['DeviceMotionEventRotationRate', 'alpha'],
                ['DeviceOrientationEvent', 'alpha'],
            ]) {
                const d = Object.getOwnPropertyDescriptor(globalThis[name].prototype, prop);
                if (!d || typeof d.get !== 'function' || !d.enumerable || !d.configurable)
                    return 'desc:' + name + '.' + prop;
                let threw = false;
                try { d.get.call({}); } catch (e) { threw = e instanceof TypeError; }
                if (!threw) return 'brand:' + name + '.' + prop;
            }
            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn ui_mouse_pointer_wheel_drag_semantics() {
    let mut rt = fresh_native_window_rt();
    let res = eval_str(
        &mut rt,
        r#"(() => {
            // UIEvent
            const u0 = new UIEvent('resize');
            if (u0.view !== null || u0.detail !== 0 || u0.which !== 0 || u0.sourceCapabilities !== null)
                return 'u0';
            if (u0.bubbles !== false || u0.cancelable !== false) return 'u0_flags';
            const u1 = new UIEvent('resize', { view: globalThis, detail: 4, bubbles: true });
            if (u1.view !== globalThis || u1.detail !== 4 || !u1.bubbles) return 'u1';
            let badView = false;
            try { new UIEvent('resize', { view: {} }); } catch (e) { badView = e instanceof TypeError; }
            if (!badView) return 'badView';
            u0.initUIEvent('scroll', true, true, globalThis, 9);
            if (u0.type !== 'scroll' || !u0.bubbles || !u0.cancelable || u0.view !== globalThis || u0.detail !== 9)
                return 'initUIEvent';

            // MouseEvent
            const et = new EventTarget();
            const m0 = new MouseEvent('click');
            if (m0.bubbles !== false || m0.cancelable !== false || m0.which !== 1) return 'm0';
            const mNeg = new MouseEvent('mousemove', { button: -1 });
            if (mNeg.which !== 0) return 'mNeg';
            const m = new MouseEvent('click', {
                screenX: 100, screenY: 200, clientX: 12, clientY: 34,
                movementX: -5, movementY: 7, button: 2, buttons: 3,
                ctrlKey: true, shiftKey: true, metaKey: true,
                modifierAltGraph: true, modifierCapsLock: true,
                relatedTarget: et, detail: 2, view: globalThis
            });
            if (!(m instanceof UIEvent) || !(m instanceof Event)) return 'm_inst';
            if (m.screenX !== 100 || m.screenY !== 200 || m.clientX !== 12 || m.clientY !== 34) return 'm_xy';
            if (m.x !== 12 || m.y !== 34 || m.pageX !== 12 || m.offsetX !== 12 || m.layerX !== 12) return 'm_alias';
            if (m.movementX !== -5 || m.movementY !== 7 || m.button !== 2 || m.buttons !== 3 || m.which !== 3) return 'm_btn';
            if (m.relatedTarget !== et || m.fromElement !== et || m.toElement !== null) return 'm_rel';
            if (!m.ctrlKey || !m.shiftKey || m.altKey || !m.metaKey) return 'm_mod_props';
            if (!m.getModifierState('Control') || !m.getModifierState('AltGraph') || !m.getModifierState('CapsLock') || m.getModifierState('Alt') || m.getModifierState('Unknown'))
                return 'm_mod_state';
            let badRel = false;
            try { new MouseEvent('click', { relatedTarget: {} }); } catch (e) { badRel = e instanceof TypeError; }
            if (!badRel) return 'badRel';
            const mOut = new MouseEvent('mouseout', { relatedTarget: et });
            if (mOut.fromElement !== null || mOut.toElement !== et) return 'mOut';
            const mInit = new MouseEvent('a');
            mInit.initMouseEvent('dblclick', true, true, globalThis, 2, 11, 22, 33, 44, true, false, true, false, 1, et);
            if (mInit.type !== 'dblclick' || !mInit.bubbles || mInit.screenX !== 11 || mInit.clientY !== 44 || !mInit.ctrlKey || mInit.altKey || !mInit.shiftKey || mInit.button !== 1 || mInit.relatedTarget !== et)
                return 'initMouseEvent';

            // PointerEvent
            const p0 = new PointerEvent('pointerdown');
            if (p0.width !== 1 || p0.height !== 1 || p0.pointerType !== '' || p0.isPrimary !== false) return 'p0';
            if (Math.abs(p0.altitudeAngle - Math.PI / 2) > 1e-12 || p0.azimuthAngle !== 0) return 'p0_angle';
            const p1 = new PointerEvent('pointermove', {
                pointerId: 5, width: 8, height: 9, pressure: 0.5, tangentialPressure: 0.25,
                tiltX: 45, tiltY: 0, twist: 90, pointerType: 'pen', isPrimary: true,
                persistentDeviceId: 77, coalescedEvents: [p0], predictedEvents: [p0],
                clientX: 42
            });
            if (!(p1 instanceof MouseEvent) || p1.clientX !== 42 || p1.pointerId !== 5 || p1.pointerType !== 'pen' || !p1.isPrimary || p1.persistentDeviceId !== 77)
                return 'p1';
            if (Math.abs(p1.altitudeAngle - Math.PI / 4) > 1e-12 || Math.abs(p1.azimuthAngle) > 1e-12)
                return 'p1_tilt';
            const c1 = p1.getCoalescedEvents();
            const c2 = p1.getCoalescedEvents();
            if (c1.length !== 1 || c1[0] !== p0 || c1 === c2) return 'p1_coalesced';
            if (p1.getPredictedEvents()[0] !== p0) return 'p1_predicted';
            let badCoal = false;
            try { new PointerEvent('pointermove', { coalescedEvents: [{}] }); } catch (e) { badCoal = e instanceof TypeError; }
            if (!badCoal) return 'badCoal';
            // Single-read dictionary conversion (WebIDL §3.2.2) for PointerEvent angles
            let ptrAltGets = 0, ptrAzGets = 0;
            const pSingle = new PointerEvent('pointermove', {
                get altitudeAngle() { ptrAltGets++; return 0.5; },
                get azimuthAngle() { ptrAzGets++; return 1.25; }
            });
            if (ptrAltGets !== 1 || ptrAzGets !== 1 || pSingle.altitudeAngle !== 0.5 || pSingle.azimuthAngle !== 1.25)
                return 'p_single_read';

            // WheelEvent
            if (WheelEvent.DOM_DELTA_PIXEL !== 0 || WheelEvent.DOM_DELTA_LINE !== 1 || WheelEvent.DOM_DELTA_PAGE !== 2)
                return 'wh_const';
            if (WheelEvent.prototype.DOM_DELTA_LINE !== 1) return 'wh_pconst';
            const w1 = new WheelEvent('wheel', { deltaX: 1.5, deltaY: -120, deltaZ: 2, deltaMode: 1 });
            if (!(w1 instanceof MouseEvent) || w1.deltaX !== 1.5 || w1.deltaY !== -120 || w1.deltaZ !== 2 || w1.deltaMode !== 1 || w1.wheelDeltaY !== -120 || w1.wheelDelta !== -120)
                return 'w1';
            // Single-read dictionary conversion (WebIDL §3.2.2) for WheelEvent deltas
            let whDxGets = 0, whDyGets = 0;
            const wSingle = new WheelEvent('wheel', {
                get deltaX() { whDxGets++; return 3.5; },
                get deltaY() { whDyGets++; return -24; }
            });
            if (whDxGets !== 1 || whDyGets !== 1 || wSingle.deltaX !== 3.5 || wSingle.deltaY !== -24)
                return 'w_single_read';

            // DragEvent
            const fakeDt = { effectAllowed: 'copy' };
            const d1 = new DragEvent('drop', { dataTransfer: fakeDt, clientX: 5 });
            if (!(d1 instanceof MouseEvent) || d1.dataTransfer !== fakeDt || d1.clientX !== 5) return 'd1';
            const d0 = new DragEvent('drag');
            if (d0.dataTransfer !== null) return 'd0';

            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn keyboard_input_focus_composition_and_touch_semantics() {
    let mut rt = fresh_native_window_rt();
    let res = eval_str(
        &mut rt,
        r#"(() => {
            // KeyboardEvent
            if (KeyboardEvent.DOM_KEY_LOCATION_STANDARD !== 0
                || KeyboardEvent.DOM_KEY_LOCATION_LEFT !== 1
                || KeyboardEvent.DOM_KEY_LOCATION_RIGHT !== 2
                || KeyboardEvent.DOM_KEY_LOCATION_NUMPAD !== 3) return 'kb_const';
            const k = new KeyboardEvent('keydown', {
                key: 'a', code: 'KeyA', location: 1, ctrlKey: true, repeat: true,
                isComposing: true, charCode: 97, keyCode: 65, modifierNumLock: true
            });
            if (!(k instanceof UIEvent) || k.key !== 'a' || k.code !== 'KeyA' || k.location !== 1) return 'kb_props';
            if (!k.ctrlKey || k.shiftKey || !k.repeat || !k.isComposing || k.charCode !== 97 || k.keyCode !== 65 || k.which !== 65)
                return 'kb_vals';
            if (!k.getModifierState('Control') || !k.getModifierState('NumLock') || k.getModifierState('Shift'))
                return 'kb_mod';
            const kInit = new KeyboardEvent('keydown');
            kInit.initKeyboardEvent('keyup', true, true, globalThis, 'Enter', 2, true, false, true, false);
            if (kInit.type !== 'keyup' || !kInit.bubbles || kInit.location !== 2 || !kInit.ctrlKey || kInit.altKey || !kInit.shiftKey)
                return 'kb_init';

            // InputEvent
            const ie0 = new InputEvent('input');
            if (ie0.data !== null || ie0.inputType !== '' || ie0.isComposing !== false || ie0.dataTransfer !== null || ie0.getTargetRanges().length !== 0)
                return 'ie0';
            const ie1 = new InputEvent('beforeinput', { data: 'abc', inputType: 'insertText', isComposing: true });
            if (ie1.data !== 'abc' || ie1.inputType !== 'insertText' || !ie1.isComposing) return 'ie1';

            // FocusEvent
            const et = new EventTarget();
            const fe = new FocusEvent('focus', { relatedTarget: et });
            if (!(fe instanceof UIEvent) || fe.relatedTarget !== et) return 'fe';
            let badFe = false;
            try { new FocusEvent('blur', { relatedTarget: 123 }); } catch (e) { badFe = e instanceof TypeError; }
            if (!badFe) return 'badFe';

            // CompositionEvent
            const ce = new CompositionEvent('compositionupdate', { data: '日本' });
            if (!(ce instanceof UIEvent) || ce.data !== '日本') return 'ce';
            ce.initCompositionEvent('compositionend', true, false, globalThis, '完了');
            if (ce.type !== 'compositionend' || !ce.bubbles || ce.data !== '完了' || ce.view !== globalThis) return 'ce_init';

            // Touch, TouchList, TouchEvent
            let badTouch = false;
            try { new Touch({ identifier: 1, target: {} }); } catch (e) { badTouch = e instanceof TypeError; }
            if (!badTouch) return 'badTouch';
            const t1 = new Touch({ identifier: 7, target: et, clientX: 12.5, clientY: 34.5, force: 0.75 });
            if (t1.identifier !== 7 || t1.target !== et || t1.clientX !== 12.5 || t1.force !== 0.75) return 't1';
            const te = new TouchEvent('touchstart', { touches: [t1], targetTouches: [t1], changedTouches: [t1], ctrlKey: true, altKey: true });
            if (!(te instanceof UIEvent) || !te.ctrlKey || !te.altKey || te.shiftKey) return 'te_flags';
            const list = te.touches;
            if (!(list instanceof TouchList) || list.length !== 1 || list[0] !== t1 || list.item(0) !== t1 || list.item(5) !== null)
                return 'tl';
            if (TouchList.prototype[Symbol.iterator] !== Array.prototype[Symbol.iterator]) return 'tl_sym';
            const spread = [...list];
            if (spread.length !== 1 || spread[0] !== t1) return 'tl_iter';
            if (Object.keys(list).join(',') !== '0') return 'tl_keys';
            // Passing an existing TouchList as TouchEventInit.touches clones into a fresh TouchList
            const te2 = new TouchEvent('touchmove', { touches: list });
            if (te2.touches === list || te2.touches.length !== 1 || te2.touches[0] !== t1) return 'te2';
            let badTouchSeq = false;
            try { new TouchEvent('touchstart', { touches: [{}] }); } catch (e) { badTouchSeq = e instanceof TypeError; }
            if (!badTouchSeq) return 'badTouchSeq';

            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn direct_dom_worker_and_device_events_semantics() {
    let mut rt = fresh_native_window_rt();
    let res = eval_str(
        &mut rt,
        r#"(() => {
            // ProgressEvent
            const pe = new ProgressEvent('progress', { lengthComputable: true, loaded: 50, total: 100 });
            if (!pe.lengthComputable || pe.loaded !== 50 || pe.total !== 100) return 'pe';

            // CloseEvent (code is unsigned short mod 65536)
            const cl = new CloseEvent('close', { wasClean: true, code: 1000, reason: 'done' });
            const clWrap = new CloseEvent('close', { code: 65537 });
            if (!cl.wasClean || cl.code !== 1000 || cl.reason !== 'done' || clWrap.code !== 1) return 'cl';

            // SecurityPolicyViolationEvent
            const spv = new SecurityPolicyViolationEvent('securitypolicyviolation', {
                blockedURI: 'https://evil.test/x.js', violatedDirective: 'script-src',
                effectiveDirective: 'script-src', disposition: 'report', statusCode: 200,
                lineNumber: 10, columnNumber: 20, sample: 'eval()'
            });
            if (!spv.bubbles || !spv.composed || spv.disposition !== 'report' || spv.statusCode !== 200 || spv.lineNumber !== 10 || spv.sample !== 'eval()')
                return 'spv';
            let badDisp = false;
            try { new SecurityPolicyViolationEvent('x', { disposition: 'invalid' }); } catch (e) { badDisp = e instanceof TypeError; }
            if (!badDisp) return 'badDisp';

            // AnimationEvent & TransitionEvent
            const ae = new AnimationEvent('animationend', { animationName: 'fade', elapsedTime: 1.5, pseudoElement: '::before' });
            if (ae.animationName !== 'fade' || ae.elapsedTime !== 1.5 || ae.pseudoElement !== '::before') return 'ae';
            const tr = new TransitionEvent('transitionend', { propertyName: 'opacity', elapsedTime: 0.3, pseudoElement: '' });
            if (tr.propertyName !== 'opacity' || tr.elapsedTime !== 0.3) return 'tr';

            // ClipboardEvent, HashChangeEvent, PopStateEvent, PageTransitionEvent
            const dt = { types: ['text/plain'] };
            const clip = new ClipboardEvent('copy', { clipboardData: dt });
            if (clip.clipboardData !== dt) return 'clip';
            const hc = new HashChangeEvent('hashchange', { oldURL: 'https://a/#1', newURL: 'https://a/#2' });
            if (hc.oldURL !== 'https://a/#1' || hc.newURL !== 'https://a/#2') return 'hc';
            const ps = new PopStateEvent('popstate', { state: { page: 2 }, hasUAVisualTransition: true });
            if (ps.state.page !== 2 || !ps.hasUAVisualTransition) return 'ps';
            const pt = new PageTransitionEvent('pageshow', { persisted: true });
            if (!pt.persisted) return 'pt';

            // FormDataEvent (2 required args, genuine FormData validated)
            const fd = new FormData();
            fd.append('k', 'v');
            const fde = new FormDataEvent('formdata', { formData: fd });
            if (fde.formData !== fd) return 'fde';
            let badFde = false;
            try { new FormDataEvent('formdata'); } catch (e) { badFde = e instanceof TypeError; }
            if (!badFde) return 'badFde1';
            let badFde2 = false;
            try { new FormDataEvent('formdata', { formData: {} }); } catch (e) { badFde2 = e instanceof TypeError; }
            if (!badFde2) return 'badFde2';

            // SubmitEvent & ToggleEvent validation
            const se0 = new SubmitEvent('submit');
            if (se0.submitter !== null) return 'se0';
            let badSub = false;
            try { new SubmitEvent('submit', { submitter: {} }); } catch (e) { badSub = e instanceof TypeError; }
            if (!badSub) return 'badSub';
            const tg = new ToggleEvent('toggle', { oldState: 'closed', newState: 'open' });
            if (tg.oldState !== 'closed' || tg.newState !== 'open' || tg.source !== null) return 'tg';
            let badTg = false;
            try { new ToggleEvent('toggle', { source: {} }); } catch (e) { badTg = e instanceof TypeError; }
            if (!badTg) return 'badTg';

            // DeviceMotionEvent & DeviceOrientationEvent
            const dm0 = new DeviceMotionEvent('devicemotion');
            if (dm0.acceleration !== null || dm0.accelerationIncludingGravity !== null || dm0.rotationRate !== null || dm0.interval !== 0)
                return 'dm0';
            const dm1 = new DeviceMotionEvent('devicemotion', {
                acceleration: { x: 1, y: 2, z: null },
                accelerationIncludingGravity: {},
                rotationRate: { alpha: 3, beta: 4, gamma: 5 },
                interval: 16
            });
            if (!(dm1.acceleration instanceof DeviceMotionEventAcceleration) || dm1.acceleration.x !== 1 || dm1.acceleration.z !== null)
                return 'dm1_acc';
            if (!(dm1.accelerationIncludingGravity instanceof DeviceMotionEventAcceleration) || dm1.accelerationIncludingGravity.x !== null)
                return 'dm1_accg';
            if (!(dm1.rotationRate instanceof DeviceMotionEventRotationRate) || dm1.rotationRate.alpha !== 3 || dm1.interval !== 16)
                return 'dm1_rot';
            const do0 = new DeviceOrientationEvent('deviceorientation');
            if (do0.alpha !== null || do0.beta !== null || do0.gamma !== null || do0.absolute !== false) return 'do0';
            const do1 = new DeviceOrientationEvent('deviceorientation', { alpha: 10, beta: 20, gamma: 30, absolute: true });
            if (do1.alpha !== 10 || do1.beta !== 20 || do1.gamma !== 30 || !do1.absolute) return 'do1';

            // Throwing getter propagation (must rethrow exact custom error)
            let propagated = false;
            try {
                new MouseEvent('click', { get clientX() { throw new RangeError('boom'); } });
            } catch (e) {
                propagated = e instanceof RangeError && e.message === 'boom';
            }
            if (!propagated) return 'throw_prop';

            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn worker_exposure_child_realms_and_page_trusted_dispatch() {
    // 1. Native Worker realm exposure: ONLY ProgressEvent, CloseEvent,
    // SecurityPolicyViolationEvent exposed; all 26 Window-only interfaces absent.
    let mut worker_rt = JsRuntime::new(RuntimeOptions::default());
    {
        deno_core::scope!(scope, &mut worker_rt);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, true);
        webidl::install_wave3a(scope, true);
        webidl::install_wave3b(scope, true);
        webidl::install_wave4(scope, true);
        webidl::events_ui::install(scope, true);
    }
    let worker_res = eval_str(
        &mut worker_rt,
        r#"(() => {
            const exposed = ['ProgressEvent', 'CloseEvent', 'SecurityPolicyViolationEvent'];
            const winOnly = [
                'UIEvent', 'MouseEvent', 'PointerEvent', 'WheelEvent', 'DragEvent',
                'KeyboardEvent', 'InputEvent', 'FocusEvent', 'CompositionEvent',
                'Touch', 'TouchList', 'TouchEvent',
                'AnimationEvent', 'TransitionEvent', 'ClipboardEvent', 'HashChangeEvent',
                'PopStateEvent', 'PageTransitionEvent', 'SubmitEvent', 'FormDataEvent',
                'ToggleEvent', 'BeforeUnloadEvent', 'DeviceMotionEvent',
                'DeviceMotionEventAcceleration', 'DeviceMotionEventRotationRate',
                'DeviceOrientationEvent'
            ];
            for (const n of exposed) {
                if (typeof globalThis[n] !== 'function') return 'missing:' + n;
            }
            for (const n of winOnly) {
                if (typeof globalThis[n] !== 'undefined') return 'leaked:' + n;
            }
            const pe = new ProgressEvent('progress', { loaded: 42, total: 100 });
            const ce = new CloseEvent('close', { code: 1000, wasClean: true, reason: 'ok' });
            const spv = new SecurityPolicyViolationEvent('securitypolicyviolation', { blockedURI: 'https://x.test' });
            if (pe.loaded !== 42 || pe.total !== 100 || !(pe instanceof Event)) return 'pe';
            if (ce.code !== 1000 || !ce.wasClean || ce.reason !== 'ok') return 'ce';
            if (spv.blockedURI !== 'https://x.test' || !spv.bubbles || !spv.composed) return 'spv';
            return 'ok';
        })()"#,
    );
    assert_eq!(worker_res, "ok");

    // 2. Child iframe realm distinctness + cross-realm UIEvent.view + TouchList iterator
    let mut rt = fresh_native_window_rt();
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
    let realm_res = eval_str(
        &mut rt,
        r#"(() => {
            const cw = globalThis.__child;
            if (cw.MouseEvent === globalThis.MouseEvent) return 'same_mouse';
            if (cw.TouchList === globalThis.TouchList) return 'same_touchlist';
            if (cw.TouchList.prototype[Symbol.iterator] !== cw.Array.prototype[Symbol.iterator])
                return 'child_touch_iter';
            const childMouse = new cw.MouseEvent('click', { clientX: 9 });
            if (!(childMouse instanceof cw.MouseEvent) || (childMouse instanceof globalThis.MouseEvent))
                return 'child_inst';
            const ev1 = new UIEvent('resize', { view: cw });
            const ev2 = new cw.UIEvent('resize', { view: globalThis });
            if (ev1.view !== cw || ev2.view !== globalThis) return 'cross_view';
            // __bo_mark_trusted must NOT leak onto globalThis; script-created events stay untrusted
            if ('__bo_mark_trusted' in globalThis) return 'leaked_mark_trusted';
            const et = new EventTarget();
            let untrustedSeen = false;
            et.addEventListener('click', (e) => { untrustedSeen = e.isTrusted === false && e.clientX === 33; });
            const m = new MouseEvent('click', { clientX: 33 });
            if (m.isTrusted !== false) return 'untrusted_before';
            et.dispatchEvent(m);
            if (!untrustedSeen) return 'untrusted_dispatch';
            return 'ok';
        })()"#,
    );
    assert_eq!(realm_res, "ok");
    drop(child_ctx_guard);

    // 3. Full Page DOM integration: SubmitEvent(HTMLElement), ToggleEvent(Element), MouseEvent dispatch
    let html = r#"<!doctype html><html><body>
        <button id="btn">Go</button>
        <script>
            const btn = document.getElementById('btn');
            let seen = null;
            btn.addEventListener('click', (e) => {
                seen = {
                    isMouse: e instanceof MouseEvent,
                    isTrusted: e.isTrusted,
                    clientX: e.clientX,
                    targetIsBtn: e.target === btn,
                };
            });
            const ev = new MouseEvent('click', { bubbles: true, cancelable: true, clientX: 77, view: window });
            btn.dispatchEvent(ev);
            globalThis.__dispatchRes = seen;

            const subEv = new SubmitEvent('submit', { submitter: btn });
            const togEv = new ToggleEvent('toggle', { oldState: 'closed', newState: 'open', source: btn });
            globalThis.__elemEvOk = (subEv.submitter === btn && togEv.source === btn);
        </script>
    </body></html>"#;

    let mut page = Page::from_html(html, None).await.unwrap();
    let summary = page
        .evaluate(
            r#"JSON.stringify({
                dispatch: globalThis.__dispatchRes,
                elemEvOk: globalThis.__elemEvOk,
            })"#,
        )
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(v["dispatch"]["isMouse"], true, "summary={summary}");
    assert_eq!(v["dispatch"]["isTrusted"], false);
    assert_eq!(v["dispatch"]["clientX"], 77);
    assert_eq!(v["dispatch"]["targetIsBtn"], true);
    assert_eq!(v["elemEvOk"], true, "summary={summary}");
}

#[tokio::test]
async fn cyclic_ui_event_graphs_are_reclaimed_by_v8_gc() {
    let mut rt = fresh_native_window_rt();
    let baseline = {
        deno_core::scope!(scope, &mut rt);
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };

    eval_str(
        &mut rt,
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const et = new EventTarget();
                const m = new MouseEvent('click', { relatedTarget: et, clientX: i });
                et._cycle = m;
                const p = new PopStateEvent('popstate', { state: { self: null } });
                p.state.self = p;
                const t = new Touch({ identifier: i, target: et });
                const te = new TouchEvent('touchstart', { touches: [t] });
                et._te = te;
                const ptr = new PointerEvent('pointermove', { pointerId: i });
                const ptrOuter = new PointerEvent('pointermove', { coalescedEvents: [ptr] });
                ptr._outer = ptrOuter;
                const dm = new DeviceMotionEvent('devicemotion', {
                    acceleration: { x: i, y: 1, z: 2 },
                    rotationRate: { alpha: 1, beta: 2, gamma: 3 }
                });
                dm.acceleration._owner = dm;
            }
            return 'ok';
        })()"#,
    );

    let after = {
        deno_core::scope!(scope, &mut rt);
        for _ in 0..5 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };

    assert!(
        after <= baseline + 4,
        "Expected all 100 cyclic Wave 5 event graphs to be GC'd (baseline={baseline}, after={after})"
    );
}
