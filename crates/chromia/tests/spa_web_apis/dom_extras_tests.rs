//! Phase 5.1 Web Platform API tests:
//! - History.prototype.scrollRestoration getter/setter + warm reset
//! - Range.prototype selection, cloning, and layout rects
//! - SVGElement.prototype.getBBox() + SVGTextContentElement text metrics
//! - AudioBuffer constructor + AudioContext({ sampleRate }) + decodeAudioData
//! - Iframe relative src / about:srcdoc / cross-origin / nested child frames
//! - Svelte 5 mount pattern: importNode, genuine Comment anchors, ChildNode
//!   before/after/remove/replaceWith, and in-place Text nodeValue/data mutation.

use crate::{assert_eval_json, page_json};
use chromia::Page;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn history_scroll_restoration_getter_setter_and_reset() {
    let mut page = Page::from_html("<!DOCTYPE html><html><body></body></html>", None)
        .await
        .unwrap();
    let before = page_json(
        &mut page,
        r#"(() => {
            const initial = history.scrollRestoration;
            history.scrollRestoration = 'manual';
            const afterManual = history.scrollRestoration;
            history.scrollRestoration = 'invalid-mode';
            const afterInvalid = history.scrollRestoration;
            history.scrollRestoration = 'auto';
            const afterAuto = history.scrollRestoration;
            history.scrollRestoration = 'manual';
            const d = Object.getOwnPropertyDescriptor(History.prototype, 'scrollRestoration');
            return JSON.stringify({
                initial, afterManual, afterInvalid, afterAuto,
                resetHookHidden: !('__resetDomRegistries' in globalThis),
                getterNative: Boolean(d && d.get.toString().includes('[native code]')),
                setterNative: Boolean(d && d.set.toString().includes('[native code]')),
            });
        })()"#,
    );
    page.event_loop().runtime_mut().reset_webidl_for_reuse();
    let after_reset = page.evaluate("history.scrollRestoration").unwrap();
    assert_eq!(
        before,
        json!({
            "initial": "auto",
            "afterManual": "manual",
            "afterInvalid": "manual",
            "afterAuto": "auto",
            "resetHookHidden": true,
            "getterNative": true,
            "setterNative": true,
        })
    );
    assert_eq!(after_reset, "auto");
}

#[tokio::test]
async fn range_select_node_contents_clone_and_rects() {
    let html = r#"<!DOCTYPE html><html><body>
        <div id="wrap" style="width:200px;height:40px;"><span id="s">Hello Range</span></div>
    </body></html>"#;

    assert_eval_json(
        html,
        r#"(() => {
            const wrap = document.getElementById('wrap');
            const span = document.getElementById('s');
            const r = document.createRange();
            r.selectNode(span);
            const rects = r.getClientRects();
            const bbox = r.getBoundingClientRect();
            const cloned = r.cloneContents();
            const dup = r.cloneRange();

            const r2 = document.createRange();
            r2.selectNodeContents(span);
            const contentsText = r2.toString();
            const r2BBox = r2.getBoundingClientRect();

            const r3 = document.createRange();
            r3.setStart(span.firstChild, 0);
            r3.setEnd(span.firstChild, 6);
            const sliceText = r3.toString();
            const extracted = r3.extractContents().textContent;
            const remainingAfterExtract = span.textContent;

            return JSON.stringify({
                selectText: r.toString(),
                rectsLen: rects.length,
                item0Valid: Boolean(rects.item(0) && rects.item(0) instanceof DOMRect),
                bboxPos: bbox.width >= 0 && bbox.height >= 0,
                wrapBBoxPos: wrap.getBoundingClientRect().width === 200,
                clonedSpanText: cloned.querySelector('span')?.textContent || null,
                dupText: dup.toString(),
                contentsText,
                r2HasRect: r2BBox instanceof DOMRect,
                sliceText,
                extracted,
                remainingAfterExtract,
                selectNative: Range.prototype.selectNode.toString().includes('[native code]'),
                rectsNative: Range.prototype.getClientRects.toString().includes('[native code]'),
            });
        })()"#,
        json!({
            "selectText": "Range",
            "rectsLen": 1,
            "item0Valid": true,
            "bboxPos": true,
            "wrapBBoxPos": true,
            "clonedSpanText": "Hello Range",
            "dupText": "Range",
            "contentsText": "Hello Range",
            "r2HasRect": true,
            "sliceText": "Hello ",
            "extracted": "Hello ",
            "remainingAfterExtract": "Range",
            "selectNative": true,
            "rectsNative": true,
        }),
    )
    .await;
}

#[tokio::test]
async fn svg_element_get_bbox_and_text_content_metrics() {
    let html = r#"<!DOCTYPE html><html><body>
        <svg id="root-svg" width="200" height="80">
            <g id="svg-box">
                <text id="svg-txt" x="4" y="20" font-size="20">Hello SVG</text>
                <rect id="svg-rect" x="5" y="10" width="40" height="25"></rect>
            </g>
            <circle id="svg-circ" cx="20" cy="20" r="10"></circle>
            <path id="svg-path" d="M 0 0 L 30 15"></path>
        </svg>
    </body></html>"#;

    assert_eval_json(
        html,
        r#"(() => {
            const box = document.getElementById('svg-box');
            const txt = document.getElementById('svg-txt');
            const rect = document.getElementById('svg-rect');
            const circ = document.getElementById('svg-circ');
            const path = document.getElementById('svg-path');
            const dynG = document.createElementNS('http://www.w3.org/2000/svg', 'g');
            const div = document.createElement('div');

            const boxB = box.getBBox();
            const rectB = rect.getBBox();
            const circB = circ.getBBox();
            const pathB = path.getBBox();
            const fullLen = txt.getComputedTextLength();
            const subLen = txt.getSubStringLength(0, 5);
            const charExt = txt.getExtentOfChar(0);

            return JSON.stringify({
                isSvg: box instanceof SVGElement && dynG instanceof SVGElement,
                isEl: box instanceof Element,
                notHtml: !(box instanceof HTMLElement),
                divNoBBox: typeof div.getBBox === 'undefined',
                boxNonZero: boxB.width > 0 && boxB.height > 0,
                rectBox: [rectB.x, rectB.y, rectB.width, rectB.height],
                circBox: [circB.x, circB.y, circB.width, circB.height],
                pathBox: [pathB.x, pathB.y, pathB.width, pathB.height],
                lenOk: fullLen > 0 && subLen > 0 && subLen < fullLen,
                numChars: txt.getNumberOfChars(),
                charExtOk: charExt.width > 0 && charExt.height > 0,
                bboxNative: SVGGraphicsElement.prototype.getBBox.toString().includes('[native code]'),
                lenNative: SVGTextContentElement.prototype.getComputedTextLength.toString().includes('[native code]'),
            });
        })()"#,
        json!({
            "isSvg": true,
            "isEl": true,
            "notHtml": true,
            "divNoBBox": true,
            "boxNonZero": true,
            "rectBox": [5, 10, 40, 25],
            "circBox": [10, 10, 20, 20],
            "pathBox": [0, 0, 30, 15],
            "lenOk": true,
            "numChars": 9,
            "charExtOk": true,
            "bboxNative": true,
            "lenNative": true,
        }),
    )
    .await;
}

#[tokio::test]
async fn audio_buffer_constructor_and_decode_audio_data() {
    let mut page = Page::from_html(
        "<!DOCTYPE html><html><body></body></html>",
        None::<chromia::stealth::StealthProfile>,
    )
    .await
    .unwrap();
    page.evaluate(
        r#"(() => {
            const ab = new AudioBuffer({ numberOfChannels: 2, length: 128, sampleRate: 48000 });
            const src = new Float32Array([0.25, -0.5, 0.75, 1.0]);
            ab.copyToChannel(src, 1, 4);
            const dst = new Float32Array(4);
            ab.copyFromChannel(dst, 1, 4);

            let threwBad = false;
            try { new AudioBuffer({ length: 0, sampleRate: 44100 }); } catch (_) { threwBad = true; }

            const ac = new AudioContext({ sampleRate: 48000 });
            const created = ac.createBuffer(1, 32, 48000);
            const fr = document.createElement('iframe');
            document.body.appendChild(fr);
            const iframeAb = new fr.contentWindow.AudioBuffer({ length: 16, sampleRate: 44100 });

            window.__abOut = { cbSr: 0 };
            ac.decodeAudioData(new ArrayBuffer(8), (b) => { window.__abOut.cbSr = b.sampleRate; })
                .then((decoded) => {
                    Object.assign(window.__abOut, {
                        isAb: ab instanceof AudioBuffer && created instanceof AudioBuffer && decoded instanceof AudioBuffer,
                        sr: ab.sampleRate,
                        len: ab.length,
                        ch: ab.numberOfChannels,
                        durMatch: Math.abs(ab.duration - 128 / 48000) < 1e-9,
                        roundTrip: dst[0] === 0.25 && dst[1] === -0.5 && dst[3] === 1.0,
                        threwBad,
                        acSr: ac.sampleRate,
                        decodedSr: decoded.sampleRate,
                        iframeAbSr: iframeAb.sampleRate,
                        ctorNative: Function.prototype.toString.call(AudioBuffer).includes('[native code]'),
                    });
                });
        })()"#,
    )
    .unwrap();
    page.evaluate_async("void 0", Duration::from_millis(300))
        .await
        .ok();
    assert_eq!(
        page_json(&mut page, "JSON.stringify(window.__abOut)"),
        json!({
            "cbSr": 48000,
            "isAb": true,
            "sr": 48000,
            "len": 128,
            "ch": 2,
            "durMatch": true,
            "roundTrip": true,
            "threwBad": true,
            "acSr": 48000,
            "decodedSr": 48000,
            "iframeAbSr": 44100,
            "ctorNative": true,
        })
    );
}

#[tokio::test]
async fn iframe_relative_src_about_srcdoc_and_nested_frames() {
    let base = crate::spawn_fixture_server(&[(
        "/same-origin-frame",
        "<!DOCTYPE html><html><body>ok</body></html>",
    )]);
    let mut page = Page::from_html_with_url(
        "<!DOCTYPE html><html><body></body></html>",
        &format!("{base}/page"),
        None,
    )
    .await
    .unwrap();
    let got = page_json(
        &mut page,
        r#"(() => {
            const rel = document.createElement('iframe');
            rel.setAttribute('src', '/same-origin-frame');
            document.body.appendChild(rel);

            const sd = document.createElement('iframe');
            sd.setAttribute('src', 'about:srcdoc');
            document.body.appendChild(sd);

            const xo = document.createElement('iframe');
            xo.setAttribute('src', 'https://other.example.net/x');
            document.body.appendChild(xo);
            let xoThrew = false;
            try { void xo.contentWindow.document; } catch (e) { xoThrew = e.name === 'SecurityError'; }

            // Nested iframe inside parent iframe's contentWindow.document.body
            const outer = document.createElement('iframe');
            document.body.appendChild(outer);
            const inner = outer.contentWindow.document.createElement('iframe');
            outer.contentWindow.document.body.appendChild(inner);
            const ifComment = outer.contentWindow.document.createComment('c');
            const ifImported = outer.contentWindow.document.importNode(ifComment, false);

            return JSON.stringify({
                relHasDoc: Boolean(rel.contentWindow && rel.contentWindow.document && rel.contentWindow.document.body),
                sdHasDoc: Boolean(sd.contentWindow && sd.contentWindow.document && sd.contentWindow.document.body),
                xoThrew,
                nestedLen: outer.contentWindow.length,
                nested0HasDoc: Boolean(outer.contentWindow[0] && outer.contentWindow[0].document && outer.contentWindow[0].document.body),
                iframeDocHelpers: ifComment.nodeType === 8 && ifImported.nodeType === 8 && ifImported.data === 'c',
            });
        })()"#,
    );
    assert_eq!(
        got,
        json!({
            "relHasDoc": true,
            "sdHasDoc": true,
            "xoThrew": true,
            "nestedLen": 1,
            "nested0HasDoc": true,
            "iframeDocHelpers": true,
        })
    );

    // data: iframe inside about:blank must remain cross-origin (opaque origins never match).
    assert_eval_json(
        "<!DOCTYPE html><html><body></body></html>",
        r#"(() => {
            const f = document.createElement('iframe');
            f.setAttribute('src', 'data:text/html,hi');
            document.body.appendChild(f);
            let threw = false;
            try { void f.contentWindow.document; } catch (e) { threw = e.name === 'SecurityError'; }
            return JSON.stringify({ dataInBlankCrossOrigin: threw });
        })()"#,
        json!({ "dataInBlankCrossOrigin": true }),
    )
    .await;
}

#[tokio::test]
async fn svelte5_import_node_comment_anchors_and_text_mutation() {
    let html = r#"<!DOCTYPE html><html><body>
        <template id="s5"><!><h1> </h1><template id="nested"><em class="deep">nested-ok</em></template><!></template>
        <div id="mount"></div>
    </body></html>"#;

    assert_eval_json(
        html,
        r#"(() => {
            const tpl = document.getElementById('s5');
            const mount = document.getElementById('mount');
            const anchor = document.createComment('svelte-anchor');
            mount.appendChild(anchor);

            const frag = document.importNode(tpl.content, true);
            const commentCount = Array.from(frag.childNodes).filter((n) => n.nodeType === 8).length;
            anchor.before(frag);

            const h1 = mount.querySelector('h1');
            const textNode = h1.firstChild;
            textNode.nodeValue = 'tokio';

            const nestedTpl = mount.querySelector('template');
            const nestedCount = nestedTpl.content.querySelectorAll('.deep').length;
            const nestedText = nestedTpl.content.querySelector('.deep')?.textContent || null;

            // Multi-level cloneNode(true) after .content has already been materialized on both levels
            const tplDeepClone = tpl.cloneNode(true);
            const deepNested = tplDeepClone.content.querySelector('template');
            const deepNestedCount = deepNested.content.querySelectorAll('.deep').length;

            // HTML5 comment-closing syntax must remain a single clean Comment node
            const tricky = document.createComment('-->--!>->');
            const trickyClone = tricky.cloneNode(false);

            anchor.data = 'updated-anchor';
            anchor.after(document.createTextNode('!'));
            const tailBeforeRemove = mount.textContent;
            anchor.remove();

            return JSON.stringify({
                anchorIsComment: anchor.nodeType === 8 && anchor instanceof Comment && anchor instanceof CharacterData,
                anchorData: anchor.data,
                commentCount,
                textSameRef: h1.firstChild === textNode,
                textNodeValue: textNode.nodeValue,
                textData: textNode.data,
                h1Text: h1.textContent,
                h1InnerText: h1.innerText,
                h1InnerHtml: h1.innerHTML,
                nestedCount,
                nestedText,
                deepNestedCount,
                trickyOk: tricky.nodeType === 8 && tricky.data === '-->--!>->' && trickyClone.data === '-->--!>->',
                tailBeforeRemove,
                anchorDetached: anchor.parentNode === null,
            });
        })()"#,
        json!({
            "anchorIsComment": true,
            "anchorData": "updated-anchor",
            "commentCount": 2,
            "textSameRef": true,
            "textNodeValue": "tokio",
            "textData": "tokio",
            "h1Text": "tokio",
            "h1InnerText": "tokio",
            "h1InnerHtml": "tokio",
            "nestedCount": 1,
            "nestedText": "nested-ok",
            "deepNestedCount": 1,
            "trickyOk": true,
            "tailBeforeRemove": "tokio!",
            "anchorDetached": true,
        }),
    )
    .await;
}
