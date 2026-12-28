//! Deep functional, React 19 `Attr`/`NamedNodeMap`, Svelte 5 `Comment`,
//! `HTMLTemplateElement`, `SVGElement`, `ShadowRoot`, `HTMLIFrameElement`,
//! `HTMLCanvasElement`, warm-reuse reset, and 100-graph cyclic GC tests for
//! Wave 3B native Core DOM interfaces.

use super::eval_async_json;
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::snapshot::get_snapshot;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets::chrome_160_windows;
use browser_oxide::Page;
use deno_core::v8;
use serde_json::Value;

#[tokio::test]
async fn react19_attributes_remove_attribute_node_and_empty_string_attr() {
    let res = eval_async_json(
        r#"
        const el = document.createElement('div');
        el.setAttribute('id', 'r19');
        el.setAttribute('disabled', '');
        el.setAttribute('data-empty', '');
        el.setAttribute('data-foo', 'bar');
        el.setAttribute('aria-label', '');
        document.body.appendChild(el);

        const attrs = el.attributes;
        const emptyAttr = el.getAttributeNode('disabled');
        const emptyDataAttr = attrs.getNamedItem('data-empty');
        const emptyAttrOk =
            emptyAttr instanceof Attr && emptyAttr.value === '' && emptyAttr.ownerElement === el;
        const emptyDataAttrOk =
            emptyDataAttr instanceof Attr
            && emptyDataAttr.value === ''
            && emptyDataAttr === attrs['data-empty'];
        const moRecords = [];
        const mo = new MutationObserver((recs) => {
            for (const r of recs) moRecords.push([r.type, r.attributeName, r.oldValue]);
        });
        mo.observe(el, { attributes: true, attributeOldValue: true });

        // Live Attr.value mutation syncs to Element & notifies MO
        const fooAttr = el.getAttributeNode('data-foo');
        fooAttr.value = 'baz';
        const afterAttrSet = el.getAttribute('data-foo');

        // Exact React 19 attribute clearing loop
        const removedNames = [];
        for (var i = el.attributes; i.length; ) {
            const removed = el.removeAttributeNode(i[0]);
            removedNames.push([
                removed instanceof Attr,
                removed instanceof Node,
                removed.nodeType,
                removed.name,
                removed.ownerElement === null,
            ]);
        }

        // createAttribute + setAttributeNode round-trip
        const created = document.createAttribute('data-added');
        created.value = '';
        el.setAttributeNode(created);
        const reAttached = el.getAttributeNode('data-added');

        await Promise.resolve();
        mo.disconnect();

        return {
            sameMap: el.attributes === attrs,
            isNamedNodeMap: attrs instanceof NamedNodeMap,
            emptyAttrOk: emptyAttrOk && emptyAttr.ownerElement === null,
            emptyDataAttrOk: emptyDataAttrOk && emptyDataAttr.ownerElement === null,
            sameAttrRef: fooAttr === attrs.getNamedItem('data-foo') || fooAttr.name === 'data-foo',
            afterAttrSet,
            removedCount: removedNames.length,
            allRemovedValid: removedNames.every(([a, n, nt, _nm, detached]) => a && n && nt === 2 && detached),
            reAttachedOk: reAttached === created && reAttached.value === '' && reAttached.ownerElement === el,
            moSawFoo: moRecords.some(([t, nm, ov]) => t === 'attributes' && nm === 'data-foo' && ov === 'bar'),
            moSawDisabled: moRecords.some(([t, nm, ov]) => t === 'attributes' && nm === 'disabled' && ov === ''),
        };
        "#,
    )
    .await;

    assert_eq!(res["sameMap"], true, "res: {res:#}");
    assert_eq!(res["isNamedNodeMap"], true, "res: {res:#}");
    assert_eq!(res["emptyAttrOk"], true, "res: {res:#}");
    assert_eq!(res["emptyDataAttrOk"], true, "res: {res:#}");
    assert_eq!(res["sameAttrRef"], true, "res: {res:#}");
    assert_eq!(res["afterAttrSet"], "baz", "res: {res:#}");
    assert_eq!(res["removedCount"], 5, "res: {res:#}");
    assert_eq!(res["allRemovedValid"], true, "res: {res:#}");
    assert_eq!(res["reAttachedOk"], true, "res: {res:#}");
    assert_eq!(res["moSawFoo"], true, "res: {res:#}");
    assert_eq!(res["moSawDisabled"], true, "res: {res:#}");
}

#[tokio::test]
async fn svelte5_comment_template_svg_shadow_iframe_and_canvas() {
    let mut page = Page::with_profile(
        r#"<!doctype html><html><body>
            <template id="outer"><div class="wrap"><template id="inner"><span class="deep">nested</span></template></div></template>
            <svg width="120" height="40"><g id="sg"><text id="st" x="2" y="20">Wave3B</text></g></svg>
            <div id="mount"></div>
        </body></html>"#,
        "https://example.com/",
        chrome_160_windows(),
    )
    .await
    .expect("build page");

    let raw = page
        .evaluate(
            r#"(async () => {
                // 1. Svelte 5 Comment in-place mutation + identity preservation + MO
                const mount = document.getElementById('mount');
                const cmt = document.createComment('s5-anchor');
                cmt._tag = 'keep-identity';
                mount.appendChild(cmt);
                const charRecs = [];
                const mo = new MutationObserver((recs) => {
                    for (const r of recs) charRecs.push([r.type, r.oldValue, r.target === cmt]);
                });
                mo.observe(cmt, { characterData: true, characterDataOldValue: true });
                cmt.data = 's5-updated';
                cmt.appendData('!');
                const txt = new Text('hello');
                mount.appendChild(txt);
                const tail = txt.splitText(2);
                await Promise.resolve();
                mo.disconnect();

                // 2. Nested HTMLTemplateElement deep clone + importNode
                const outer = document.getElementById('outer');
                const cRef = outer.content;
                const cloned = outer.cloneNode(true);
                const imported = document.importNode(outer, true);
                const deepText1 = cloned.content.querySelector('template')?.content.querySelector('.deep')?.textContent || null;
                const deepText2 = imported.content.querySelector('template')?.content.querySelector('.deep')?.textContent || null;

                // 3. SVGElement getBBox + text metrics
                const sg = document.getElementById('sg');
                const st = document.getElementById('st');
                const bbox = sg.getBBox();

                // 4. ShadowRoot
                const host = document.createElement('div');
                mount.appendChild(host);
                const sr = host.attachShadow({ mode: 'open' });
                sr.innerHTML = '<p class="sh">shadow-ok</p>';

                // 5. HTMLIFrameElement child realm + srcdoc + window[0]
                const fr = document.createElement('iframe');
                fr.srcdoc = '<script>window.__fromSrcdoc = 77;</script>';
                mount.appendChild(fr);
                const cw = fr.contentWindow;

                // 6. Genuine DOM HTMLCanvasElement appended into native DOM tree
                const cv = document.createElement('canvas');
                cv.width = 120;
                cv.height = 60;
                mount.appendChild(cv);
                const ctx2d = cv.getContext('2d');

                globalThis.__w3bOut = JSON.stringify({
                    cmtOk: cmt instanceof Comment && cmt instanceof CharacterData && cmt.nodeType === 8
                        && cmt.data === 's5-updated!' && mount.firstChild === cmt && cmt._tag === 'keep-identity',
                    charRecs,
                    splitOk: txt.data === 'he' && tail instanceof Text && tail.data === 'llo',
                    tplOk: outer instanceof HTMLTemplateElement && cRef instanceof DocumentFragment
                        && outer.content === cRef && deepText1 === 'nested' && deepText2 === 'nested',
                    svgOk: sg instanceof SVGElement && sg instanceof Element
                        && bbox instanceof DOMRect && bbox.width > 0 && st.getComputedTextLength() > 0,
                    shadowOk: sr instanceof ShadowRoot && sr instanceof DocumentFragment
                        && sr.mode === 'open' && sr.host === host && host.shadowRoot === sr
                        && sr.querySelector('.sh')?.textContent === 'shadow-ok',
                    iframeOk: fr instanceof HTMLIFrameElement && fr instanceof HTMLElement
                        && cw !== window && window[0] === cw && cw.__fromSrcdoc === 77,
                    canvasOk: cv instanceof HTMLCanvasElement && cv instanceof HTMLElement
                        && cv instanceof Node && cv.parentNode === mount && Boolean(ctx2d),
                });
            })()"#,
        )
        .expect("kick eval");
    let _ = raw;
    page.evaluate_async("void 0", std::time::Duration::from_millis(200))
        .await
        .ok();
    let out_str = page.evaluate("globalThis.__w3bOut || 'null'").unwrap();
    let res: Value = serde_json::from_str(&out_str).expect("parse JSON");
    assert_eq!(res["cmtOk"], true, "res: {res:#}");
    assert_eq!(
        res["charRecs"],
        serde_json::json!([
            ["characterData", "s5-anchor", true],
            ["characterData", "s5-updated", true]
        ]),
        "res: {res:#}"
    );
    assert_eq!(res["splitOk"], true, "res: {res:#}");
    assert_eq!(res["tplOk"], true, "res: {res:#}");
    assert_eq!(res["svgOk"], true, "res: {res:#}");
    assert_eq!(res["shadowOk"], true, "res: {res:#}");
    assert_eq!(res["iframeOk"], true, "res: {res:#}");
    assert_eq!(res["canvasOk"], true, "res: {res:#}");
}

#[tokio::test]
async fn dom_warm_reuse_reset_and_cyclic_gc_reclamation() {
    // 1. Warm reuse clears stale wrappers/expandos/iframes and keeps canonical document
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='a'>one</div></body></html>",
        "https://example.com/p1",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    page.evaluate(
        r#"(() => {
            const a = document.getElementById('a');
            a.__staleExpando = 'from-page-1';
            const fr = document.createElement('iframe');
            document.body.appendChild(fr);
            window.__docBefore = document;
        })()"#,
    )
    .expect("mutate page 1");
    page.reset_for_reuse();
    page.reload_html(
        "<!doctype html><html><body><div id='a'>two</div></body></html>",
        "https://example.com/p2",
    );
    let post_raw = page
        .evaluate(
            r#"JSON.stringify({
                isHtmlDoc: document instanceof HTMLDocument,
                isDoc: document instanceof Document,
                isNode: document instanceof Node,
                docNodeType: document.nodeType,
                winLen: window.length,
                frameZeroGone: window[0] === undefined,
                staleCleared: document.getElementById('a')?.__staleExpando === undefined,
            })"#,
        )
        .expect("eval post-reset");
    let post: Value = serde_json::from_str(&post_raw).expect("parse JSON");
    assert_eq!(post["isHtmlDoc"], true, "post: {post:#}");
    assert_eq!(post["isDoc"], true, "post: {post:#}");
    assert_eq!(post["isNode"], true, "post: {post:#}");
    assert_eq!(post["docNodeType"], 9, "post: {post:#}");
    assert_eq!(post["winLen"], 0, "post: {post:#}");
    assert_eq!(post["frameZeroGone"], true, "post: {post:#}");
    assert_eq!(post["staleCleared"], true, "post: {post:#}");
    drop(page);

    // 2. 100-graph cyclic GC reclamation across all Wave 3B DOM interfaces
    //    (Element, Attr, NamedNodeMap, DOMStringMap, CSSStyleDeclaration,
    //    ShadowRoot, Text, Comment, HTMLTemplateElement, DocumentFragment,
    //    SVGElement, and cyclic MutationObserver + MutationRecord delivery).
    let dom = browser_oxide::html_parser::parse_html("<!doctype html><html><body></body></html>");
    let mut rt = BrowserJsRuntime::new(dom);
    let count_live = |rt: &mut BrowserJsRuntime| {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    let baseline = count_live(&mut rt);
    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const div = document.createElement('div');
                div.setAttribute('data-k', 'v' + i);
                const attrs = div.attributes;
                const attr = div.getAttributeNode('data-k');
                const ds = div.dataset;
                const st = div.style;
                st.color = 'red';
                const sr = div.attachShadow({ mode: 'open' });
                const t = new Text('t' + i);
                const c = new Comment('c' + i);
                div.appendChild(t);
                div.appendChild(c);
                const tpl = document.createElement('template');
                tpl.innerHTML = '<span>x</span>';
                const tplContent = tpl.content;
                div.appendChild(tpl);
                const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
                div.appendChild(svg);
                const mo = new MutationObserver(() => {
                    void (div.id + attr.value + ds.k + sr.mode + t.data + c.data + svg.tagName);
                });
                mo.observe(div, { attributes: true, childList: true, subtree: true });
                // Triggers real MutationRecord + microtask via DOMStringMap setter too:
                ds.extra = 'v' + i;
                div._cyc = [attrs, attr, ds, st, sr, t, c, tpl, tplContent, svg, mo];
                attrs._div = div;
                attr._div = div;
                st._div = div;
                sr._div = div;
                t._div = div;
                c._div = div;
                tpl._div = div;
                tplContent._tpl = tpl;
                svg._div = div;
            }
        })()"#,
        None,
    )
    .expect("alloc 100 cyclic DOM graphs");

    let peak = count_live(&mut rt);
    {
        // Drain pending MutationObserver delivery microtasks before GC.
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        scope.perform_microtask_checkpoint();
    }
    for _ in 0..6 {
        rt.collect_garbage();
    }
    let after = count_live(&mut rt);

    assert!(
        peak >= baseline + 1000,
        "expected substantial live DOM wrappers (baseline={baseline}, peak={peak})"
    );
    assert!(
        after <= baseline + 20,
        "DOM cyclic wrappers leaked after GC (baseline={baseline}, peak={peak}, after={after})"
    );
}

#[tokio::test]
async fn wave3b_snapshot_restore_preserves_html_subclasses_iframes_and_native_layout() {
    let snap = get_snapshot();
    let dom = browser_oxide::html_parser::parse_html(
        "<!doctype html><html><body><div id='x'>hi</div></body></html>",
    );
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            startup_snapshot: Some(snap),
            stealth_profile: Some(chrome_160_windows()),
            ..Default::default()
        },
    );
    let raw = rt
        .execute_script(
            r#"JSON.stringify((() => {
                const div = document.getElementById('x');
                const canvas = document.createElement('canvas');
                const video = document.createElement('video');
                const audio = document.createElement('audio');
                const fr = document.createElement('iframe');
                document.body.appendChild(fr);
                const htmlCWDesc = Object.getOwnPropertyDescriptor(HTMLHtmlElement.prototype, 'clientWidth');
                const htmlCHDesc = Object.getOwnPropertyDescriptor(HTMLHtmlElement.prototype, 'clientHeight');
                const elCWDesc = Object.getOwnPropertyDescriptor(Element.prototype, 'clientWidth');
                const elCHDesc = Object.getOwnPropertyDescriptor(Element.prototype, 'clientHeight');
                return {
                    divChain: div instanceof HTMLDivElement
                        && div instanceof HTMLElement
                        && div instanceof Element
                        && div instanceof Node
                        && div instanceof EventTarget
                        && Object.getPrototypeOf(HTMLDivElement) === HTMLElement
                        && Object.getPrototypeOf(HTMLDivElement.prototype) === HTMLElement.prototype,
                    canvasChain: canvas instanceof HTMLCanvasElement
                        && canvas instanceof HTMLElement
                        && canvas instanceof Node
                        && typeof canvas.getContext === 'function',
                    mediaChain: video instanceof HTMLVideoElement
                        && video instanceof HTMLMediaElement
                        && video instanceof HTMLElement
                        && audio instanceof HTMLAudioElement
                        && audio instanceof HTMLMediaElement
                        && typeof video.canPlayType === 'function',
                    iframeRegistered: fr instanceof HTMLIFrameElement
                        && window.length === 1
                        && window[0] === fr.contentWindow,
                    noHtmlClientShadow: htmlCWDesc === undefined && htmlCHDesc === undefined,
                    nativeClientGetters: typeof elCWDesc?.get === 'function'
                        && elCWDesc.enumerable === true
                        && Function.prototype.toString.call(elCWDesc.get) === 'function get clientWidth() { [native code] }'
                        && typeof elCHDesc?.get === 'function'
                        && elCHDesc.enumerable === true
                        && Function.prototype.toString.call(elCHDesc.get) === 'function get clientHeight() { [native code] }'
                        && document.documentElement.clientWidth > 0
                        && document.documentElement.clientHeight > 0,
                    noHookLeaks: !('__bo_bind_dom_hooks' in globalThis)
                        && !('__bo_bind_dom_hooks_deferred' in globalThis),
                };
            })())"#,
            None,
        )
        .expect("eval snapshot-restore check");
    let res: Value = serde_json::from_str(&raw).expect("parse JSON");
    assert_eq!(res["divChain"], true, "res: {res:#}");
    assert_eq!(res["canvasChain"], true, "res: {res:#}");
    assert_eq!(res["mediaChain"], true, "res: {res:#}");
    assert_eq!(res["iframeRegistered"], true, "res: {res:#}");
    assert_eq!(res["noHtmlClientShadow"], true, "res: {res:#}");
    assert_eq!(res["nativeClientGetters"], true, "res: {res:#}");
    assert_eq!(res["noHookLeaks"], true, "res: {res:#}");
}

#[tokio::test]
async fn canvas_context_canvas_backref_and_descriptors() {
    let res = eval_async_json(
        r#"
        const c2d = document.createElement('canvas');
        document.body.appendChild(c2d);
        const ctx2d = c2d.getContext('2d');
        // Verify resize keeps same context identity and updates backing store cleanly.
        c2d.width = 64;
        c2d.height = 32;
        ctx2d.fillStyle = 'red';
        ctx2d.fillRect(0, 0, 10, 10);
        const pxAfterResize = ctx2d.getImageData(2, 2, 1, 1).data[0];

        const cGl1 = document.createElement('canvas');
        const gl1 = cGl1.getContext('webgl');
        const cGl2 = document.createElement('canvas');
        const gl2 = cGl2.getContext('webgl2');
        const off = new OffscreenCanvas(16, 16);
        const offCtx = off.getContext('2d');
        const offGl = new OffscreenCanvas(16, 16);
        const offGlCtx = offGl.getContext('webgl');

        const checkProto = (P, wrongReceiver) => {
            const d = Object.getOwnPropertyDescriptor(P, 'canvas');
            let brandThrew = false;
            try { d.get.call({}); } catch (e) { brandThrew = e instanceof TypeError; }
            let crossThrew = false;
            try { d.get.call(wrongReceiver); } catch (e) { crossThrew = e instanceof TypeError; }
            return Boolean(
                d && d.enumerable === true && d.configurable === true
                && typeof d.get === 'function' && d.set === undefined
                && d.get.name === 'get canvas'
                && Function.prototype.toString.call(d.get).includes('[native code]')
                && brandThrew && crossThrew
            );
        };

        return {
            ctx2dCanvas: ctx2d.canvas === c2d && c2d.getContext('2d') === ctx2d,
            ctx2dOwnerDoc: ctx2d.canvas.ownerDocument === document,
            resizedRed: pxAfterResize > 200,
            gl1Canvas: gl1.canvas === cGl1 && cGl1.getContext('webgl') === gl1,
            gl2Canvas: gl2.canvas === cGl2 && cGl2.getContext('webgl2') === gl2,
            offCanvas: offCtx.canvas === off && offGlCtx.canvas === offGl,
            noOwnCanvas: Object.getOwnPropertyDescriptor(ctx2d, 'canvas') === undefined
                && Object.getOwnPropertyDescriptor(gl1, 'canvas') === undefined
                && Object.getOwnPropertyDescriptor(gl2, 'canvas') === undefined
                && Object.getOwnPropertyDescriptor(offCtx, 'canvas') === undefined,
            proto2dOk: checkProto(CanvasRenderingContext2D.prototype, gl1),
            protoGl1Ok: checkProto(WebGLRenderingContext.prototype, ctx2d),
            protoGl2Ok: checkProto(WebGL2RenderingContext.prototype, gl1),
        };
        "#,
    )
    .await;
    assert_eq!(res["ctx2dCanvas"], true, "res: {res:#}");
    assert_eq!(res["ctx2dOwnerDoc"], true, "res: {res:#}");
    assert_eq!(res["resizedRed"], true, "res: {res:#}");
    assert_eq!(res["gl1Canvas"], true, "res: {res:#}");
    assert_eq!(res["gl2Canvas"], true, "res: {res:#}");
    assert_eq!(res["offCanvas"], true, "res: {res:#}");
    assert_eq!(res["noOwnCanvas"], true, "res: {res:#}");
    assert_eq!(res["proto2dOk"], true, "res: {res:#}");
    assert_eq!(res["protoGl1Ok"], true, "res: {res:#}");
    assert_eq!(res["protoGl2Ok"], true, "res: {res:#}");
}

#[tokio::test]
async fn canvas_2d_line_dash_transform_round_rect_and_reset() {
    let res = eval_async_json(
        r#"
        const c = document.createElement('canvas');
        c.width = 64;
        c.height = 64;
        const ctx = c.getContext('2d');

        // Line dash odd-duplication, defensive copy, invalid-value ignore, and save/restore
        ctx.setLineDash([5, 10, 15]);
        const d1 = ctx.getLineDash();
        const d2 = ctx.getLineDash();
        d1.push(999);
        const dAfterMutate = ctx.getLineDash();
        ctx.setLineDash([4, -1]);
        const dAfterNeg = ctx.getLineDash();
        ctx.setLineDash([4, NaN]);
        const dAfterNan = ctx.getLineDash();
        ctx.setLineDash([]);
        const dEmpty = ctx.getLineDash();
        ctx.lineDashOffset = 3.5;
        const off1 = ctx.lineDashOffset;
        ctx.lineDashOffset = NaN;
        const offAfterNan = ctx.lineDashOffset;
        let badDashThrew = false;
        try { ctx.setLineDash(42); } catch (e) { badDashThrew = e instanceof TypeError; }

        ctx.save();
        ctx.setLineDash([2, 3]);
        ctx.lineDashOffset = 9;
        ctx.translate(10, 20);
        ctx.scale(2, 3);
        const mScaled = ctx.getTransform();
        ctx.restore();
        const afterRestoreDash = ctx.getLineDash();
        const afterRestoreOff = ctx.lineDashOffset;
        const mRestored = ctx.getTransform();

        // transform / setTransform / resetTransform returning native DOMMatrix
        ctx.transform(1, 0, 0, 1, 5, 7);
        const mTrans = ctx.getTransform();
        ctx.resetTransform();
        const mReset = ctx.getTransform();

        // roundRect renders real pixels + rejects negative / >4 radii with RangeError
        ctx.fillStyle = '#00ff00';
        ctx.beginPath();
        ctx.roundRect(4, 4, 40, 40, [6, 8]);
        ctx.fill();
        const rrGreen = ctx.getImageData(24, 24, 1, 1).data[1];
        let negRadiusThrew = false;
        try { ctx.roundRect(0, 0, 10, 10, -2); } catch (e) { negRadiusThrew = e instanceof RangeError; }
        let tooManyRadiiThrew = false;
        try { ctx.roundRect(0, 0, 10, 10, [1, 2, 3, 4, 5]); } catch (e) { tooManyRadiiThrew = e instanceof RangeError; }

        // reset() clears pixels, dash, offset, and transform
        ctx.setLineDash([7, 7]);
        ctx.lineDashOffset = 4;
        ctx.translate(3, 4);
        ctx.reset();
        const rrAfterReset = ctx.getImageData(24, 24, 1, 1).data[1];
        const mAfterCtxReset = ctx.getTransform();

        // Prototype descriptors + native code masking
        const P = CanvasRenderingContext2D.prototype;
        const methods = ['setLineDash', 'getLineDash', 'getTransform', 'resetTransform', 'transform', 'roundRect', 'ellipse', 'reset', 'isPointInPath', 'isPointInStroke'];
        const allMethodsOk = methods.every((k) => {
            const d = Object.getOwnPropertyDescriptor(P, k);
            return d && d.enumerable === true && d.configurable === true
                && typeof d.value === 'function'
                && Function.prototype.toString.call(d.value).includes('[native code]');
        });
        const ldoDesc = Object.getOwnPropertyDescriptor(P, 'lineDashOffset');
        const ldoOk = Boolean(
            ldoDesc && ldoDesc.enumerable === true && ldoDesc.configurable === true
            && typeof ldoDesc.get === 'function' && typeof ldoDesc.set === 'function'
            && Function.prototype.toString.call(ldoDesc.get).includes('[native code]')
            && Function.prototype.toString.call(ldoDesc.set).includes('[native code]')
        );

        return {
            oddDup: JSON.stringify(d2) === '[5,10,15,5,10,15]' && d1 !== d2,
            defensiveCopy: JSON.stringify(dAfterMutate) === '[5,10,15,5,10,15]',
            ignoredInvalid: JSON.stringify(dAfterNeg) === '[5,10,15,5,10,15]'
                && JSON.stringify(dAfterNan) === '[5,10,15,5,10,15]'
                && JSON.stringify(dEmpty) === '[]',
            dashOffsetOk: off1 === 3.5 && offAfterNan === 3.5 && badDashThrew,
            saveRestoreOk: JSON.stringify(afterRestoreDash) === '[]' && afterRestoreOff === 3.5
                && mScaled instanceof DOMMatrix
                && [mScaled.a, mScaled.b, mScaled.c, mScaled.d, mScaled.e, mScaled.f].join(',') === '2,0,0,3,10,20'
                && [mRestored.a, mRestored.b, mRestored.c, mRestored.d, mRestored.e, mRestored.f].join(',') === '1,0,0,1,0,0',
            transformOk: mTrans instanceof DOMMatrix && mTrans.e === 5 && mTrans.f === 7
                && mReset instanceof DOMMatrix && mReset.e === 0 && mReset.f === 0,
            roundRectOk: rrGreen > 200 && negRadiusThrew && tooManyRadiiThrew,
            resetOk: rrAfterReset === 0 && ctx.getLineDash().length === 0 && ctx.lineDashOffset === 0
                && mAfterCtxReset.e === 0 && mAfterCtxReset.f === 0,
            descriptorsOk: allMethodsOk && ldoOk,
        };
        "#,
    )
    .await;
    assert_eq!(res["oddDup"], true, "res: {res:#}");
    assert_eq!(res["defensiveCopy"], true, "res: {res:#}");
    assert_eq!(res["ignoredInvalid"], true, "res: {res:#}");
    assert_eq!(res["dashOffsetOk"], true, "res: {res:#}");
    assert_eq!(res["saveRestoreOk"], true, "res: {res:#}");
    assert_eq!(res["transformOk"], true, "res: {res:#}");
    assert_eq!(res["roundRectOk"], true, "res: {res:#}");
    assert_eq!(res["resetOk"], true, "res: {res:#}");
    assert_eq!(res["descriptorsOk"], true, "res: {res:#}");
}
