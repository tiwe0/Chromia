//! Tests for native `Element` descriptors, Chrome 148 placement, HTML
//! manipulation, CSS queries, mixins, Shadow DOM, Taffy layout/scroll/animate,
//! child realms, Worker exclusion, and 100-graph cyclic GC reclamation.

use crate::{eval_json, page_with_html};
use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::runtime::{create_worker_runtime, BrowserRuntimeOptions};
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets;
use deno_core::v8;
use serde_json::Value;

#[tokio::test]
async fn element_attr_descriptors_brand_checks_and_chrome_placement() {
    let mut page =
        page_with_html("<!DOCTYPE html><html><body><div id='d'></div></body></html>").await;

    let v = eval_json(
        &mut page,
        r#"(() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name + ': ' + e.message; }
            }
            const ctors = {};
            for (const name of ['Element', 'Attr', 'NamedNodeMap', 'DOMStringMap']) {
                const C = window[name];
                const d = Object.getOwnPropertyDescriptor(window, name);
                const tag = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
                ctors[name] = {
                    isFn: typeof C === 'function',
                    len: C.length,
                    native: C.toString().includes('[native code]'),
                    globalDesc: { w: d.writable, e: d.enumerable, c: d.configurable },
                    tagVal: tag.value,
                    tagDesc: { w: tag.writable, e: tag.enumerable, c: tag.configurable },
                    newErr: errName(() => new C()),
                };
            }

            const inherit = {
                elementInheritsNode: Object.getPrototypeOf(Element) === Node,
                elementProtoInheritsNode: Object.getPrototypeOf(Element.prototype) === Node.prototype,
                attrInheritsNode: Object.getPrototypeOf(Attr) === Node,
                attrProtoInheritsNode: Object.getPrototypeOf(Attr.prototype) === Node.prototype,
            };

            const placement = {
                noStyleOnElement: !Object.prototype.hasOwnProperty.call(Element.prototype, 'style'),
                noDatasetOnElement: !Object.prototype.hasOwnProperty.call(Element.prototype, 'dataset'),
                noFocusOnElement: !Object.prototype.hasOwnProperty.call(Element.prototype, 'focus'),
                noBlurOnElement: !Object.prototype.hasOwnProperty.call(Element.prototype, 'blur'),
                classListHasSetter: typeof Object.getOwnPropertyDescriptor(Element.prototype, 'classList').set === 'function',
            };

            const brand = {
                elTagName: errName(() => Object.getOwnPropertyDescriptor(Element.prototype, 'tagName').get.call({})),
                elGetAttr: errName(() => Element.prototype.getAttribute.call({}, 'id')),
                attrValue: errName(() => Object.getOwnPropertyDescriptor(Attr.prototype, 'value').get.call({})),
                nnmLength: errName(() => Object.getOwnPropertyDescriptor(NamedNodeMap.prototype, 'length').get.call({})),
                nnmItem: errName(() => NamedNodeMap.prototype.item.call({}, 0)),
            };

            const arities = {
                getAttribute: Element.prototype.getAttribute.length,
                setAttribute: Element.prototype.setAttribute.length,
                setAttributeNS: Element.prototype.setAttributeNS.length,
                toggleAttribute: Element.prototype.toggleAttribute.length,
                attachShadow: Element.prototype.attachShadow.length,
                insertAdjacentHTML: Element.prototype.insertAdjacentHTML.length,
                querySelector: Element.prototype.querySelector.length,
                scrollTo: Element.prototype.scrollTo.length,
                animate: Element.prototype.animate.length,
                nnmGetNamedItemNS: NamedNodeMap.prototype.getNamedItemNS.length,
            };

            const d = document.getElementById('d');
            const cl1 = d.classList;
            d.classList = 'alpha beta';
            const clPutForwards = d.className === 'alpha beta'
                && d.classList === cl1
                && cl1.contains('alpha')
                && cl1.contains('beta');

            return JSON.stringify({ ctors, inherit, placement, brand, arities, clPutForwards });
        })()"#,
    );

    for name in ["Element", "Attr", "NamedNodeMap", "DOMStringMap"] {
        assert_eq!(v["ctors"][name]["isFn"], true, "{name}");
        assert_eq!(v["ctors"][name]["len"], 0, "{name}");
        assert_eq!(v["ctors"][name]["native"], true, "{name}");
        assert_eq!(
            v["ctors"][name]["globalDesc"],
            serde_json::json!({ "w": true, "e": false, "c": true })
        );
        assert_eq!(v["ctors"][name]["tagVal"], name);
        assert_eq!(
            v["ctors"][name]["tagDesc"],
            serde_json::json!({ "w": false, "e": false, "c": true })
        );
        assert!(
            v["ctors"][name]["newErr"]
                .as_str()
                .unwrap()
                .starts_with("TypeError:"),
            "{name}: {}",
            v["ctors"][name]["newErr"]
        );
    }

    assert_eq!(
        v["inherit"],
        serde_json::json!({
            "elementInheritsNode": true,
            "elementProtoInheritsNode": true,
            "attrInheritsNode": true,
            "attrProtoInheritsNode": true,
        })
    );
    assert_eq!(
        v["placement"],
        serde_json::json!({
            "noStyleOnElement": true,
            "noDatasetOnElement": true,
            "noFocusOnElement": true,
            "noBlurOnElement": true,
            "classListHasSetter": true,
        })
    );
    for key in [
        "elTagName",
        "elGetAttr",
        "attrValue",
        "nnmLength",
        "nnmItem",
    ] {
        assert!(
            v["brand"][key]
                .as_str()
                .unwrap()
                .contains("Illegal invocation"),
            "brand check '{key}' got {}",
            v["brand"][key]
        );
    }
    assert_eq!(
        v["arities"],
        serde_json::json!({
            "getAttribute": 1,
            "setAttribute": 2,
            "setAttributeNS": 3,
            "toggleAttribute": 1,
            "attachShadow": 1,
            "insertAdjacentHTML": 2,
            "querySelector": 1,
            "scrollTo": 0,
            "animate": 1,
            "nnmGetNamedItemNS": 2,
        })
    );
    assert_eq!(v["clPutForwards"], true);
}

#[tokio::test]
async fn element_html_manipulation_selectors_mixins_and_shadow_dom() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body>
            <section id="root" class="outer">
                <div id="mid" class="card active">
                    <span id="leaf" class="item active">hi</span>
                </div>
            </section>
            <svg id="svg" viewBox="0 0 10 10"><rect id="r1" width="5" height="5"></rect></svg>
            <div id="host-open"></div>
            <div id="host-closed"></div>
        </body></html>"#,
    )
    .await;

    let v = eval_json(
        &mut page,
        r#"(() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const root = document.getElementById('root');
            const mid = document.getElementById('mid');
            const leaf = document.getElementById('leaf');
            const svg = document.getElementById('svg');

            const identity = {
                divTag: mid.tagName,
                divLocal: mid.localName,
                divNs: mid.namespaceURI,
                svgTag: svg.tagName,
                svgNs: svg.namespaceURI,
            };

            const xlink = 'http://www.w3.org/1999/xlink';
            svg.setAttributeNS(xlink, 'xlink:href', '#icon');
            const nsAttr = {
                has: svg.hasAttributeNS(xlink, 'href'),
                val: svg.getAttributeNS(xlink, 'href'),
                badNameErr: errName(() => mid.setAttribute('bad name', '1')),
            };
            svg.removeAttributeNS(xlink, 'href');
            const nsRemoved = !svg.hasAttributeNS(xlink, 'href');

            const qAll = root.querySelectorAll('.active');
            const byTagStar = root.getElementsByTagName('*');
            const byClassTwo = root.getElementsByClassName('active item');
            const byNsSvg = svg.getElementsByTagNameNS('http://www.w3.org/2000/svg', 'rect');
            const queries = {
                qsId: root.querySelector('#leaf').id,
                qsaIsNodeList: qAll instanceof NodeList,
                qsaIds: [...qAll].map((e) => e.id),
                matchesCard: mid.matches('.card.active'),
                webkitMatches: mid.webkitMatchesSelector('div#mid'),
                closestOuter: leaf.closest('.outer').id,
                closestSelf: leaf.closest('span').id,
                invalidSelErr: errName(() => root.querySelector('div[')),
                starCount: byTagStar.length,
                byTagIsHC: byTagStar instanceof HTMLCollection,
                byClassLen: byClassTwo.length,
                byClassId: byClassTwo[0].id,
                byNsLen: byNsSvg.length,
                byNsId: byNsSvg[0].id,
            };

            const box = document.createElement('div');
            box.id = 'box';
            root.append(box);
            box.innerHTML = '<b id="b1">one</b>';
            const innerBefore = box.innerHTML;
            box.insertAdjacentHTML('afterbegin', '<i id="i0">zero</i>');
            box.insertAdjacentHTML('beforeend', '<u id="u2">two</u>');
            const adjEl = document.createElement('em');
            adjEl.id = 'em-before';
            box.insertAdjacentElement('beforebegin', adjEl);
            box.insertAdjacentText('afterend', 'tail');
            const adjBadPos = errName(() => box.insertAdjacentHTML('middle', '<p></p>'));
            const boxChildIds = [...box.children].map((e) => e.id);
            const boxCount = box.childElementCount;
            const boxFirstLast = [box.firstElementChild.id, box.lastElementChild.id];
            const boxSibs = [box.previousElementSibling.id, adjEl.nextElementSibling.id];

            const p1 = document.createElement('p'); p1.id = 'p1';
            const p2 = document.createElement('p'); p2.id = 'p2';
            box.replaceChildren(p1, 'txt', p2);
            const afterReplace = [...box.children].map((e) => e.id);
            const p0 = document.createElement('p'); p0.id = 'p0';
            p1.before(p0);
            const p3 = document.createElement('p'); p3.id = 'p3';
            p2.after(p3);
            const pMid = document.createElement('p'); pMid.id = 'pMid';
            p1.replaceWith(pMid);
            p3.remove();
            const afterMixins = [...box.children].map((e) => e.id);

            box.innerHTML = null;
            const afterNullHtml = box.innerHTML;
            box.outerHTML = '<article id="replaced">done</article>';
            const replacedFound = root.querySelector('#replaced') !== null && root.querySelector('#box') === null;
            const docOuterErr = errName(() => { document.documentElement.outerHTML = '<div></div>'; });

            const hostOpen = document.getElementById('host-open');
            const srOpen = hostOpen.attachShadow({ mode: 'open' });
            srOpen.innerHTML = '<p class="sh">in-shadow</p>';
            const dupErr = errName(() => hostOpen.attachShadow({ mode: 'open' }));
            const badModeErr = errName(() => document.createElement('div').attachShadow({ mode: 'invalid' }));

            const hostCustom = document.createElement('div');
            const srCustom = hostCustom.attachShadow({
                mode: 'open',
                delegatesFocus: true,
                slotAssignment: 'manual',
            });
            const badSlotHost = document.createElement('div');
            const badSlotErr = errName(() => badSlotHost.attachShadow({ mode: 'open', slotAssignment: 'bogus' }));
            const throwInitErr = errName(() => document.createElement('div').attachShadow({
                mode: 'open',
                get delegatesFocus() { throw new RangeError('boom-df'); },
            }));

            const hostClosed = document.getElementById('host-closed');
            const srClosed = hostClosed.attachShadow({ mode: 'closed' });

            return JSON.stringify({
                identity,
                nsAttr,
                nsRemoved,
                queries,
                innerBefore,
                adjBadPos,
                boxChildIds,
                boxCount,
                boxFirstLast,
                boxSibs,
                afterReplace,
                afterMixins,
                afterNullHtml,
                replacedFound,
                docOuterErr,
                shadowOpenSame: hostOpen.shadowRoot === srOpen,
                shadowHostSame: srOpen.host === hostOpen,
                shadowDefaults: [srOpen.delegatesFocus, srOpen.slotAssignment],
                shadowCustom: [srCustom.delegatesFocus, srCustom.slotAssignment],
                badSlotErr,
                badSlotNoRoot: badSlotHost.shadowRoot === null,
                throwInitErr,
                shadowClosedHidden: hostClosed.shadowRoot === null && srClosed.mode === 'closed',
                dupErr,
                badModeErr,
            });
        })()"#,
    );

    assert_eq!(
        v["identity"],
        serde_json::json!({
            "divTag": "DIV",
            "divLocal": "div",
            "divNs": "http://www.w3.org/1999/xhtml",
            "svgTag": "svg",
            "svgNs": "http://www.w3.org/2000/svg",
        })
    );
    assert_eq!(
        v["nsAttr"],
        serde_json::json!({ "has": true, "val": "#icon", "badNameErr": "InvalidCharacterError" })
    );
    assert_eq!(v["nsRemoved"], true);
    assert_eq!(
        v["queries"],
        serde_json::json!({
            "qsId": "leaf",
            "qsaIsNodeList": true,
            "qsaIds": ["mid", "leaf"],
            "matchesCard": true,
            "webkitMatches": true,
            "closestOuter": "root",
            "closestSelf": "leaf",
            "invalidSelErr": "SyntaxError",
            "starCount": 2,
            "byTagIsHC": true,
            "byClassLen": 1,
            "byClassId": "leaf",
            "byNsLen": 1,
            "byNsId": "r1",
        })
    );
    assert_eq!(v["innerBefore"], "<b id=\"b1\">one</b>");
    assert_eq!(v["adjBadPos"], "SyntaxError");
    assert_eq!(v["boxChildIds"], serde_json::json!(["i0", "b1", "u2"]));
    assert_eq!(v["boxCount"], 3);
    assert_eq!(v["boxFirstLast"], serde_json::json!(["i0", "u2"]));
    assert_eq!(v["boxSibs"], serde_json::json!(["em-before", "box"]));
    assert_eq!(v["afterReplace"], serde_json::json!(["p1", "p2"]));
    assert_eq!(v["afterMixins"], serde_json::json!(["p0", "pMid", "p2"]));
    assert_eq!(v["afterNullHtml"], "");
    assert_eq!(v["replacedFound"], true);
    assert_eq!(v["docOuterErr"], "NoModificationAllowedError");
    assert_eq!(v["shadowOpenSame"], true);
    assert_eq!(v["shadowHostSame"], true);
    assert_eq!(v["shadowDefaults"], serde_json::json!([false, "named"]));
    assert_eq!(v["shadowCustom"], serde_json::json!([true, "manual"]));
    assert_eq!(v["badSlotErr"], "TypeError");
    assert_eq!(v["badSlotNoRoot"], true);
    assert_eq!(v["throwInitErr"], "RangeError");
    assert_eq!(v["shadowClosedHidden"], true);
    assert_eq!(v["dupErr"], "NotSupportedError");
    assert_eq!(v["badModeErr"], "TypeError");
}

#[tokio::test]
async fn element_taffy_layout_scroll_and_animation() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body style="margin:0">
            <div id="sized" style="width:240px;height:120px;">content</div>
        </body></html>"#,
    )
    .await;

    let v = eval_json(
        &mut page,
        r#"(() => {
            const el = document.getElementById('sized');
            const rect = el.getBoundingClientRect();
            const rects = el.getClientRects();

            el.scrollTop = 45;
            el.scrollLeft = -10;
            const scrollAfterClamp = [el.scrollTop, el.scrollLeft];
            el.scrollTo({ top: 100, left: 25 });
            el.scrollBy(5, 15);
            const scrollAfterOps = [el.scrollTop, el.scrollLeft];
            el.scroll(0, 0);
            const scrollAfterReset = [el.scrollTop, el.scrollLeft];
            el.scrollIntoView({ behavior: 'smooth' });

            let topRead = false;
            let scrollThrowMsg = '';
            try {
                el.scrollTo({
                    get left() { throw new RangeError('boom-left'); },
                    get top() { topRead = true; return 10; },
                });
            } catch (e) {
                scrollThrowMsg = e.name + ':' + e.message;
            }
            let scrollByThrowMsg = '';
            try {
                el.scrollBy({
                    left: 5,
                    get top() { throw new RangeError('boom-top'); },
                });
            } catch (e) {
                scrollByThrowMsg = e.name + ':' + e.message;
            }

            const anim = el.animate([{ opacity: 0 }, { opacity: 1 }], 100);
            const animOk = typeof anim.cancel === 'function'
                && typeof anim.play === 'function'
                && typeof anim.pause === 'function'
                && typeof anim.finish === 'function'
                && anim.finished instanceof Promise;

            return JSON.stringify({
                isDomRect: rect instanceof DOMRect,
                width: rect.width,
                height: rect.height,
                isRectList: rects instanceof DOMRectList,
                rectsLen: rects.length,
                clientW: el.clientWidth,
                clientH: el.clientHeight,
                clientTopLeft: [el.clientTop, el.clientLeft],
                docClientMatchesWin: document.documentElement.clientWidth === window.innerWidth
                    && document.documentElement.clientHeight === window.innerHeight,
                scrollAfterClamp,
                scrollAfterOps,
                scrollAfterReset,
                topRead,
                scrollThrowMsg,
                scrollByThrowMsg,
                vis: el.checkVisibility(),
                animOk,
                animsLen: el.getAnimations().length,
            });
        })()"#,
    );

    assert_eq!(
        v,
        serde_json::json!({
            "isDomRect": true,
            "width": 240,
            "height": 120,
            "isRectList": true,
            "rectsLen": 1,
            "clientW": 240,
            "clientH": 120,
            "clientTopLeft": [0, 0],
            "docClientMatchesWin": true,
            "scrollAfterClamp": [45, 0],
            "scrollAfterOps": [115, 30],
            "scrollAfterReset": [0, 0],
            "topRead": false,
            "scrollThrowMsg": "RangeError:boom-left",
            "scrollByThrowMsg": "RangeError:boom-top",
            "vis": true,
            "animOk": true,
            "animsLen": 0,
        })
    );
}

#[tokio::test]
async fn element_attr_child_realm_worker_exclusion_and_gc_cycles() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;

    let leaked = eval_json(
        &mut page,
        r#"JSON.stringify(
            Object.getOwnPropertyNames(window).filter((k) =>
                k.startsWith('__bo_bind_dom_hooks')
                || k.startsWith('__bo_dom_')
                || k.startsWith('__bo_notify_mo')
            )
        )"#,
    );
    assert_eq!(leaked, serde_json::json!([]), "leaked hooks: {leaked}");

    let child_ok = {
        let rt = page.event_loop().runtime_mut().inner();
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = ["Element", "Attr", "NamedNodeMap", "DOMStringMap"]
            .into_iter()
            .all(|name| {
                let k = v8::String::new(scope, name).unwrap();
                let pv = parent_global.get(scope, k.into()).unwrap();
                let cv = child_global.get(scope, k.into()).unwrap();
                pv.is_function() && cv.is_function() && !pv.strict_equals(cv)
            });

        let cscope = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cscope,
            r#"!Object.getOwnPropertyNames(globalThis).some((k) => k.startsWith('__bo_'))
                && NamedNodeMap.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator]"#,
        )
        .unwrap();
        let script = v8::Script::compile(cscope, src, None).unwrap();
        let res = script.run(cscope).unwrap();
        distinct && res.boolean_value(cscope)
    };
    assert!(child_ok, "child realm distinctness & iterator check failed");

    let mut worker_rt = create_worker_runtime(Some(presets::chrome_160_macos()), false);
    let val = worker_rt
        .execute_script(
            "<worker-dom-el>",
            r#"JSON.stringify({
                Element: typeof globalThis.Element,
                Attr: typeof globalThis.Attr,
                NamedNodeMap: typeof globalThis.NamedNodeMap,
                DOMStringMap: typeof globalThis.DOMStringMap,
            })"#,
        )
        .expect("worker script");
    let raw = {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), &ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for name in ["Element", "Attr", "NamedNodeMap", "DOMStringMap"] {
        assert_eq!(parsed[name], "undefined", "Worker leak: {name}");
    }

    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            stealth_profile: Some(presets::chrome_160_macos()),
            ..Default::default()
        },
    );
    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };

    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const el = document.createElement('div');
                el.setAttribute('disabled', '');
                el.dataset.cycleKey = 'v' + i;
                const attrs = el.attributes;
                const a = el.getAttributeNode('disabled');
                const ds = el.dataset;
                const cl = el.classList;
                el._cyc = [attrs, a, ds, cl];
                attrs._el = el;
                a._el = el;
                ds._el = el;
                cl._el = el;
            }
        })()"#,
        Some("<gc-cycles>"),
    )
    .expect("cycle script");

    for _ in 0..5 {
        rt.collect_garbage();
    }

    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "expected 100 cyclic Element/Attr/NamedNodeMap/DOMStringMap/DOMTokenList graphs to be \
         reclaimed by V8 GC (baseline={baseline}, after_gc={after_gc})"
    );
}
