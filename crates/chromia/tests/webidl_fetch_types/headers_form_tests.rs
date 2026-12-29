//! Hermetic tests for native V8 `Headers` and `FormData` WebIDL interfaces.

use crate::eval_async_json;

#[tokio::test]
async fn native_headers_whatwg_semantics_and_validation() {
    let res = eval_async_json(
        "https://example.test/",
        r#"
        const h = new Headers([
            ['X-Zeta', '  z1  '],
            ['Set-Cookie', 'a=1; Path=/'],
            ['X-Alpha', 'a1'],
            ['set-cookie', 'b=2; HttpOnly'],
        ]);
        h.append('x-alpha', '\ta2 ');
        h.append('X-Beta', 'b1');
        h.set('x-beta', 'b2');

        const copy = new Headers(h);
        copy.delete('X-Zeta');

        const fromObj = new Headers({ 'Content-Type': 'text/plain', 'X-Num': 42 });
        const fromMap = new Headers(new Map([['Accept', 'application/json']]));

        const forEachCalls = [];
        const ctx = { tag: 'ctx' };
        h.forEach(function(v, k, target) {
            forEachCalls.push([this.tag, k, v, target === h]);
        }, ctx);

        const errors = {};
        const tryErr = (k, fn) => {
            try { fn(); errors[k] = 'no-throw'; }
            catch (e) { errors[k] = e.name; }
        };
        tryErr('noNew', () => Headers());
        tryErr('badNameSpace', () => h.append('Bad Name', '1'));
        tryErr('emptyName', () => h.set('', '1'));
        tryErr('badNameColon', () => h.has('a:b'));
        tryErr('badValueCrLf', () => h.append('X-Ok', 'a\rb'));
        tryErr('badValueNul', () => h.append('X-Ok', 'a\0b'));
        tryErr('badValueNonByte', () => h.append('X-Ok', 'hello\u2603'));
        tryErr('badTupleLen', () => new Headers([['only-one']]));
        tryErr('nullInit', () => new Headers(null));

        return {
            alpha: h.get('X-ALPHA'),
            beta: h.get('x-beta'),
            zeta: h.get('x-zeta'),
            missing: h.get('x-missing'),
            hasAlpha: h.has('X-Alpha'),
            copyHasZeta: copy.has('x-zeta'),
            setCookies: h.getSetCookie(),
            entries: [...h],
            keys: [...h.keys()],
            values: [...h.values()],
            iterAlias: Headers.prototype[Symbol.iterator] === Headers.prototype.entries,
            fromObjCt: fromObj.get('content-type'),
            fromObjNum: fromObj.get('x-num'),
            fromMapAccept: fromMap.get('accept'),
            forEachCalls,
            errors,
        };
        "#,
    )
    .await;

    assert_eq!(res["alpha"], "a1, a2");
    assert_eq!(res["beta"], "b2");
    assert_eq!(res["zeta"], "z1");
    assert!(res["missing"].is_null());
    assert_eq!(res["hasAlpha"], true);
    assert_eq!(res["copyHasZeta"], false);
    assert_eq!(
        res["setCookies"],
        serde_json::json!(["a=1; Path=/", "b=2; HttpOnly"])
    );
    assert_eq!(
        res["entries"],
        serde_json::json!([
            ["set-cookie", "a=1; Path=/"],
            ["set-cookie", "b=2; HttpOnly"],
            ["x-alpha", "a1, a2"],
            ["x-beta", "b2"],
            ["x-zeta", "z1"],
        ])
    );
    assert_eq!(
        res["keys"],
        serde_json::json!(["set-cookie", "set-cookie", "x-alpha", "x-beta", "x-zeta"])
    );
    assert_eq!(res["iterAlias"], true);
    assert_eq!(res["fromObjCt"], "text/plain");
    assert_eq!(res["fromObjNum"], "42");
    assert_eq!(res["fromMapAccept"], "application/json");
    assert_eq!(res["forEachCalls"].as_array().unwrap().len(), 5);
    assert_eq!(res["forEachCalls"][0][0], "ctx");
    assert_eq!(res["forEachCalls"][0][3], true);
    for key in [
        "noNew",
        "badNameSpace",
        "emptyName",
        "badNameColon",
        "badValueCrLf",
        "badValueNul",
        "badValueNonByte",
        "badTupleLen",
        "nullInit",
    ] {
        assert_eq!(
            res["errors"][key], "TypeError",
            "expected TypeError for {key}, got {}",
            res["errors"][key]
        );
    }
}

#[tokio::test]
async fn native_form_data_semantics_files_and_iteration() {
    let res = eval_async_json(
        "https://example.test/",
        r#"
        const fd = new FormData();
        fd.append('k', 'v1');
        fd.append('other', 'x');
        fd.append('k', 'v2');

        const blob = new Blob(['hello-file'], { type: 'text/plain' });
        fd.append('doc', blob);
        fd.append('named', blob, 'report.txt');

        const docVal = fd.get('doc');
        const namedVal = fd.get('named');
        const docText = await docVal.text();
        const namedText = await namedVal.text();

        const beforeSet = fd.getAll('k');
        fd.set('k', 'v-replaced');
        const afterSet = [...fd.keys()];
        fd.delete('other');

        const forEachNames = [];
        fd.forEach(function(v, k, target) {
            forEachNames.push([this.id, k, target === fd]);
        }, { id: 7 });

        const errors = {};
        try { fd.append('bad', 'not-a-blob', 'f.txt'); errors.fnOnString = 'no-throw'; }
        catch (e) { errors.fnOnString = e.name; }
        try { FormData(); errors.noNew = 'no-throw'; }
        catch (e) { errors.noNew = e.name; }

        return {
            beforeSet,
            afterSet,
            kAfterSet: fd.get('k'),
            hasOther: fd.has('other'),
            docIsFile: docVal instanceof File && docVal instanceof Blob,
            docName: docVal.name,
            docType: docVal.type,
            docText,
            namedName: namedVal.name,
            namedText,
            iterAlias: FormData.prototype[Symbol.iterator] === FormData.prototype.entries,
            forEachNames,
            errors,
        };
        "#,
    )
    .await;

    assert_eq!(res["beforeSet"], serde_json::json!(["v1", "v2"]));
    assert_eq!(
        res["afterSet"],
        serde_json::json!(["k", "other", "doc", "named"])
    );
    assert_eq!(res["kAfterSet"], "v-replaced");
    assert_eq!(res["hasOther"], false);
    assert_eq!(res["docIsFile"], true);
    assert_eq!(res["docName"], "blob");
    assert_eq!(res["docType"], "text/plain");
    assert_eq!(res["docText"], "hello-file");
    assert_eq!(res["namedName"], "report.txt");
    assert_eq!(res["namedText"], "hello-file");
    assert_eq!(res["iterAlias"], true);
    assert_eq!(res["errors"]["fnOnString"], "TypeError");
    assert_eq!(res["errors"]["noNew"], "TypeError");
}
