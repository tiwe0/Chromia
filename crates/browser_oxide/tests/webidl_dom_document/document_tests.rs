//! Functional, warm-reuse, and cyclic full-GC reclamation tests for native
//! `Document` & `HTMLDocument` (Wave 3B).

use crate::{eval_async_json, html};
use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::StealthProfile;
use browser_oxide::Page;
use deno_core::v8;

#[tokio::test]
async fn document_creation_queries_collections_traversal_and_mutation() {
    let res = eval_async_json(
        r#"<meta charset="utf-8"><title>InitTitle</title><style>.a { color: red; }</style>"#,
        r#"
        <div id="root" class="alpha beta">
            <span class="alpha" name="item1">One</span>
            <p class="beta" name="item1">Two</p>
            <a href="https://example.com" name="anc">Link</a>
            <img src="x.png">
            <form id="f"><input name="q"></form>
            <embed src="e.swf">
            <svg><rect></rect></svg>
        </div>
        "#,
        None,
        r#"
        // Creation + InvalidCharacterError validation
        const div = document.createElement('DIV');
        const svgEl = document.createElementNS('http://www.w3.org/2000/svg', 'linearGradient');
        const txt = document.createTextNode('hi');
        const cmt = document.createComment('note');
        const frag = document.createDocumentFragment();
        const attr = document.createAttribute('DATA-X');
        attr.value = 'v1';
        const attrNs = document.createAttributeNS('http://example.com/ns', 'p:local');
        const rng = document.createRange();
        const cev = document.createEvent('CustomEvent');

        let badTagErr = 'no-throw';
        try { document.createElement('123bad'); } catch (e) { badTagErr = e.name; }
        let badAttrErr = 'no-throw';
        try { document.createAttribute('bad name'); } catch (e) { badAttrErr = e.name; }

        // importNode / adoptNode + NotSupportedError on Document
        let importDocErr = 'no-throw';
        try { document.importNode(document, true); } catch (e) { importDocErr = e.name; }
        const wrap = document.createElement('div');
        const child = document.createElement('span');
        child.textContent = 'moved';
        wrap.appendChild(child);
        const importedShallow = document.importNode(wrap, false);
        const importedDeep = document.importNode(wrap, true);
        const adopted = document.adoptNode(child);

        // ParentNode on detached Document
        const d2 = new Document();
        const d2Root = d2.createElement('html');
        d2.append(d2Root);
        const d2HasRoot = d2.documentElement === d2Root && d2.childElementCount === 1;
        const d2Root2 = d2.createElement('root2');
        d2.replaceChildren(d2Root2);
        const d2Replaced = d2.firstElementChild === d2Root2 && d2.lastElementChild === d2Root2;

        // Queries & collections
        let badSelErr = 'no-throw';
        try { document.querySelector('div[invalid=='); } catch (e) { badSelErr = e.name; }

        const allSame = document.all === document.all;
        const allArr = Array.from(document.all);
        const implSame = document.implementation === document.implementation;
        const hdoc = document.implementation.createHTMLDocument('SubDoc');
        const xdoc = document.implementation.createDocument(
            'http://example.com/ns',
            'root',
            document.implementation.createDocumentType('root', '', '')
        );

        // TreeWalker & NodeIterator
        const SHOW_ELEMENT = NodeFilter.SHOW_ELEMENT ?? 1;
        const FILTER_ACCEPT = NodeFilter.FILTER_ACCEPT ?? 1;
        const FILTER_SKIP = NodeFilter.FILTER_SKIP ?? 3;
        const root = document.getElementById('root');
        const tw = document.createTreeWalker(root, SHOW_ELEMENT, {
            acceptNode(n) {
                return n.tagName === 'SPAN' || n.tagName === 'P'
                    ? FILTER_ACCEPT
                    : FILTER_SKIP;
            }
        });
        const twTags = [];
        let cur;
        while ((cur = tw.nextNode())) twTags.push(cur.tagName);

        const ni = document.createNodeIterator(root, SHOW_ELEMENT, n =>
            n.classList.contains('alpha') ? FILTER_ACCEPT : FILTER_SKIP
        );
        const niTags = [];
        while ((cur = ni.nextNode())) niTags.push(cur.tagName);
        ni.detach();

        return {
            creation: {
                divTag: div.tagName,
                svgLocal: svgEl.localName,
                svgIsSvg: svgEl instanceof SVGElement,
                txtType: txt.nodeType,
                cmtIsComment: cmt instanceof Comment,
                cmtData: cmt.data,
                fragIsFrag: frag instanceof DocumentFragment,
                attrIsAttr: attr instanceof Attr,
                attrName: attr.name,
                attrVal: attr.value,
                attrNsPrefix: attrNs.prefix,
                attrNsLocal: attrNs.localName,
                rngIsRange: rng instanceof Range,
                cevIsEvent: cev instanceof Event,
                badTagErr,
                badAttrErr,
            },
            transfer: {
                importDocErr,
                shallowKids: importedShallow.childNodes.length,
                deepText: importedDeep.textContent,
                adoptedSame: adopted === child,
                wrapKidsAfterAdopt: wrap.childNodes.length,
            },
            detachedParentNode: { d2HasRoot, d2Replaced },
            queries: {
                byId: document.getElementById('root')?.id,
                byTagCount: document.getElementsByTagName('span').length,
                byTagNsSvgRect: document.getElementsByTagNameNS('http://www.w3.org/2000/svg', 'rect').length,
                byClassAlpha: document.getElementsByClassName('alpha').length,
                byClassBoth: document.getElementsByClassName('alpha beta').length,
                byNameItem1: document.getElementsByName('item1').length,
                qsText: document.querySelector('#root p.beta')?.textContent,
                qsaCount: document.querySelectorAll('#root > .alpha, #root > .beta').length,
                badSelErr,
            },
            collections: {
                forms: document.forms.length,
                images: document.images.length,
                links: document.links.length,
                anchors: document.anchors.length,
                embeds: document.embeds.length,
                plugins: document.plugins.length,
                styleSheets: document.styleSheets.length,
                styleSheetsSame: document.styleSheets === document.styleSheets,
                allSame,
                allLenMatches: allArr.length === document.all.length && document.all.length > 5,
                allNamedRoot: document.all.namedItem('root')?.id,
            },
            impl: {
                implSame,
                hasFeature: document.implementation.hasFeature(),
                hdocTitle: hdoc.title,
                hdocHasBody: hdoc.body !== null,
                hdocHasDoctype: hdoc.doctype?.name === 'html',
                xdocRootTag: xdoc.documentElement?.localName,
                xdocDoctype: xdoc.doctype?.name,
            },
            traversal: { twTags, niTags },
        };
        "#,
    )
    .await;

    assert_eq!(res["creation"]["divTag"], "DIV");
    assert_eq!(res["creation"]["svgLocal"], "linearGradient");
    assert_eq!(res["creation"]["svgIsSvg"], true);
    assert_eq!(res["creation"]["txtType"], 3);
    assert_eq!(res["creation"]["cmtIsComment"], true);
    assert_eq!(res["creation"]["cmtData"], "note");
    assert_eq!(res["creation"]["fragIsFrag"], true);
    assert_eq!(res["creation"]["attrIsAttr"], true);
    assert_eq!(res["creation"]["attrName"], "data-x");
    assert_eq!(res["creation"]["attrVal"], "v1");
    assert_eq!(res["creation"]["attrNsPrefix"], "p");
    assert_eq!(res["creation"]["attrNsLocal"], "local");
    assert_eq!(res["creation"]["rngIsRange"], true);
    assert_eq!(res["creation"]["cevIsEvent"], true);
    assert_eq!(res["creation"]["badTagErr"], "InvalidCharacterError");
    assert_eq!(res["creation"]["badAttrErr"], "InvalidCharacterError");

    assert_eq!(res["transfer"]["importDocErr"], "NotSupportedError");
    assert_eq!(res["transfer"]["shallowKids"], 0);
    assert_eq!(res["transfer"]["deepText"], "moved");
    assert_eq!(res["transfer"]["adoptedSame"], true);
    assert_eq!(res["transfer"]["wrapKidsAfterAdopt"], 0);

    assert_eq!(res["detachedParentNode"]["d2HasRoot"], true);
    assert_eq!(res["detachedParentNode"]["d2Replaced"], true);

    assert_eq!(res["queries"]["byId"], "root");
    assert_eq!(res["queries"]["byTagCount"], 1);
    assert_eq!(res["queries"]["byTagNsSvgRect"], 1);
    assert_eq!(res["queries"]["byClassAlpha"], 2);
    assert_eq!(res["queries"]["byClassBoth"], 1);
    assert_eq!(res["queries"]["byNameItem1"], 2);
    assert_eq!(res["queries"]["qsText"], "Two");
    assert_eq!(res["queries"]["qsaCount"], 2);
    assert_eq!(res["queries"]["badSelErr"], "SyntaxError");

    assert_eq!(res["collections"]["forms"], 1);
    assert_eq!(res["collections"]["images"], 1);
    assert_eq!(res["collections"]["links"], 1);
    assert_eq!(res["collections"]["anchors"], 1);
    assert_eq!(res["collections"]["embeds"], 1);
    assert_eq!(res["collections"]["plugins"], 1);
    assert_eq!(res["collections"]["styleSheets"], 1);
    assert_eq!(res["collections"]["styleSheetsSame"], true);
    assert_eq!(res["collections"]["allSame"], true);
    assert_eq!(res["collections"]["allLenMatches"], true);
    assert_eq!(res["collections"]["allNamedRoot"], "root");

    assert_eq!(res["impl"]["implSame"], true);
    assert_eq!(res["impl"]["hasFeature"], true);
    assert_eq!(res["impl"]["hdocTitle"], "SubDoc");
    assert_eq!(res["impl"]["hdocHasBody"], true);
    assert_eq!(res["impl"]["hdocHasDoctype"], true);
    assert_eq!(res["impl"]["xdocRootTag"], "root");
    assert_eq!(res["impl"]["xdocDoctype"], "root");

    assert_eq!(res["traversal"]["twTags"], serde_json::json!(["SPAN", "P"]));
    assert_eq!(
        res["traversal"]["niTags"],
        serde_json::json!(["DIV", "SPAN"])
    );
}

#[tokio::test]
async fn document_props_cookie_stream_warm_reuse_and_cyclic_gc() {
    let res = eval_async_json(
        r#"<meta charset="utf-8"><title>Orig</title>"#,
        r#"<div id="base">Base</div>"#,
        None,
        r#"
        const meta = {
            hasHtml: document.documentElement?.tagName === 'HTML',
            hasHead: document.head?.tagName === 'HEAD',
            hasBody: document.body?.tagName === 'BODY',
            doctype: document.doctype?.name,
            titleInit: document.title,
            charset: document.characterSet,
            charsetAlias: document.charset,
            inputEncoding: document.inputEncoding,
            contentType: document.contentType,
            compatMode: document.compatMode,
            readyState: document.readyState,
            hidden: document.hidden,
            vis: document.visibilityState,
            fullscreenEnabled: document.fullscreenEnabled,
            fullscreenEl: document.fullscreenElement,
            designModeInit: document.designMode,
            hasFocus: document.hasFocus(),
            selNonNull: document.getSelection() !== null,
        };

        document.title = 'UpdatedTitle';
        document.dir = 'rtl';
        document.designMode = 'ON';
        document.designMode = 'invalid-val';
        document.domain = 'custom.example';

        let badBodyErr = 'no-throw';
        try { document.body = 'not-an-element'; } catch (e) { badBodyErr = e.name; }

        // document.cookie sync with __jsCookies
        document.cookie = 'a=1; path=/';
        document.cookie = 'b=two; path=/';
        const ckBoth = document.cookie;
        document.cookie = 'a=1; max-age=0';
        const ckAfterDel = document.cookie;

        // document.open / write / writeln / close + MO
        const openedIsDoc = document.open() === document;
        const moRecs = [];
        const mo = new MutationObserver(r => moRecs.push(...r));
        mo.observe(document.body, { childList: true });
        document.write('<span id="written">W1</span>');
        document.writeln('<em id="w2">W2</em>');
        document.close();
        await Promise.resolve();
        mo.disconnect();

        // Viewport point queries & exitFullscreen Promise
        const inPt = document.elementFromPoint(10, 10) !== null;
        const outPt = document.elementFromPoint(-5, -5) === null;
        const inPts = document.elementsFromPoint(10, 10).length;
        const outPts = document.elementsFromPoint(99999, 99999).length;
        await document.exitFullscreen();

        return {
            meta,
            titleAfter: document.title,
            dirAfter: document.dir,
            htmlDirAttr: document.documentElement.getAttribute('dir'),
            designModeAfter: document.designMode,
            domainAfter: document.domain,
            badBodyErr,
            ckBoth,
            ckAfterDel,
            openedIsDoc,
            writtenText: document.getElementById('written')?.textContent,
            w2Text: document.getElementById('w2')?.textContent,
            moCount: moRecs.length,
            inPt,
            outPt,
            inPts,
            outPts,
        };
        "#,
    )
    .await;

    assert_eq!(res["meta"]["hasHtml"], true);
    assert_eq!(res["meta"]["hasHead"], true);
    assert_eq!(res["meta"]["hasBody"], true);
    assert_eq!(res["meta"]["doctype"], "html");
    assert_eq!(res["meta"]["titleInit"], "Orig");
    assert_eq!(res["meta"]["charset"], "UTF-8");
    assert_eq!(res["meta"]["charsetAlias"], "UTF-8");
    assert_eq!(res["meta"]["inputEncoding"], "UTF-8");
    assert_eq!(res["meta"]["contentType"], "text/html");
    assert_eq!(res["meta"]["compatMode"], "CSS1Compat");
    assert_eq!(res["meta"]["hidden"], false);
    assert_eq!(res["meta"]["vis"], "visible");
    assert_eq!(res["meta"]["fullscreenEnabled"], true);
    assert!(res["meta"]["fullscreenEl"].is_null());
    assert_eq!(res["meta"]["designModeInit"], "off");
    assert_eq!(res["meta"]["hasFocus"], true);
    assert_eq!(res["meta"]["selNonNull"], true);

    assert_eq!(res["titleAfter"], "UpdatedTitle");
    assert_eq!(res["dirAfter"], "rtl");
    assert_eq!(res["htmlDirAttr"], "rtl");
    assert_eq!(res["designModeAfter"], "on");
    assert_eq!(res["domainAfter"], "custom.example");
    assert_eq!(res["badBodyErr"], "HierarchyRequestError");

    let ck_both = res["ckBoth"].as_str().unwrap();
    assert!(ck_both.contains("a=1") && ck_both.contains("b=two"));
    let ck_after = res["ckAfterDel"].as_str().unwrap();
    assert!(!ck_after.contains("a=1") && ck_after.contains("b=two"));

    assert_eq!(res["openedIsDoc"], true);
    assert_eq!(res["writtenText"], "W1");
    assert_eq!(res["w2Text"], "W2");
    assert!(res["moCount"].as_u64().unwrap() >= 1);
    assert_eq!(res["inPt"], true);
    assert_eq!(res["outPt"], true);
    assert!(res["inPts"].as_u64().unwrap() >= 1);
    assert_eq!(res["outPts"], 0);

    // Warm-reuse reset clears per-document cache state & preserves window.document.
    let mut page = Page::from_html(
        &html("<title>Page1</title>", r#"<button id="b1">B1</button>"#),
        None::<StealthProfile>,
    )
    .await
    .expect("warm page");
    page.evaluate(
        r#"
        document.domain = 'dirty.example';
        document.designMode = 'on';
        document.getElementById('b1').focus();
        "#,
    )
    .unwrap();
    assert_eq!(page.evaluate("document.domain").unwrap(), "dirty.example");
    assert_eq!(page.evaluate("document.designMode").unwrap(), "on");

    page.reset_for_reuse();
    page.reload_html(
        &html("<title>Page2</title>", r#"<div id="p2">Two</div>"#),
        "about:blank",
    );
    assert_eq!(page.evaluate("document.title").unwrap(), "Page2");
    assert_eq!(page.evaluate("document.designMode").unwrap(), "off");
    assert_eq!(page.evaluate("document.domain").unwrap(), "");
    assert_eq!(
        page.evaluate("document.getElementById('p2')?.textContent")
            .unwrap(),
        "Two"
    );
    assert_eq!(
        page.evaluate("document.getElementById('b1') === null")
            .unwrap(),
        "true"
    );
    assert_eq!(
        page.evaluate("Object.getOwnPropertyDescriptor(window, 'document').configurable")
            .unwrap(),
        "false"
    );

    // Cyclic full-GC reclamation: 60 detached cyclic graphs across all 6 interfaces.
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            ..Default::default()
        },
    );
    let baseline = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.perform_microtask_checkpoint();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    rt.execute_script(
        r#"
        (() => {
            for (let i = 0; i < 60; i++) {
                const d = new Document();
                const el = d.createElement('div');
                const svg = d.createElementNS('http://www.w3.org/2000/svg', 'svg');
                const tpl = d.createElement('template');
                const ifr = d.createElement('iframe');
                el.dataset.k = String(i);
                el.style.color = 'red';
                svg.className.baseVal = 'c' + i;
                tpl.innerHTML = '<span>t</span>';
                ifr.sandbox.add('allow-scripts');
                d.append(el);
                el.appendChild(svg);
                el.appendChild(tpl);
                el.appendChild(ifr);
                const tw = d.createTreeWalker(d, 0xffffffff, () => 1);
                const ni = d.createNodeIterator(d, 0xffffffff, () => 1);
                const impl = d.implementation;
                const all = d.all;
                // Deliberate JS reference cycles back into the wrappers:
                el.__cyc = { d, svg, tpl, ifr, tw, ni, impl, all, ds: el.dataset, st: el.style };
                d.__cyc = el;
                svg.__cyc = el;
                tpl.content.__cyc = tpl;
                ifr.sandbox.__cyc = ifr;
            }
        })();
        "#,
        None,
    )
    .expect("create 60 cyclic graphs");
    let after = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.perform_microtask_checkpoint();
        for _ in 0..4 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };
    assert!(
        after <= baseline + 10,
        "cyclic DOM graphs leaked native WebIdlStore slots: baseline={baseline}, after={after}"
    );
}

#[tokio::test]
async fn round1_review_regressions() {
    let res = eval_async_json(
        "",
        r#"<div id="el"></div><button id="btn">FocusMe</button><template id="tpl"><b>hi</b></template>"#,
        None,
        r#"
        function errName(fn) {
            try { fn(); return 'ok'; } catch (e) { return e.name; }
        }

        // #9: document.body self-assignment, tag/cycle validation, and valid replacement
        const origBody = document.body;
        document.body = origBody;
        const bodyAfterSelf = document.body === origBody;
        const bodyDivErr = errName(() => { document.body = document.createElement('div'); });
        const bodyHtmlErr = errName(() => { document.body = document.documentElement; });
        const newBody = document.createElement('body');
        newBody.id = 'freshBody';
        document.body = newBody;
        const bodyReplaced = document.body === newBody && document.body.id === 'freshBody';
        document.body = origBody;
        const bodyRestored = document.body === origBody;

        // #10: remove_reflected_attr evicts cached Attr wrapper from NamedNodeMap
        const el = document.getElementById('el');
        el.hidden = true;
        const hiddenAttr = el.getAttributeNode('hidden');
        const ownerBefore = hiddenAttr.ownerElement === el;
        el.hidden = false;
        const ownerAfter = hiddenAttr.ownerElement === null;
        const attrGone = el.getAttributeNode('hidden') === null
            && el.attributes.getNamedItem('hidden') === null;

        // #11a: detached Document activeElement does not leak main document's focus
        const btn = document.getElementById('btn');
        btn.focus();
        const mainActive = document.activeElement === btn;
        const emptyDetached = new Document();
        const emptyActiveNull = emptyDetached.activeElement === null;
        const subHtml = document.implementation.createHTMLDocument('sub');
        const subActiveIsOwnBody = subHtml.activeElement === subHtml.body;

        // #11b: adoptNode rejects Document/ShadowRoot with NotSupportedError & adopts Attr
        const shHost = document.createElement('div');
        const sr = shHost.attachShadow({ mode: 'open' });
        const adoptDocErr = errName(() => document.adoptNode(document));
        const adoptShadowErr = errName(() => document.adoptNode(sr));
        el.setAttribute('data-adopt', 'keep');
        const ownedAttr = el.getAttributeNode('data-adopt');
        const importedAttr = document.importNode(ownedAttr, true);
        const adoptedAttr = document.adoptNode(ownedAttr);
        const attrAdopt = {
            sameObj: adoptedAttr === ownedAttr,
            valKept: adoptedAttr.value === 'keep',
            ownerNull: adoptedAttr.ownerElement === null,
            elRemoved: !el.hasAttribute('data-adopt'),
            importedDistinct: importedAttr !== ownedAttr && importedAttr.value === 'keep' && importedAttr.ownerElement === null,
        };

        // #12: HTMLTemplateElement.innerHTML = null clears to "" (LegacyNullToEmptyString)
        const tpl = document.getElementById('tpl');
        const tplBefore = tpl.innerHTML;
        tpl.innerHTML = null;
        const tplAfterNull = tpl.innerHTML;
        const tplChildCount = tpl.content.childNodes.length;

        return {
            bodyAfterSelf,
            bodyDivErr,
            bodyHtmlErr,
            bodyReplaced,
            bodyRestored,
            ownerBefore,
            ownerAfter,
            attrGone,
            mainActive,
            emptyActiveNull,
            subActiveIsOwnBody,
            adoptDocErr,
            adoptShadowErr,
            attrAdopt,
            tplBefore,
            tplAfterNull,
            tplChildCount,
        };
        "#,
    )
    .await;

    assert_eq!(res["bodyAfterSelf"], true);
    assert_eq!(res["bodyDivErr"], "HierarchyRequestError");
    assert_eq!(res["bodyHtmlErr"], "HierarchyRequestError");
    assert_eq!(res["bodyReplaced"], true);
    assert_eq!(res["bodyRestored"], true);

    assert_eq!(res["ownerBefore"], true);
    assert_eq!(res["ownerAfter"], true);
    assert_eq!(res["attrGone"], true);

    assert_eq!(res["mainActive"], true);
    assert_eq!(res["emptyActiveNull"], true);
    assert_eq!(res["subActiveIsOwnBody"], true);

    assert_eq!(res["adoptDocErr"], "NotSupportedError");
    assert_eq!(res["adoptShadowErr"], "NotSupportedError");
    assert_eq!(res["attrAdopt"]["sameObj"], true);
    assert_eq!(res["attrAdopt"]["valKept"], true);
    assert_eq!(res["attrAdopt"]["ownerNull"], true);
    assert_eq!(res["attrAdopt"]["elRemoved"], true);
    assert_eq!(res["attrAdopt"]["importedDistinct"], true);

    assert_eq!(res["tplBefore"], "<b>hi</b>");
    assert_eq!(res["tplAfterNull"], "");
    assert_eq!(res["tplChildCount"], 0);
}
