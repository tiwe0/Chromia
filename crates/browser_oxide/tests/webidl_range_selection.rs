//! Integration tests for Native WebIDL Wave 3A Range & Selection:
//! `AbstractRange`, `StaticRange`, `Range`, `DOMRectList`, `Selection`, and
//! `window.getSelection()` (`[Exposed=Window]` only).

use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl::{self, store::WebIdlStore};
use browser_oxide::stealth::StealthProfile;
use browser_oxide::Page;
use deno_core::{v8, JsRuntime, RuntimeOptions};

fn new_wave3a_runtime(is_worker: bool) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::install_wave1(scope);
        webidl::install_wave2(scope, is_worker);
        webidl::install_wave3a(scope, is_worker);
    }
    rt
}

fn eval_v8(rt: &mut JsRuntime, code: &str) -> String {
    let ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
    let src = v8::String::new(scope, code).unwrap();
    v8::tc_scope!(let tc, scope);
    let Some(script) = v8::Script::compile(tc, src, None) else {
        let msg = tc
            .exception()
            .and_then(|e| e.to_string(tc))
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_else(|| "compile error".to_string());
        panic!("compile failed: {msg}");
    };
    match script.run(tc) {
        Some(v) => v
            .to_string(tc)
            .map(|s| s.to_rust_string_lossy(tc))
            .unwrap_or_default(),
        None => {
            let msg = tc
                .exception()
                .and_then(|e| e.to_string(tc))
                .map(|s| s.to_rust_string_lossy(tc))
                .unwrap_or_else(|| "runtime error".to_string());
            panic!("runtime error: {msg}");
        }
    }
}

/// Minimal JS mock DOM tree for isolated V8 runtime tests (independent of
/// `dom_bootstrap.js`) implementing `Node`, `Element`, `Text`, `DocumentFragment`,
/// and `Document` enough to exercise every `Range`/`StaticRange`/`Selection` path.
const MINI_DOM_JS: &str = r#"
(() => {
    class MockNode {
        constructor(nodeType, tagOrData) {
            this.nodeType = nodeType;
            this.parentNode = null;
            this.childNodes = [];
            if (nodeType === 1) this.tagName = String(tagOrData).toUpperCase();
            if (nodeType === 3 || nodeType === 8) this.data = String(tagOrData ?? '');
            this._rect = { x: 10, y: 20, width: 100, height: 30 };
        }
        get parentElement() { return this.parentNode && this.parentNode.nodeType === 1 ? this.parentNode : null; }
        get firstChild() { return this.childNodes[0] || null; }
        get lastChild() { return this.childNodes[this.childNodes.length - 1] || null; }
        get previousSibling() {
            if (!this.parentNode) return null;
            const i = this.parentNode.childNodes.indexOf(this);
            return i > 0 ? this.parentNode.childNodes[i - 1] : null;
        }
        get nextSibling() {
            if (!this.parentNode) return null;
            const i = this.parentNode.childNodes.indexOf(this);
            return i >= 0 && i + 1 < this.parentNode.childNodes.length ? this.parentNode.childNodes[i + 1] : null;
        }
        get textContent() {
            if (this.nodeType === 3 || this.nodeType === 8) return this.data;
            return this.childNodes.map(c => c.textContent).join('');
        }
        appendChild(ch) {
            if (ch.nodeType === 11) {
                while (ch.firstChild) this.appendChild(ch.firstChild);
                return ch;
            }
            if (ch.parentNode) ch.parentNode.removeChild(ch);
            ch.parentNode = this;
            this.childNodes.push(ch);
            return ch;
        }
        insertBefore(ch, ref) {
            if (!ref) return this.appendChild(ch);
            if (ch.nodeType === 11) {
                while (ch.firstChild) this.insertBefore(ch.firstChild, ref);
                return ch;
            }
            if (ch.parentNode) ch.parentNode.removeChild(ch);
            const idx = this.childNodes.indexOf(ref);
            ch.parentNode = this;
            if (idx >= 0) this.childNodes.splice(idx, 0, ch);
            else this.childNodes.push(ch);
            return ch;
        }
        removeChild(ch) {
            const idx = this.childNodes.indexOf(ch);
            if (idx >= 0) { this.childNodes.splice(idx, 1); ch.parentNode = null; }
            return ch;
        }
        deleteData(off, cnt) {
            this.data = this.data.slice(0, off) + this.data.slice(off + cnt);
        }
        cloneNode(deep = false) {
            const c = new MockNode(this.nodeType, this.nodeType === 1 ? this.tagName : this.data);
            c._rect = { ...this._rect };
            if (deep) {
                for (const k of this.childNodes) c.appendChild(k.cloneNode(true));
            }
            return c;
        }
        getBoundingClientRect() {
            const r = this._rect;
            return new DOMRect(r.x, r.y, r.width, r.height);
        }
    }
    const doc = new MockNode(9, '#document');
    doc.doctype = new MockNode(10, 'html');
    doc.body = new MockNode(1, 'body');
    doc.appendChild(doc.body);
    doc.createElement = (tag) => new MockNode(1, tag);
    doc.createTextNode = (t) => new MockNode(3, t);
    doc.createDocumentFragment = () => new MockNode(11, '');
    doc.createRange = () => new Range();
    doc.getSelection = () => globalThis.getSelection();
    globalThis.MockNode = MockNode;
    globalThis.document = doc;
    globalThis.window = globalThis;
})();
"#;

#[tokio::test]
async fn abstract_range_and_static_range_spec() {
    let mut rt = new_wave3a_runtime(false);
    eval_v8(&mut rt, MINI_DOM_JS);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            let arIllegal = false;
            try { new AbstractRange(); }
            catch (e) { arIllegal = (e instanceof TypeError) && e.message.includes('Illegal constructor'); }

            const div = document.createElement('div');
            const t = document.createTextNode('abcdef');
            div.appendChild(t);
            document.body.appendChild(div);

            const sr = new StaticRange({
                startContainer: t, startOffset: 1,
                endContainer: t, endOffset: 5,
            });
            const srCollapsed = new StaticRange({
                startContainer: t, startOffset: 2,
                endContainer: t, endOffset: 2,
            });
            // StaticRange allows offsets beyond node length (lightweight per DOM §5.4).
            const srLarge = new StaticRange({
                startContainer: t, startOffset: 99,
                endContainer: t, endOffset: 200,
            });

            const errName = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
            const attrNode = { nodeType: 2 };
            const throwInit = { get startContainer() { throw new RangeError('boom-getter'); } };

            return {
                arIllegal,
                protoChain: Object.getPrototypeOf(StaticRange) === AbstractRange
                    && (sr instanceof StaticRange) && (sr instanceof AbstractRange),
                scEq: sr.startContainer === t,
                ecEq: sr.endContainer === t,
                offsets: [sr.startOffset, sr.endOffset],
                collapsedFalse: sr.collapsed,
                collapsedTrue: srCollapsed.collapsed,
                largeOk: srLarge.startOffset === 99 && srLarge.endOffset === 200,
                err0Arg: errName(() => new StaticRange()),
                errEmptyDict: errName(() => new StaticRange({})),
                errNonNode: errName(() => new StaticRange({ startContainer: {}, startOffset: 0, endContainer: t, endOffset: 0 })),
                errDocType: errName(() => new StaticRange({ startContainer: document.doctype, startOffset: 0, endContainer: t, endOffset: 0 })),
                errAttr: errName(() => new StaticRange({ startContainer: t, startOffset: 0, endContainer: attrNode, endOffset: 0 })),
                errThrowingGetter: errName(() => new StaticRange(throwInit)),
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["arIllegal"], true);
    assert_eq!(v["protoChain"], true);
    assert_eq!(v["scEq"], true);
    assert_eq!(v["ecEq"], true);
    assert_eq!(v["offsets"], serde_json::json!([1, 5]));
    assert_eq!(v["collapsedFalse"], false);
    assert_eq!(v["collapsedTrue"], true);
    assert_eq!(v["largeOk"], true);
    assert_eq!(v["err0Arg"], "TypeError");
    assert_eq!(v["errEmptyDict"], "TypeError");
    assert_eq!(v["errNonNode"], "TypeError");
    assert_eq!(v["errDocType"], "InvalidNodeTypeError");
    assert_eq!(v["errAttr"], "InvalidNodeTypeError");
    assert_eq!(v["errThrowingGetter"], "RangeError");
}

#[tokio::test]
async fn range_boundaries_comparisons_dom_ops_and_rect_list() {
    let mut rt = new_wave3a_runtime(false);
    eval_v8(&mut rt, MINI_DOM_JS);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            const r0 = new Range();
            const defaultsOk = r0.startContainer === document && r0.endContainer === document
                && r0.startOffset === 0 && r0.endOffset === 0
                && r0.collapsed === true && r0.commonAncestorContainer === document
                && Object.getOwnPropertyNames(r0).length === 0
                && Range.START_TO_START === 0 && Range.START_TO_END === 1
                && Range.END_TO_END === 2 && Range.END_TO_START === 3
                && Range.prototype.END_TO_START === 3;

            const box = document.createElement('div');
            const s1 = document.createElement('span');
            s1._rect = { x: 10, y: 20, width: 50, height: 15 };
            const t1 = document.createTextNode('hello');
            s1.appendChild(t1);
            const s2 = document.createElement('b');
            s2._rect = { x: 60, y: 25, width: 40, height: 20 };
            const t2 = document.createTextNode('world');
            s2.appendChild(t2);
            box.appendChild(s1);
            box.appendChild(s2);
            document.body.appendChild(box);

            const r1 = new Range();
            r1.setStart(t1, 1);
            r1.setEnd(t1, 4);

            const r2 = new Range();
            r2.setStart(t1, 2);
            r2.setEnd(t2, 3);

            // Capture pre-mutation comparisons & stringification before insertNode splits t1
            const r1Str = r1.toString();
            const r2Str = r2.toString();
            const r2CacIsBox = r2.commonAncestorContainer === box;
            const cmpPts = [r1.comparePoint(t1, 0), r1.comparePoint(t1, 2), r1.comparePoint(t1, 5)];
            const inRange = [r1.isPointInRange(t1, 0), r1.isPointInRange(t1, 1), r1.isPointInRange(t1, 4)];
            const detached = document.createElement('p');
            const rDet = new Range();
            rDet.selectNodeContents(detached);
            const intersects = [r1.intersectsNode(s1), r1.intersectsNode(s2), r2.intersectsNode(s2), r1.intersectsNode(detached)];
            const cmpBdry = [
                r1.compareBoundaryPoints(Range.START_TO_START, r2),
                r1.compareBoundaryPoints(Range.START_TO_END, r2),
                r1.compareBoundaryPoints(Range.END_TO_END, r2),
                r1.compareBoundaryPoints(Range.END_TO_START, r2),
            ];
            const clonedText = r1.cloneContents().textContent;

            // Out-of-order setStart / setEnd collapse opposite boundary
            const r3 = new Range();
            r3.setStart(t1, 3);
            r3.setEnd(t1, 1);
            const endBeforeStart = [r3.startOffset, r3.endOffset, r3.collapsed];
            r3.setEnd(t1, 4);
            r3.setStart(t1, 5);
            const startAfterEnd = [r3.startOffset, r3.endOffset, r3.collapsed];

            // selectNode + getClientRects (native DOMRectList) + getBoundingClientRect
            const rBox = new Range();
            rBox.selectNodeContents(box);
            const rKids = new Range();
            rKids.setStart(box, 0);
            rKids.setEnd(box, 2);
            const rectList = rKids.getClientRects();
            const bbox = rKids.getBoundingClientRect();

            // insertNode splitting a Text node
            const rIns = new Range();
            rIns.setStart(t1, 2);
            rIns.setEnd(t1, 2);
            const em = document.createElement('em');
            em.appendChild(document.createTextNode('!'));
            rIns.insertNode(em);
            const afterInsertText = s1.textContent;

            // surroundContents on single text slice
            const wrapHost = document.createElement('div');
            const wt = document.createTextNode('abcdef');
            wrapHost.appendChild(wt);
            document.body.appendChild(wrapHost);
            const rSur = new Range();
            rSur.setStart(wt, 1);
            rSur.setEnd(wt, 4);
            const mark = document.createElement('mark');
            rSur.surroundContents(mark);
            const surroundOk = mark.textContent === 'bcd' && wrapHost.textContent === 'abcdef';

            // Error checks
            const errName = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.name; } };

            // P1-1 regression: selectNodeContents(textNode) + clone/extract/deleteContents
            const cdHost = document.createElement('div');
            const cdText1 = document.createTextNode('select-me');
            const cdText2 = document.createTextNode('delete-me');
            cdHost.appendChild(cdText1);
            cdHost.appendChild(cdText2);
            document.body.appendChild(cdHost);
            const rCd1 = new Range();
            rCd1.selectNodeContents(cdText1);
            const cdCloned = rCd1.cloneContents().textContent;
            const cdExtracted = rCd1.extractContents().textContent;
            const cdAfterExtract = [cdText1.data, rCd1.collapsed];
            const rCd2 = new Range();
            rCd2.selectNodeContents(cdText2);
            rCd2.deleteContents();
            const cdAfterDelete = [cdText2.data, rCd2.collapsed];

            // P2-3 regression: surroundContents propagates error cleanly when insertNode throws
            const orphanText = document.createTextNode('orphan');
            const rOrphan = new Range();
            rOrphan.selectNodeContents(orphanText);
            const badWrap = document.createElement('span');
            let surroundAppendCalled = false;
            badWrap.appendChild = () => { surroundAppendCalled = true; };
            const errSurroundOrphan = errName(() => rOrphan.surroundContents(badWrap));

            return {
                defaultsOk,
                r1Str,
                r2Str,
                r2CacIsBox,
                cmpPts,
                inRange,
                intersects,
                cmpBdry,
                endBeforeStart,
                startAfterEnd,
                rectListOk: (rectList instanceof DOMRectList) && !Array.isArray(rectList)
                    && rectList.length === 2 && (rectList[0] instanceof DOMRect)
                    && rectList.item(1) === rectList[1] && rectList.item(99) === null
                    && [...rectList].length === 2,
                bboxJson: (bbox instanceof DOMRect) ? bbox.toJSON() : null,
                clonedText,
                afterInsertText,
                surroundOk,
                cdCloned,
                cdExtracted,
                cdAfterExtract,
                cdAfterDelete,
                errSurroundOrphan,
                surroundAppendCalled,
                errNegOff: errName(() => r0.setStart(box, -1)),
                errOobOff: errName(() => r0.setStart(box, 999)),
                errDocType: errName(() => r0.setStart(document.doctype, 0)),
                errBeforeDoc: errName(() => r0.setStartBefore(document)),
                errBadHow: errName(() => r1.compareBoundaryPoints(99, r2)),
                errWrongDoc: errName(() => r1.compareBoundaryPoints(0, rDet)),
                errSurroundFrag: errName(() => rSur.surroundContents(document.createDocumentFragment())),
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["defaultsOk"], true);
    assert_eq!(v["r1Str"], "ell");
    assert_eq!(v["r2Str"], "llowor");
    assert_eq!(v["r2CacIsBox"], true);
    assert_eq!(v["cmpPts"], serde_json::json!([-1, 0, 1]));
    assert_eq!(v["inRange"], serde_json::json!([false, true, true]));
    assert_eq!(
        v["intersects"],
        serde_json::json!([true, false, true, false])
    );
    assert_eq!(v["cmpBdry"], serde_json::json!([-1, 1, -1, -1]));
    assert_eq!(v["endBeforeStart"], serde_json::json!([1, 1, true]));
    assert_eq!(v["startAfterEnd"], serde_json::json!([5, 5, true]));
    assert_eq!(v["rectListOk"], true);
    assert_eq!(
        v["bboxJson"],
        serde_json::json!({ "x": 10, "y": 20, "width": 90, "height": 25, "top": 20, "right": 100, "bottom": 45, "left": 10 })
    );
    assert_eq!(v["clonedText"], "ell");
    assert_eq!(v["afterInsertText"], "he!llo");
    assert_eq!(v["surroundOk"], true);
    assert_eq!(v["cdCloned"], "select-me");
    assert_eq!(v["cdExtracted"], "select-me");
    assert_eq!(v["cdAfterExtract"], serde_json::json!(["", true]));
    assert_eq!(v["cdAfterDelete"], serde_json::json!(["", true]));
    assert_eq!(v["errSurroundOrphan"], "HierarchyRequestError");
    assert_eq!(v["surroundAppendCalled"], false);
    assert_eq!(v["errNegOff"], "IndexSizeError");
    assert_eq!(v["errOobOff"], "IndexSizeError");
    assert_eq!(v["errDocType"], "InvalidNodeTypeError");
    assert_eq!(v["errBeforeDoc"], "InvalidNodeTypeError");
    assert_eq!(v["errBadHow"], "NotSupportedError");
    assert_eq!(v["errWrongDoc"], "WrongDocumentError");
    assert_eq!(v["errSurroundFrag"], "InvalidNodeTypeError");
}

#[tokio::test]
async fn selection_api_and_warm_reuse_reset() {
    let mut rt = new_wave3a_runtime(false);
    eval_v8(&mut rt, MINI_DOM_JS);
    let out = eval_v8(
        &mut rt,
        r#"JSON.stringify((() => {
            let selIllegal = false;
            try { new Selection(); }
            catch (e) { selIllegal = (e instanceof TypeError) && e.message.includes('Illegal constructor'); }

            const sel = window.getSelection();
            const sameSingleton = sel === window.getSelection() && sel === document.getSelection();
            const initial = {
                rc: sel.rangeCount, type: sel.type, dir: sel.direction,
                collapsed: sel.isCollapsed, an: sel.anchorNode, fn: sel.focusNode,
            };

            const box = document.createElement('div');
            const s1 = document.createElement('span');
            const t1 = document.createTextNode('hello');
            s1.appendChild(t1);
            const s2 = document.createElement('b');
            const t2 = document.createTextNode('world');
            s2.appendChild(t2);
            box.appendChild(s1);
            box.appendChild(s2);
            document.body.appendChild(box);

            const r = new Range();
            r.setStart(t1, 1);
            r.setEnd(t1, 4);
            sel.addRange(r);
            const afterAdd = {
                rc: sel.rangeCount, type: sel.type, dir: sel.direction,
                collapsed: sel.isCollapsed, str: sel.toString(),
                sameRange: sel.getRangeAt(0) === r,
                bnEq: sel.baseNode === t1, enEq: sel.extentNode === t1,
                composedSr: sel.getComposedRanges().length === 1
                    && (sel.getComposedRanges()[0] instanceof StaticRange),
                containsPartial: sel.containsNode(s1, true),
                containsFull: sel.containsNode(s1, false),
            };

            // Backward selection via setBaseAndExtent
            sel.setBaseAndExtent(t2, 3, t1, 2);
            const backward = {
                dir: sel.direction, type: sel.type,
                anEq: sel.anchorNode === t2, ao: sel.anchorOffset,
                fnEq: sel.focusNode === t1, fo: sel.focusOffset,
                normStart: sel.getRangeAt(0).startContainer === t1 && sel.getRangeAt(0).startOffset === 2,
                normEnd: sel.getRangeAt(0).endContainer === t2 && sel.getRangeAt(0).endOffset === 3,
                str: sel.toString(),
            };

            // collapse -> Caret, then extend forward, then collapseToEnd
            sel.collapse(t1, 1);
            const caret = { rc: sel.rangeCount, type: sel.type, dir: sel.direction, collapsed: sel.isCollapsed };
            sel.extend(t1, 5);
            const extended = { dir: sel.direction, str: sel.toString() };
            sel.collapseToEnd();
            const atEnd = [sel.anchorOffset, sel.focusOffset, sel.isCollapsed];

            // selectAllChildren & deleteFromDocument
            const delBox = document.createElement('div');
            delBox.appendChild(document.createTextNode('wipe-me'));
            document.body.appendChild(delBox);
            sel.selectAllChildren(delBox);
            const beforeDel = sel.toString();
            sel.deleteFromDocument();
            const afterDel = delBox.textContent;

            // P2-2 regression: collapse(undefined) and setPosition(undefined) clear selection
            sel.selectAllChildren(box);
            sel.collapse(undefined);
            const clearedByCollapseUndef = [sel.rangeCount, sel.type];
            sel.selectAllChildren(box);
            sel.setPosition(undefined);
            const clearedBySetPosUndef = [sel.rangeCount, sel.type];

            // Shadow window.getSelection and verify reset_for_reuse restores & clears it!
            sel.selectAllChildren(box);
            globalThis.__savedSel = sel;
            globalThis.getSelection = () => 'shadowed';

            const errName = (fn) => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
            sel.removeAllRanges();
            const errGet0 = errName(() => sel.getRangeAt(0));
            const errRmMissing = errName(() => sel.removeRange(r));
            const errColStart = errName(() => sel.collapseToStart());
            sel.addRange(r); // leave non-empty for reset_for_reuse test

            return {
                selIllegal, sameSingleton, initial, afterAdd, backward,
                caret, extended, atEnd, beforeDel, afterDel,
                clearedByCollapseUndef, clearedBySetPosUndef,
                errGet0, errRmMissing, errColStart,
            };
        })())"#,
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["selIllegal"], true);
    assert_eq!(v["sameSingleton"], true);
    assert_eq!(v["initial"]["rc"], 0);
    assert_eq!(v["initial"]["type"], "None");
    assert_eq!(v["initial"]["dir"], "none");
    assert_eq!(v["initial"]["collapsed"], true);
    assert_eq!(v["afterAdd"]["rc"], 1);
    assert_eq!(v["afterAdd"]["type"], "Range");
    assert_eq!(v["afterAdd"]["dir"], "forward");
    assert_eq!(v["afterAdd"]["str"], "ell");
    assert_eq!(v["afterAdd"]["sameRange"], true);
    assert_eq!(v["afterAdd"]["bnEq"], true);
    assert_eq!(v["afterAdd"]["enEq"], true);
    assert_eq!(v["afterAdd"]["composedSr"], true);
    assert_eq!(v["afterAdd"]["containsPartial"], true);
    assert_eq!(v["afterAdd"]["containsFull"], false);
    assert_eq!(v["backward"]["dir"], "backward");
    assert_eq!(v["backward"]["anEq"], true);
    assert_eq!(v["backward"]["ao"], 3);
    assert_eq!(v["backward"]["fnEq"], true);
    assert_eq!(v["backward"]["fo"], 2);
    assert_eq!(v["backward"]["normStart"], true);
    assert_eq!(v["backward"]["normEnd"], true);
    assert_eq!(v["backward"]["str"], "llowor");
    assert_eq!(v["caret"]["type"], "Caret");
    assert_eq!(v["caret"]["dir"], "none");
    assert_eq!(v["extended"]["dir"], "forward");
    assert_eq!(v["extended"]["str"], "ello");
    assert_eq!(v["atEnd"], serde_json::json!([5, 5, true]));
    assert_eq!(v["beforeDel"], "wipe-me");
    assert_eq!(v["afterDel"], "");
    assert_eq!(v["clearedByCollapseUndef"], serde_json::json!([0, "None"]));
    assert_eq!(v["clearedBySetPosUndef"], serde_json::json!([0, "None"]));
    assert_eq!(v["errGet0"], "IndexSizeError");
    assert_eq!(v["errRmMissing"], "NotFoundError");
    assert_eq!(v["errColStart"], "InvalidStateError");

    // Invoke native reset_for_reuse and verify canonical Selection is cleared
    // AND shadowed window.getSelection is restored!
    {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        webidl::reset_for_reuse(scope);
    }
    let after_reset = eval_v8(
        &mut rt,
        r#"JSON.stringify({
            restoredFn: typeof window.getSelection === 'function' && window.getSelection() === globalThis.__savedSel,
            rc: window.getSelection().rangeCount,
            type: window.getSelection().type,
        })"#,
    );
    let ar: serde_json::Value = serde_json::from_str(&after_reset).unwrap();
    assert_eq!(ar["restoredFn"], true);
    assert_eq!(ar["rc"], 0);
    assert_eq!(ar["type"], "None");
}

#[tokio::test]
async fn window_only_exposure_native_surface_child_realm_and_cyclic_gc() {
    // 1. Worker scope MUST NOT expose any of the 5 Window-only Range/Selection interfaces.
    let mut worker_rt = new_wave3a_runtime(true);
    let worker_clean = eval_v8(
        &mut worker_rt,
        r#"['AbstractRange', 'StaticRange', 'Range', 'DOMRectList', 'Selection', 'getSelection']
            .every(n => typeof globalThis[n] === 'undefined')"#,
    );
    assert_eq!(
        worker_clean, "true",
        "Worker must NOT expose Window-only Range/Selection/DOMRectList interfaces"
    );

    // 2. Window native surface, brand checks, no-source-leak `class extends`, descriptors.
    let mut rt = new_wave3a_runtime(false);
    eval_v8(&mut rt, MINI_DOM_JS);
    let surface_ok = eval_v8(
        &mut rt,
        r#"(() => {
            const fpToStr = Function.prototype.toString;
            const names = ['AbstractRange', 'StaticRange', 'Range', 'DOMRectList', 'Selection'];
            const allNative = names.every(n =>
                fpToStr.call(globalThis[n]) === `function ${n}() { [native code] }`
                && Object.getOwnPropertyDescriptor(globalThis, n).enumerable === false
                && Object.getOwnPropertyDescriptor(globalThis[n].prototype, Symbol.toStringTag).value === n
            );
            const gsDesc = Object.getOwnPropertyDescriptor(globalThis, 'getSelection');
            const gsOk = gsDesc.enumerable === true && gsDesc.configurable === true && gsDesc.writable === true
                && fpToStr.call(window.getSelection) === 'function getSelection() { [native code] }';

            const illegal = (fn) => { try { fn(); return false; } catch (e) { return e instanceof TypeError; } };
            const brandOk = illegal(() => Object.getOwnPropertyDescriptor(AbstractRange.prototype, 'startOffset').get.call({}))
                && illegal(() => Range.prototype.cloneRange.call({}))
                && illegal(() => DOMRectList.prototype.item.call({}, 0))
                && illegal(() => Selection.prototype.removeAllRanges.call({}));

            let extMsg = '';
            try { eval('class __K extends Range.prototype.cloneRange {}'); }
            catch (e) { extMsg = String(e.message); }
            const noLeak = !extMsg.includes('=>') && !extMsg.includes('{ return');

            return allNative && gsOk && brandOk && noLeak;
        })()"#,
    );
    assert_eq!(surface_ok, "true");

    // 3. Cyclic GC reclamation: 80 cyclic Ranges + StaticRanges + DOMRectLists + Selection.
    let before_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        let code = v8::String::new(
            scope,
            r#"(() => {
                for (let i = 0; i < 80; i++) {
                    const div = document.createElement('div');
                    const t = document.createTextNode('cycle-' + i);
                    div.appendChild(t);
                    const r = new Range();
                    r.selectNodeContents(div);
                    div._backRange = r;
                    const sr = new StaticRange({ startContainer: t, startOffset: 0, endContainer: t, endOffset: 3 });
                    t._backSr = sr;
                    const rl = r.getClientRects();
                    rl._back = r;
                }
            })()"#,
        )
        .unwrap();
        let script = v8::Script::compile(scope, code, None).unwrap();
        script.run(scope).unwrap();
        WebIdlStore::live_count(scope)
    };
    assert!(
        before_gc >= 200,
        "expected >=200 wrapped Range/StaticRange/DOMRectList/DOMRect objects before GC, got {before_gc}"
    );

    for _ in 0..5 {
        rt.v8_isolate().low_memory_notification();
    }
    let after_gc = {
        let ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc < 20,
        "cyclic Range/StaticRange/DOMRectList graphs must be GC-reclaimed (before={before_gc}, after={after_gc})"
    );

    // 4. Child realm distinctness via create_child_realm (using safe v8::Local::new, zero .open()).
    let child_ok = {
        let main_ctx = rt.main_context();
        v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
        let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
        let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let child_global = v8::Local::new(scope, &child_global_g);

        let distinct = [
            "AbstractRange",
            "StaticRange",
            "Range",
            "DOMRectList",
            "Selection",
            "getSelection",
        ]
        .iter()
        .all(|name| {
            let k = v8::String::new(scope, name).unwrap();
            let p = parent_global.get(scope, k.into()).unwrap();
            let c = child_global.get(scope, k.into()).unwrap();
            p != c && c.is_function()
        });

        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cs,
            "(globalThis.getSelection() instanceof Selection) && (globalThis.getSelection() === globalThis.getSelection()) && (new Range() instanceof AbstractRange)",
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        distinct && script.run(cs).unwrap().boolean_value(cs)
    };
    assert!(
        child_ok,
        "child realm must receive realm-distinct Range/Selection/DOMRectList constructors and getSelection()"
    );
}

#[tokio::test]
async fn page_range_and_selection_end_to_end() {
    let mut page = Page::from_html(
        "<html><body><div id=\"box\" style=\"width:120px;height:40px;\"><span id=\"s1\">hello</span><b id=\"s2\">world</b></div></body></html>",
        None::<StealthProfile>,
    )
    .await
    .expect("page builds");

    let out = page
        .evaluate(
            r#"JSON.stringify((() => {
                const fpToStr = Function.prototype.toString;
                const names = ['AbstractRange', 'StaticRange', 'Range', 'DOMRectList', 'Selection'];
                const allNative = names.every(n =>
                    fpToStr.call(globalThis[n]) === `function ${n}() { [native code] }`
                    && Object.getOwnPropertyDescriptor(globalThis, n).enumerable === false
                );
                const gsNative = fpToStr.call(window.getSelection) === 'function getSelection() { [native code] }';
                const s1 = document.getElementById('s1');
                const s2 = document.getElementById('s2');
                const r = document.createRange();
                r.setStart(s1.firstChild, 1);
                r.setEnd(s2.firstChild, 3);
                const sel = window.getSelection();
                sel.removeAllRanges();
                sel.addRange(r);
                const sameSel = sel === document.getSelection() && (sel instanceof Selection);
                const rects = r.getClientRects();
                const bbox = r.getBoundingClientRect();
                const frag = r.createContextualFragment('<p>hi</p><span>there</span>');
                const composed = sel.getComposedRanges();
                // Shadow window.getSelection to verify Page::reset_for_reuse restores & clears it.
                globalThis.__origSel = sel;
                window.getSelection = () => 'hijacked';
                return {
                    allNative,
                    gsNative,
                    chains: Object.getPrototypeOf(Range) === AbstractRange
                        && Object.getPrototypeOf(StaticRange) === AbstractRange
                        && (r instanceof Range) && (r instanceof AbstractRange)
                        && Object.getOwnPropertyNames(r).length === 0,
                    sameSel,
                    rangeStr: r.toString(),
                    selStr: sel.toString(),
                    selMeta: [sel.rangeCount, sel.type, sel.direction],
                    composedOk: composed.length === 1 && (composed[0] instanceof StaticRange),
                    rectListOk: (rects instanceof DOMRectList) && !Array.isArray(rects),
                    bboxOk: (bbox instanceof DOMRect) && bbox.width >= 0,
                    fragKids: frag.childNodes.length,
                };
            })())"#,
        )
        .expect("evaluate range & selection in page");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["allNative"], true, "page out={out}");
    assert_eq!(v["gsNative"], true);
    assert_eq!(v["chains"], true);
    assert_eq!(v["sameSel"], true);
    assert_eq!(v["rangeStr"], "ellowor");
    assert_eq!(v["selStr"], "ellowor");
    assert_eq!(v["selMeta"], serde_json::json!([1, "Range", "forward"]));
    assert_eq!(v["composedOk"], true);
    assert_eq!(v["rectListOk"], true);
    assert_eq!(v["bboxOk"], true);
    assert_eq!(v["fragKids"], 2);

    page.reset_for_reuse();
    let after = page
        .evaluate(
            r#"JSON.stringify({
                restored: typeof window.getSelection === 'function'
                    && window.getSelection() === document.getSelection()
                    && (window.getSelection() instanceof Selection),
                rc: window.getSelection().rangeCount,
                type: window.getSelection().type,
            })"#,
        )
        .expect("evaluate post-reset selection");
    let av: serde_json::Value = serde_json::from_str(&after).unwrap();
    assert_eq!(av["restored"], true);
    assert_eq!(av["rc"], 0);
    assert_eq!(av["type"], "None");
}
