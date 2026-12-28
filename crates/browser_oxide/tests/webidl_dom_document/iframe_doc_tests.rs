//! Native `iframe.contentDocument` (`HTMLDocument`) integration tests covering:
//! - Real `HTMLDocument` identity, `defaultView`, `location`, `URL`, `ownerDocument`
//! - CreepJS phantom-iframe DOM patterns (`getElementsByClassName`, `getComputedStyle`
//!   with dynamic `<style>` + `@media`, `getClientRects`/`getBoundingClientRect` on
//!   iframe Taffy layout root, and `<svg>` `getBBox()`)
//! - Strict CSS isolation between main document and iframe documents (`styleSheets` + cascade)
//! - `srcdoc` HTML parsing & late `srcdoc` updates, nested `outer.contentWindow[0]`,
//!   cross-origin `SecurityError`, warm-reuse reset, and cyclic GC reclamation.

use crate::eval_async_json;
use browser_oxide::html_parser::parse_html;
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets;
use deno_core::v8;

#[tokio::test]
async fn native_iframe_content_document_css_media_rects_svg_and_owner_doc() {
    let res = eval_async_json(
        "<style>.main-only { color: rgb(11, 22, 33); }</style>",
        r#"<div id="main-probe" class="probe main-only">main</div>"#,
        Some(presets::chrome_160_macos()),
        r#"
        const iframe = document.createElement('iframe');
        document.body.appendChild(iframe);
        const cw = iframe.contentWindow;
        const doc = iframe.contentDocument;

        // 1. Native HTMLDocument identity & Document properties
        const isHtmlDoc = doc instanceof HTMLDocument && doc instanceof Document;
        const distinctFromMain = doc !== document;
        const defaultViewOk = doc.defaultView === cw && cw.document === doc;
        const locationOk = doc.location === cw.location && doc.URL === 'about:blank';
        const readyStateOk = doc.readyState === 'complete';
        const docOwnerNull = doc.ownerDocument === null;
        const screenProtoOk = cw.screen instanceof Screen
            && cw.screen.colorDepth === window.screen.colorDepth
            && cw.screen.pixelDepth === window.screen.pixelDepth
            && cw.screen.colorDepth > 0;

        // 2. CreepJS CSS media + dynamic <style> + per-doc CSS isolation
        doc.body.innerHTML = `
            <style>
                @media (min-width: 100px) {
                    .probe { color: rgb(1, 2, 3); width: 120px; height: 40px; display: block; }
                }
                @media (max-width: 10px) {
                    .probe { color: rgb(99, 99, 99); }
                }
            </style>
            <div id="if-probe" class="probe main-only">inside-iframe</div>
            <svg id="if-svg" viewBox="0 0 100 50">
                <rect id="if-rect" x="5" y="10" width="40" height="20"></rect>
            </svg>
        `;

        // Iterable getElementsByClassName (CreepJS rects & font modules)
        const byClass = doc.getElementsByClassName('probe');
        const spreadCount = [...byClass].length;
        const probeEl = doc.getElementById('if-probe');
        const mainProbe = document.getElementById('main-probe');

        // getComputedStyle works on iframe elements with @media AND never bleeds across docs
        const csIframe = getComputedStyle(probeEl);
        const csMain = getComputedStyle(mainProbe);
        const iframeColor = csIframe.color;
        const mainColor = csMain.color;

        // Per-document styleSheets isolation
        const iframeSheetsLen = doc.styleSheets.length;
        const mainSheetsLen = document.styleSheets.length;
        const sheetsDistinct = doc.styleSheets !== document.styleSheets;

        // Taffy layout on iframe document root: getBoundingClientRect + getClientRects
        const rect = probeEl.getBoundingClientRect();
        const clientRects = probeEl.getClientRects();

        // SVG getBBox() inside iframe
        const svgRect = doc.getElementById('if-rect');
        const bbox = svgRect ? svgRect.getBBox() : null;

        // ownerDocument accuracy: connected, detached createElement, innerHTML child, importNode
        const connectedOwner = probeEl.ownerDocument === doc;
        const detachedEl = doc.createElement('section');
        detachedEl.innerHTML = '<span>nested-detached</span>';
        const detachedOwner = detachedEl.ownerDocument === doc;
        const detachedChildOwner = detachedEl.firstChild.ownerDocument === doc;
        const importedEl = doc.importNode(mainProbe, false);
        const importedOwner = importedEl.ownerDocument === doc;
        const mainOwner = mainProbe.ownerDocument === document;

        // Round 1 regression (#3): ownerDocument across cloneNode, remove/replaceChild,
        // cross-document moves (auto-adopt), and deep adoptNode subtrees.
        const clonedFromIframe = probeEl.cloneNode(true);
        const cloneOwnerOk = clonedFromIframe.ownerDocument === doc
            && clonedFromIframe.firstChild.ownerDocument === doc;

        const parsedBox = doc.createElement('div');
        parsedBox.innerHTML = '<p id="rm-p"><span>inner</span></p>';
        doc.body.appendChild(parsedBox);
        const rmP = doc.getElementById('rm-p');
        const rmSpan = rmP.firstChild;
        rmP.remove();
        const removePreservesOwnerOk = rmP.ownerDocument === doc && rmSpan.ownerDocument === doc;

        const repOld = doc.createElement('b');
        const repNew = doc.createElement('i');
        doc.body.appendChild(repOld);
        doc.body.replaceChild(repNew, repOld);
        const replacePreservesOwnerOk = repOld.ownerDocument === doc && repNew.ownerDocument === doc;

        // Moving iframe-created element into main document auto-adopts, and later
        // removing it from main document keeps ownerDocument === document (no flip-back).
        const moved = doc.createElement('article');
        const movedChild = doc.createElement('em');
        moved.appendChild(movedChild);
        document.body.appendChild(moved);
        const autoAdoptConnectedOk = moved.ownerDocument === document && movedChild.ownerDocument === document;
        moved.remove();
        const autoAdoptDetachedOk = moved.ownerDocument === document && movedChild.ownerDocument === document;

        // Deep adoptNode clears stale owner_docs on all descendants.
        const adoptParent = doc.createElement('div');
        const adoptChild = doc.createElement('span');
        adoptParent.appendChild(adoptChild);
        document.adoptNode(adoptParent);
        const adoptSubtreeOk = adoptParent.ownerDocument === document
            && adoptChild.ownerDocument === document;

        return {
            isHtmlDoc,
            distinctFromMain,
            defaultViewOk,
            locationOk,
            readyStateOk,
            docOwnerNull,
            screenProtoOk,
            byClassIterable: byClass instanceof HTMLCollection && spreadCount === 1 && byClass[0] === probeEl,
            iframeMediaColorOk: iframeColor === 'rgb(1, 2, 3)',
            mainIsolatedColorOk: mainColor === 'rgb(11, 22, 33)',
            sheetsScopedOk: iframeSheetsLen === 1 && mainSheetsLen === 1 && sheetsDistinct,
            iframeLayoutOk: rect.width >= 120 && rect.height >= 40 && clientRects.length >= 1,
            svgBboxOk: !!bbox && bbox.x === 5 && bbox.y === 10 && bbox.width === 40 && bbox.height === 20,
            ownerDocsOk: connectedOwner && detachedOwner && detachedChildOwner && importedOwner && mainOwner,
            cloneOwnerOk,
            removePreservesOwnerOk,
            replacePreservesOwnerOk,
            autoAdoptOk: autoAdoptConnectedOk && autoAdoptDetachedOk,
            adoptSubtreeOk,
        };
        "#,
    )
    .await;

    for (k, v) in res.as_object().unwrap() {
        assert_eq!(v, true, "iframe doc check {k} failed: {res}");
    }
}

#[tokio::test]
async fn native_iframe_srcdoc_nested_frames_cross_origin_and_gc_reclamation() {
    let res = eval_async_json(
        "",
        "",
        Some(presets::chrome_160_macos()),
        r#"
        // 1. Initial srcdoc + late srcdoc mutation
        const fSrc = document.createElement('iframe');
        fSrc.setAttribute('srcdoc', '<p id="s1">hello-srcdoc</p>');
        document.body.appendChild(fSrc);
        const initialText = fSrc.contentDocument.getElementById('s1')?.textContent;
        fSrc.srcdoc = '<p id="s2">updated-srcdoc</p>';
        const updatedText = fSrc.contentDocument.getElementById('s2')?.textContent;
        const oldGone = fSrc.contentDocument.getElementById('s1') === null;

        // 2. Nested iframes via appendChild AND innerHTML populate outer.contentWindow[N]
        const outer = document.createElement('iframe');
        document.body.appendChild(outer);
        const outerDoc = outer.contentDocument;
        const inner1 = outerDoc.createElement('iframe');
        outerDoc.body.appendChild(inner1);
        const nested1Ok = outer.contentWindow.length === 1
            && outer.contentWindow[0] === inner1.contentWindow;
        const wrap = outerDoc.createElement('div');
        outerDoc.body.appendChild(wrap);
        wrap.innerHTML = '<iframe id="inner2"></iframe>';
        const inner2 = outerDoc.getElementById('inner2');
        const nested2Ok = outer.contentWindow.length === 2
            && outer.contentWindow[1] === inner2.contentWindow;

        // 3. Cross-origin iframe retains null contentDocument and SecurityError proxy
        const xo = document.createElement('iframe');
        xo.setAttribute('src', 'https://cross-origin.example/frame');
        document.body.appendChild(xo);
        const xoDocNull = xo.contentDocument === null;
        let xoSecErr = false;
        try { void xo.contentWindow.document; }
        catch (e) { xoSecErr = e.name === 'SecurityError'; }

        return {
            srcdocOk: initialText === 'hello-srcdoc' && updatedText === 'updated-srcdoc' && oldGone,
            nested1Ok,
            nested2Ok,
            xoDocNull,
            xoSecErr,
        };
        "#,
    )
    .await;

    for (k, v) in res.as_object().unwrap() {
        assert_eq!(v, true, "iframe srcdoc/nested/xo check {k} failed: {res}");
    }

    // 4. Warm reuse reset + cyclic GC reclamation (iframe <-> contentDocument <-> contentWindow)
    let mut rt = BrowserJsRuntime::with_options(
        parse_html("<!DOCTYPE html><html><head></head><body></body></html>"),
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
            for (let i = 0; i < 30; i++) {
                const f = document.createElement('iframe');
                document.body.appendChild(f);
                const d = f.contentDocument;
                d.body.innerHTML = '<div class="c">x</div>';
                d._cyc = [f, f.contentWindow, d.body.firstChild];
                f._cyc = d;
                f.remove();
            }
        })()"#,
        Some("<iframe-doc-gc>"),
    )
    .expect("iframe gc script");
    rt.execute_script(
        "if (typeof __resetDomRegistries === 'function') __resetDomRegistries();",
        Some("<iframe-doc-reset>"),
    )
    .expect("reset dom registries");
    rt.reset_webidl_for_reuse();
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
        "expected 30 cyclic iframe HTMLDocument graphs to reclaim after warm reuse + GC \
         (baseline={baseline}, after_gc={after_gc})"
    );
}
