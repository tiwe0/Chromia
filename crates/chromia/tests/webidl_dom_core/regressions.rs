//! Regression tests for Wave 3B Round 1 review fixes (`#330` P1-3, P1-4, P1-5, P2-6):
//! - Detached `Document` wrapper GC re-wrap never aliases main `window.document`,
//!   and `document.cloneNode()` produces a genuine `Document` (`nodeType === 9`)
//! - Pre-insert validity `HierarchyRequestError` (non-container parents &
//!   `Document`/`ShadowRoot` children) + connected→detached `disconnectedCallback`
//! - WHATWG DOM §4.2.6 viable next sibling ordering for `prepend`, `before`,
//!   `after`, and `replaceWith` when an argument is the reference sibling
//! - `Attr.prototype.cloneNode()` (detached clone with live value) and
//!   `Attr.prototype.isEqualNode()` (`namespace`, `localName`, `value`)

use super::{eval_json, page_with_html};

#[tokio::test]
async fn round1_detached_doc_rewrap_preinsert_viable_sibling_and_attr_node_ops() {
    let mut page = page_with_html(
        "<!DOCTYPE html><html><body><div id='root'></div><div id='shost'></div></body></html>",
    )
    .await;

    // P1-3a: Detached `new Document()` child stays rooted at detached Document
    // (NOT main `window.document`) even after the detached Document wrapper is GC'd.
    page.evaluate(
        r#"(() => {
            const d = new Document();
            const child = d.createElement('section');
            d.appendChild(child);
            window.__detachedChild = child;
        })()"#,
    )
    .expect("setup detached document child");

    for _ in 0..4 {
        page.event_loop().runtime_mut().collect_garbage();
    }

    let v = eval_json(
        &mut page,
        r#"(() => {
            function catchName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }

            // P1-3a: Detached Document re-wrap identity
            const child = window.__detachedChild;
            const parentAfterGc = child.parentNode;
            const rootAfterGc = child.getRootNode();
            const detachedRewrapOk = parentAfterGc instanceof Document
                && parentAfterGc.nodeType === 9
                && parentAfterGc !== document
                && rootAfterGc === parentAfterGc;

            // P1-3b: document.cloneNode(false/true) produces a genuine Document
            const clonedShallow = document.cloneNode(false);
            const clonedDeep = document.cloneNode(true);
            const docCloneOk = clonedShallow instanceof Document
                && clonedShallow.nodeType === 9
                && clonedShallow.nodeName === '#document'
                && clonedShallow !== document
                && clonedShallow.childNodes.length === 0
                && clonedDeep instanceof Document
                && clonedDeep.nodeType === 9
                && clonedDeep !== document
                && clonedDeep.childNodes.length > 0;

            // P1-4a: Pre-insert validity `HierarchyRequestError`
            const root = document.getElementById('root');
            const shost = document.getElementById('shost');
            const sr = shost.attachShadow({ mode: 'open' });
            const div = document.createElement('div');
            const existing = document.createElement('span');
            root.appendChild(existing);
            const preInsertErrs = {
                textParent: catchName(() => new Text('a').appendChild(div)),
                textParentEmptyFrag: catchName(() => new Text('a').appendChild(new DocumentFragment())),
                commentParent: catchName(() => new Comment('c').appendChild(div)),
                doctypeParent: catchName(() => document.doctype.appendChild(div)),
                insertMainDoc: catchName(() => root.appendChild(document)),
                insertDetachedDoc: catchName(() => root.appendChild(new Document())),
                replaceWithDoc: catchName(() => root.replaceChild(document, existing)),
            };
            // A shadow root gives its children away like any other fragment.
            sr.append('s', document.createElement('b'));
            const taker = document.createElement('div');
            taker.appendChild(sr);
            const shadowRootIsFragment = taker.innerHTML === 's<b></b>' && !sr.firstChild;

            // P1-4b: Moving connected custom element to detached container fires disconnectedCallback
            const ceLog = [];
            class MoveCe extends HTMLElement {
                connectedCallback() { ceLog.push('conn'); }
                disconnectedCallback() { ceLog.push('disc'); }
            }
            const ce = document.createElement('move-ce');
            root.appendChild(ce);
            customElements.define('move-ce', MoveCe);
            const detachedBox = document.createElement('div');
            detachedBox.appendChild(ce);
            // Re-connect then move to detached via replaceChild
            root.appendChild(ce);
            const dummy = document.createElement('span');
            detachedBox.appendChild(dummy);
            detachedBox.replaceChild(ce, dummy);

            // P1-5: WHATWG DOM §4.2.6 viable next sibling ordering
            function makeList() {
                const p = document.createElement('div');
                const a = document.createElement('i'); a.id = 'a';
                const b = document.createElement('i'); b.id = 'b';
                const c = document.createElement('i'); c.id = 'c';
                p.append(a, b, c);
                return { p, a, b, c };
            }
            const ids = (p) => Array.from(p.childNodes).map((n) => n.id);

            const tAfter = makeList();
            const d1 = document.createElement('i'); d1.id = 'd';
            tAfter.b.after(tAfter.c, d1);
            const afterOrder = ids(tAfter.p);

            const tRep = makeList();
            const d2 = document.createElement('i'); d2.id = 'd';
            tRep.b.replaceWith(tRep.c, d2);
            const replaceWithOrder = ids(tRep.p);

            const tPre = makeList();
            const x1 = document.createElement('i'); x1.id = 'x';
            tPre.p.prepend(tPre.a, x1);
            const prependOrder = ids(tPre.p);

            const tBef = makeList();
            const x2 = document.createElement('i'); x2.id = 'x';
            tBef.b.before(tBef.b, x2);
            const beforeOrder = ids(tBef.p);

            // P2-6: Attr.cloneNode() and Attr.isEqualNode()
            const attrHost = document.createElement('div');
            attrHost.setAttribute('data-k', 'v1');
            const origAttr = attrHost.getAttributeNode('data-k');
            const clonedAttr = origAttr.cloneNode();
            const eqBefore = origAttr.isEqualNode(clonedAttr);
            clonedAttr.value = 'v2';
            const attrOps = {
                cloneInst: clonedAttr instanceof Attr && clonedAttr instanceof Node,
                cloneDetached: clonedAttr.ownerElement === null,
                cloneName: clonedAttr.name,
                origUnchanged: attrHost.getAttribute('data-k') === 'v1',
                eqBefore,
                eqAfterMut: origAttr.isEqualNode(clonedAttr),
                eqVsElement: origAttr.isEqualNode(attrHost),
            };

            return JSON.stringify({
                detachedRewrapOk,
                docCloneOk,
                shadowRootIsFragment,
                preInsertErrs,
                ceLog,
                afterOrder,
                replaceWithOrder,
                prependOrder,
                beforeOrder,
                attrOps,
            });
        })()"#,
    );

    assert_eq!(v["detachedRewrapOk"], true);
    assert_eq!(v["docCloneOk"], true);
    assert_eq!(v["shadowRootIsFragment"], true);
    for (k, err) in v["preInsertErrs"].as_object().unwrap() {
        assert_eq!(err, "HierarchyRequestError", "pre-insert check {k} failed");
    }
    assert_eq!(
        v["ceLog"],
        serde_json::json!(["conn", "disc", "conn", "disc"])
    );
    assert_eq!(v["afterOrder"], serde_json::json!(["a", "b", "c", "d"]));
    assert_eq!(v["replaceWithOrder"], serde_json::json!(["a", "c", "d"]));
    assert_eq!(v["prependOrder"], serde_json::json!(["a", "x", "b", "c"]));
    assert_eq!(v["beforeOrder"], serde_json::json!(["a", "b", "x", "c"]));
    assert_eq!(v["attrOps"]["cloneInst"], true);
    assert_eq!(v["attrOps"]["cloneDetached"], true);
    assert_eq!(v["attrOps"]["cloneName"], "data-k");
    assert_eq!(v["attrOps"]["origUnchanged"], true);
    assert_eq!(v["attrOps"]["eqBefore"], true);
    assert_eq!(v["attrOps"]["eqAfterMut"], false);
    assert_eq!(v["attrOps"]["eqVsElement"], false);
}
