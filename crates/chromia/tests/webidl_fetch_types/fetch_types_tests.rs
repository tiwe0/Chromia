//! Hermetic tests for native V8 `Request`, `Response`, `fetch()` wiring,
//! WebIDL descriptors, `[native code]` authenticity, and `Illegal invocation`.

use crate::{eval_async_json, spawn_echo_server};

#[tokio::test]
async fn native_response_body_statics_and_clone() {
    let res = eval_async_json(
        "https://example.test/dir/page.html",
        r#"
        const empty = new Response();
        const jsonResp = Response.json({ a: 1, b: 'ok' }, { status: 201, headers: { 'X-Id': '9' } });
        const jsonCustomCt = Response.json({ x: true }, { headers: { 'content-type': 'application/vnd.api+json' } });
        const errResp = Response.error();
        const redirResp = Response.redirect('/next', 307);

        const binSrc = new Uint8Array([0x00, 0xFF, 0x7F, 0x80]);
        const binResp = new Response(binSrc, { headers: { 'Content-Type': 'application/octet-stream' } });
        const binClone = binResp.clone();
        const ab = await binResp.arrayBuffer();
        const bytes = await binClone.bytes();

        // Double consume rejects cleanly, clone after use throws TypeError.
        let doubleConsumeErr = null;
        try { await binResp.text(); } catch (e) { doubleConsumeErr = e.name; }
        let cloneAfterUseErr = null;
        try { binResp.clone(); } catch (e) { cloneAfterUseErr = e.name; }

        // ReadableStream body + lock updates bodyUsed.
        const streamResp = new Response('stream-payload');
        const isStream = streamResp.body instanceof ReadableStream;
        const reader = streamResp.body.getReader();
        const lockedUsed = streamResp.bodyUsed;
        const chunk = await reader.read();
        const streamText = new TextDecoder().decode(chunk.value);

        // Blob + FormData round-trip.
        const blobResp = new Response('blob-data', { headers: { 'content-type': 'text/csv' } });
        const outBlob = await blobResp.blob();
        const outBlobText = await outBlob.text();

        const fdIn = new FormData();
        fdIn.append('user', 'alice');
        fdIn.append('avatar', new Blob(['PNGDATA'], { type: 'image/png' }), 'pic.png');
        const fdResp = new Response(fdIn);
        const fdOut = await fdResp.formData();
        const fdOutFile = fdOut.get('avatar');
        const fdOutFileText = await fdOutFile.text();

        // Invalid JSON rejects promise (does not throw synchronously).
        let badJsonErr = null;
        try { await new Response('{bad').json(); } catch (e) { badJsonErr = e.name; }

        const errors = {};
        const tryErr = (k, fn) => { try { fn(); errors[k] = 'no-throw'; } catch (e) { errors[k] = e.name; } };
        tryErr('statusLow', () => new Response('', { status: 199 }));
        tryErr('statusHigh', () => new Response('', { status: 600 }));
        tryErr('nullBody204', () => new Response('nope', { status: 204 }));
        tryErr('badRedirect', () => Response.redirect('https://example.test/', 200));
        tryErr('undefJson', () => Response.json(undefined));

        return {
            emptyStatus: empty.status,
            emptyOk: empty.ok,
            emptyType: empty.type,
            emptyBodyNull: empty.body === null,
            emptyHeadersIsHeaders: empty.headers instanceof Headers,
            jsonStatus: jsonResp.status,
            jsonCt: jsonResp.headers.get('content-type'),
            jsonXId: jsonResp.headers.get('x-id'),
            jsonVal: await jsonResp.json(),
            jsonCustomCt: jsonCustomCt.headers.get('content-type'),
            errType: errResp.type,
            errStatus: errResp.status,
            errOk: errResp.ok,
            redirStatus: redirResp.status,
            redirLoc: redirResp.headers.get('location'),
            abBytes: Array.from(new Uint8Array(ab)),
            bytesArr: Array.from(bytes),
            doubleConsumeErr,
            cloneAfterUseErr,
            isStream,
            lockedUsed,
            streamText,
            outBlobIsBlob: outBlob instanceof Blob,
            outBlobType: outBlob.type,
            outBlobText,
            fdOutUser: fdOut.get('user'),
            fdOutFileName: fdOutFile.name,
            fdOutFileText,
            badJsonErr,
            errors,
        };
        "#,
    )
    .await;

    assert_eq!(res["emptyStatus"], 200);
    assert_eq!(res["emptyOk"], true);
    assert_eq!(res["emptyType"], "default");
    assert_eq!(res["emptyBodyNull"], true);
    assert_eq!(res["emptyHeadersIsHeaders"], true);
    assert_eq!(res["jsonStatus"], 201);
    assert_eq!(res["jsonCt"], "application/json");
    assert_eq!(res["jsonXId"], "9");
    assert_eq!(res["jsonVal"], serde_json::json!({ "a": 1, "b": "ok" }));
    assert_eq!(res["jsonCustomCt"], "application/vnd.api+json");
    assert_eq!(res["errType"], "error");
    assert_eq!(res["errStatus"], 0);
    assert_eq!(res["errOk"], false);
    assert_eq!(res["redirStatus"], 307);
    assert_eq!(res["redirLoc"], "https://example.test/next");
    assert_eq!(res["abBytes"], serde_json::json!([0, 255, 127, 128]));
    assert_eq!(res["bytesArr"], serde_json::json!([0, 255, 127, 128]));
    assert_eq!(res["doubleConsumeErr"], "TypeError");
    assert_eq!(res["cloneAfterUseErr"], "TypeError");
    assert_eq!(res["isStream"], true);
    assert_eq!(res["lockedUsed"], true);
    assert_eq!(res["streamText"], "stream-payload");
    assert_eq!(res["outBlobIsBlob"], true);
    assert_eq!(res["outBlobType"], "text/csv");
    assert_eq!(res["outBlobText"], "blob-data");
    assert_eq!(res["fdOutUser"], "alice");
    assert_eq!(res["fdOutFileName"], "pic.png");
    assert_eq!(res["fdOutFileText"], "PNGDATA");
    assert_eq!(res["badJsonErr"], "SyntaxError");
    assert_eq!(res["errors"]["statusLow"], "RangeError");
    assert_eq!(res["errors"]["statusHigh"], "RangeError");
    assert_eq!(res["errors"]["nullBody204"], "TypeError");
    assert_eq!(res["errors"]["badRedirect"], "RangeError");
    assert_eq!(res["errors"]["undefJson"], "TypeError");
}

#[tokio::test]
async fn native_request_semantics_signal_and_clone() {
    let res = eval_async_json(
        "https://example.test/app/index.html",
        r#"
        const ac = new AbortController();
        const req = new Request('/api/items', {
            method: 'post',
            headers: { 'X-Token': 'abc' },
            body: JSON.stringify({ n: 42 }),
            credentials: 'include',
            mode: 'cors',
            cache: 'no-store',
            redirect: 'manual',
            integrity: 'sha256-xyz',
            keepalive: true,
            signal: ac.signal,
        });
        const cloned = req.clone();
        const parsed = await req.json();
        const clonedText = await cloned.text();

        const reqDefaultSig = new Request('https://example.test/ping');
        const reqFromReq = new Request(new Request('https://example.test/x', {
            method: 'POST',
            body: 'copied',
        }));

        const errors = {};
        const tryErr = (k, fn) => { try { fn(); errors[k] = 'no-throw'; } catch (e) { errors[k] = e.name; } };
        tryErr('noArgs', () => new Request());
        tryErr('getBody', () => new Request('https://example.test/', { method: 'GET', body: 'x' }));
        tryErr('headBody', () => new Request('https://example.test/', { method: 'HEAD', body: 'x' }));
        tryErr('forbiddenMethod', () => new Request('https://example.test/', { method: 'TRACE' }));
        tryErr('urlCreds', () => new Request('https://user:pass@example.test/'));
        tryErr('badSignal', () => new Request('https://example.test/', { signal: {} }));
        tryErr('cloneUsed', () => req.clone());

        return {
            url: req.url,
            method: req.method,
            token: req.headers.get('x-token'),
            ct: req.headers.get('content-type'),
            headersIsHeaders: req.headers instanceof Headers,
            credentials: req.credentials,
            mode: req.mode,
            cache: req.cache,
            redirect: req.redirect,
            integrity: req.integrity,
            keepalive: req.keepalive,
            referrer: req.referrer,
            sameSignal: req.signal === ac.signal,
            signalIsAbortSignal: reqDefaultSig.signal instanceof AbortSignal,
            signalOnProto: Object.prototype.hasOwnProperty.call(Request.prototype, 'signal'),
            bodyUsedAfterJson: req.bodyUsed,
            parsed,
            clonedText,
            reqFromReqText: await reqFromReq.text(),
            errors,
        };
        "#,
    )
    .await;

    assert_eq!(res["url"], "https://example.test/api/items");
    assert_eq!(res["method"], "POST");
    assert_eq!(res["token"], "abc");
    assert_eq!(res["ct"], "text/plain;charset=UTF-8");
    assert_eq!(res["headersIsHeaders"], true);
    assert_eq!(res["credentials"], "include");
    assert_eq!(res["mode"], "cors");
    assert_eq!(res["cache"], "no-store");
    assert_eq!(res["redirect"], "manual");
    assert_eq!(res["integrity"], "sha256-xyz");
    assert_eq!(res["keepalive"], true);
    assert_eq!(res["referrer"], "about:client");
    assert_eq!(res["sameSignal"], true);
    assert_eq!(res["signalIsAbortSignal"], true);
    assert_eq!(res["signalOnProto"], true);
    assert_eq!(res["bodyUsedAfterJson"], true);
    assert_eq!(res["parsed"], serde_json::json!({ "n": 42 }));
    assert_eq!(res["clonedText"], "{\"n\":42}");
    assert_eq!(res["reqFromReqText"], "copied");
    for key in [
        "noArgs",
        "getBody",
        "headBody",
        "forbiddenMethod",
        "urlCreds",
        "badSignal",
        "cloneUsed",
    ] {
        assert_eq!(res["errors"][key], "TypeError", "key={key}");
    }
}

#[tokio::test]
async fn fetch_returns_native_response_and_handles_request_formdata_blob() {
    let port = spawn_echo_server().await;
    let base_url = format!("http://127.0.0.1:{port}/");

    let res = eval_async_json(
        &base_url,
        r#"
        // 1. Standard GET via fetch() returns genuine native Response + Headers.
        const r1 = await fetch('/hello');
        const j1 = await r1.json();

        // 2. Passing a native Request with POST body & headers.
        const req = new Request('/submit', {
            method: 'POST',
            headers: { 'X-Client': 'native-req', 'Content-Type': 'application/json' },
            body: JSON.stringify({ ok: 123 }),
        });
        const r2 = await fetch(req);
        const j2 = await r2.json();

        // 3. Posting a native FormData containing a File.
        const fd = new FormData();
        fd.append('field', 'val1');
        fd.append('upload', new Blob(['FILEBYTES'], { type: 'text/plain' }), 'a.txt');
        const r3 = await fetch('/upload', { method: 'POST', body: fd });
        const j3 = await r3.json();

        // 4. Pre-aborted AbortSignal rejects immediately.
        let abortErr = null;
        try {
            await fetch('/aborted', { signal: AbortSignal.abort() });
        } catch (e) {
            abortErr = e && e.name;
        }

        // 5. blob: URL fetch returns genuine native Response + exact bytes.
        const bUrl = URL.createObjectURL(new Blob([new Uint8Array([1, 2, 254, 255])], { type: 'application/octet-stream' }));
        const rBlob = await fetch(bUrl);
        const blobAb = new Uint8Array(await rBlob.arrayBuffer());

        return {
            r1IsResp: r1 instanceof Response,
            r1HeadersIsHeaders: r1.headers instanceof Headers,
            r1ServerHdr: r1.headers.get('x-server-echo'),
            r1Status: r1.status,
            r1Ok: r1.ok,
            j1Path: j1.path,
            j2Method: j2.method,
            j2ClientHdr: j2.headers['x-client'],
            j2Body: j2.body,
            reqBodyUsed: req.bodyUsed,
            j3Ct: j3.headers['content-type'],
            j3HasField: j3.body.includes('name="field"') && j3.body.includes('val1'),
            j3HasFile: j3.body.includes('filename="a.txt"') && j3.body.includes('FILEBYTES'),
            abortErr,
            rBlobIsResp: rBlob instanceof Response,
            rBlobHeadersIsHeaders: rBlob.headers instanceof Headers,
            rBlobBytes: Array.from(blobAb),
        };
        "#,
    )
    .await;

    assert_eq!(res["r1IsResp"], true);
    assert_eq!(res["r1HeadersIsHeaders"], true);
    assert_eq!(res["r1ServerHdr"], "yes");
    assert_eq!(res["r1Status"], 200);
    assert_eq!(res["r1Ok"], true);
    assert_eq!(res["j1Path"], "/hello");
    assert_eq!(res["j2Method"], "POST");
    assert_eq!(res["j2ClientHdr"], "native-req");
    assert_eq!(res["j2Body"], "{\"ok\":123}");
    assert_eq!(res["reqBodyUsed"], true);
    assert!(
        res["j3Ct"]
            .as_str()
            .unwrap_or("")
            .starts_with("multipart/form-data; boundary=")
    );
    assert_eq!(res["j3HasField"], true);
    assert_eq!(res["j3HasFile"], true);
    assert_eq!(res["abortErr"], "AbortError");
    assert_eq!(res["rBlobIsResp"], true);
    assert_eq!(res["rBlobHeadersIsHeaders"], true);
    assert_eq!(res["rBlobBytes"], serde_json::json!([1, 2, 254, 255]));
}

#[tokio::test]
async fn webidl_native_authenticity_descriptors_and_illegal_invocation() {
    let res = eval_async_json(
        "https://example.test/",
        r#"
        const names = ['Headers', 'FormData', 'Request', 'Response'];
        const report = {};
        for (const name of names) {
            const C = globalThis[name];
            const gdesc = Object.getOwnPropertyDescriptor(globalThis, name);
            const tagDesc = Object.getOwnPropertyDescriptor(C.prototype, Symbol.toStringTag);
            report[name] = {
                ctorToString: Function.prototype.toString.call(C),
                gEnum: gdesc.enumerable,
                gWrit: gdesc.writable,
                gConf: gdesc.configurable,
                tagVal: tagDesc.value,
                tagWrit: tagDesc.writable,
                tagEnum: tagDesc.enumerable,
                tagConf: tagDesc.configurable,
                ownKeys: Object.getOwnPropertyNames(C).sort(),
            };
        }

        // Verify native prototype/static methods stringify as [native code] and
        // leak zero JS source in `class K extends <fn> {}`.
        const methodToStrings = {
            headersAppend: Function.prototype.toString.call(Headers.prototype.append),
            formDataGetAll: Function.prototype.toString.call(FormData.prototype.getAll),
            responseJson: Function.prototype.toString.call(Response.json),
            requestClone: Function.prototype.toString.call(Request.prototype.clone),
        };
        let extendsLeak = false;
        for (const fn of [Headers.prototype.append, FormData.prototype.append, Response.json, Request.prototype.clone]) {
            try {
                class K extends fn {}
                void K;
            } catch (e) {
                const msg = String(e.message);
                if (msg.includes('{') && !msg.includes('[native code]')) extendsLeak = true;
            }
        }

        // Subclassing native constructors works cleanly.
        class MyHeaders extends Headers {}
        const mh = new MyHeaders({ 'X-Sub': 'yes' });
        class MyResponse extends Response {}
        const mr = new MyResponse('sub-body', { status: 202 });

        // Illegal invocation brand checks via v8::Signature.
        const illegal = {};
        const checkIllegal = (k, fn) => {
            try { fn(); illegal[k] = 'no-throw'; }
            catch (e) { illegal[k] = e.name + ':' + String(e.message).includes('Illegal invocation'); }
        };
        checkIllegal('headersGet', () => Headers.prototype.get.call({}, 'x'));
        checkIllegal('formDataGet', () => FormData.prototype.get.call({}, 'x'));
        checkIllegal('responseStatus', () => Object.getOwnPropertyDescriptor(Response.prototype, 'status').get.call({}));
        checkIllegal('responseClone', () => Response.prototype.clone.call({}));
        checkIllegal('requestUrl', () => Object.getOwnPropertyDescriptor(Request.prototype, 'url').get.call({}));
        checkIllegal('requestClone', () => Request.prototype.clone.call({}));

        return {
            report,
            methodToStrings,
            extendsLeak,
            subHeadersOk: mh instanceof Headers && mh instanceof MyHeaders && mh.get('x-sub') === 'yes',
            subRespOk: mr instanceof Response && mr instanceof MyResponse && mr.status === 202 && (await mr.text()) === 'sub-body',
            illegal,
        };
        "#,
    )
    .await;

    for name in ["Headers", "FormData", "Request", "Response"] {
        let r = &res["report"][name];
        assert_eq!(
            r["ctorToString"],
            format!("function {name}() {{ [native code] }}")
        );
        assert_eq!(r["gEnum"], false);
        assert_eq!(r["gWrit"], true);
        assert_eq!(r["gConf"], true);
        assert_eq!(r["tagVal"], name);
        assert_eq!(r["tagWrit"], false);
        assert_eq!(r["tagEnum"], false);
        assert_eq!(r["tagConf"], true);
    }
    assert_eq!(
        res["report"]["Response"]["ownKeys"],
        serde_json::json!(["error", "json", "length", "name", "prototype", "redirect"])
    );
    assert_eq!(
        res["methodToStrings"]["headersAppend"],
        "function append() { [native code] }"
    );
    assert_eq!(
        res["methodToStrings"]["formDataGetAll"],
        "function getAll() { [native code] }"
    );
    assert_eq!(
        res["methodToStrings"]["responseJson"],
        "function json() { [native code] }"
    );
    assert_eq!(
        res["methodToStrings"]["requestClone"],
        "function clone() { [native code] }"
    );
    assert_eq!(res["extendsLeak"], false);
    assert_eq!(res["subHeadersOk"], true);
    assert_eq!(res["subRespOk"], true);
    for k in [
        "headersGet",
        "formDataGet",
        "responseStatus",
        "responseClone",
        "requestUrl",
        "requestClone",
    ] {
        assert_eq!(res["illegal"][k], "TypeError:true", "key={k}");
    }
}
