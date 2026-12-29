//! Functional integration tests for `HTMLElement`, `SVGElement`,
//! `HTMLTemplateElement`, and `HTMLIFrameElement` (Wave 3B).

use crate::eval_async_json;

#[tokio::test]
async fn html_element_reflected_attrs_inner_text_layout_and_focus() {
    let res = eval_async_json(
        r#"<style>
            .gone { display: none; }
            #box { width: 120px; height: 60px; margin-left: 10px; margin-top: 20px; }
        </style>"#,
        r#"
        <div id="host" title="t0" lang="en" dir="ltr" data-user-id="42" style="color: blue">
            <span id="vis">Hello</span>
            <span class="gone">HiddenByCSS</span>
            <span hidden>HiddenByAttr</span>
            <script>var ignored = 1;</script>
            <style>.also-ignored {}</style>
            <template>TemplateIgnored</template>
            <span style="visibility: hidden">InvisOuter<b style="visibility: visible">VisInner</b></span>
            <br>
            <p>Para   with   spaces</p>
            <pre>  pre  line 1
  pre  line 2</pre>
            <table><tr><td>A</td><td>B</td></tr></table>
        </div>
        <div id="box"></div>
        <div id="noneBox" class="gone"></div>
        <button id="btn">ClickMe</button>
        <div id="ce" contenteditable="true"><span id="ceChild">x</span></div>
        <div id="outerWrap"><span id="ot">OldText</span></div>
        "#,
        None,
        r#"
        const host = document.getElementById('host');
        const box = document.getElementById('box');
        const noneBox = document.getElementById('noneBox');
        const btn = document.getElementById('btn');
        const ce = document.getElementById('ce');
        const ceChild = document.getElementById('ceChild');

        // Reflected attributes
        const initial = {
            isHtml: host instanceof HTMLElement,
            title: host.title,
            lang: host.lang,
            dir: host.dir,
            hidden: host.hidden,
            hostTabIndex: host.tabIndex,
            btnTabIndex: btn.tabIndex,
            draggable: host.draggable,
            spellcheck: host.spellcheck,
            nonce: host.nonce,
            ceEditable: ce.contentEditable,
            ceIsEditable: ce.isContentEditable,
            ceChildIsEditable: ceChild.isContentEditable,
            hostIsEditable: host.isContentEditable,
        };

        host.title = 't1';
        host.lang = 'fr';
        host.dir = 'rtl';
        host.hidden = true;
        const attrHiddenAfterTrue = host.hasAttribute('hidden');
        host.hidden = false;
        const attrHiddenAfterFalse = host.hasAttribute('hidden');
        host.tabIndex = 3;
        host.accessKey = 'k';
        host.draggable = true;
        host.spellcheck = false;
        host.nonce = 'n123';

        let badCeErr = 'no-throw';
        try { ce.contentEditable = 'bogus-mode'; } catch (e) { badCeErr = e.name; }
        ce.contentEditable = 'plaintext-only';
        const cePlain = ce.contentEditable;

        // [SameObject] dataset & style + [PutForwards=cssText]
        const sameDataset = host.dataset === host.dataset;
        const sameStyle = host.style === host.style;
        const datasetVal = host.dataset.userId;
        host.dataset.newKey = 'ok';
        const dataAttr = host.getAttribute('data-new-key');
        host.style = 'color: rgb(1, 2, 3); padding: 4px';
        const styleColor = host.style.color;

        // WHATWG innerText collector
        const collectedInnerText = host.innerText;

        // innerText setter splits '\n' into <br> and notifies MutationObserver
        const moRecords = [];
        const mo = new MutationObserver(recs => moRecords.push(...recs));
        const mutTarget = document.createElement('div');
        document.body.appendChild(mutTarget);
        mo.observe(mutTarget, { childList: true });
        mutTarget.innerText = 'Line1\nLine2';
        await Promise.resolve();
        const mutBrCount = mutTarget.getElementsByTagName('br').length;
        const mutReadBack = mutTarget.innerText;
        mo.disconnect();

        // outerText replaces node in parent
        const ot = document.getElementById('ot');
        ot.outerText = 'Replaced\nText';
        const outerWrapHtml = document.getElementById('outerWrap').innerHTML;

        // Taffy layout offset* metrics
        const layoutMetrics = {
            boxW: box.offsetWidth,
            boxH: box.offsetHeight,
            boxHasParent: box.offsetParent !== null,
            noneW: noneBox.offsetWidth,
            noneH: noneBox.offsetHeight,
            noneParentNull: noneBox.offsetParent === null,
        };

        // focus(), blur(), click() & document.activeElement
        let clickCount = 0;
        let focusCount = 0;
        let blurCount = 0;
        btn.addEventListener('click', () => clickCount++);
        btn.addEventListener('focus', () => focusCount++);
        btn.addEventListener('blur', () => blurCount++);
        btn.focus();
        const activeAfterFocus = document.activeElement === btn;
        btn.click();
        btn.blur();
        const activeAfterBlur = document.activeElement === document.body;

        return {
            initial,
            mutated: {
                title: host.title,
                lang: host.lang,
                dir: host.dir,
                attrHiddenAfterTrue,
                attrHiddenAfterFalse,
                tabIndex: host.tabIndex,
                accessKey: host.accessKey,
                draggable: host.draggable,
                spellcheck: host.spellcheck,
                nonce: host.nonce,
                badCeErr,
                cePlain,
            },
            sameDataset,
            sameStyle,
            datasetVal,
            dataAttr,
            styleColor,
            collectedInnerText,
            mutBrCount,
            mutReadBack,
            moRecordCount: moRecords.length,
            outerWrapHtml,
            layoutMetrics,
            focusFlow: {
                activeAfterFocus,
                activeAfterBlur,
                clickCount,
                focusCount,
                blurCount,
            },
        };
        "#,
    )
    .await;

    assert_eq!(res["initial"]["isHtml"], true);
    assert_eq!(res["initial"]["title"], "t0");
    assert_eq!(res["initial"]["lang"], "en");
    assert_eq!(res["initial"]["dir"], "ltr");
    assert_eq!(res["initial"]["hidden"], false);
    assert_eq!(res["initial"]["hostTabIndex"], -1);
    assert_eq!(res["initial"]["btnTabIndex"], 0);
    assert_eq!(res["initial"]["ceEditable"], "true");
    assert_eq!(res["initial"]["ceIsEditable"], true);
    assert_eq!(res["initial"]["ceChildIsEditable"], true);
    assert_eq!(res["initial"]["hostIsEditable"], false);

    assert_eq!(res["mutated"]["title"], "t1");
    assert_eq!(res["mutated"]["lang"], "fr");
    assert_eq!(res["mutated"]["dir"], "rtl");
    assert_eq!(res["mutated"]["attrHiddenAfterTrue"], true);
    assert_eq!(res["mutated"]["attrHiddenAfterFalse"], false);
    assert_eq!(res["mutated"]["tabIndex"], 3);
    assert_eq!(res["mutated"]["accessKey"], "k");
    assert_eq!(res["mutated"]["draggable"], true);
    assert_eq!(res["mutated"]["spellcheck"], false);
    assert_eq!(res["mutated"]["nonce"], "n123");
    assert_eq!(res["mutated"]["badCeErr"], "SyntaxError");
    assert_eq!(res["mutated"]["cePlain"], "plaintext-only");

    assert_eq!(res["sameDataset"], true);
    assert_eq!(res["sameStyle"], true);
    assert_eq!(res["datasetVal"], "42");
    assert_eq!(res["dataAttr"], "ok");
    assert_eq!(res["styleColor"], "rgb(1, 2, 3)");

    let inner_text = res["collectedInnerText"].as_str().unwrap();
    assert!(inner_text.contains("Hello"), "innerText={inner_text:?}");
    assert!(inner_text.contains("VisInner"), "innerText={inner_text:?}");
    assert!(
        !inner_text.contains("HiddenByCSS"),
        "innerText={inner_text:?}"
    );
    assert!(
        !inner_text.contains("HiddenByAttr"),
        "innerText={inner_text:?}"
    );
    assert!(!inner_text.contains("ignored"), "innerText={inner_text:?}");
    assert!(
        !inner_text.contains("TemplateIgnored"),
        "innerText={inner_text:?}"
    );
    assert!(
        !inner_text.contains("InvisOuter"),
        "innerText={inner_text:?}"
    );
    assert!(
        inner_text.contains("Para with spaces"),
        "innerText={inner_text:?}"
    );
    assert!(
        inner_text.contains("  pre  line 1\n  pre  line 2"),
        "innerText={inner_text:?}"
    );
    assert!(inner_text.contains("A\tB"), "innerText={inner_text:?}");

    assert_eq!(res["mutBrCount"], 1);
    assert_eq!(res["mutReadBack"], "Line1\nLine2");
    assert!(res["moRecordCount"].as_u64().unwrap() >= 1);
    assert!(res["outerWrapHtml"].as_str().unwrap().contains("<br>"));

    assert_eq!(res["layoutMetrics"]["boxW"], 120);
    assert_eq!(res["layoutMetrics"]["boxH"], 60);
    assert_eq!(res["layoutMetrics"]["boxHasParent"], true);
    assert_eq!(res["layoutMetrics"]["noneW"], 0);
    assert_eq!(res["layoutMetrics"]["noneH"], 0);
    assert_eq!(res["layoutMetrics"]["noneParentNull"], true);

    assert_eq!(res["focusFlow"]["activeAfterFocus"], true);
    assert_eq!(res["focusFlow"]["activeAfterBlur"], true);
    assert_eq!(res["focusFlow"]["clickCount"], 1);
    assert_eq!(res["focusFlow"]["focusCount"], 1);
    assert_eq!(res["focusFlow"]["blurCount"], 1);
}

#[tokio::test]
async fn svg_template_and_iframe_elements() {
    let res = eval_async_json(
        "",
        r#"
        <svg id="s" viewBox="0 0 200 100" class="icon">
            <g id="grp">
                <rect id="r" x="10" y="20" width="50" height="30"></rect>
                <circle id="c" cx="100" cy="50" r="15"></circle>
                <ellipse id="e" cx="40" cy="40" rx="10" ry="5"></ellipse>
                <line id="l" x1="5" y1="5" x2="25" y2="35"></line>
                <path id="p" d="M 10 10 L 60 40"></path>
                <text id="t" x="5" y="20" font-size="20">Hi🚀</text>
            </g>
        </svg>
        <template id="tpl"><p class="in">Inside</p><template id="innerTpl"><span>Deep</span></template></template>
        <iframe id="ifr" name="f1" sandbox="allow-scripts" srcdoc="<div id='childDiv'>HelloIframe</div>"></iframe>
        "#,
        None,
        r#"
        // --- SVGElement ---
        const svg = document.getElementById('s');
        const grp = document.getElementById('grp');
        const rect = document.getElementById('r');
        const circ = document.getElementById('c');
        const ell = document.getElementById('e');
        const line = document.getElementById('l');
        const path = document.getElementById('p');
        const txt = document.getElementById('t');

        const svgClassSame = svg.className === svg.className;
        const svgClassInit = svg.className.baseVal;
        svg.className.baseVal = 'icon active';
        const svgClassAfter = svg.getAttribute('class');

        const rb = rect.getBBox();
        const cb = circ.getBBox();
        const eb = ell.getBBox();
        const lb = line.getBBox();
        const pb = path.getBBox();
        const gb = grp.getBBox();
        const tb = txt.getBBox();
        const sb = svg.getBBox();

        let badCharErr = 'no-throw';
        try { txt.getExtentOfChar(99); } catch (e) { badCharErr = e.name; }
        const ext0 = txt.getExtentOfChar(0);

        const svgInfo = {
            isSvg: svg instanceof SVGElement && rect instanceof SVGElement,
            notHtml: !(rect instanceof HTMLElement),
            ownerSvg: rect.ownerSVGElement === svg,
            rootOwnerNull: svg.ownerSVGElement === null,
            viewport: rect.viewportElement === svg,
            svgClassSame,
            svgClassInit,
            svgClassAfter,
            animVal: svg.className.animVal,
            sameDataset: svg.dataset === svg.dataset,
            sameStyle: svg.style === svg.style,
            rbIsDomRect: rb instanceof DOMRect,
            rb: [rb.x, rb.y, rb.width, rb.height],
            cb: [cb.x, cb.y, cb.width, cb.height],
            eb: [eb.x, eb.y, eb.width, eb.height],
            lb: [lb.x, lb.y, lb.width, lb.height],
            pb: [pb.x, pb.y, pb.width, pb.height],
            gbNonZero: gb.width > 0 && gb.height > 0,
            tbNonZero: tb.width > 0 && tb.height > 0,
            sbNonZero: sb.width > 0 && sb.height > 0,
            numChars: txt.getNumberOfChars(), // 'Hi' (2) + '🚀' surrogate pair (2) = 4 UTF-16 code units
            textLenGt0: txt.getComputedTextLength() > 0,
            subLenLtFull: txt.getSubStringLength(0, 2) < txt.getComputedTextLength(),
            ext0Gt0: ext0.width > 0 && ext0.height > 0,
            badCharErr,
        };

        // --- HTMLTemplateElement ---
        const tpl = document.getElementById('tpl');
        const contentSame = tpl.content === tpl.content;
        const contentIsFrag = tpl.content instanceof DocumentFragment;
        const tplChildrenLen = tpl.children.length;
        const tplContentKids = tpl.content.children.length;
        const imported = document.importNode(tpl.content, true);
        const importedDeepSpan = imported.querySelector('#innerTpl')?.content?.querySelector('span')?.textContent;

        const tpl2 = document.createElement('template');
        tpl2.innerHTML = '<b>Bold</b>';
        tpl2.shadowRootMode = 'open';
        tpl2.shadowRootDelegatesFocus = true;
        const tplInfo = {
            isTpl: tpl instanceof HTMLTemplateElement && tpl instanceof HTMLElement,
            contentSame,
            contentIsFrag,
            tplChildrenLen,
            tplContentKids,
            importedDeepSpan,
            tpl2Inner: tpl2.innerHTML,
            tpl2ContentTag: tpl2.content.firstElementChild?.tagName,
            shadowMode: tpl2.shadowRootMode,
            delegatesFocus: tpl2.shadowRootDelegatesFocus,
        };

        // --- HTMLIFrameElement ---
        const ifr = document.getElementById('ifr');
        const sandboxSame = ifr.sandbox === ifr.sandbox;
        const sandboxIsTokenList = ifr.sandbox instanceof DOMTokenList;
        const hasScripts = ifr.sandbox.contains('allow-scripts');
        ifr.sandbox = 'allow-scripts allow-same-origin';
        const hasSameOrigin = ifr.sandbox.contains('allow-same-origin');
        ifr.width = '400';
        ifr.height = '300';
        ifr.allowFullscreen = true;
        ifr.loading = 'lazy';
        const ifrInfo = {
            isIfr: ifr instanceof HTMLIFrameElement && ifr instanceof HTMLElement,
            name: ifr.name,
            sandboxSame,
            sandboxIsTokenList,
            hasScripts,
            hasSameOrigin,
            width: ifr.width,
            height: ifr.height,
            allowFullscreen: ifr.allowFullscreen,
            loading: ifr.loading,
            hasContentWin: ifr.contentWindow !== null && ifr.contentWindow !== window,
            hasContentDoc: ifr.contentDocument !== null,
            srcdocVal: ifr.srcdoc,
            childBodyHtml: ifr.contentDocument?.body?.innerHTML ?? null,
        };

        return { svgInfo, tplInfo, ifrInfo };
        "#,
    )
    .await;

    assert_eq!(res["svgInfo"]["isSvg"], true);
    assert_eq!(res["svgInfo"]["notHtml"], true);
    assert_eq!(res["svgInfo"]["ownerSvg"], true);
    assert_eq!(res["svgInfo"]["rootOwnerNull"], true);
    assert_eq!(res["svgInfo"]["viewport"], true);
    assert_eq!(res["svgInfo"]["svgClassSame"], true);
    assert_eq!(res["svgInfo"]["svgClassInit"], "icon");
    assert_eq!(res["svgInfo"]["svgClassAfter"], "icon active");
    assert_eq!(res["svgInfo"]["animVal"], "icon active");
    assert_eq!(res["svgInfo"]["sameDataset"], true);
    assert_eq!(res["svgInfo"]["sameStyle"], true);
    assert_eq!(res["svgInfo"]["rbIsDomRect"], true);
    assert_eq!(res["svgInfo"]["rb"], serde_json::json!([10, 20, 50, 30]));
    assert_eq!(res["svgInfo"]["cb"], serde_json::json!([85, 35, 30, 30]));
    assert_eq!(res["svgInfo"]["eb"], serde_json::json!([30, 35, 20, 10]));
    assert_eq!(res["svgInfo"]["lb"], serde_json::json!([5, 5, 20, 30]));
    assert_eq!(res["svgInfo"]["pb"], serde_json::json!([10, 10, 50, 30]));
    assert_eq!(res["svgInfo"]["gbNonZero"], true);
    assert_eq!(res["svgInfo"]["tbNonZero"], true);
    assert_eq!(res["svgInfo"]["sbNonZero"], true);
    assert_eq!(res["svgInfo"]["numChars"], 4);
    assert_eq!(res["svgInfo"]["textLenGt0"], true);
    assert_eq!(res["svgInfo"]["subLenLtFull"], true);
    assert_eq!(res["svgInfo"]["ext0Gt0"], true);
    assert_eq!(res["svgInfo"]["badCharErr"], "IndexSizeError");

    assert_eq!(res["tplInfo"]["isTpl"], true);
    assert_eq!(res["tplInfo"]["contentSame"], true);
    assert_eq!(res["tplInfo"]["contentIsFrag"], true);
    assert_eq!(res["tplInfo"]["tplChildrenLen"], 0);
    assert_eq!(res["tplInfo"]["tplContentKids"], 2);
    assert_eq!(res["tplInfo"]["importedDeepSpan"], "Deep");
    assert_eq!(res["tplInfo"]["tpl2Inner"], "<b>Bold</b>");
    assert_eq!(res["tplInfo"]["tpl2ContentTag"], "B");
    assert_eq!(res["tplInfo"]["shadowMode"], "open");
    assert_eq!(res["tplInfo"]["delegatesFocus"], true);

    assert_eq!(res["ifrInfo"]["isIfr"], true);
    assert_eq!(res["ifrInfo"]["name"], "f1");
    assert_eq!(res["ifrInfo"]["sandboxSame"], true);
    assert_eq!(res["ifrInfo"]["sandboxIsTokenList"], true);
    assert_eq!(res["ifrInfo"]["hasScripts"], true);
    assert_eq!(res["ifrInfo"]["hasSameOrigin"], true);
    assert_eq!(res["ifrInfo"]["width"], "400");
    assert_eq!(res["ifrInfo"]["height"], "300");
    assert_eq!(res["ifrInfo"]["allowFullscreen"], true);
    assert_eq!(res["ifrInfo"]["loading"], "lazy");
    assert_eq!(res["ifrInfo"]["hasContentWin"], true);
    assert_eq!(res["ifrInfo"]["hasContentDoc"], true);
    assert!(
        res["ifrInfo"]["srcdocVal"]
            .as_str()
            .unwrap()
            .contains("HelloIframe")
    );
    assert!(
        res["ifrInfo"]["childBodyHtml"]
            .as_str()
            .unwrap()
            .contains("HelloIframe")
    );
}
