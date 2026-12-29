//! Wave 8 Slice B integration tests: Native V8 HTML Form Controls (`323..=336`),
//! `ValidityState` (`344`), `HTMLFormControlsCollection` (`345`),
//! `HTMLOptionsCollection` (`346`), `RadioNodeList` (`347`),
//! `CustomElementRegistry` (`348`), named `Option` constructor, and ES6
//! `HTMLElement` construction stack (`new MyEl()` + upgrades).

use chromia::dom::node::QualName;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";

fn make_window_rt(html: &str) -> BrowserJsRuntime {
    let dom = chromia::html_parser::parse_html(html);
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    // Ensure Wave 8 native DOM interfaces are installed if not already wired by BrowserJsRuntime.
    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        if WebIdlStore::get_template(scope, webidl::store::InterfaceId::HtmlFormElement).is_none() {
            webidl::dom::install_wave8(scope, false);
        }
    }
    rt
}

fn eval_json(rt: &mut BrowserJsRuntime, code: &str) -> serde_json::Value {
    let wrapped = format!("JSON.stringify((() => {{\n{code}\n}})())");
    let raw = rt
        .eval_to_string_script(&wrapped)
        .unwrap_or_else(|e| panic!("JS eval failed: {e}\ncode:\n{code}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("JSON parse failed ({e}): {raw}"))
}

trait EvalJsonExt {
    fn eval_to_string_script(&mut self, code: &str) -> Result<String, String>;
    fn drain_microtasks(&mut self);
}

impl EvalJsonExt for BrowserJsRuntime {
    fn eval_to_string_script(&mut self, code: &str) -> Result<String, String> {
        let val = self
            .inner()
            .execute_script("<webidl_forms_ce>", code.to_string())
            .map_err(|e| e.to_string())?;
        let ctx = self.inner().main_context();
        v8::scope_with_context!(scope, self.inner().v8_isolate(), ctx);
        let local = v8::Local::new(scope, val);
        Ok(local.to_rust_string_lossy(scope))
    }

    fn drain_microtasks(&mut self) {
        self.inner().v8_isolate().perform_microtask_checkpoint();
    }
}

#[tokio::test]
async fn slice_b_native_surface_inheritance_brands_and_worker_exclusion() {
    let mut rt = make_window_rt("<!doctype html><html><body></body></html>");
    let res = eval_json(
        &mut rt,
        r#"
        const formControls = [
            'HTMLFormElement', 'HTMLInputElement', 'HTMLButtonElement',
            'HTMLSelectElement', 'HTMLOptionElement', 'HTMLOptGroupElement',
            'HTMLTextAreaElement', 'HTMLLabelElement', 'HTMLFieldSetElement',
            'HTMLLegendElement', 'HTMLDataListElement', 'HTMLMeterElement',
            'HTMLProgressElement', 'HTMLOutputElement',
        ];
        const all19 = [
            ...formControls,
            'ValidityState', 'HTMLFormControlsCollection',
            'HTMLOptionsCollection', 'RadioNodeList', 'CustomElementRegistry',
        ];
        const badNative = [];
        for (const n of [...all19, 'Option']) {
            const c = globalThis[n];
            if (typeof c !== 'function' || !Function.prototype.toString.call(c).includes('[native code]')) {
                badNative.push(n);
            }
        }
        const protoOk = {
            form: Object.getPrototypeOf(HTMLFormElement.prototype) === HTMLElement.prototype,
            input: Object.getPrototypeOf(HTMLInputElement.prototype) === HTMLElement.prototype,
            fcc: Object.getPrototypeOf(HTMLFormControlsCollection.prototype) === HTMLCollection.prototype,
            hoc: Object.getPrototypeOf(HTMLOptionsCollection.prototype) === HTMLCollection.prototype,
            rnl: Object.getPrototypeOf(RadioNodeList.prototype) === NodeList.prototype,
            validity: Object.getPrototypeOf(ValidityState.prototype) === Object.prototype,
            cer: Object.getPrototypeOf(CustomElementRegistry.prototype) === Object.prototype,
            optProtoEq: Option.prototype === HTMLOptionElement.prototype,
        };
        const optProtoDesc = Object.getOwnPropertyDescriptor(Option, 'prototype');
        const ceDesc = Object.getOwnPropertyDescriptor(window, 'customElements');
        const illegalErrs = {};
        for (const n of ['HTMLFormElement', 'HTMLInputElement', 'ValidityState', 'HTMLFormControlsCollection', 'RadioNodeList', 'HTMLElement']) {
            try { new globalThis[n](); illegalErrs[n] = 'no-throw'; }
            catch (e) { illegalErrs[n] = e.name; }
        }
        try { Option(); illegalErrs.OptionCall = 'no-throw'; }
        catch (e) { illegalErrs.OptionCall = e.name; }
        const brandErrs = {};
        try { Object.getOwnPropertyDescriptor(HTMLFormElement.prototype, 'length').get.call({}); brandErrs.formLen = 'no-throw'; }
        catch (e) { brandErrs.formLen = e.name; }
        try { Object.getOwnPropertyDescriptor(ValidityState.prototype, 'valid').get.call({}); brandErrs.valid = 'no-throw'; }
        catch (e) { brandErrs.valid = e.name; }
        try { CustomElementRegistry.prototype.get.call({}, 'x-a'); brandErrs.cerGet = 'no-throw'; }
        catch (e) { brandErrs.cerGet = e.name; }
        const iters = {
            form: HTMLFormElement.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
            select: HTMLSelectElement.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
            fcc: HTMLFormControlsCollection.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
            hoc: HTMLOptionsCollection.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
            rnl: RadioNodeList.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
        };
        return {
            badNative,
            protoOk,
            optProtoDesc: {
                writable: optProtoDesc.writable,
                enumerable: optProtoDesc.enumerable,
                configurable: optProtoDesc.configurable,
            },
            optName: Option.name,
            optLen: Option.length,
            ceInst: window.customElements instanceof CustomElementRegistry,
            ceSameObj: window.customElements === window.customElements,
            ceDesc: { hasGet: typeof ceDesc.get === 'function', hasSet: typeof ceDesc.set === 'function', enumerable: ceDesc.enumerable, configurable: ceDesc.configurable },
            newCerOk: (new CustomElementRegistry()) instanceof CustomElementRegistry,
            illegalErrs,
            brandErrs,
            iters,
        };
        "#,
    );

    assert_eq!(res["badNative"], serde_json::json!([]));
    assert_eq!(res["protoOk"]["form"], true);
    assert_eq!(res["protoOk"]["input"], true);
    assert_eq!(res["protoOk"]["fcc"], true);
    assert_eq!(res["protoOk"]["hoc"], true);
    assert_eq!(res["protoOk"]["rnl"], true);
    assert_eq!(res["protoOk"]["validity"], true);
    assert_eq!(res["protoOk"]["cer"], true);
    assert_eq!(res["protoOk"]["optProtoEq"], true);
    assert_eq!(
        res["optProtoDesc"],
        serde_json::json!({ "writable": false, "enumerable": false, "configurable": false })
    );
    assert_eq!(res["optName"], "Option");
    assert_eq!(res["optLen"], 0);
    assert_eq!(res["ceInst"], true);
    assert_eq!(res["ceSameObj"], true);
    assert_eq!(
        res["ceDesc"],
        serde_json::json!({ "hasGet": true, "hasSet": false, "enumerable": true, "configurable": true })
    );
    assert_eq!(res["newCerOk"], true);
    assert_eq!(res["illegalErrs"]["HTMLFormElement"], "TypeError");
    assert_eq!(res["illegalErrs"]["ValidityState"], "TypeError");
    assert_eq!(res["illegalErrs"]["HTMLElement"], "TypeError");
    assert_eq!(res["illegalErrs"]["OptionCall"], "TypeError");
    assert_eq!(res["brandErrs"]["formLen"], "TypeError");
    assert_eq!(res["brandErrs"]["valid"], "TypeError");
    assert_eq!(res["brandErrs"]["cerGet"], "TypeError");
    assert_eq!(res["iters"]["form"], true);
    assert_eq!(res["iters"]["select"], true);
    assert_eq!(res["iters"]["fcc"], true);
    assert_eq!(res["iters"]["hoc"], true);
    assert_eq!(res["iters"]["rnl"], true);

    // Worker realm must exclude all 19 Window-only Slice B interfaces + Option + customElements.
    let mut worker_rt = JsRuntime::new(RuntimeOptions::default());
    {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), ctx);
        webidl::install_wave1(scope);
        webidl::install_wave3a(scope, true);
        webidl::install_wave3b(scope, true);
        webidl::dom::install_wave8(scope, true);
    }
    let leaked_val = worker_rt
        .execute_script(
            "<worker_check>",
            r#"JSON.stringify([
                'HTMLFormElement', 'HTMLInputElement', 'ValidityState',
                'HTMLFormControlsCollection', 'HTMLOptionsCollection',
                'RadioNodeList', 'CustomElementRegistry', 'Option', 'customElements'
            ].filter((k) => typeof globalThis[k] !== 'undefined'))"#,
        )
        .expect("worker script");
    let leaked_str = {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), ctx);
        v8::Local::new(scope, leaked_val).to_rust_string_lossy(scope)
    };
    assert_eq!(leaked_str, "[]");
}

#[tokio::test]
async fn form_controls_live_collections_radio_node_list_and_validity() {
    let html = r#"<!doctype html><html><body>
        <form id="f" action="/submit" method="POST">
            <label id="lbl" for="u">User</label>
            <input id="u" name="user" type="email" required value="bad-email">
            <input id="r1" name="choice" type="radio" value="a" checked>
            <input id="r2" name="choice" type="radio" value="b">
            <input id="n" name="num" type="number" min="2" max="10" step="2" value="4">
            <select id="sel" name="color">
                <option value="red">Red</option>
                <option value="blue" selected>Blue</option>
            </select>
            <textarea id="ta" name="bio" required>hello</textarea>
            <fieldset id="fs" name="grp"><legend id="leg">L</legend><button id="btn">Go</button></fieldset>
            <meter id="mt" min="0" max="10" value="15"></meter>
            <progress id="pr" max="100"></progress>
            <output id="out" for="u n">init</output>
            <datalist id="dl"><option value="x"></option></datalist>
        </form>
    </body></html>"#;
    let mut rt = make_window_rt(html);

    let res = eval_json(
        &mut rt,
        r#"
        const f = document.getElementById('f');
        const u = document.getElementById('u');
        const r1 = document.getElementById('r1');
        const r2 = document.getElementById('r2');
        const n = document.getElementById('n');
        const sel = document.getElementById('sel');
        const ta = document.getElementById('ta');
        const lbl = document.getElementById('lbl');
        const fs = document.getElementById('fs');
        const leg = document.getElementById('leg');
        const btn = document.getElementById('btn');
        const mt = document.getElementById('mt');
        const pr = document.getElementById('pr');
        const out = document.getElementById('out');
        const dl = document.getElementById('dl');

        const els = f.elements;
        const elsSame = f.elements === els;
        const elsIsFcc = els instanceof HTMLFormControlsCollection;
        const radios = els.namedItem('choice');
        const radiosIsRnl = radios instanceof RadioNodeList;
        const rnlVal1 = radios.value;
        radios.value = 'b';
        const rnlVal2 = radios.value;
        const radioMutual = { r1: r1.checked, r2: r2.checked };

        // Validity checks
        const emailBad = u.validity.typeMismatch && !u.validity.valid;
        let invalidFired = false;
        u.addEventListener('invalid', () => { invalidFired = true; });
        const checkBad = u.checkValidity();
        u.value = 'alice@example.com';
        const emailGood = u.validity.valid && u.checkValidity();
        u.setCustomValidity('nope');
        const customBad = u.validity.customError && u.validationMessage === 'nope';
        u.setCustomValidity('');

        // Number stepping
        n.stepUp(2);
        const afterStepUp = n.valueAsNumber;
        n.stepDown();
        const afterStepDown = n.valueAsNumber;

        // Select + HTMLOptionsCollection + new Option()
        const opt3 = new Option('Green', 'green', false, true);
        const opt3Inst = opt3 instanceof HTMLOptionElement;
        sel.options.add(opt3);
        const selAfterAdd = {
            len: sel.length,
            optsIsHoc: sel.options instanceof HTMLOptionsCollection,
            optsSame: sel.options === sel.options,
            selIdx: sel.selectedIndex,
            selVal: sel.value,
            opt3Idx: opt3.index,
            spreadLen: [...sel].length,
        };
        sel.options.remove(0);
        const lenAfterRemove = sel.options.length;

        // TextArea selection + setRangeText
        ta.setSelectionRange(0, 5, 'forward');
        ta.setRangeText('world', 0, 5, 'select');
        const taRes = { val: ta.value, def: ta.defaultValue, len: ta.textLength, s: ta.selectionStart, e: ta.selectionEnd };

        // Label, FieldSet, Legend, DataList, Meter, Progress, Output
        const misc = {
            lblCtrl: lbl.control === u,
            lblForm: lbl.form === f,
            uLabels: u.labels.length,
            fsType: fs.type,
            fsElsLen: fs.elements.length,
            legForm: leg.form === f,
            btnType: btn.type,
            dlLen: dl.options.length,
            mtVal: mt.value,
            prPosInit: pr.position,
            outFor: out.htmlFor instanceof DOMTokenList && out.htmlFor.contains('n'),
        };
        pr.value = 25;
        misc.prPosSet = pr.position;

        // Form submit -> _chromia.__pendingNavigation
        f.submit();
        const nav = globalThis._chromia && globalThis._chromia.__pendingNavigation;

        // Form reset restores defaultValue
        f.reset();
        const resetOk = u.value === 'bad-email' && ta.value === 'hello';

        return {
            elsSame, elsIsFcc, radiosIsRnl, rnlVal1, rnlVal2, radioMutual,
            emailBad, invalidFired, checkBad, emailGood, customBad,
            afterStepUp, afterStepDown, opt3Inst, selAfterAdd, lenAfterRemove,
            taRes, misc,
            navMethod: nav && nav.method,
            navBodyHasUser: !!(nav && nav.body && nav.body.includes('user=alice%40example.com')),
            navBodyHasChoice: !!(nav && nav.body && nav.body.includes('choice=b')),
            resetOk,
        };
        "#,
    );

    assert_eq!(res["elsSame"], true);
    assert_eq!(res["elsIsFcc"], true);
    assert_eq!(res["radiosIsRnl"], true);
    assert_eq!(res["rnlVal1"], "a");
    assert_eq!(res["rnlVal2"], "b");
    assert_eq!(
        res["radioMutual"],
        serde_json::json!({ "r1": false, "r2": true })
    );
    assert_eq!(res["emailBad"], true);
    assert_eq!(res["invalidFired"], true);
    assert_eq!(res["checkBad"], false);
    assert_eq!(res["emailGood"], true);
    assert_eq!(res["customBad"], true);
    assert_eq!(res["afterStepUp"], 8.0);
    assert_eq!(res["afterStepDown"], 6.0);
    assert_eq!(res["opt3Inst"], true);
    assert_eq!(res["selAfterAdd"]["len"], 3);
    assert_eq!(res["selAfterAdd"]["optsIsHoc"], true);
    assert_eq!(res["selAfterAdd"]["optsSame"], true);
    assert_eq!(res["selAfterAdd"]["selIdx"], 2);
    assert_eq!(res["selAfterAdd"]["selVal"], "green");
    assert_eq!(res["selAfterAdd"]["opt3Idx"], 2);
    assert_eq!(res["selAfterAdd"]["spreadLen"], 3);
    assert_eq!(res["lenAfterRemove"], 2);
    assert_eq!(
        res["taRes"],
        serde_json::json!({ "val": "world", "def": "hello", "len": 5, "s": 0, "e": 5 })
    );
    assert_eq!(res["misc"]["lblCtrl"], true);
    assert_eq!(res["misc"]["lblForm"], true);
    assert_eq!(res["misc"]["uLabels"], 1);
    assert_eq!(res["misc"]["fsType"], "fieldset");
    assert_eq!(res["misc"]["fsElsLen"], 1);
    assert_eq!(res["misc"]["legForm"], true);
    assert_eq!(res["misc"]["btnType"], "submit");
    assert_eq!(res["misc"]["dlLen"], 1);
    assert_eq!(res["misc"]["mtVal"], 10.0);
    assert_eq!(res["misc"]["prPosInit"], -1.0);
    assert_eq!(res["misc"]["prPosSet"], 0.25);
    assert_eq!(res["misc"]["outFor"], true);
    assert_eq!(res["navMethod"], "POST");
    assert_eq!(res["navBodyHasUser"], true);
    assert_eq!(res["navBodyHasChoice"], true);
    assert_eq!(res["resetOk"], true);
}

#[tokio::test]
async fn custom_elements_es6_construction_stack_lifecycle_and_reset() {
    let mut rt = make_window_rt(
        "<!doctype html><html><body><x-card data-k=\"init\"></x-card></body></html>",
    );
    let res = eval_json(
        &mut rt,
        r#"
        const log = [];
        const whenP = customElements.whenDefined('x-card');
        let whenResolved = null;
        whenP.then((c) => { whenResolved = c; });

        class XCard extends HTMLElement {
            static get observedAttributes() { return ['data-k']; }
            constructor() {
                super();
                this.inited = true;
                log.push('ctor');
            }
            connectedCallback() { log.push('connected'); }
            disconnectedCallback() { log.push('disconnected'); }
            attributeChangedCallback(name, oldV, newV) {
                log.push(`attr:${name}:${oldV}->${newV}`);
            }
        }

        class Unreg extends HTMLElement {}
        let unregErr = null;
        try { new Unreg(); } catch (e) { unregErr = e.name; }

        let badNameErr = null;
        try { customElements.define('NotValid', XCard); } catch (e) { badNameErr = e.name; }

        customElements.define('x-card', XCard);

        let dupNameErr = null;
        try { customElements.define('x-card', class Other extends HTMLElement {}); }
        catch (e) { dupNameErr = e.name; }

        const created = new XCard();
        const existing = document.querySelector('x-card');

        const scoped = new CustomElementRegistry();
        class ScopedEl extends HTMLElement {}
        scoped.define('scoped-el', ScopedEl);

        return {
            unregErr,
            badNameErr,
            dupNameErr,
            getEq: customElements.get('x-card') === XCard,
            getNameEq: customElements.getName(XCard) === 'x-card',
            getNameMissing: customElements.getName(Unreg),
            existingUpgraded: existing instanceof XCard && existing.inited === true,
            createdOk: created instanceof XCard && created instanceof HTMLElement
                && created.tagName === 'X-CARD' && created.inited === true,
            scopedIsolated: scoped.get('scoped-el') === ScopedEl
                && customElements.get('scoped-el') === undefined,
            log,
        };
        "#,
    );

    assert_eq!(res["unregErr"], "TypeError");
    assert_eq!(res["badNameErr"], "SyntaxError");
    assert_eq!(res["dupNameErr"], "NotSupportedError");
    assert_eq!(res["getEq"], true);
    assert_eq!(res["getNameEq"], true);
    assert!(res["getNameMissing"].is_null());
    assert_eq!(res["existingUpgraded"], true);
    assert_eq!(res["createdOk"], true);
    assert_eq!(res["scopedIsolated"], true);
    assert_eq!(
        res["log"],
        serde_json::json!(["ctor", "attr:data-k:null->init", "connected", "ctor"])
    );

    rt.drain_microtasks();
    let async_res = eval_json(
        &mut rt,
        r#"
        let resolvedSame = false;
        let badRejected = null;
        customElements.whenDefined('x-card').then((c) => { resolvedSame = (c === customElements.get('x-card')); });
        customElements.whenDefined('div').catch((e) => { badRejected = e.name; });
        globalThis.__ceCheck = () => ({ resolvedSame, badRejected });
        return true;
        "#,
    );
    assert_eq!(async_res, true);
    rt.drain_microtasks();
    let settled = eval_json(&mut rt, "return globalThis.__ceCheck();");
    assert_eq!(settled["resolvedSame"], true);
    assert_eq!(settled["badRejected"], "SyntaxError");

    // Warm reuse reset clears `window.customElements` so names can be redefined cleanly.
    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        webidl::dom::reset_wave8_for_reuse(scope);
    }
    let after_reset = eval_json(
        &mut rt,
        r#"
        const before = customElements.get('x-card');
        class XCard2 extends HTMLElement {}
        customElements.define('x-card', XCard2);
        return { beforeUndefined: before === undefined, afterName: customElements.get('x-card').name };
        "#,
    );
    assert_eq!(after_reset["beforeUndefined"], true);
    assert_eq!(after_reset["afterName"], "XCard2");
}

#[tokio::test]
async fn child_realm_isolation_and_100_graph_cyclic_gc_reclamation() {
    let mut rt = make_window_rt("<!doctype html><html><body></body></html>");
    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);
        let child_distinct = {
            let cs = &mut v8::ContextScope::new(scope, child_ctx);
            webidl::install_in_current_context(cs);
            let src = v8::String::new(
                cs,
                "typeof HTMLFormElement === 'function' && typeof Option === 'function' \
                 && customElements instanceof CustomElementRegistry \
                 && (new Option('a', 'b')) instanceof HTMLOptionElement",
            )
            .unwrap();
            let script = v8::Script::compile(cs, src, None).unwrap();
            script.run(cs).unwrap().boolean_value(cs)
        };
        assert!(
            child_distinct,
            "child realm must expose Slice B constructors + Option + customElements"
        );
        let main_global = scope.get_current_context().global(scope);
        let k_cer = v8::String::new(scope, "CustomElementRegistry").unwrap();
        let k_opt = v8::String::new(scope, "Option").unwrap();
        let k_ce = v8::String::new(scope, "customElements").unwrap();
        assert!(
            !main_global
                .get(scope, k_cer.into())
                .unwrap()
                .strict_equals(child_global.get(scope, k_cer.into()).unwrap())
        );
        assert!(
            !main_global
                .get(scope, k_opt.into())
                .unwrap()
                .strict_equals(child_global.get(scope, k_opt.into()).unwrap())
        );
        assert!(
            !main_global
                .get(scope, k_ce.into())
                .unwrap()
                .strict_equals(child_global.get(scope, k_ce.into()).unwrap())
        );

        for _ in 0..3 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };

    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        let mut form_ids = Vec::with_capacity(100);
        let mut sel_ids = Vec::with_capacity(100);
        {
            let op = JsRuntime::op_state_from(scope);
            let mut b = op.borrow_mut();
            let ds = b.borrow_mut::<chromia::js_runtime::state::DomState>();
            for _ in 0..100 {
                let fid = ds
                    .dom
                    .create_element(QualName::with_ns(HTML_NS, "form"), Vec::new())
                    .to_raw();
                let sid = ds
                    .dom
                    .create_element(QualName::with_ns(HTML_NS, "select"), Vec::new())
                    .to_raw();
                form_ids.push(fid);
                sel_ids.push(sid);
            }
        }
        for i in 0..100 {
            let fcc =
                webidl::collections::new_form_controls_collection(scope, form_ids[i]).unwrap();
            let hoc = webidl::collections::new_options_collection(scope, sel_ids[i]).unwrap();
            let rnl =
                webidl::collections::new_radio_node_list(scope, &[fcc.into(), hoc.into()]).unwrap();
            let k = v8::String::new(scope, "_cyc").unwrap();
            fcc.set(scope, k.into(), rnl.into());
            hoc.set(scope, k.into(), fcc.into());
            rnl.set(scope, k.into(), hoc.into());
        }
    }
    let _ = eval_json(
        &mut rt,
        r#"
        for (let i = 0; i < 100; i++) {
            const reg = new CustomElementRegistry();
            class CycleEl extends HTMLElement {}
            reg.define(`cyc-${i}`, CycleEl);
            const p = reg.whenDefined(`pend-${i}`);
            reg._cyc = { CycleEl, p, opt: new Option(`t${i}`, `v${i}`) };
        }
        return true;
        "#,
    );

    let after = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), ctx);
        for _ in 0..6 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };
    assert!(
        after <= baseline + 16,
        "100 cyclic Slice B graphs leaked native objects: baseline={baseline}, after={after}"
    );
}

#[tokio::test]
async fn round1_review_regressions() {
    let mut rt = make_window_rt(
        r#"<!doctype html><html><body>
            <x-set data-s="v1"></x-set>
            <x-throw></x-throw>
            <x-diff></x-diff>
            <form id="rf" action="/go" method="POST">
                <input id="ri" name="keep" value="ok">
                <input id="rstep" type="number" step="any" value="5">
                <fieldset disabled>
                    <legend><input name="in_legend" value="yes"></legend>
                    <input name="blocked" value="secret">
                </fieldset>
                <output id="ro">orig-out</output>
                <select id="rsel"><option value="b">B</option></select>
            </form>
        </body></html>"#,
    );

    let res = eval_json(
        &mut rt,
        r#"
        // 1. P0: observedAttributes uses [Symbol.iterator] (Set, non-iterable, throwing iterator, Symbol item)
        const setLog = [];
        class XSet extends HTMLElement {
            static get observedAttributes() { return new Set(['data-s']); }
            attributeChangedCallback(n, o, v) { setLog.push(`${n}:${o}->${v}`); }
        }
        customElements.define('x-set', XSet);
        document.querySelector('x-set').setAttribute('data-s', 'v2');

        const catchErr = (fn) => { try { fn(); return null; } catch (e) { return e.name; } };
        const nonIterErr = catchErr(() => customElements.define('x-ni', class extends HTMLElement {
            static get observedAttributes() { return {}; }
            attributeChangedCallback() {}
        }));
        const throwIterErr = catchErr(() => customElements.define('x-ti', class extends HTMLElement {
            static get observedAttributes() { return { [Symbol.iterator]() { throw new RangeError('boom'); } }; }
            attributeChangedCallback() {}
        }));
        const symItemErr = catchErr(() => customElements.define('x-si', class extends HTMLElement {
            static get observedAttributes() { return [Symbol('bad')]; }
            attributeChangedCallback() {}
        }));
        const failedNotRegistered = customElements.get('x-ni') === undefined
            && customElements.get('x-ti') === undefined
            && customElements.get('x-si') === undefined;

        // 2. P1: Failed CE upgrade restores prior prototype & rejects constructor returning wrong object
        const xThrowEl = document.querySelector('x-throw');
        class XThrow extends HTMLElement {
            constructor() { super(); throw new Error('ctor-fail'); }
        }
        customElements.define('x-throw', XThrow);
        const throwProtoRestored = Object.getPrototypeOf(xThrowEl) === HTMLElement.prototype
            && !(xThrowEl instanceof XThrow);
        const nextNewStillThrowsUserErr = catchErr(() => new XThrow());

        const xDiffEl = document.querySelector('x-diff');
        class XDiff extends HTMLElement {
            constructor() { super(); return {}; }
        }
        customElements.define('x-diff', XDiff);
        const diffProtoRestored = Object.getPrototypeOf(xDiffEl) === HTMLElement.prototype
            && !(xDiffEl instanceof XDiff);

        // 3. P1: <output> reset restores textContent & defaultValue; disabled <fieldset> excluded from submit
        const rf = document.getElementById('rf');
        const ro = document.getElementById('ro');
        ro.value = 'mutated';
        const outMut = { v: ro.value, d: ro.defaultValue };
        rf.reset();
        const outReset = { v: ro.value, d: ro.defaultValue, tc: ro.textContent };

        rf.submit();
        const navBody = (globalThis._chromia && globalThis._chromia.__pendingNavigation && globalThis._chromia.__pendingNavigation.body) || '';

        // 4. P1: setRangeText Symbol/invalid enum, step="any" InvalidStateError, select before coercion & cap
        const ri = document.getElementById('ri');
        const rangeSymErr = catchErr(() => ri.setRangeText('zz', 0, 1, Symbol()));
        const rangeBadEnumErr = catchErr(() => ri.setRangeText('zz', 0, 1, 'invalid-mode'));
        const riUnchanged = ri.value === 'ok';

        const rstep = document.getElementById('rstep');
        const stepAnyUpErr = catchErr(() => rstep.stepUp());
        const stepAnyDownErr = catchErr(() => rstep.stepDown());

        const rsel = document.getElementById('rsel');
        rsel.add(new Option('A', 'a'), { valueOf() { return 0; } });
        const firstValAfterObjBefore = rsel.options[0].value;
        const beforeThrowErr = catchErr(() => rsel.add(new Option('C', 'c'), { valueOf() { throw new RangeError('b'); } }));
        rsel.options.length = 25000;
        const cappedLen = rsel.options.length;

        return {
            setLog, nonIterErr, throwIterErr, symItemErr, failedNotRegistered,
            throwProtoRestored, nextNewStillThrowsUserErr, diffProtoRestored,
            outMut, outReset,
            submitHasKeep: navBody.includes('keep=ok'),
            submitHasLegend: navBody.includes('in_legend=yes'),
            submitOmitsBlocked: !navBody.includes('blocked=secret'),
            rangeSymErr, rangeBadEnumErr, riUnchanged,
            stepAnyUpErr, stepAnyDownErr,
            firstValAfterObjBefore, beforeThrowErr, cappedLen,
        };
        "#,
    );

    assert_eq!(
        res["setLog"],
        serde_json::json!(["data-s:null->v1", "data-s:v1->v2"])
    );
    assert_eq!(res["nonIterErr"], "TypeError");
    assert_eq!(res["throwIterErr"], "RangeError");
    assert_eq!(res["symItemErr"], "TypeError");
    assert_eq!(res["failedNotRegistered"], true);
    assert_eq!(res["throwProtoRestored"], true);
    assert_eq!(res["nextNewStillThrowsUserErr"], "Error");
    assert_eq!(res["diffProtoRestored"], true);
    assert_eq!(
        res["outMut"],
        serde_json::json!({ "v": "mutated", "d": "orig-out" })
    );
    assert_eq!(
        res["outReset"],
        serde_json::json!({ "v": "orig-out", "d": "orig-out", "tc": "orig-out" })
    );
    assert_eq!(res["submitHasKeep"], true);
    assert_eq!(res["submitHasLegend"], true);
    assert_eq!(res["submitOmitsBlocked"], true);
    assert_eq!(res["rangeSymErr"], "TypeError");
    assert_eq!(res["rangeBadEnumErr"], "TypeError");
    assert_eq!(res["riUnchanged"], true);
    assert_eq!(res["stepAnyUpErr"], "InvalidStateError");
    assert_eq!(res["stepAnyDownErr"], "InvalidStateError");
    assert_eq!(res["firstValAfterObjBefore"], "a");
    assert_eq!(res["beforeThrowErr"], "RangeError");
    assert_eq!(res["cappedLen"], 10000);
}
