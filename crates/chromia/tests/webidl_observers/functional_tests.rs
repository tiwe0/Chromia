//! Functional W3C/WHATWG semantics tests for `MutationObserver`,
//! `ResizeObserver`, and `IntersectionObserver`.

use crate::eval_async_json;

#[tokio::test]
async fn mutation_observer_options_validation_batching_subtree_filter_and_old_value() {
    let res = eval_async_json(
        r#"<div id="root"><div id="mid"><span id="leaf" data-a="init" data-b="stay">hi</span></div></div>"#,
        r#"
        const root = document.getElementById('root');
        const leaf = document.getElementById('leaf');

        // 1. WHATWG DOM §4.3.1 option validation errors.
        const valErrs = {};
        const probe = new MutationObserver(() => {});
        for (const [k, fn] of [
            ['emptyOpts', () => probe.observe(root, {})],
            ['attrFalseOldTrue', () => probe.observe(root, { attributes: false, attributeOldValue: true })],
            ['attrFalseFilter', () => probe.observe(root, { attributes: false, attributeFilter: ['id'] })],
            ['charFalseOldTrue', () => probe.observe(root, { characterData: false, characterDataOldValue: true })],
            ['nonNode', () => probe.observe({}, { childList: true })],
            ['noCallback', () => new MutationObserver(123)],
        ]) {
            try { fn(); valErrs[k] = 'no-throw'; } catch (e) { valErrs[k] = e.name; }
        }

        // 2. Subtree + attributeFilter + attributeOldValue (implies attributes: true).
        const filteredBatches = [];
        const moFiltered = new WebKitMutationObserver((records, obs) => {
            filteredBatches.push({
                sameObs: obs === moFiltered,
                records: records.map(r => ({
                    isMR: r instanceof MutationRecord,
                    type: r.type,
                    targetId: r.target && r.target.id,
                    attr: r.attributeName,
                    attrNs: r.attributeNamespace,
                    oldValue: r.oldValue,
                })),
            });
        });
        moFiltered.observe(root, {
            subtree: true,
            attributeOldValue: true,
            attributeFilter: ['data-a'],
        });

        // Observer without attributeOldValue must receive oldValue === null.
        const noOldRecords = [];
        const moNoOld = new MutationObserver((recs) => {
            for (const r of recs) noOldRecords.push({ attr: r.attributeName, oldValue: r.oldValue });
        });
        moNoOld.observe(leaf, { attributes: true });

        // Fire 2 attribute mutations synchronously; data-b must be filtered out on moFiltered,
        // and both data-a mutations must batch into ONE microtask callback.
        leaf.setAttribute('data-a', 'next1');
        leaf.setAttribute('data-b', 'ignored-by-filter');
        leaf.setAttribute('data-a', 'next2');

        // 3. childList + takeRecords synchronous drain.
        const childDelivered = [];
        const moChild = new MutationObserver((recs) => childDelivered.push(recs.length));
        moChild.observe(root, { childList: true, subtree: true });
        const added = document.createElement('b');
        leaf.appendChild(added);
        const taken = moChild.takeRecords();
        const takenInfo = taken.map(r => ({
            isMR: r instanceof MutationRecord,
            type: r.type,
            attr: r.attributeName,
            attrNs: r.attributeNamespace,
            addedLen: r.addedNodes.length,
            addedTag: r.addedNodes[0] && r.addedNodes[0].tagName,
        }));

        // 4. characterData + characterDataOldValue (implies characterData: true).
        const textNode = leaf.firstChild;
        const charRecords = [];
        const moChar = new MutationObserver((recs) => {
            for (const r of recs) charRecords.push({
                type: r.type,
                attr: r.attributeName,
                attrNs: r.attributeNamespace,
                oldValue: r.oldValue,
            });
        });
        moChar.observe(textNode, { characterDataOldValue: true });
        textNode.nodeValue = 'updated';

        // Wait one microtask turn for batched deliveries.
        await Promise.resolve();
        await Promise.resolve();

        // 5. disconnect() stops further callbacks.
        moFiltered.disconnect();
        moNoOld.disconnect();
        leaf.setAttribute('data-a', 'after-disconnect');
        await Promise.resolve();

        return {
            valErrs,
            filteredBatches,
            noOldRecords,
            takenInfo,
            childDeliveredAfterTake: childDelivered.length,
            charRecords,
        };
        "#,
    )
    .await;

    for (k, v) in res["valErrs"].as_object().unwrap() {
        assert_eq!(v, "TypeError", "validation {k} must throw TypeError");
    }
    let batches = res["filteredBatches"].as_array().unwrap();
    assert_eq!(
        batches.len(),
        1,
        "two sync mutations must batch into 1 callback"
    );
    assert_eq!(batches[0]["sameObs"], true);
    let recs = batches[0]["records"].as_array().unwrap();
    assert_eq!(recs.len(), 2, "data-b must be filtered out");
    assert_eq!(recs[0]["isMR"], true);
    assert_eq!(recs[0]["type"], "attributes");
    assert_eq!(recs[0]["targetId"], "leaf");
    assert_eq!(recs[0]["attr"], "data-a");
    assert!(
        recs[0]["attrNs"].is_null(),
        "attributeNamespace must stay null, got {:?}",
        recs[0]["attrNs"]
    );
    assert_eq!(recs[0]["oldValue"], "init");
    assert_eq!(recs[1]["oldValue"], "next1");

    // Observer without attributeOldValue must receive null oldValue.
    let no_old = res["noOldRecords"].as_array().unwrap();
    assert_eq!(no_old.len(), 3);
    assert!(no_old.iter().all(|r| r["oldValue"].is_null()));

    // takeRecords drained synchronously so microtask callback did not fire.
    assert_eq!(res["childDeliveredAfterTake"], 0);
    assert_eq!(res["takenInfo"][0]["isMR"], true);
    assert_eq!(res["takenInfo"][0]["type"], "childList");
    assert!(res["takenInfo"][0]["attr"].is_null());
    assert!(res["takenInfo"][0]["attrNs"].is_null());
    assert_eq!(res["takenInfo"][0]["addedLen"], 1);
    assert_eq!(res["takenInfo"][0]["addedTag"], "B");

    // characterDataOldValue delivered old text value with null attributeName/attributeNamespace.
    assert_eq!(res["charRecords"][0]["type"], "characterData");
    assert!(res["charRecords"][0]["attr"].is_null());
    assert!(res["charRecords"][0]["attrNs"].is_null());
    assert_eq!(res["charRecords"][0]["oldValue"], "hi");
}

#[tokio::test]
async fn resize_observer_native_entries_frozen_box_sizes_and_lifecycle() {
    let res = eval_async_json(
        r#"<div id="a" style="width:120px;height:40px"></div><div id="b" style="width:80px;height:20px"></div>"#,
        r#"
        const a = document.getElementById('a');
        const b = document.getElementById('b');
        // Provide deterministic mock rects so test is independent of headless CSS defaults.
        a.getBoundingClientRect = () => new DOMRect(10, 20, 120, 40);
        b.getBoundingClientRect = () => new DOMRect(0, 0, 80, 20);

        const errs = {};
        const roErr = new ResizeObserver(() => {});
        try { roErr.observe(a, { box: 'invalid-box' }); errs.badBox = 'no-throw'; } catch (e) { errs.badBox = e.name; }
        try { roErr.observe({}); errs.nonEl = 'no-throw'; } catch (e) { errs.nonEl = e.name; }

        const delivered = [];
        const ro = new ResizeObserver((entries, obs) => {
            delivered.push({
                sameObs: obs === ro,
                items: entries.map(e => ({
                    isEntry: e instanceof ResizeObserverEntry,
                    targetId: e.target.id,
                    rectIsNative: e.contentRect instanceof DOMRectReadOnly,
                    rect: [e.contentRect.x, e.contentRect.y, e.contentRect.width, e.contentRect.height],
                    borderFrozen: Object.isFrozen(e.borderBoxSize),
                    contentFrozen: Object.isFrozen(e.contentBoxSize),
                    dpFrozen: Object.isFrozen(e.devicePixelContentBoxSize),
                    borderIsSize: e.borderBoxSize[0] instanceof ResizeObserverSize,
                    contentIsSize: e.contentBoxSize[0] instanceof ResizeObserverSize,
                    dpIsSize: e.devicePixelContentBoxSize[0] instanceof ResizeObserverSize,
                    inlineSize: e.contentBoxSize[0].inlineSize,
                    blockSize: e.contentBoxSize[0].blockSize,
                })),
            });
        });
        ro.observe(a, { box: 'border-box' });
        ro.observe(b);
        // Unobserving `b` before microtask must cancel `b` while keeping `a`.
        ro.unobserve(b);

        await new Promise((r) => setTimeout(r, 0));

        // disconnect() cancels pending macrotask delivery.
        let afterDisconnect = 0;
        const ro2 = new ResizeObserver(() => { afterDisconnect++; });
        ro2.observe(a);
        ro2.disconnect();
        await new Promise((r) => setTimeout(r, 0));

        return { errs, delivered, afterDisconnect };
        "#,
    )
    .await;

    assert_eq!(res["errs"]["badBox"], "TypeError");
    assert_eq!(res["errs"]["nonEl"], "TypeError");
    assert_eq!(res["afterDisconnect"], 0);
    let delivered = res["delivered"].as_array().unwrap();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0]["sameObs"], true);
    let items = delivered[0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "unobserve(b) must suppress b");
    assert_eq!(items[0]["isEntry"], true);
    assert_eq!(items[0]["targetId"], "a");
    assert_eq!(items[0]["rectIsNative"], true);
    assert_eq!(items[0]["rect"], serde_json::json!([10, 20, 120, 40]));
    assert_eq!(items[0]["borderFrozen"], true);
    assert_eq!(items[0]["contentFrozen"], true);
    assert_eq!(items[0]["dpFrozen"], true);
    assert_eq!(items[0]["borderIsSize"], true);
    assert_eq!(items[0]["contentIsSize"], true);
    assert_eq!(items[0]["dpIsSize"], true);
    assert_eq!(items[0]["inlineSize"], 120);
    assert_eq!(items[0]["blockSize"], 40);
}

#[tokio::test]
async fn intersection_observer_margins_thresholds_entries_and_lifecycle() {
    let res = eval_async_json(
        r#"<div id="root"><div id="target"></div><div id="other"></div></div>"#,
        r#"
        const root = document.getElementById('root');
        const target = document.getElementById('target');
        const other = document.getElementById('other');
        root.getBoundingClientRect = () => new DOMRect(0, 0, 500, 400);
        target.getBoundingClientRect = () => new DOMRect(15, 25, 100, 50);

        const errs = {};
        try { new IntersectionObserver(() => {}, { rootMargin: '10em' }); errs.badMargin = 'no-throw'; } catch (e) { errs.badMargin = e.name; }
        try { new IntersectionObserver(() => {}, { threshold: [0.5, 1.5] }); errs.badThresh = 'no-throw'; } catch (e) { errs.badThresh = e.name; }
        try { new IntersectionObserver(() => {}, { trackVisibility: true, delay: 50 }); errs.badVis = 'no-throw'; } catch (e) { errs.badVis = e.name; }
        try { new IntersectionObserver(() => {}, { root: {} }); errs.badRoot = 'no-throw'; } catch (e) { errs.badRoot = e.name; }

        const delivered = [];
        const io = new IntersectionObserver((entries, obs) => {
            delivered.push({
                sameObs: obs === io,
                items: entries.map(e => ({
                    isEntry: e instanceof IntersectionObserverEntry,
                    targetId: e.target.id,
                    isIntersecting: e.isIntersecting,
                    isVisible: e.isVisible,
                    ratio: e.intersectionRatio,
                    timeType: typeof e.time,
                    timeNonNeg: e.time >= 0,
                    bcrNative: e.boundingClientRect instanceof DOMRectReadOnly,
                    irNative: e.intersectionRect instanceof DOMRectReadOnly,
                    rbNative: e.rootBounds instanceof DOMRectReadOnly,
                    bcr: [e.boundingClientRect.x, e.boundingClientRect.y, e.boundingClientRect.width, e.boundingClientRect.height],
                    rb: [e.rootBounds.width, e.rootBounds.height],
                })),
            });
        }, {
            root,
            rootMargin: '10px 20%',
            scrollMargin: '5px',
            threshold: [1, 0.25, 0.5],
            trackVisibility: true,
            delay: 120,
        });

        io.observe(target);
        io.observe(other);
        io.unobserve(other);
        const syncTake = io.takeRecords().length;

        await new Promise((r) => setTimeout(r, 0));

        let afterDisconnect = 0;
        const io2 = new IntersectionObserver(() => { afterDisconnect++; });
        io2.observe(target);
        io2.disconnect();
        await new Promise((r) => setTimeout(r, 0));

        return {
            errs,
            rootSame: io.root === root,
            rootMargin: io.rootMargin,
            scrollMargin: io.scrollMargin,
            thresholds: io.thresholds,
            thresholdsFrozen: Object.isFrozen(io.thresholds),
            delay: io.delay,
            trackVisibility: io.trackVisibility,
            syncTake,
            delivered,
            afterDisconnect,
        };
        "#,
    )
    .await;

    assert_eq!(res["errs"]["badMargin"], "SyntaxError");
    assert_eq!(res["errs"]["badThresh"], "RangeError");
    assert_eq!(res["errs"]["badVis"], "NotSupportedError");
    assert_eq!(res["errs"]["badRoot"], "TypeError");
    assert_eq!(res["rootSame"], true);
    assert_eq!(res["rootMargin"], "10px 20% 10px 20%");
    assert_eq!(res["scrollMargin"], "5px 5px 5px 5px");
    assert_eq!(res["thresholds"], serde_json::json!([0.25, 0.5, 1]));
    assert_eq!(res["thresholdsFrozen"], true);
    assert_eq!(res["delay"], 120);
    assert_eq!(res["trackVisibility"], true);
    assert_eq!(res["syncTake"], 0);
    assert_eq!(res["afterDisconnect"], 0);

    let items = res["delivered"][0]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["isEntry"], true);
    assert_eq!(items[0]["targetId"], "target");
    assert_eq!(items[0]["isIntersecting"], true);
    assert_eq!(items[0]["isVisible"], true);
    assert_eq!(items[0]["ratio"], 1.0);
    assert_eq!(items[0]["timeType"], "number");
    assert_eq!(items[0]["timeNonNeg"], true);
    assert_eq!(items[0]["bcrNative"], true);
    assert_eq!(items[0]["irNative"], true);
    assert_eq!(items[0]["rbNative"], true);
    assert_eq!(items[0]["bcr"], serde_json::json!([15, 25, 100, 50]));
    assert_eq!(items[0]["rb"], serde_json::json!([500, 400]));
}
