//! Regression tests for Wave 1 Round 1 review fixes (P0-1 & P1-2):
//! - Zero `create_response` stealth symbol leak on `window`, `window.fetch`,
//!   non-snapshot runtimes, and child iframe realms
//! - Chrome-authentic `----WebKitFormBoundary<16 base62>` multipart boundary
//! - Live async multi-chunk `ReadableStream` draining on `Response` & `Request`
//!   (`text`, `json`, `arrayBuffer`, `bytes`, `blob`, `clone` via `tee()`,
//!   locked-stream rejection, error propagation, and `fetch(new Request(..., { body: stream }))`)
//! - V8 GC collection of cyclic `FormData`/`Request`/`Response` object graphs
//!   (verifying zero strong `v8::Global` root leaks in `WebIdlStore`).

use crate::{eval_async_json, spawn_echo_server};
use browser_oxide::dom::Dom;
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::runtime::BrowserRuntimeOptions;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::js_runtime::BrowserJsRuntime;
use deno_core::v8;

#[tokio::test]
async fn readable_stream_body_drains_and_tees_on_response_request_and_fetch() {
    let port = spawn_echo_server().await;
    let base_url = format!("http://127.0.0.1:{port}/");

    let res = eval_async_json(
        &base_url,
        r#"
        const enc = new TextEncoder();
        const makeStream = (chunks) => new ReadableStream({
            start(controller) {
                for (const c of chunks) {
                    controller.enqueue(typeof c === 'string' ? enc.encode(c) : c);
                }
                controller.close();
            },
        });

        // 1. Multi-chunk Response(ReadableStream) -> text() & double-consume reject.
        const rText = new Response(makeStream(['hello ', 'stream ', 'world']));
        const textOut = await rText.text();
        let doubleErr = null;
        try { await rText.text(); } catch (e) { doubleErr = e.name; }

        // 2. Multi-chunk Response(ReadableStream) -> clone() tees both branches.
        const rJson = new Response(makeStream(['{"k":', '"val",', '"n":7}']));
        const rJsonClone = rJson.clone();
        const [jsonOut, cloneBytes] = await Promise.all([rJson.json(), rJsonClone.bytes()]);

        // 3. Binary chunks -> arrayBuffer() & blob().
        const rBin = new Response(
            makeStream([new Uint8Array([0, 1]), new Uint8Array([254, 255])]),
            { headers: { 'Content-Type': 'application/octet-stream' } }
        );
        const rBinClone = rBin.clone();
        const ab = new Uint8Array(await rBin.arrayBuffer());
        const blob = await rBinClone.blob();
        const blobBytes = new Uint8Array(await blob.arrayBuffer());

        // 4. Request(url, { method: 'POST', body: ReadableStream }) -> clone() & fetch(),
        //    plus direct `fetch(url, { method: 'POST', body: ReadableStream })`.
        const req = new Request('/stream-echo', {
            method: 'POST',
            body: makeStream(['partA-', 'partB']),
        });
        const reqClone = req.clone();
        const reqCloneText = await reqClone.text();
        const fetched = await fetch(req);
        const echoed = await fetched.json();
        const directEchoed = await (
            await fetch('/stream-direct', {
                method: 'POST',
                body: makeStream(['dir1-', 'dir2']),
            })
        ).json();

        // 5. Locked ReadableStream throws TypeError on construction.
        const lockedStream = makeStream(['x']);
        const _reader = lockedStream.getReader();
        let lockedErr = null;
        try { new Response(lockedStream); } catch (e) { lockedErr = e.name; }
        void _reader;

        // 6. Errored ReadableStream rejects consumer Promise cleanly.
        const errStream = new ReadableStream({
            start(controller) {
                controller.error(new RangeError('boom-stream'));
            },
        });
        let streamErr = null;
        try { await new Response(errStream).text(); } catch (e) { streamErr = e.name + ':' + e.message; }

        return {
            textOut,
            textUsed: rText.bodyUsed,
            doubleErr,
            jsonOut,
            cloneBytesText: new TextDecoder().decode(cloneBytes),
            ab: Array.from(ab),
            blobType: blob.type,
            blobBytes: Array.from(blobBytes),
            reqCloneText,
            echoedMethod: echoed.method,
            echoedBody: echoed.body,
            directBody: directEchoed.body,
            lockedErr,
            streamErr,
        };
        "#,
    )
    .await;

    assert_eq!(res["textOut"], "hello stream world");
    assert_eq!(res["textUsed"], true);
    assert_eq!(res["doubleErr"], "TypeError");
    assert_eq!(res["jsonOut"], serde_json::json!({ "k": "val", "n": 7 }));
    assert_eq!(res["cloneBytesText"], r#"{"k":"val","n":7}"#);
    assert_eq!(res["ab"], serde_json::json!([0, 1, 254, 255]));
    assert_eq!(res["blobType"], "application/octet-stream");
    assert_eq!(res["blobBytes"], serde_json::json!([0, 1, 254, 255]));
    assert_eq!(res["reqCloneText"], "partA-partB");
    assert_eq!(res["echoedMethod"], "POST");
    assert_eq!(res["echoedBody"], "partA-partB");
    assert_eq!(res["directBody"], "dir1-dir2");
    assert_eq!(res["lockedErr"], "TypeError");
    assert_eq!(res["streamErr"], "RangeError:boom-stream");
}

#[tokio::test]
async fn no_create_response_symbol_leak_and_webkit_form_boundary() {
    let port = spawn_echo_server().await;
    let base_url = format!("http://127.0.0.1:{port}/");

    let res = eval_async_json(
        &base_url,
        r#"
        const winSyms = Object.getOwnPropertySymbols(window).map(String);
        const fetchSyms = Object.getOwnPropertySymbols(window.fetch).map(String);
        const nativeCtorSyms = [Headers, FormData, Request, Response]
            .flatMap((c) => [
                ...Object.getOwnPropertySymbols(c),
                ...Object.getOwnPropertySymbols(c.prototype),
            ])
            .map(String);

        // Multipart boundary from native `new Response(formData)` AND `fetch({ body: fd })`.
        const fd1 = new FormData();
        fd1.append('a', '1');
        const respCt = new Response(fd1).headers.get('content-type');

        const fd2 = new FormData();
        fd2.append('b', '2');
        const fetchResp = await fetch('/mp', { method: 'POST', body: fd2 });
        const echoed = await fetchResp.json();
        const fetchCt = echoed.headers['content-type'];

        return {
            winSyms,
            fetchSyms,
            nativeCtorSyms,
            respCt,
            fetchCt,
            fetchRespType: fetchResp.type,
            fetchRespUrl: fetchResp.url,
        };
        "#,
    )
    .await;

    let win_syms: Vec<String> = serde_json::from_value(res["winSyms"].clone()).unwrap();
    let fetch_syms: Vec<String> = serde_json::from_value(res["fetchSyms"].clone()).unwrap();
    let native_ctor_syms: Vec<String> =
        serde_json::from_value(res["nativeCtorSyms"].clone()).unwrap();
    // Confirm zero `create_response` symbol leaks on `window`, `window.fetch`,
    // or any native Fetch constructor/prototype.
    for (label, syms) in [
        ("window", &win_syms),
        ("window.fetch", &fetch_syms),
        ("native Fetch ctors/protos", &native_ctor_syms),
    ] {
        assert!(
            !syms.iter().any(|s| s.contains("create_response")),
            "leaked create_response symbol on {label}: {syms:?}"
        );
    }
    // Confirm the snapshot-restore one-shot handoff actually bound the internal
    // native factory (`type === "basic"` and non-empty `url`, not `new Response` fallback).
    assert_eq!(res["fetchRespType"], "basic");
    assert!(
        res["fetchRespUrl"]
            .as_str()
            .is_some_and(|u| u.ends_with("/mp")),
        "fetch response missing bound internal url: {:?}",
        res["fetchRespUrl"]
    );

    // Verify Chrome's exact `----WebKitFormBoundary<16 base62 chars>` format.
    for (label, ct_val) in [
        ("Response(fd)", &res["respCt"]),
        ("fetch(fd)", &res["fetchCt"]),
    ] {
        let ct = ct_val.as_str().unwrap_or("");
        assert!(
            !ct.to_ascii_lowercase().contains("browseroxide"),
            "{label} leaked browseroxide in boundary: {ct}"
        );
        let boundary = ct
            .strip_prefix("multipart/form-data; boundary=----WebKitFormBoundary")
            .unwrap_or_else(|| panic!("{label} missing WebKitFormBoundary prefix: {ct}"));
        assert_eq!(
            boundary.len(),
            16,
            "{label} WebKitFormBoundary suffix must be 16 chars: {ct}"
        );
        assert!(
            boundary.bytes().all(|b| b.is_ascii_alphanumeric()),
            "{label} WebKitFormBoundary suffix must be base62: {ct}"
        );
    }
}

#[test]
fn non_snapshot_and_child_realm_have_no_create_response_symbol_leak() {
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            ..Default::default()
        },
    );

    let main_check = rt
        .execute_script(
            r#"JSON.stringify({
                winHas: Object.getOwnPropertySymbols(globalThis).map(String).some(s => s.includes('create_response')),
                fetchHas: Object.getOwnPropertySymbols(globalThis.fetch).map(String).some(s => s.includes('create_response')),
                respKeys: Object.getOwnPropertyNames(Response).sort(),
            })"#,
            None,
        )
        .expect("eval main realm");
    let v: serde_json::Value = serde_json::from_str(&main_check).unwrap();
    assert_eq!(v["winHas"], false);
    assert_eq!(v["fetchHas"], false);
    assert_eq!(
        v["respKeys"],
        serde_json::json!(["error", "json", "length", "name", "prototype", "redirect"])
    );

    // Verify child iframe realm also has zero create_response symbols.
    let child_has_sym = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        let (child_ctx_g, _) = create_child_realm(scope).expect("create_child_realm");
        let child_ctx = v8::Local::new(scope, &child_ctx_g);
        let cs = &mut v8::ContextScope::new(scope, child_ctx);
        let src = v8::String::new(
            cs,
            "Object.getOwnPropertySymbols(globalThis).map(String).some(s => s.includes('create_response'))",
        )
        .unwrap();
        let script = v8::Script::compile(cs, src, None).unwrap();
        script.run(cs).unwrap().boolean_value(cs)
    };
    assert!(!child_has_sym, "child realm leaked create_response symbol");
}

#[test]
fn gc_reclaims_cyclic_fetch_form_data_request_and_response_graphs() {
    let mut rt = BrowserJsRuntime::with_options(
        Dom::new(),
        BrowserRuntimeOptions {
            startup_snapshot: None,
            ..Default::default()
        },
    );

    // Baseline live count after initial GC.
    let baseline = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };

    // Allocate 60 cyclic graphs across FormData, Response, and Request where
    // child objects (`File`, `Headers`, `AbortSignal`, `ReadableStream`) hold
    // back-references to their owning wrapper.
    rt.execute_script(
        r#"
        (() => {
            for (let i = 0; i < 60; i++) {
                const fd = new FormData();
                fd.append('f', new Blob(['payload-' + i], { type: 'text/plain' }), 'a.txt');
                const file = fd.get('f');
                file._cycleOwner = fd;

                const resp = new Response('body-' + i, { headers: { 'X-I': String(i) } });
                resp.headers._cycleOwner = resp;
                resp.body._cycleOwner = resp;

                const ac = new AbortController();
                const req = new Request('https://example.test/' + i, {
                    method: 'POST',
                    body: 'req-' + i,
                    headers: { 'X-Req': String(i) },
                    signal: ac.signal,
                });
                req.headers._cycleOwner = req;
                req.signal._cycleOwner = req;
                req.body._cycleOwner = req;
            }
        })();
        "#,
        None,
    )
    .expect("allocate cyclic fetch graphs");

    let after_gc = {
        let main_ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &main_ctx);
        // Flush pending microtasks (e.g. `ReadableStream`'s `queueMicrotask(() => this._start())`)
        // so transient stream startup closures release before full GC runs.
        scope.perform_microtask_checkpoint();
        for _ in 0..4 {
            scope.low_memory_notification();
        }
        WebIdlStore::live_count(scope)
    };

    assert!(
        after_gc <= baseline + 10,
        "cyclic Fetch/FormData objects leaked across full GC: baseline={baseline}, after_gc={after_gc}"
    );
}

#[tokio::test]
async fn reentrant_js_callbacks_never_trigger_refcell_borrow_panic() {
    let port = spawn_echo_server().await;
    let base_url = format!("http://127.0.0.1:{port}/");

    let res = eval_async_json(
        &base_url,
        r#"
        // 1. Response(ReadableStream): pull() synchronously inspects `r.bodyUsed`
        //    and `r.status` AND invokes re-entrant `r.text()` while `r.text()` is running.
        let r;
        let respPullUsed = null;
        let respPullStatus = null;
        let respReentrantErr = null;
        const rsResp = new ReadableStream({
            pull(c) {
                respPullUsed = r.bodyUsed;
                respPullStatus = r.status;
                r.text().catch((e) => { respReentrantErr = e.name; });
                c.enqueue(new Uint8Array([65, 66]));
                c.close();
            },
        });
        r = new Response(rsResp, { status: 201 });
        const respText = await r.text();

        // 2. Request(ReadableStream): pull() reads `req.bodyUsed` & `req.method`
        //    during `req.text()`, and custom `getReader`/`tee` getters inspect
        //    `req2.method` & `r2.status` during `clone()` and `new Request(req2)`.
        let req;
        let reqPullUsed = null;
        let reqPullMethod = null;
        const rsReq = new ReadableStream({
            pull(c) {
                reqPullUsed = req.bodyUsed;
                reqPullMethod = req.method;
                c.enqueue(new Uint8Array([88, 89]));
                c.close();
            },
        });
        req = new Request('/reentrant', { method: 'POST', body: rsReq });
        const reqText = await req.text();

        // Custom `tee()` reading `r2.status` and `r2.bodyUsed` during `r2.clone()`.
        let teeObservedStatus = null;
        const sForClone = new ReadableStream({
            start(c) { c.enqueue(new Uint8Array([79, 75])); c.close(); },
        });
        const origTee = sForClone.tee.bind(sForClone);
        let r2;
        sForClone.tee = function () {
            teeObservedStatus = r2.status;
            return origTee();
        };
        r2 = new Response(sForClone, { status: 202 });
        const r2Clone = r2.clone();
        const [r2a, r2b] = await Promise.all([r2.text(), r2Clone.text()]);

        // Custom `locked` getter inspecting `req2.method` during `new Request(req2)`.
        let lockedObservedMethod = null;
        const sForReqCopy = new ReadableStream({
            start(c) { c.enqueue(new Uint8Array([90])); c.close(); },
        });
        let req2;
        Object.defineProperty(sForReqCopy, 'locked', {
            get() {
                lockedObservedMethod = req2 ? req2.method : null;
                return false;
            },
        });
        req2 = new Request('/copy-src', { method: 'PUT', body: sForReqCopy });
        const req2Copy = new Request(req2);
        const req2CopyText = await req2Copy.text();

        // 3. FormData.append() & FormData.set() with re-entrant `toString()` calling
        //    `fd.has()`, `fd.get()`, `fd.append()`, and `fd.set()`.
        const fd = new FormData();
        let appendSawHas = null;
        fd.append('k', {
            toString() {
                appendSawHas = fd.has('k');
                fd.append('side', 'from-append');
                return 'v1';
            },
        });
        let setSawGet = null;
        fd.set('k', {
            toString() {
                setSawGet = fd.get('k');
                fd.set('side', 'from-set');
                return 'v2';
            },
        });
        // Serializing `fd` via `new Response(fd)` also drops RefCell borrow before JS reads.
        const mpText = await new Response(fd).text();

        return {
            respPullUsed,
            respPullStatus,
            respReentrantErr,
            respText,
            reqPullUsed,
            reqPullMethod,
            reqText,
            teeObservedStatus,
            r2a,
            r2b,
            lockedObservedMethod,
            req2CopyText,
            appendSawHas,
            setSawGet,
            fdK: fd.get('k'),
            fdSide: fd.get('side'),
            mpHasV2: mpText.includes('v2') && mpText.includes('from-set'),
        };
        "#,
    )
    .await;

    assert_eq!(res["respPullUsed"], true);
    assert_eq!(res["respPullStatus"], 201);
    assert_eq!(res["respReentrantErr"], "TypeError");
    assert_eq!(res["respText"], "AB");
    assert_eq!(res["reqPullUsed"], true);
    assert_eq!(res["reqPullMethod"], "POST");
    assert_eq!(res["reqText"], "XY");
    assert_eq!(res["teeObservedStatus"], 202);
    assert_eq!(res["r2a"], "OK");
    assert_eq!(res["r2b"], "OK");
    assert_eq!(res["lockedObservedMethod"], "PUT");
    assert_eq!(res["req2CopyText"], "Z");
    assert_eq!(res["appendSawHas"], false);
    assert_eq!(res["setSawGet"], "v1");
    assert_eq!(res["fdK"], "v2");
    assert_eq!(res["fdSide"], "from-set");
    assert_eq!(res["mpHasV2"], true);
}
