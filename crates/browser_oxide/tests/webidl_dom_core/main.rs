//! Integration tests for Wave 3B native V8 WebIDL Core DOM Tree interfaces
//! (`Node`, `CharacterData`, `Text`, `Comment`, `DocumentType`,
//! `DocumentFragment`, `ShadowRoot`), unified `DomWrapperCache`, direct Rust
//! `MutationObserver` dispatch, warm-reuse reset, child-realm & Worker
//! isolation, and cyclic GC reclamation.

mod regressions;

use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::runtime::{create_worker_runtime, BrowserRuntimeOptions};
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use browser_oxide::stealth::presets;
use browser_oxide::Page;
use deno_core::v8;
use serde_json::Value;

pub(crate) async fn page_with_html(html: &str) -> Page {
    Page::from_html_with_url(
        html,
        "https://dom-core.example/page",
        Some(presets::chrome_160_macos()),
    )
    .await
    .expect("create page")
}

pub(crate) fn eval_json(page: &mut Page, expr: &str) -> Value {
    let raw = page
        .evaluate(expr)
        .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON '{raw}': {e}"))
}

#[tokio::test]
async fn dom_core_descriptors_constants_inheritance_and_brand_checks() {
    let mut page = page_with_html("<!DOCTYPE html><html><body><div></div></body></html>").await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            function errMsg(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name + ': ' + e.message; }
            }
            const names = [
                'Node',
                'CharacterData',
                'Text',
                'Comment',
                'DocumentType',
                'DocumentFragment',
                'ShadowRoot',
            ];
            const ctors = {};
            for (const name of names) {
                const C = window[name];
                const gd = Object.getOwnPropertyDescriptor(window, name);
                const td = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
                ctors[name] = {
                    isFn: typeof C === 'function',
                    len: C.length,
                    native: C.toString().includes('[native code]'),
                    parent: Object.getPrototypeOf(C).name,
                    globalDesc: { w: gd.writable, e: gd.enumerable, c: gd.configurable },
                    tagVal: td.value,
                    tagDesc: { w: td.writable, e: td.enumerable, c: td.configurable },
                };
            }

            const illegalCtors = {
                Node: errMsg(() => new Node()),
                CharacterData: errMsg(() => new CharacterData()),
                DocumentType: errMsg(() => new DocumentType()),
                ShadowRoot: errMsg(() => new ShadowRoot()),
                TextNoNew: errMsg(() => Text()),
                CommentNoNew: errMsg(() => Comment()),
                FragmentNoNew: errMsg(() => DocumentFragment()),
            };

            const nodeConsts = [
                ['ELEMENT_NODE', 1],
                ['ATTRIBUTE_NODE', 2],
                ['TEXT_NODE', 3],
                ['CDATA_SECTION_NODE', 4],
                ['ENTITY_REFERENCE_NODE', 5],
                ['ENTITY_NODE', 6],
                ['PROCESSING_INSTRUCTION_NODE', 7],
                ['COMMENT_NODE', 8],
                ['DOCUMENT_NODE', 9],
                ['DOCUMENT_TYPE_NODE', 10],
                ['DOCUMENT_FRAGMENT_NODE', 11],
                ['NOTATION_NODE', 12],
                ['DOCUMENT_POSITION_DISCONNECTED', 1],
                ['DOCUMENT_POSITION_PRECEDING', 2],
                ['DOCUMENT_POSITION_FOLLOWING', 4],
                ['DOCUMENT_POSITION_CONTAINS', 8],
                ['DOCUMENT_POSITION_CONTAINED_BY', 16],
                ['DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC', 32],
            ];
            const constsOk = nodeConsts.every(([k, val]) => {
                const cd = Object.getOwnPropertyDescriptor(Node, k);
                const pd = Object.getOwnPropertyDescriptor(Node.prototype, k);
                return cd && pd
                    && cd.value === val && pd.value === val
                    && !cd.writable && cd.enumerable && !cd.configurable
                    && !pd.writable && pd.enumerable && !pd.configurable;
            });

            const brandErrs = {
                nodeType: errMsg(() => Object.getOwnPropertyDescriptor(Node.prototype, 'nodeType').get.call({})),
                appendChild: errMsg(() => Node.prototype.appendChild.call({}, new Text('x'))),
                cdData: errMsg(() => Object.getOwnPropertyDescriptor(CharacterData.prototype, 'data').get.call({})),
                cdSubstr: errMsg(() => CharacterData.prototype.substringData.call({}, 0, 1)),
                textSplit: errMsg(() => Text.prototype.splitText.call({}, 0)),
                dtName: errMsg(() => Object.getOwnPropertyDescriptor(DocumentType.prototype, 'name').get.call({})),
                dfQs: errMsg(() => DocumentFragment.prototype.querySelector.call({}, 'div')),
                srMode: errMsg(() => Object.getOwnPropertyDescriptor(ShadowRoot.prototype, 'mode').get.call({})),
            };

            return JSON.stringify({ ctors, illegalCtors, constsOk, brandErrs });
        })()"#,
    );

    let expected_parents = [
        ("Node", "EventTarget"),
        ("CharacterData", "Node"),
        ("Text", "CharacterData"),
        ("Comment", "CharacterData"),
        ("DocumentType", "Node"),
        ("DocumentFragment", "Node"),
        ("ShadowRoot", "DocumentFragment"),
    ];
    for (name, parent) in expected_parents {
        let info = &v["ctors"][name];
        assert_eq!(info["isFn"], true, "{name} must be a function");
        assert_eq!(info["len"], 0, "{name}.length must be 0");
        assert_eq!(info["native"], true, "{name} must be [native code]");
        assert_eq!(info["parent"], parent, "{name} parent mismatch");
        assert_eq!(
            info["globalDesc"],
            serde_json::json!({ "w": true, "e": false, "c": true })
        );
        assert_eq!(info["tagVal"], name);
        assert_eq!(
            info["tagDesc"],
            serde_json::json!({ "w": false, "e": false, "c": true })
        );
    }

    for name in ["Node", "CharacterData", "DocumentType", "ShadowRoot"] {
        assert!(
            v["illegalCtors"][name]
                .as_str()
                .unwrap()
                .contains("Illegal constructor"),
            "{name} should reject `new`: {}",
            v["illegalCtors"][name]
        );
    }
    for key in ["TextNoNew", "CommentNoNew", "FragmentNoNew"] {
        assert!(
            v["illegalCtors"][key]
                .as_str()
                .unwrap()
                .starts_with("TypeError"),
            "{key} without `new` must throw TypeError: {}",
            v["illegalCtors"][key]
        );
    }
    assert_eq!(v["constsOk"], true, "all 18 Node constants must match spec");
    for (k, err) in v["brandErrs"].as_object().unwrap() {
        assert!(
            err.as_str().unwrap().contains("Illegal invocation"),
            "brand check {k} failed: {err}"
        );
    }
}

#[tokio::test]
async fn node_tree_mutations_fragment_unwrapping_cloning_events_and_mo() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body>
            <div id="host"></div>
            <template id="tpl"><div class="inner"><template id="nested"><span>deep</span></template></div></template>
        </body></html>"#,
    )
    .await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            function catchName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const host = document.getElementById('host');
            const records = [];
            const mo = new MutationObserver((list) => {
                for (const r of list) {
                    records.push({
                        type: r.type,
                        targetId: r.target.id || r.target.nodeName,
                        added: Array.from(r.addedNodes).map((n) => n.id || n.nodeValue || n.nodeName),
                        removed: Array.from(r.removedNodes).map((n) => n.id || n.nodeValue || n.nodeName),
                        prev: r.previousSibling ? (r.previousSibling.id || r.previousSibling.nodeName) : null,
                        next: r.nextSibling ? (r.nextSibling.id || r.nextSibling.nodeName) : null,
                    });
                }
            });
            mo.observe(host, { childList: true, subtree: true });

            // DocumentFragment unwrapping & wrapper === identity + expando retention
            const frag = new DocumentFragment();
            const a = document.createElement('span');
            a.id = 'a';
            a._expando = 42;
            const b = document.createElement('span');
            b.id = 'b';
            frag.appendChild(a);
            frag.appendChild(b);
            const retFrag = host.appendChild(frag);
            const fragDrained = frag.childNodes.length === 0 && retFrag === frag;
            const identityPreserved = host.firstChild === a
                && host.lastChild === b
                && a.nextSibling === b
                && b.previousSibling === a
                && a.parentNode === host
                && a.parentElement === host
                && host.firstChild._expando === 42
                && host.childNodes instanceof NodeList
                && host.childNodes.length === 2;

            // insertBefore, replaceChild, removeChild
            const mid = document.createElement('em');
            mid.id = 'mid';
            host.insertBefore(mid, b);
            const rep = document.createElement('b');
            rep.id = 'rep';
            const oldMid = host.replaceChild(rep, mid);
            const removedB = host.removeChild(b);
            const afterMutIds = Array.from(host.childNodes).map((n) => n.id);

            // Cycle guard & NotFoundError & TypeError
            const detached = document.createElement('p');
            const errors = {
                selfCycle: catchName(() => host.appendChild(host)),
                ancestorCycle: catchName(() => a.appendChild(host)),
                removeWrongParent: catchName(() => host.removeChild(detached)),
                insertWrongRef: catchName(() => host.insertBefore(detached, b)),
                nonNodeAppend: catchName(() => host.appendChild({})),
                containsNonNode: catchName(() => host.contains({})),
            };

            // compareDocumentPosition, contains, isSameNode, isEqualNode, getRootNode, normalize
            const eqClone = host.cloneNode(true);
            const cmpSelf = host.compareDocumentPosition(host);
            const cmpContains = host.compareDocumentPosition(a);
            const cmpContainedBy = a.compareDocumentPosition(host);
            const cmpFollowing = a.compareDocumentPosition(rep);
            const cmpPreceding = rep.compareDocumentPosition(a);
            const cmpDisconnected = (host.compareDocumentPosition(detached) & Node.DOCUMENT_POSITION_DISCONNECTED) !== 0;

            const normBox = document.createElement('div');
            normBox.appendChild(new Text(''));
            normBox.appendChild(new Text('foo'));
            normBox.appendChild(new Text('bar'));
            normBox.appendChild(new Text(''));
            normBox.normalize();
            const normSnap = [normBox.childNodes.length, normBox.firstChild.data];

            // Deep nested <template> cloneNode(true)
            const tpl = document.getElementById('tpl');
            const tplClone = tpl.cloneNode(true);
            const nestedText = tplClone.content
                .querySelector('#nested')
                .content.querySelector('span').textContent;

            // textContent on Document / DocumentType is null; LegacyNullToEmptyString on Element
            const docTcNull = document.textContent === null;
            const dtTcNull = document.doctype.textContent === null;
            const nullBox = document.createElement('div');
            nullBox.textContent = 'abc';
            nullBox.textContent = null;
            const nullTcEmpty = nullBox.textContent === '' && nullBox.childNodes.length === 0;

            // EventTarget bubbling through native Node hierarchy
            const bubblePath = [];
            host.addEventListener('ping', () => bubblePath.push('host'));
            a.addEventListener('ping', () => bubblePath.push('a'));
            a.dispatchEvent(new Event('ping', { bubbles: true }));

            const syncRecords = mo.takeRecords().map((r) => ({
                type: r.type,
                added: Array.from(r.addedNodes).map((n) => n.id),
                removed: Array.from(r.removedNodes).map((n) => n.id),
            }));
            mo.disconnect();

            return JSON.stringify({
                fragDrained,
                identityPreserved,
                oldMidSame: oldMid === mid,
                removedBSame: removedB === b,
                afterMutIds,
                errors,
                isConnected: [host.isConnected, detached.isConnected],
                rootIsDoc: a.getRootNode() === document,
                containsChecks: [host.contains(a), host.contains(host), host.contains(null), host.contains(detached)],
                sameAndEqual: [host.isSameNode(host), host.isSameNode(eqClone), host.isEqualNode(eqClone), host.isEqualNode(detached)],
                cmp: [cmpSelf, cmpContains, cmpContainedBy, cmpFollowing, cmpPreceding, cmpDisconnected],
                normSnap,
                nestedText,
                docTcNull,
                dtTcNull,
                nullTcEmpty,
                bubblePath,
                syncRecords,
                nsDefault: host.isDefaultNamespace('http://www.w3.org/1999/xhtml'),
                nsLookup: host.lookupNamespaceURI(null),
            });
        })()"#,
    );

    assert_eq!(v["fragDrained"], true);
    assert_eq!(v["identityPreserved"], true);
    assert_eq!(v["oldMidSame"], true);
    assert_eq!(v["removedBSame"], true);
    assert_eq!(v["afterMutIds"], serde_json::json!(["a", "rep"]));
    assert_eq!(v["errors"]["selfCycle"], "HierarchyRequestError");
    assert_eq!(v["errors"]["ancestorCycle"], "HierarchyRequestError");
    assert_eq!(v["errors"]["removeWrongParent"], "NotFoundError");
    assert_eq!(v["errors"]["insertWrongRef"], "NotFoundError");
    assert_eq!(v["errors"]["nonNodeAppend"], "TypeError");
    assert_eq!(v["errors"]["containsNonNode"], "TypeError");
    assert_eq!(v["isConnected"], serde_json::json!([true, false]));
    assert_eq!(v["rootIsDoc"], true);
    assert_eq!(
        v["containsChecks"],
        serde_json::json!([true, true, false, false])
    );
    assert_eq!(
        v["sameAndEqual"],
        serde_json::json!([true, false, true, false])
    );
    assert_eq!(v["cmp"], serde_json::json!([0, 20, 10, 4, 2, true]));
    assert_eq!(v["normSnap"], serde_json::json!([1, "foobar"]));
    assert_eq!(v["nestedText"], "deep");
    assert_eq!(v["docTcNull"], true);
    assert_eq!(v["dtTcNull"], true);
    assert_eq!(v["nullTcEmpty"], true);
    assert_eq!(v["bubblePath"], serde_json::json!(["a", "host"]));
    assert_eq!(v["syncRecords"].as_array().unwrap().len(), 4);
    assert_eq!(v["syncRecords"][0]["added"], serde_json::json!(["a", "b"]));
    assert_eq!(v["syncRecords"][2]["added"], serde_json::json!(["rep"]));
    assert_eq!(v["syncRecords"][2]["removed"], serde_json::json!(["mid"]));
    assert_eq!(v["nsDefault"], true);
    assert_eq!(v["nsLookup"], "http://www.w3.org/1999/xhtml");
}

#[tokio::test]
async fn character_data_text_comment_in_place_mutation_and_mo() {
    let mut page = page_with_html(
        "<!DOCTYPE html><html><body><div id='box'><span id='s1'></span><span id='s2'></span></div></body></html>",
    )
    .await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            function catchName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const box = document.getElementById('box');
            const s1 = document.getElementById('s1');
            const s2 = document.getElementById('s2');

            // Svelte 5-style Comment node in-place mutation + identity preservation + MO
            const c = new Comment('anchor');
            c._marker = 'keep-me';
            box.insertBefore(c, s2);
            const mo = new MutationObserver(() => {});
            mo.observe(box, { characterData: true, characterDataOldValue: true, subtree: true });

            c.data = 'v1';
            c.appendData('-v2');
            c.insertData(0, 'pre:');
            c.deleteData(0, 4);
            c.replaceData(0, 2, 'V1');
            const cIdentity = box.childNodes[1] === c && c._marker === 'keep-me';
            const cProps = {
                inst: c instanceof Comment && c instanceof CharacterData && c instanceof Node,
                nt: c.nodeType,
                nn: c.nodeName,
                data: c.data,
                nv: c.nodeValue,
                tc: c.textContent,
                len: c.length,
                prevEl: c.previousElementSibling === s1,
                nextEl: c.nextElementSibling === s2,
            };
            const cRecords = mo.takeRecords().map((r) => [r.type, r.target === c, r.oldValue]);

            // Text node UTF-16 surrogate pair semantics + splitText + wholeText
            const t = new Text('hello 🌍');
            box.appendChild(t);
            const utf16Len = t.length;
            const subEmoji = t.substringData(6, 2);
            const tail = t.splitText(6);
            const splitOk = t.data === 'hello '
                && tail instanceof Text
                && tail.data === '🌍'
                && t.nextSibling === tail
                && t.wholeText === 'hello 🌍';

            // LegacyNullToEmptyString on data setter
            tail.data = null;
            const nullDataEmpty = tail.data === '' && tail.length === 0;

            // IndexSizeError bounds checks
            const errs = {
                substrOob: catchName(() => t.substringData(99, 1)),
                insertOob: catchName(() => t.insertData(99, 'x')),
                deleteOob: catchName(() => t.deleteData(99, 1)),
                replaceOob: catchName(() => t.replaceData(99, 1, 'x')),
                splitOob: catchName(() => t.splitText(99)),
            };

            // ChildNode mixin on CharacterData (`before`, `after`, `replaceWith`, `remove`)
            const holder = document.createElement('div');
            const mid = new Comment('m');
            holder.appendChild(mid);
            mid.before('L');
            mid.after('R');
            const afterBeforeAfter = Array.from(holder.childNodes).map((n) => n.nodeValue);
            mid.replaceWith('M2');
            const afterReplaceWith = Array.from(holder.childNodes).map((n) => n.nodeValue);
            holder.firstChild.remove();
            const afterRemove = Array.from(holder.childNodes).map((n) => n.nodeValue);
            mo.disconnect();

            return JSON.stringify({
                cIdentity,
                cProps,
                cRecords,
                utf16Len,
                subEmoji,
                splitOk,
                nullDataEmpty,
                errs,
                afterBeforeAfter,
                afterReplaceWith,
                afterRemove,
            });
        })()"#,
    );

    assert_eq!(v["cIdentity"], true);
    assert_eq!(v["cProps"]["inst"], true);
    assert_eq!(v["cProps"]["nt"], 8);
    assert_eq!(v["cProps"]["nn"], "#comment");
    assert_eq!(v["cProps"]["data"], "V1-v2");
    assert_eq!(v["cProps"]["nv"], "V1-v2");
    assert_eq!(v["cProps"]["tc"], "V1-v2");
    assert_eq!(v["cProps"]["len"], 5);
    assert_eq!(v["cProps"]["prevEl"], true);
    assert_eq!(v["cProps"]["nextEl"], true);
    assert_eq!(
        v["cRecords"],
        serde_json::json!([
            ["characterData", true, "anchor"],
            ["characterData", true, "v1"],
            ["characterData", true, "v1-v2"],
            ["characterData", true, "pre:v1-v2"],
            ["characterData", true, "v1-v2"],
        ])
    );
    assert_eq!(v["utf16Len"], 8);
    assert_eq!(v["subEmoji"], "🌍");
    assert_eq!(v["splitOk"], true);
    assert_eq!(v["nullDataEmpty"], true);
    assert_eq!(v["errs"]["substrOob"], "IndexSizeError");
    assert_eq!(v["errs"]["insertOob"], "IndexSizeError");
    assert_eq!(v["errs"]["deleteOob"], "IndexSizeError");
    assert_eq!(v["errs"]["replaceOob"], "IndexSizeError");
    assert_eq!(v["errs"]["splitOob"], "IndexSizeError");
    assert_eq!(v["afterBeforeAfter"], serde_json::json!(["L", "m", "R"]));
    assert_eq!(v["afterReplaceWith"], serde_json::json!(["L", "M2", "R"]));
    assert_eq!(v["afterRemove"], serde_json::json!(["M2", "R"]));
}

#[tokio::test]
async fn doctype_fragment_shadow_root_realms_worker_warm_reuse_and_gc() {
    let mut page =
        page_with_html("<!DOCTYPE html><html><body><div id='shost'></div></body></html>").await;
    let v = eval_json(
        &mut page,
        r#"(() => {
            function catchName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            // DocumentType
            const dt = document.doctype;
            const dtInfo = {
                inst: dt instanceof DocumentType && dt instanceof Node,
                nt: dt.nodeType,
                nn: dt.nodeName,
                name: dt.name,
                pubId: dt.publicId,
                sysId: dt.systemId,
            };

            // DocumentFragment ParentNode mixin
            const df = new DocumentFragment();
            const d1 = document.createElement('div');
            d1.id = 'f1';
            d1.className = 'hit';
            const d2 = document.createElement('span');
            d2.id = 'f2';
            d2.className = 'hit';
            df.append(d1, 'txt');
            df.prepend(d2);
            const dfInfo = {
                childrenInst: df.children instanceof HTMLCollection,
                childCount: df.childElementCount,
                firstEl: df.firstElementChild === d2,
                lastEl: df.lastElementChild === d1,
                qs: df.querySelector('.hit') === d2,
                qsaLen: df.querySelectorAll('.hit').length,
                qsaInst: df.querySelectorAll('.hit') instanceof NodeList,
                byId: df.getElementById('f1') === d1,
                badSel: catchName(() => df.querySelector('[invalid')),
            };
            df.moveBefore(d1, d2);
            const afterMoveFirst = df.firstElementChild === d1;
            df.replaceChildren('only-text');
            const afterRepChildren = [df.childNodes.length, df.childElementCount, df.firstChild.data];

            // ShadowRoot
            const shost = document.getElementById('shost');
            const sr = shost.attachShadow({ mode: 'open' });
            sr.innerHTML = '<p id="sp">inside shadow</p>';
            const sp = sr.querySelector('#sp');
            const srInfo = {
                inst: sr instanceof ShadowRoot && sr instanceof DocumentFragment && sr instanceof Node,
                mode: sr.mode,
                hostSame: sr.host === shost,
                innerHtml: sr.innerHTML,
                spConnected: sp.isConnected,
                rootLocal: sp.getRootNode() === sr,
                rootComposed: sp.getRootNode({ composed: true }) === document,
                sheetsInst: sr.styleSheets instanceof StyleSheetList,
                cloneErr: catchName(() => sr.cloneNode(true)),
            };

            // Detached `new Document()` must NOT fire main-window script or iframe hooks
            const detachedDoc = new Document();
            const dBody = detachedDoc.createElement('div');
            const dScript = detachedDoc.createElement('script');
            dScript.textContent = 'window.__detachedRan = true;';
            const dIframe = detachedDoc.createElement('iframe');
            dBody.appendChild(dScript);
            dBody.appendChild(dIframe);
            detachedDoc.appendChild(dBody);
            const detachedSafe = window.__detachedRan === undefined && window[0] === undefined;

            // Zero transient hook leaks on window
            const leaked = Object.getOwnPropertyNames(window).filter(
                (k) => k.startsWith('__bo_bind_dom_hooks')
            );

            return JSON.stringify({
                dtInfo,
                dfInfo,
                afterMoveFirst,
                afterRepChildren,
                srInfo,
                detachedSafe,
                leaked,
            });
        })()"#,
    );

    assert_eq!(v["dtInfo"]["inst"], true);
    assert_eq!(v["dtInfo"]["nt"], 10);
    assert_eq!(v["dtInfo"]["nn"], "html");
    assert_eq!(v["dtInfo"]["name"], "html");
    assert_eq!(v["dtInfo"]["pubId"], "");
    assert_eq!(v["dtInfo"]["sysId"], "");

    assert_eq!(v["dfInfo"]["childrenInst"], true);
    assert_eq!(v["dfInfo"]["childCount"], 2);
    assert_eq!(v["dfInfo"]["firstEl"], true);
    assert_eq!(v["dfInfo"]["lastEl"], true);
    assert_eq!(v["dfInfo"]["qs"], true);
    assert_eq!(v["dfInfo"]["qsaLen"], 2);
    assert_eq!(v["dfInfo"]["qsaInst"], true);
    assert_eq!(v["dfInfo"]["byId"], true);
    assert_eq!(v["dfInfo"]["badSel"], "SyntaxError");
    assert_eq!(v["afterMoveFirst"], true);
    assert_eq!(
        v["afterRepChildren"],
        serde_json::json!([1, 0, "only-text"])
    );

    assert_eq!(v["srInfo"]["inst"], true);
    assert_eq!(v["srInfo"]["mode"], "open");
    assert_eq!(v["srInfo"]["hostSame"], true);
    assert_eq!(v["srInfo"]["innerHtml"], "<p id=\"sp\">inside shadow</p>");
    assert_eq!(v["srInfo"]["spConnected"], true);
    assert_eq!(v["srInfo"]["rootLocal"], true);
    assert_eq!(v["srInfo"]["rootComposed"], true);
    assert_eq!(v["srInfo"]["sheetsInst"], true);
    assert_eq!(v["srInfo"]["cloneErr"], "NotSupportedError");
    assert_eq!(v["detachedSafe"], true);
    assert_eq!(v["leaked"], serde_json::json!([]));

    // Child iframe realm distinct native Core DOM constructors + zero hook leaks
    let child_ok = {
        let rt = page.event_loop().runtime_mut().inner();
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = [
            "Node",
            "CharacterData",
            "Text",
            "Comment",
            "DocumentType",
            "DocumentFragment",
            "ShadowRoot",
        ]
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
            "!Object.getOwnPropertyNames(globalThis).some((k) => k.startsWith('__bo_bind_dom_hooks'))",
        )
        .unwrap();
        let script = v8::Script::compile(cscope, src, None).unwrap();
        let res = script.run(cscope).unwrap();
        distinct && res.boolean_value(cscope)
    };
    assert!(child_ok, "child realm Core DOM isolation check failed");

    // Warm-reuse reset clears DomWrapperCache (so stale wrapper expandos vanish)
    // while keeping canonical `document` valid, and `replace_dom` swaps the DOM cleanly.
    page.evaluate("document.getElementById('shost')._stale = 123;")
        .unwrap();
    page.reset_for_reuse();
    let after_reset = eval_json(
        &mut page,
        r#"JSON.stringify({
            docOk: document instanceof Document && document instanceof Node,
            staleCleared: document.getElementById('shost')._stale === undefined,
        })"#,
    );
    assert_eq!(after_reset["docOk"], true);
    assert_eq!(after_reset["staleCleared"], true);

    page.event_loop()
        .runtime_mut()
        .replace_dom(Dom::new(), Vec::new());
    let after_replace = eval_json(
        &mut page,
        r#"JSON.stringify({
            docOk: document instanceof HTMLDocument && document instanceof Document,
            noOldEl: document.getElementById('shost') === null,
        })"#,
    );
    assert_eq!(after_replace["docOk"], true);
    assert_eq!(after_replace["noOldEl"], true);

    // Worker exclusion: all 7 Core DOM interfaces absent from DedicatedWorkerGlobalScope
    let mut worker_rt = create_worker_runtime(Some(presets::chrome_160_macos()), false);
    let val = worker_rt
        .execute_script(
            "<worker-dom-core>",
            r#"JSON.stringify({
                Node: typeof globalThis.Node,
                CharacterData: typeof globalThis.CharacterData,
                Text: typeof globalThis.Text,
                Comment: typeof globalThis.Comment,
                DocumentType: typeof globalThis.DocumentType,
                DocumentFragment: typeof globalThis.DocumentFragment,
                ShadowRoot: typeof globalThis.ShadowRoot,
            })"#,
        )
        .expect("worker script");
    let raw = {
        let ctx = worker_rt.main_context();
        v8::scope_with_context!(scope, worker_rt.v8_isolate(), &ctx);
        v8::Local::new(scope, val).to_rust_string_lossy(scope)
    };
    let parsed: Value = serde_json::from_str(&raw).unwrap();
    for name in [
        "Node",
        "CharacterData",
        "Text",
        "Comment",
        "DocumentType",
        "DocumentFragment",
        "ShadowRoot",
    ] {
        assert_eq!(
            parsed[name], "undefined",
            "Window-only '{name}' leaked into Worker: {parsed}"
        );
    }

    // Cyclic GC reclamation: 100 cyclic Text/Comment/DocumentFragment graphs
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
                const f = new DocumentFragment();
                const t = new Text('t' + i);
                const c = new Comment('c' + i);
                f.appendChild(t);
                f.appendChild(c);
                f.selfRef = f;
                t.back = f;
                c.back = t;
            }
        })()"#,
        None,
    )
    .expect("allocate cyclic DOM graphs");

    for _ in 0..4 {
        rt.collect_garbage();
    }
    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 10,
        "expected cyclic Text/Comment/DocumentFragment graphs to be GC-reclaimed \
         (baseline={baseline}, after_gc={after_gc})"
    );
}
