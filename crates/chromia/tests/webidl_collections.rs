//! Integration tests for Wave 3A native V8 WebIDL DOM collection interfaces
//! (`DOMTokenList`, `NodeList`, `HTMLCollection`):
//! - Chrome-matching descriptors, `[native code]` `toString`, `Illegal constructor`,
//!   receiver brand checks (`Illegal invocation`), and `Array.prototype` value-iterator
//!   identity (`entries`, `keys`, `values`, `forEach`, `[Symbol.iterator]`)
//! - `DOMTokenList` live `DomState` attribute sync, ordered-set deduplication,
//!   WHATWG ASCII whitespace token validation (`SyntaxError` / `InvalidCharacterError`),
//!   `supports()` `TypeError`, variadic `add`/`remove`, `toggle`, `replace`, and iterators
//! - `NodeList` indexed property handler, `item()`, and iterators via real DOM APIs
//! - `HTMLCollection` indexed + non-masking named property handler (`id` / `name`),
//!   enumerable vs own-property-name parity (`Object.keys` vs `Object.getOwnPropertyNames`)
//! - Child iframe realm isolation, `DedicatedWorkerGlobalScope` exclusion, zero
//!   transient-hook leaks on `window`, and cyclic JS reference GC reclamation

use chromia::dom::Dom;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::runtime::{create_worker_runtime, BrowserRuntimeOptions};
use chromia::js_runtime::webidl::collections::{
    new_dom_token_list, new_html_collection, new_node_list,
};
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::stealth::presets;
use chromia::Page;
use deno_core::v8;
use serde_json::Value;

async fn page_with_html(html: &str) -> Page {
    Page::from_html_with_url(
        html,
        "https://collections.example/test",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page")
}

fn eval_json(page: &mut Page, expr: &str) -> Value {
    let raw = page
        .evaluate(expr)
        .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}

#[tokio::test]
async fn collections_native_descriptors_iterators_and_brand_checks() {
    let mut page = page_with_html("<!DOCTYPE html><html><body><div></div></body></html>").await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name + ': ' + e.message; }
            }
            const ctors = ['DOMTokenList', 'NodeList', 'HTMLCollection'];
            const ctorInfo = {};
            for (const name of ctors) {
                const C = window[name];
                const d = Object.getOwnPropertyDescriptor(window, name);
                const tagDesc = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
                ctorInfo[name] = {
                    isFn: typeof C === 'function',
                    len: C.length,
                    native: C.toString().includes('[native code]'),
                    protoIsFnProto: Object.getPrototypeOf(C) === Function.prototype,
                    globalDesc: { w: d.writable, e: d.enumerable, c: d.configurable },
                    tagVal: tagDesc.value,
                    tagDesc: { w: tagDesc.writable, e: tagDesc.enumerable, c: tagDesc.configurable },
                    newErr: errName(() => new C()),
                    protoKeys: Object.getOwnPropertyNames(C.prototype).sort(),
                };
            }

            const brandErrs = {
                dtlLen: errName(() => Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'length').get.call({})),
                dtlValGet: errName(() => Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'value').get.call({})),
                dtlValSet: errName(() => Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'value').set.call({}, 'x')),
                dtlAdd: errName(() => DOMTokenList.prototype.add.call({}, 'x')),
                dtlContains: errName(() => DOMTokenList.prototype.contains.call({}, 'x')),
                dtlItem: errName(() => DOMTokenList.prototype.item.call({}, 0)),
                dtlRemove: errName(() => DOMTokenList.prototype.remove.call({}, 'x')),
                dtlReplace: errName(() => DOMTokenList.prototype.replace.call({}, 'a', 'b')),
                dtlSupports: errName(() => DOMTokenList.prototype.supports.call({}, 'a')),
                dtlToggle: errName(() => DOMTokenList.prototype.toggle.call({}, 'a')),
                dtlToString: errName(() => DOMTokenList.prototype.toString.call({})),
                nlLen: errName(() => Object.getOwnPropertyDescriptor(NodeList.prototype, 'length').get.call({})),
                nlItem: errName(() => NodeList.prototype.item.call({}, 0)),
                hcLen: errName(() => Object.getOwnPropertyDescriptor(HTMLCollection.prototype, 'length').get.call({})),
                hcItem: errName(() => HTMLCollection.prototype.item.call({}, 0)),
                hcNamedItem: errName(() => HTMLCollection.prototype.namedItem.call({}, 'a')),
            };

            const arities = {
                dtlAdd: DOMTokenList.prototype.add.length,
                dtlRemove: DOMTokenList.prototype.remove.length,
                dtlContains: DOMTokenList.prototype.contains.length,
                dtlItem: DOMTokenList.prototype.item.length,
                dtlReplace: DOMTokenList.prototype.replace.length,
                dtlSupports: DOMTokenList.prototype.supports.length,
                dtlToggle: DOMTokenList.prototype.toggle.length,
                dtlToString: DOMTokenList.prototype.toString.length,
                nlItem: NodeList.prototype.item.length,
                hcItem: HTMLCollection.prototype.item.length,
                hcNamedItem: HTMLCollection.prototype.namedItem.length,
            };

            const iterIdentity = {
                dtlEntries: DOMTokenList.prototype.entries === Array.prototype.entries,
                dtlKeys: DOMTokenList.prototype.keys === Array.prototype.keys,
                dtlValues: DOMTokenList.prototype.values === Array.prototype.values,
                dtlForEach: DOMTokenList.prototype.forEach === Array.prototype.forEach,
                dtlIter: DOMTokenList.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
                nlEntries: NodeList.prototype.entries === Array.prototype.entries,
                nlKeys: NodeList.prototype.keys === Array.prototype.keys,
                nlValues: NodeList.prototype.values === Array.prototype.values,
                nlForEach: NodeList.prototype.forEach === Array.prototype.forEach,
                nlIter: NodeList.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
                hcIter: HTMLCollection.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator],
                hcNoEntries: HTMLCollection.prototype.entries === undefined,
                hcNoForEach: HTMLCollection.prototype.forEach === undefined,
            };

            return JSON.stringify({ ctorInfo, brandErrs, arities, iterIdentity });
        })()"#,
    );

    for name in ["DOMTokenList", "NodeList", "HTMLCollection"] {
        let info = &v["ctorInfo"][name];
        assert_eq!(info["isFn"], true, "{name} must be a function");
        assert_eq!(info["len"], 0, "{name}.length must be 0");
        assert_eq!(info["native"], true, "{name} must report [native code]");
        assert_eq!(info["protoIsFnProto"], true);
        assert_eq!(
            info["globalDesc"],
            serde_json::json!({ "w": true, "e": false, "c": true })
        );
        assert_eq!(info["tagVal"], name);
        assert_eq!(
            info["tagDesc"],
            serde_json::json!({ "w": false, "e": false, "c": true })
        );
        assert!(
            info["newErr"]
                .as_str()
                .unwrap()
                .contains("Illegal constructor"),
            "{name} constructor error: {}",
            info["newErr"]
        );
    }

    assert_eq!(
        v["ctorInfo"]["DOMTokenList"]["protoKeys"],
        serde_json::json!([
            "add",
            "constructor",
            "contains",
            "entries",
            "forEach",
            "item",
            "keys",
            "length",
            "remove",
            "replace",
            "supports",
            "toString",
            "toggle",
            "value",
            "values",
        ])
    );
    assert_eq!(
        v["ctorInfo"]["NodeList"]["protoKeys"],
        serde_json::json!([
            "constructor",
            "entries",
            "forEach",
            "item",
            "keys",
            "length",
            "values",
        ])
    );
    assert_eq!(
        v["ctorInfo"]["HTMLCollection"]["protoKeys"],
        serde_json::json!(["constructor", "item", "length", "namedItem"])
    );

    for (k, err) in v["brandErrs"].as_object().unwrap() {
        assert!(
            err.as_str().unwrap().contains("Illegal invocation"),
            "brand check {k} failed: {err}"
        );
    }

    assert_eq!(
        v["arities"],
        serde_json::json!({
            "dtlAdd": 0,
            "dtlRemove": 0,
            "dtlContains": 1,
            "dtlItem": 1,
            "dtlReplace": 2,
            "dtlSupports": 1,
            "dtlToggle": 1,
            "dtlToString": 0,
            "nlItem": 1,
            "hcItem": 1,
            "hcNamedItem": 1,
        })
    );

    for (k, ok) in v["iterIdentity"].as_object().unwrap() {
        assert_eq!(ok, true, "iterator identity check failed for {k}");
    }
}

#[tokio::test]
async fn dom_token_list_live_sync_validation_and_iterators() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body>
            <div id="box" class="  alpha   beta alpha "></div>
            <div id="empty"></div>
        </body></html>"#,
    )
    .await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            function catchName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const box = document.getElementById('box');
            const cl = box.classList;
            const initial = {
                inst: cl instanceof DOMTokenList,
                sameObj: box.classList === cl,
                tag: Object.prototype.toString.call(cl),
                len: cl.length,
                val: cl.value,
                str: String(cl),
                i0: cl[0],
                i1: cl[1],
                i2Undef: cl[2] === undefined,
                item0: cl.item(0),
                item2Null: cl.item(2) === null,
                itemNegNull: cl.item(-1) === null,
                in0: '0' in cl,
                in2: '2' in cl,
                keys: Object.keys(cl),
                desc0: Object.getOwnPropertyDescriptor(cl, '0'),
                hasAlpha: cl.contains('alpha'),
                hasEmpty: cl.contains(''),
                hasSpace: cl.contains('alpha beta'),
            };

            // Live sync when attribute/className mutates externally
            box.setAttribute('class', 'one two');
            const afterSetAttr = [cl.length, cl.value, cl[0], cl[1]];

            // Direct value setter preserves raw whitespace while token set deduplicates
            cl.value = '  x\ty\nx  ';
            const afterValSet = [cl.length, cl.value, box.getAttribute('class'), cl[0], cl[1]];

            // Variadic add + remove
            cl.add('z', 'w', 'x');
            const afterAdd = [cl.length, box.getAttribute('class')];
            cl.remove('y', 'w');
            const afterRemove = [cl.length, box.getAttribute('class')];

            // Toggle with and without force
            const tog1 = cl.toggle('t');
            const tog2 = cl.toggle('t', true);
            const tog3 = cl.toggle('t', false);
            const tog4 = cl.toggle('t', false);
            const tog5 = cl.toggle('t', undefined);
            const afterToggle = [tog1, tog2, tog3, tog4, tog5, cl.contains('t')];

            // Replace (normal, missing, ordered-set duplicate collapse)
            cl.value = 'a b c';
            const repMissing = cl.replace('missing', 'q');
            const repDup1 = [cl.replace('a', 'c'), cl.value];
            cl.value = 'a b c';
            const repDup2 = [cl.replace('c', 'a'), cl.value];
            const repSame = [cl.replace('a', 'a'), cl.value];

            // Absent attribute edge cases (matches Chrome)
            const empty = document.getElementById('empty');
            empty.classList.remove();
            const remEmptyHasAttr = empty.hasAttribute('class');
            empty.classList.remove('ghost');
            const remMissHasAttr = empty.hasAttribute('class');
            empty.classList.add();
            const addEmptyAttr = [empty.hasAttribute('class'), empty.getAttribute('class')];
            empty.classList.add('solo');
            empty.classList.remove('solo');
            const clearRemAttr = [empty.hasAttribute('class'), empty.getAttribute('class')];

            // Validation errors + atomic pre-validation
            cl.value = 'base';
            const errors = {
                addEmpty: catchName(() => cl.add('')),
                addSpace: catchName(() => cl.add('a b')),
                addTab: catchName(() => cl.add('a\tb')),
                addLf: catchName(() => cl.add('a\nb')),
                addCr: catchName(() => cl.add('a\rb')),
                addFf: catchName(() => cl.add('a\x0cb')),
                atomicAdd: catchName(() => cl.add('shouldNotPersist', '')),
                atomicPersisted: cl.contains('shouldNotPersist'),
                remEmpty: catchName(() => cl.remove('')),
                remSpace: catchName(() => cl.remove('a b')),
                togEmpty: catchName(() => cl.toggle('')),
                togSpace: catchName(() => cl.toggle('a b')),
                repOldEmpty: catchName(() => cl.replace('', 'b')),
                repNewEmpty: catchName(() => cl.replace('missing', '')),
                repSpace: catchName(() => cl.replace('missing', 'b c')),
                supportsErr: catchName(() => cl.supports('any')),
                setterArity: catchName(() => Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'value').set.call(cl)),
            };

            // WHATWG / Chrome 148 DOMTokenList.supports() token sets (relList, sandbox, blocking, controlsList)
            const link = document.createElement('link');
            const a = document.createElement('a');
            const area = document.createElement('area');
            const form = document.createElement('form');
            const svgA = document.createElementNS('http://www.w3.org/2000/svg', 'a');
            const ifr = document.createElement('iframe');
            const scriptEl = document.createElement('script');
            const styleEl = document.createElement('style');
            const video = document.createElement('video');
            const audio = document.createElement('audio');
            const supportsParity = {
                linkModPreload: link.relList.supports('modulepreload') && link.relList.supports('MODULEPRELOAD'),
                linkCore: ['preload','prefetch','preconnect','dns-prefetch','stylesheet','icon','canonical','manifest','alternate','compression-dictionary'].every((t) => link.relList.supports(t)),
                linkEdgeFalse: !link.relList.supports('bogus') && !link.relList.supports('') && !link.relList.supports('a b') && link.relList.supports({ toString() { return 'preload'; } }),
                anchorRel: [a, area, form, svgA].every((e) => e.relList.supports('noopener') && e.relList.supports('NOREFERRER') && e.relList.supports('opener') && !e.relList.supports('preload')),
                sandbox: ifr.sandbox.supports('allow-scripts') && ifr.sandbox.supports('ALLOW-SAME-ORIGIN') && ifr.sandbox.supports('allow-downloads') && !ifr.sandbox.supports('bogus'),
                blocking: [link, scriptEl, styleEl].every((e) => e.blocking.supports('render') && e.blocking.supports('RENDER') && !e.blocking.supports('bogus')),
                controls: [video, audio].every((e) => e.controlsList.supports('nodownload') && e.controlsList.supports('NOPLAYBACKRATE') && !e.controlsList.supports('bogus')),
                linkClassThrows: catchName(() => link.classList.supports('modulepreload')),
            };

            // Iterators + forEach (with thisArg & throwing callback propagation)
            cl.value = 'p q r';
            const spread = [...cl];
            const entries = Array.from(cl.entries());
            const iterKeys = Array.from(cl.keys());
            const iterVals = Array.from(cl.values());
            const feSeen = [];
            const ctx = { tag: 'T' };
            cl.forEach(function(val, idx, list) {
                feSeen.push([this.tag, idx, val, list === cl]);
            }, ctx);
            let feThrow = '';
            try {
                cl.forEach(() => { throw new RangeError('boom-dtl'); });
            } catch (e) {
                feThrow = e.name + ':' + e.message;
            }

            return JSON.stringify({
                initial,
                afterSetAttr,
                afterValSet,
                afterAdd,
                afterRemove,
                afterToggle,
                repMissing,
                repDup1,
                repDup2,
                repSame,
                remEmptyHasAttr,
                remMissHasAttr,
                addEmptyAttr,
                clearRemAttr,
                errors,
                supportsParity,
                spread,
                entries,
                iterKeys,
                iterVals,
                feSeen,
                feThrow,
            });
        })()"#,
    );

    assert_eq!(v["initial"]["inst"], true);
    assert_eq!(v["initial"]["sameObj"], true);
    assert_eq!(v["initial"]["tag"], "[object DOMTokenList]");
    assert_eq!(v["initial"]["len"], 2);
    assert_eq!(v["initial"]["val"], "  alpha   beta alpha ");
    assert_eq!(v["initial"]["str"], "  alpha   beta alpha ");
    assert_eq!(v["initial"]["i0"], "alpha");
    assert_eq!(v["initial"]["i1"], "beta");
    assert_eq!(v["initial"]["i2Undef"], true);
    assert_eq!(v["initial"]["item0"], "alpha");
    assert_eq!(v["initial"]["item2Null"], true);
    assert_eq!(v["initial"]["itemNegNull"], true);
    assert_eq!(v["initial"]["in0"], true);
    assert_eq!(v["initial"]["in2"], false);
    assert_eq!(v["initial"]["keys"], serde_json::json!(["0", "1"]));
    assert_eq!(
        v["initial"]["desc0"],
        serde_json::json!({
            "value": "alpha",
            "writable": false,
            "enumerable": true,
            "configurable": true
        })
    );
    assert_eq!(v["initial"]["hasAlpha"], true);
    assert_eq!(v["initial"]["hasEmpty"], false);
    assert_eq!(v["initial"]["hasSpace"], false);

    assert_eq!(
        v["afterSetAttr"],
        serde_json::json!([2, "one two", "one", "two"])
    );
    assert_eq!(
        v["afterValSet"],
        serde_json::json!([2, "  x\ty\nx  ", "  x\ty\nx  ", "x", "y"])
    );
    assert_eq!(v["afterAdd"], serde_json::json!([4, "x y z w"]));
    assert_eq!(v["afterRemove"], serde_json::json!([2, "x z"]));
    assert_eq!(
        v["afterToggle"],
        serde_json::json!([true, true, false, false, true, true])
    );
    assert_eq!(v["repMissing"], false);
    assert_eq!(v["repDup1"], serde_json::json!([true, "c b"]));
    assert_eq!(v["repDup2"], serde_json::json!([true, "a b"]));
    assert_eq!(v["repSame"], serde_json::json!([true, "a b"]));
    assert_eq!(v["remEmptyHasAttr"], false);
    assert_eq!(v["remMissHasAttr"], false);
    assert_eq!(v["addEmptyAttr"], serde_json::json!([true, ""]));
    assert_eq!(v["clearRemAttr"], serde_json::json!([true, ""]));

    assert_eq!(v["errors"]["addEmpty"], "SyntaxError");
    assert_eq!(v["errors"]["addSpace"], "InvalidCharacterError");
    assert_eq!(v["errors"]["addTab"], "InvalidCharacterError");
    assert_eq!(v["errors"]["addLf"], "InvalidCharacterError");
    assert_eq!(v["errors"]["addCr"], "InvalidCharacterError");
    assert_eq!(v["errors"]["addFf"], "InvalidCharacterError");
    assert_eq!(v["errors"]["atomicAdd"], "SyntaxError");
    assert_eq!(v["errors"]["atomicPersisted"], false);
    assert_eq!(v["errors"]["remEmpty"], "SyntaxError");
    assert_eq!(v["errors"]["remSpace"], "InvalidCharacterError");
    assert_eq!(v["errors"]["togEmpty"], "SyntaxError");
    assert_eq!(v["errors"]["togSpace"], "InvalidCharacterError");
    assert_eq!(v["errors"]["repOldEmpty"], "SyntaxError");
    assert_eq!(v["errors"]["repNewEmpty"], "SyntaxError");
    assert_eq!(v["errors"]["repSpace"], "InvalidCharacterError");
    assert_eq!(v["errors"]["supportsErr"], "TypeError");
    assert_eq!(v["errors"]["setterArity"], "TypeError");
    assert_eq!(
        v["supportsParity"],
        serde_json::json!({
            "linkModPreload": true,
            "linkCore": true,
            "linkEdgeFalse": true,
            "anchorRel": true,
            "sandbox": true,
            "blocking": true,
            "controls": true,
            "linkClassThrows": "TypeError",
        })
    );

    assert_eq!(v["spread"], serde_json::json!(["p", "q", "r"]));
    assert_eq!(
        v["entries"],
        serde_json::json!([[0, "p"], [1, "q"], [2, "r"]])
    );
    assert_eq!(v["iterKeys"], serde_json::json!([0, 1, 2]));
    assert_eq!(v["iterVals"], serde_json::json!(["p", "q", "r"]));
    assert_eq!(
        v["feSeen"],
        serde_json::json!([
            ["T", 0, "p", true],
            ["T", 1, "q", true],
            ["T", 2, "r", true],
        ])
    );
    assert_eq!(v["feThrow"], "RangeError:boom-dtl");
}

#[tokio::test]
async fn node_list_and_html_collection_dom_integration_and_named_lookup() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body>
            <ul id="list"><li id="li1" class="row">one</li><!--note--><li id="li2" class="row">two</li></ul>
            <div id="wrap">
                <span id="first" name="shared" class="hit"></span>
                <input id="second" name="shared" class="hit">
                <em id="item" name="nmOnly"></em>
            </div>
        </body></html>"#,
    )
    .await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            // NodeList via querySelectorAll & childNodes
            const nl = document.querySelectorAll('#list li');
            const cn = document.getElementById('list').childNodes;
            const nlDesc0 = Object.getOwnPropertyDescriptor(nl, '0');
            const nlFe = [];
            nl.forEach(function(el, i, list) {
                nlFe.push([this.k, i, el.id, list === nl]);
            }, { k: 'N' });
            let nlFeThrow = '';
            try { nl.forEach(() => { throw new Error('stop-nl'); }); } catch (e) { nlFeThrow = e.message; }
            let nlBadCb = '';
            try { nl.forEach(123); } catch (e) { nlBadCb = e.name; }

            // HTMLCollection via children, getElementsByTagName, getElementsByClassName
            const wrap = document.getElementById('wrap');
            const hc = wrap.children;
            const byTag = document.getElementsByTagName('span');
            const byCls = wrap.getElementsByClassName('hit');
            const hcDesc0 = Object.getOwnPropertyDescriptor(hc, '0');
            const hcDescFirst = Object.getOwnPropertyDescriptor(hc, 'first');

            return JSON.stringify({
                nl: {
                    inst: nl instanceof NodeList,
                    cnInst: cn instanceof NodeList,
                    tag: Object.prototype.toString.call(nl),
                    len: nl.length,
                    cnLen: cn.length,
                    i0Id: nl[0].id,
                    i1Id: nl[1].id,
                    i2Undef: nl[2] === undefined,
                    item0Id: nl.item(0).id,
                    item2Null: nl.item(2) === null,
                    itemNegNull: nl.item(-1) === null,
                    in0: '0' in nl,
                    in2: '2' in nl,
                    keys: Object.keys(nl),
                    desc0: { w: nlDesc0.writable, e: nlDesc0.enumerable, c: nlDesc0.configurable },
                    spreadIds: [...nl].map((e) => e.id),
                    entriesIds: Array.from(nl.entries()).map(([i, e]) => [i, e.id]),
                    iterKeys: Array.from(nl.keys()),
                    iterValsIds: Array.from(nl.values()).map((e) => e.id),
                    fe: nlFe,
                    feThrow: nlFeThrow,
                    badCb: nlBadCb,
                },
                hc: {
                    inst: hc instanceof HTMLCollection,
                    byTagInst: byTag instanceof HTMLCollection,
                    byClsInst: byCls instanceof HTMLCollection,
                    tag: Object.prototype.toString.call(hc),
                    len: hc.length,
                    byClsLen: byCls.length,
                    i0Id: hc[0].id,
                    i3Undef: hc[3] === undefined,
                    item0Same: hc.item(0) === hc[0],
                    item99Null: hc.item(99) === null,
                    namedFirst: hc.namedItem('first') === hc[0],
                    namedShared: hc.namedItem('shared') === hc[0],
                    namedSecond: hc.namedItem('second') === hc[1],
                    namedNmOnly: hc.namedItem('nmOnly') === hc[2],
                    namedEmptyNull: hc.namedItem('') === null,
                    namedMissNull: hc.namedItem('missing') === null,
                    propFirst: hc.first === hc[0],
                    propShared: hc.shared === hc[0],
                    propNmOnly: hc.nmOnly === hc[2],
                    inFirst: 'first' in hc,
                    inNmOnly: 'nmOnly' in hc,
                    inMiss: 'missing' in hc,
                    // Non-masking: id="item" must NOT shadow HTMLCollection.prototype.item
                    itemIsFn: typeof hc.item === 'function',
                    namedItemProtoCollision: hc.namedItem('item') === hc[2],
                    desc0: { w: hcDesc0.writable, e: hcDesc0.enumerable, c: hcDesc0.configurable },
                    descFirst: {
                        w: hcDescFirst.writable,
                        e: hcDescFirst.enumerable,
                        c: hcDescFirst.configurable,
                    },
                    keys: Object.keys(hc),
                    opn: Object.getOwnPropertyNames(hc),
                    spreadIds: [...hc].map((e) => e.id),
                },
            });
        })()"#,
    );

    assert_eq!(v["nl"]["inst"], true);
    assert_eq!(v["nl"]["cnInst"], true);
    assert_eq!(v["nl"]["tag"], "[object NodeList]");
    assert_eq!(v["nl"]["len"], 2);
    assert_eq!(v["nl"]["cnLen"], 3);
    assert_eq!(v["nl"]["i0Id"], "li1");
    assert_eq!(v["nl"]["i1Id"], "li2");
    assert_eq!(v["nl"]["i2Undef"], true);
    assert_eq!(v["nl"]["item0Id"], "li1");
    assert_eq!(v["nl"]["item2Null"], true);
    assert_eq!(v["nl"]["itemNegNull"], true);
    assert_eq!(v["nl"]["in0"], true);
    assert_eq!(v["nl"]["in2"], false);
    assert_eq!(v["nl"]["keys"], serde_json::json!(["0", "1"]));
    assert_eq!(
        v["nl"]["desc0"],
        serde_json::json!({ "w": false, "e": true, "c": true })
    );
    assert_eq!(v["nl"]["spreadIds"], serde_json::json!(["li1", "li2"]));
    assert_eq!(
        v["nl"]["entriesIds"],
        serde_json::json!([[0, "li1"], [1, "li2"]])
    );
    assert_eq!(v["nl"]["iterKeys"], serde_json::json!([0, 1]));
    assert_eq!(v["nl"]["iterValsIds"], serde_json::json!(["li1", "li2"]));
    assert_eq!(
        v["nl"]["fe"],
        serde_json::json!([["N", 0, "li1", true], ["N", 1, "li2", true]])
    );
    assert_eq!(v["nl"]["feThrow"], "stop-nl");
    assert_eq!(v["nl"]["badCb"], "TypeError");

    assert_eq!(v["hc"]["inst"], true);
    assert_eq!(v["hc"]["byTagInst"], true);
    assert_eq!(v["hc"]["byClsInst"], true);
    assert_eq!(v["hc"]["tag"], "[object HTMLCollection]");
    assert_eq!(v["hc"]["len"], 3);
    assert_eq!(v["hc"]["byClsLen"], 2);
    assert_eq!(v["hc"]["i0Id"], "first");
    assert_eq!(v["hc"]["i3Undef"], true);
    assert_eq!(v["hc"]["item0Same"], true);
    assert_eq!(v["hc"]["item99Null"], true);
    assert_eq!(v["hc"]["namedFirst"], true);
    assert_eq!(v["hc"]["namedShared"], true);
    assert_eq!(v["hc"]["namedSecond"], true);
    assert_eq!(v["hc"]["namedNmOnly"], true);
    assert_eq!(v["hc"]["namedEmptyNull"], true);
    assert_eq!(v["hc"]["namedMissNull"], true);
    assert_eq!(v["hc"]["propFirst"], true);
    assert_eq!(v["hc"]["propShared"], true);
    assert_eq!(v["hc"]["propNmOnly"], true);
    assert_eq!(v["hc"]["inFirst"], true);
    assert_eq!(v["hc"]["inNmOnly"], true);
    assert_eq!(v["hc"]["inMiss"], false);
    assert_eq!(v["hc"]["itemIsFn"], true);
    assert_eq!(v["hc"]["namedItemProtoCollision"], true);
    assert_eq!(
        v["hc"]["desc0"],
        serde_json::json!({ "w": false, "e": true, "c": true })
    );
    assert_eq!(
        v["hc"]["descFirst"],
        serde_json::json!({ "w": false, "e": false, "c": true })
    );
    assert_eq!(v["hc"]["keys"], serde_json::json!(["0", "1", "2"]));
    assert_eq!(
        v["hc"]["opn"],
        serde_json::json!(["0", "1", "2", "first", "shared", "second", "item", "nmOnly"])
    );
    assert_eq!(
        v["hc"]["spreadIds"],
        serde_json::json!(["first", "second", "item"])
    );
}

#[tokio::test]
async fn collections_child_realm_worker_isolation_stealth_and_gc() {
    let mut page = page_with_html("<!DOCTYPE html><html><body></body></html>").await;

    // 1. Zero transient factory hook leaks on main window
    let leaked = eval_json(
        &mut page,
        r#"JSON.stringify(
            Object.getOwnPropertyNames(window).filter((k) =>
                k.startsWith('__bo_make_') || k.startsWith('__bo_bind_make_')
            )
        )"#,
    );
    assert_eq!(
        leaked,
        serde_json::json!([]),
        "transient collection factory hooks leaked on window: {leaked}"
    );

    // 2. Child iframe realm gets distinct native constructors, realm-local
    //    Array.prototype iterator aliases, and zero transient hooks
    let child_ok = {
        let rt = page.event_loop().runtime_mut().inner();
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = ["DOMTokenList", "NodeList", "HTMLCollection"]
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
            r#"!Object.getOwnPropertyNames(globalThis).some(
                    (k) => k.startsWith('__bo_make_') || k.startsWith('__bo_bind_make_')
                )
                && DOMTokenList.prototype.values === Array.prototype.values
                && DOMTokenList.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator]
                && NodeList.prototype.values === Array.prototype.values
                && NodeList.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator]
                && HTMLCollection.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator]"#,
        )
        .unwrap();
        let script = v8::Script::compile(cscope, src, None).unwrap();
        let res = script.run(cscope).unwrap();
        distinct && res.boolean_value(cscope)
    };
    assert!(
        child_ok,
        "child realm must have distinct native collection constructors, realm-local iterators, and zero hook leaks"
    );

    // 3. DedicatedWorkerGlobalScope must NOT expose Window-only collections
    let mut worker_rt = create_worker_runtime(Some(presets::chrome_160_macos()), false);
    let val = worker_rt
        .execute_script(
            "<worker-collections>",
            r#"JSON.stringify({
                DOMTokenList: typeof globalThis.DOMTokenList,
                NodeList: typeof globalThis.NodeList,
                HTMLCollection: typeof globalThis.HTMLCollection,
            })"#,
        )
        .expect("worker script");
    let raw = {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), &ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for name in ["DOMTokenList", "NodeList", "HTMLCollection"] {
        assert_eq!(
            parsed[name], "undefined",
            "Window-only '{name}' leaked into DedicatedWorkerGlobalScope: {parsed}"
        );
    }

    // 4. Cyclic JS reference GC reclamation across Rust constructors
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

    {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        for i in 0..100u32 {
            let dtl = new_dom_token_list(scope, u32::MAX, "class").expect("dtl");
            let k = v8::String::new(scope, "selfRef").unwrap();
            dtl.set(scope, k.into(), dtl.into());

            let item = v8::Object::new(scope);
            let id_k = v8::String::new(scope, "id").unwrap();
            let id_v = v8::String::new(scope, &format!("el{i}")).unwrap();
            item.set(scope, id_k.into(), id_v.into());
            let nl = new_node_list(scope, &[item.into()]).expect("nl");
            item.set(scope, k.into(), nl.into());

            let hc = new_html_collection(scope, &[item.into()]).expect("hc");
            let hk = v8::String::new(scope, "hcRef").unwrap();
            item.set(scope, hk.into(), hc.into());
        }
    }

    for _ in 0..4 {
        rt.collect_garbage();
    }

    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 5,
        "expected cyclic DOMTokenList/NodeList/HTMLCollection graphs to be reclaimed by V8 GC \
         (baseline={baseline}, after_gc={after_gc})"
    );
}
