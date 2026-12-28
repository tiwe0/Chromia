//! Tests for native `Attr`, `NamedNodeMap`, `DOMStringMap` (`dataset`), React 19
//! empty-string `removeAttributeNode` drain, and direct `MutationObserver` records.

use crate::{eval_json, page_with_html};

#[tokio::test]
async fn attr_named_node_map_react19_empty_string_and_same_object() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body>
            <button id="btn" disabled="" data-empty="" data-role="cta" aria-hidden=""></button>
            <div id="other"></div>
        </body></html>"#,
    )
    .await;

    let v = eval_json(
        &mut page,
        r#"(() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const btn = document.getElementById('btn');
            const other = document.getElementById('other');

            const attrs = btn.attributes;
            const sameMap = btn.attributes === attrs;
            const mapIsNnm = attrs instanceof NamedNodeMap;
            const mapTag = Object.prototype.toString.call(attrs);
            const iterAlias = NamedNodeMap.prototype[Symbol.iterator] === Array.prototype[Symbol.iterator];

            // Empty-string attribute MUST return a live Attr, NEVER null!
            const disByIdx = attrs[1];
            const disByName = attrs.getNamedItem('disabled');
            const disByEl = btn.getAttributeNode('disabled');
            const disSameObj = disByIdx === disByName && disByName === disByEl;
            const disInfo = {
                isAttr: disByEl instanceof Attr,
                isNode: disByEl instanceof Node,
                tag: Object.prototype.toString.call(disByEl),
                name: disByEl.name,
                localName: disByEl.localName,
                namespaceURI: disByEl.namespaceURI,
                prefix: disByEl.prefix,
                value: disByEl.value,
                specified: disByEl.specified,
                ownerMatches: disByEl.ownerElement === btn,
                nodeType: disByEl.nodeType,
                nodeName: disByEl.nodeName,
                nodeValue: disByEl.nodeValue,
                textContent: disByEl.textContent,
            };

            const objKeys = Object.keys(attrs);
            const ownNames = Object.getOwnPropertyNames(attrs);
            const spreadNames = [...attrs].map((a) => a.name);

            // Live two-way sync between Attr.value / Node.nodeValue / Element.getAttribute
            disByEl.value = 'true';
            const afterAttrSet = btn.getAttribute('disabled');
            btn.setAttribute('disabled', 'via-el');
            const afterElSet = disByEl.value;
            disByEl.nodeValue = 'via-nv';
            const afterNv = btn.getAttribute('disabled');
            disByEl.textContent = 'via-tc';
            const afterTc = btn.getAttribute('disabled');

            const inUseErr = errName(() => other.setAttributeNode(disByEl));
            const notFoundErr = errName(() => other.removeAttributeNode(disByEl));

            // Detached Attr via document.createAttribute + attach + replace
            const detached = document.createAttribute('data-custom');
            const detBefore = {
                isAttr: detached instanceof Attr,
                ownerIsNull: detached.ownerElement === null,
                val: detached.value,
                nodeType: detached.nodeType,
            };
            detached.value = 'v1';
            const rep1 = other.setAttributeNode(detached);
            const attachedOk = detached.ownerElement === other && other.getAttribute('data-custom') === 'v1';

            const replacement = document.createAttribute('data-custom');
            replacement.value = 'v2';
            const rep2 = other.setAttributeNode(replacement);
            const replaceOk = rep1 === null
                && rep2 === detached
                && detached.ownerElement === null
                && detached.value === 'v1'
                && replacement.ownerElement === other
                && other.getAttribute('data-custom') === 'v2';

            // CRITICAL REACT 19 DRAIN LOOP WITH EMPTY-STRING ATTRIBUTES
            let steps = 0;
            const removedNames = [];
            for (var i = btn.attributes; i.length;) {
                const a = i[0];
                removedNames.push(a.name + '=' + a.value);
                const ret = btn.removeAttributeNode(a);
                if (ret !== a || a.ownerElement !== null) {
                    throw new Error('removeAttributeNode did not detach Attr');
                }
                if (++steps > 20) throw new Error('infinite loop in React 19 drain!');
            }

            return JSON.stringify({
                sameMap,
                mapIsNnm,
                mapTag,
                iterAlias,
                disSameObj,
                disInfo,
                objKeys,
                ownNamesHasNamed: ownNames.includes('disabled') && ownNames.includes('data-role'),
                spreadNames,
                afterAttrSet,
                afterElSet,
                afterNv,
                afterTc,
                inUseErr,
                notFoundErr,
                detBefore,
                attachedOk,
                replaceOk,
                steps,
                afterDrainLen: btn.attributes.length,
                afterDrainHasAttrs: btn.hasAttributes(),
                removedDisSnapshot: disByEl.value,
                removedDisOwnerNull: disByEl.ownerElement === null,
            });
        })()"#,
    );

    assert_eq!(v["sameMap"], true);
    assert_eq!(v["mapIsNnm"], true);
    assert_eq!(v["mapTag"], "[object NamedNodeMap]");
    assert_eq!(v["iterAlias"], true);
    assert_eq!(v["disSameObj"], true);
    assert_eq!(
        v["disInfo"],
        serde_json::json!({
            "isAttr": true,
            "isNode": true,
            "tag": "[object Attr]",
            "name": "disabled",
            "localName": "disabled",
            "namespaceURI": null,
            "prefix": null,
            "value": "",
            "specified": true,
            "ownerMatches": true,
            "nodeType": 2,
            "nodeName": "disabled",
            "nodeValue": "",
            "textContent": "",
        })
    );
    assert_eq!(v["objKeys"], serde_json::json!(["0", "1", "2", "3", "4"]));
    assert_eq!(v["ownNamesHasNamed"], true);
    assert_eq!(
        v["spreadNames"],
        serde_json::json!(["id", "disabled", "data-empty", "data-role", "aria-hidden"])
    );
    assert_eq!(v["afterAttrSet"], "true");
    assert_eq!(v["afterElSet"], "via-el");
    assert_eq!(v["afterNv"], "via-nv");
    assert_eq!(v["afterTc"], "via-tc");
    assert_eq!(v["inUseErr"], "InUseAttributeError");
    assert_eq!(v["notFoundErr"], "NotFoundError");
    assert_eq!(
        v["detBefore"],
        serde_json::json!({ "isAttr": true, "ownerIsNull": true, "val": "", "nodeType": 2 })
    );
    assert_eq!(v["attachedOk"], true);
    assert_eq!(v["replaceOk"], true);
    assert_eq!(v["steps"], 5);
    assert_eq!(v["afterDrainLen"], 0);
    assert_eq!(v["afterDrainHasAttrs"], false);
    assert_eq!(v["removedDisSnapshot"], "via-tc");
    assert_eq!(v["removedDisOwnerNull"], true);
}

#[tokio::test]
async fn dataset_dom_string_map_and_direct_mutation_observer() {
    let mut page = page_with_html(
        r#"<!DOCTYPE html><html><body>
            <div id="box" data-empty="" data-user-id="42" data-api-v2-key="secret"></div>
        </body></html>"#,
    )
    .await;

    let v = eval_json(
        &mut page,
        r#"(() => {
            function errName(fn) {
                try { fn(); return 'OK'; } catch (e) { return e.name; }
            }
            const box = document.getElementById('box');
            const ds = box.dataset;
            const sameObj = box.dataset === ds;
            const isDsm = ds instanceof DOMStringMap;
            const tag = Object.prototype.toString.call(ds);

            const initial = {
                empty: ds.empty,
                hasEmpty: 'empty' in ds,
                userId: ds.userId,
                apiV2Key: ds.apiV2Key,
                missing: ds.missing === undefined,
                keys: Object.keys(ds).sort(),
            };

            const mo = new MutationObserver(() => {});
            mo.observe(box, { attributes: true, attributeOldValue: true });

            ds.firstName = 'Ada';
            const attrAfterSet = box.getAttribute('data-first-name');
            ds.userId = '99';
            delete ds.apiV2Key;
            const deletedGone = !box.hasAttribute('data-api-v2-key') && ds.apiV2Key === undefined;

            const badKeyErr = errName(() => { ds['bad-key'] = 'x'; });

            const attrNode = box.getAttributeNode('data-user-id');
            attrNode.value = '100';
            box.toggleAttribute('data-flag');

            const pending = mo.takeRecords().map((r) => ({
                type: r.type,
                attr: r.attributeName,
                old: r.oldValue,
            }));
            mo.disconnect();

            return JSON.stringify({
                sameObj,
                isDsm,
                tag,
                initial,
                attrAfterSet,
                deletedGone,
                badKeyErr,
                finalUserId: box.getAttribute('data-user-id'),
                hasFlag: box.hasAttribute('data-flag'),
                pending,
            });
        })()"#,
    );

    assert_eq!(v["sameObj"], true);
    assert_eq!(v["isDsm"], true);
    assert_eq!(v["tag"], "[object DOMStringMap]");
    assert_eq!(
        v["initial"],
        serde_json::json!({
            "empty": "",
            "hasEmpty": true,
            "userId": "42",
            "apiV2Key": "secret",
            "missing": true,
            "keys": ["apiV2Key", "empty", "userId"],
        })
    );
    assert_eq!(v["attrAfterSet"], "Ada");
    assert_eq!(v["deletedGone"], true);
    assert_eq!(v["badKeyErr"], "SyntaxError");
    assert_eq!(v["finalUserId"], "100");
    assert_eq!(v["hasFlag"], true);
    assert_eq!(
        v["pending"],
        serde_json::json!([
            { "type": "attributes", "attr": "data-first-name", "old": null },
            { "type": "attributes", "attr": "data-user-id", "old": "42" },
            { "type": "attributes", "attr": "data-api-v2-key", "old": "secret" },
            { "type": "attributes", "attr": "data-user-id", "old": "99" },
            { "type": "attributes", "attr": "data-flag", "old": null },
        ])
    );
}
