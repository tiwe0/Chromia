//! Functional & exception-safety tests for native Wave 9 `Worker`,
//! `SharedWorker`, `WorkerGlobalScope`, `DedicatedWorkerGlobalScope`,
//! `SharedWorkerGlobalScope`, `WorkerLocation`, and `ServiceWorker*`.

use crate::eval_async_json_at_url;
use chromia::html_parser::parse_html;
use chromia::js_runtime::extensions::stealth_ext::StealthState;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::webidl;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::v8;
use serde_json::Value;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

#[tokio::test]
async fn wave9_worker_shared_worker_service_worker_brand_checks_and_nested_worker() {
    let res = eval_async_json_at_url(
        "https://workers.example/app/index.html",
        r#"
        const errName = (fn) => {
            try { fn(); return 'OK'; } catch (e) { return e && e.name ? e.name : String(e); }
        };

        // 1. Worker ctor & prototype brand checks / exceptions
        const workerCtorErrors = {
            noNew: errName(() => Worker('data:text/javascript,')),
            noArgs: errName(() => new Worker()),
            symUrl: errName(() => new Worker(Symbol())),
            badType: errName(() => new Worker('data:text/javascript,', { type: 'bogus' })),
            throwName: errName(() => new Worker('data:text/javascript,', {
                get name() { throw new RangeError('w-name'); },
            })),
            badOpts: errName(() => new Worker('data:text/javascript,', 42)),
            postBrand: errName(() => Worker.prototype.postMessage.call({}, 'x')),
            termBrand: errName(() => Worker.prototype.terminate.call({})),
        };

        const dummyW = new Worker('data:text/javascript,self.onmessage=(e)=>self.postMessage(e.data);');
        const workerShape = {
            ownCount: Object.getOwnPropertyNames(dummyW).length,
            isET: dummyW instanceof EventTarget,
            dataCloneErr: errName(() => dummyW.postMessage(() => {})),
            badTransferErr: errName(() => dummyW.postMessage('hi', [123])),
            postNoArgsErr: errName(() => dummyW.postMessage()),
        };
        dummyW.terminate();

        // 2. SharedWorker ctor, string options, 0 own props, port brand check & roundtrip
        const swCtorErrors = {
            noNew: errName(() => SharedWorker('data:text/javascript,')),
            noArgs: errName(() => new SharedWorker()),
            symUrl: errName(() => new SharedWorker(Symbol())),
            badType: errName(() => new SharedWorker('data:text/javascript,', { type: 'bogus' })),
            throwName: errName(() => new SharedWorker('data:text/javascript,', {
                get name() { throw new RangeError('sw-name'); },
            })),
            portBrand: errName(() => Object.getOwnPropertyDescriptor(SharedWorker.prototype, 'port').get.call({})),
        };

        const swSrc = `
            self.onconnect = (e) => {
                const p = e.ports[0];
                p.onmessage = (ev) => {
                    p.postMessage({
                        name: self.name,
                        isShared: self instanceof SharedWorkerGlobalScope,
                        noDedicated: typeof DedicatedWorkerGlobalScope === 'undefined',
                        noPostMsg: typeof self.postMessage === 'undefined',
                        mapVal: ev.data.m.get('k'),
                        u8Len: ev.data.buf.byteLength,
                    });
                };
                p.start();
            };
        `;
        const swUrl = URL.createObjectURL(new Blob([swSrc], { type: 'application/javascript' }));
        const sw = new SharedWorker(swUrl, 'str-named-sw');
        const swShape = {
            ownCount: Object.getOwnPropertyNames(sw).length,
            isET: sw instanceof EventTarget,
            portIsMP: sw.port instanceof MessagePort,
        };
        const swReply = await new Promise((resolve, reject) => {
            sw.port.start();
            sw.port.onmessage = (e) => {
                sw.port.close();
                URL.revokeObjectURL(swUrl);
                resolve(e.data);
            };
            sw.onerror = (e) => reject(new Error(e.message || 'sw err'));
            sw.port.postMessage({ m: new Map([['k', 77]]), buf: new Uint8Array([1, 2, 3]) });
        });

        // 3. Nested Worker spawned from inside a DedicatedWorker ([Exposed=(Window,Worker)])
        const innerSrc = `self.onmessage = (e) => self.postMessage('inner:' + e.data);`;
        const outerSrc = `
            const u = URL.createObjectURL(new Blob([${JSON.stringify(innerSrc)}], { type: 'application/javascript' }));
            const child = new Worker(u);
            child.onmessage = (e) => { child.terminate(); URL.revokeObjectURL(u); self.postMessage('outer>' + e.data); };
            child.postMessage('ping');
        `;
        const outerUrl = URL.createObjectURL(new Blob([outerSrc], { type: 'application/javascript' }));
        const nestedReply = await new Promise((resolve, reject) => {
            const w = new Worker(outerUrl);
            w.onmessage = (e) => { w.terminate(); URL.revokeObjectURL(outerUrl); resolve(e.data); };
            w.onerror = (e) => { w.terminate(); reject(new Error(e.message || 'nested err')); };
        });

        // 4. Native ServiceWorkerContainer / ServiceWorkerRegistration / ServiceWorker
        const swc = navigator.serviceWorker;
        const readyReg = await swc.ready;
        const reg = await swc.register('/sw.js', { scope: '/app/' });
        const updated = await reg.update();
        const unregOk = await reg.unregister();
        const regs = await swc.getRegistrations();
        const singleReg = await swc.getRegistration();
        const notifs = await reg.getNotifications();
        const swSurface = {
            sameObj: navigator.serviceWorker === swc,
            isSwc: swc instanceof ServiceWorkerContainer && swc instanceof EventTarget,
            ctrlNull: swc.controller === null,
            readyIsReg: readyReg instanceof ServiceWorkerRegistration && readyReg.active === null && readyReg.scope === '/',
            regIsReg: reg instanceof ServiceWorkerRegistration && reg instanceof EventTarget,
            regScope: reg.scope === '/app/',
            activeIsSw: reg.active instanceof ServiceWorker && reg.active instanceof EventTarget,
            activeUrl: reg.active.scriptURL === '/sw.js' && reg.active.state === 'activated',
            updateSelf: updated === reg,
            unregOk: unregOk === true,
            regsEmpty: Array.isArray(regs) && regs.length === 0,
            singleUndef: singleReg === undefined,
            notifsEmpty: Array.isArray(notifs) && notifs.length === 0,
            swcIllegal: errName(() => new ServiceWorkerContainer()),
            swIllegal: errName(() => new ServiceWorker()),
            swrIllegal: errName(() => new ServiceWorkerRegistration()),
            swBrand: errName(() => Object.getOwnPropertyDescriptor(ServiceWorker.prototype, 'state').get.call({})),
        };

        return { workerCtorErrors, workerShape, swCtorErrors, swShape, swReply, nestedReply, swSurface };
        "#,
    )
    .await;

    assert_eq!(res["workerCtorErrors"]["noNew"], "TypeError", "{res:#}");
    assert_eq!(res["workerCtorErrors"]["noArgs"], "TypeError", "{res:#}");
    assert_eq!(res["workerCtorErrors"]["symUrl"], "TypeError", "{res:#}");
    assert_eq!(res["workerCtorErrors"]["badType"], "TypeError", "{res:#}");
    assert_eq!(
        res["workerCtorErrors"]["throwName"], "RangeError",
        "{res:#}"
    );
    assert_eq!(res["workerCtorErrors"]["badOpts"], "TypeError", "{res:#}");
    assert_eq!(res["workerCtorErrors"]["postBrand"], "TypeError", "{res:#}");
    assert_eq!(res["workerCtorErrors"]["termBrand"], "TypeError", "{res:#}");

    assert_eq!(res["workerShape"]["ownCount"], 0, "{res:#}");
    assert_eq!(res["workerShape"]["isET"], true, "{res:#}");
    assert_eq!(
        res["workerShape"]["dataCloneErr"], "DataCloneError",
        "{res:#}"
    );
    assert_eq!(res["workerShape"]["badTransferErr"], "TypeError", "{res:#}");
    assert_eq!(res["workerShape"]["postNoArgsErr"], "TypeError", "{res:#}");

    assert_eq!(res["swCtorErrors"]["noNew"], "TypeError", "{res:#}");
    assert_eq!(res["swCtorErrors"]["noArgs"], "TypeError", "{res:#}");
    assert_eq!(res["swCtorErrors"]["symUrl"], "TypeError", "{res:#}");
    assert_eq!(res["swCtorErrors"]["badType"], "TypeError", "{res:#}");
    assert_eq!(res["swCtorErrors"]["throwName"], "RangeError", "{res:#}");
    assert_eq!(res["swCtorErrors"]["portBrand"], "TypeError", "{res:#}");

    assert_eq!(res["swShape"]["ownCount"], 0, "{res:#}");
    assert_eq!(res["swShape"]["isET"], true, "{res:#}");
    assert_eq!(res["swShape"]["portIsMP"], true, "{res:#}");

    assert_eq!(res["swReply"]["name"], "str-named-sw", "{res:#}");
    assert_eq!(res["swReply"]["isShared"], true, "{res:#}");
    assert_eq!(res["swReply"]["noDedicated"], true, "{res:#}");
    assert_eq!(res["swReply"]["noPostMsg"], true, "{res:#}");
    assert_eq!(res["swReply"]["mapVal"], 77, "{res:#}");
    assert_eq!(res["swReply"]["u8Len"], 3, "{res:#}");

    assert_eq!(res["nestedReply"], "outer>inner:ping", "{res:#}");

    for (k, v) in res["swSurface"].as_object().unwrap() {
        if k.ends_with("Illegal") || k.ends_with("Brand") {
            assert_eq!(v, "TypeError", "swSurface.{k}: {res:#}");
        } else {
            assert_eq!(v, true, "swSurface.{k}: {res:#}");
        }
    }
}

async fn eval_rt_async_json(rt: &mut BrowserJsRuntime, body: &str) -> Value {
    let script = format!(
        "(async () => {{ try {{ globalThis.__w9_sw = JSON.stringify(await (async () => {{ {body} }})()); }} \
         catch (e) {{ globalThis.__w9_sw = JSON.stringify({{ __err: String(e && e.stack || e) }}); }} }})();"
    );
    rt.execute_script(&script, None).expect("execute");
    let _ = rt.inner().run_event_loop(Default::default()).await;
    let raw = rt
        .execute_script("globalThis.__w9_sw || 'null'", None)
        .expect("read __w9_sw");
    let v: Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad JSON ({e}): {raw}"));
    assert!(v.get("__err").is_none(), "script threw: {v}");
    v
}

#[tokio::test]
async fn wave9_sw_warm_reuse_secure_roundtrip_and_async_rejections() {
    let dom = parse_html("<!doctype html><html><head></head><body></body></html>");
    let mut rt = BrowserJsRuntime::with_options(
        dom,
        BrowserRuntimeOptions {
            base_url: Some(url::Url::parse("https://workers.example/").unwrap()),
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );

    // 1. Seed handlers & ready promise on the initial secure page's ServiceWorkerContainer.
    let seeded = eval_rt_async_json(
        &mut rt,
        r#"
        const swc = navigator.serviceWorker;
        swc.onmessage = () => {};
        swc.oncontrollerchange = () => {};
        swc.onmessageerror = () => {};
        globalThis.__prevSwc = swc;
        globalThis.__prevReady = swc.ready;
        const reg = await swc.register('/sw.js');

        const checkAsync = async (fn) => {
            try {
                const r = fn();
                if (r && typeof r.then === 'function') {
                    try { await r; return 'resolved'; } catch (e) { return 'rejected:' + e.name; }
                }
                return 'sync_ok:' + typeof r;
            } catch (e) {
                return 'sync_throw:' + e.name;
            }
        };

        return {
            reg_noargs: await checkAsync(() => swc.register()),
            reg_sym: await checkAsync(() => swc.register(Symbol())),
            reg_throw_scope: await checkAsync(() => swc.register('/sw.js', { get scope() { throw new RangeError('boom'); } })),
            reg_sym_scope: await checkAsync(() => swc.register('/sw.js', { scope: Symbol() })),
            reg_bad_opts: await checkAsync(() => swc.register('/sw.js', 42)),
            reg_bad_recv: await checkAsync(() => ServiceWorkerContainer.prototype.register.call({}, '/sw.js')),
            getreg_bad_recv: await checkAsync(() => ServiceWorkerContainer.prototype.getRegistration.call({})),
            getreg_sym: await checkAsync(() => swc.getRegistration(Symbol())),
            getregs_bad_recv: await checkAsync(() => ServiceWorkerContainer.prototype.getRegistrations.call({})),
            ready_bad_recv: await checkAsync(() => Object.getOwnPropertyDescriptor(ServiceWorkerContainer.prototype, 'ready').get.call({})),
            update_bad_recv: await checkAsync(() => ServiceWorkerRegistration.prototype.update.call({})),
            unreg_bad_recv: await checkAsync(() => ServiceWorkerRegistration.prototype.unregister.call({})),
            getnotifs_bad_recv: await checkAsync(() => ServiceWorkerRegistration.prototype.getNotifications.call({})),
            getnotifs_bad_opts: await checkAsync(() => reg.getNotifications(42)),
            shownotif_bad_recv: await checkAsync(() => ServiceWorkerRegistration.prototype.showNotification.call({}, 't')),
            shownotif_noargs: await checkAsync(() => reg.showNotification()),
            shownotif_sym: await checkAsync(() => reg.showNotification(Symbol())),
            start_bad_recv: await checkAsync(() => ServiceWorkerContainer.prototype.startMessages.call({})),
        };
        "#,
    )
    .await;

    for (k, expected) in [
        ("reg_noargs", "rejected:TypeError"),
        ("reg_sym", "rejected:TypeError"),
        ("reg_throw_scope", "rejected:RangeError"),
        ("reg_sym_scope", "rejected:TypeError"),
        ("reg_bad_opts", "rejected:TypeError"),
        ("reg_bad_recv", "rejected:TypeError"),
        ("getreg_bad_recv", "rejected:TypeError"),
        ("getreg_sym", "rejected:TypeError"),
        ("getregs_bad_recv", "rejected:TypeError"),
        ("ready_bad_recv", "rejected:TypeError"),
        ("update_bad_recv", "rejected:TypeError"),
        ("unreg_bad_recv", "rejected:TypeError"),
        ("getnotifs_bad_recv", "rejected:TypeError"),
        ("getnotifs_bad_opts", "rejected:TypeError"),
        ("shownotif_bad_recv", "rejected:TypeError"),
        ("shownotif_noargs", "rejected:TypeError"),
        ("shownotif_sym", "rejected:TypeError"),
        ("start_bad_recv", "sync_throw:TypeError"),
    ] {
        assert_eq!(seeded[k], expected, "async rejection {k}: {seeded:#}");
    }

    // 2. Warm reuse -> insecure (http://): all 3 ServiceWorker globals must disappear.
    {
        let inner = rt.inner();
        inner
            .op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .is_secure_context = false;
        let ctx = inner.main_context();
        v8::scope_with_context!(scope, inner.v8_isolate(), &ctx);
        webidl::workers::reset_for_reuse(scope);
    }
    let after_insec = eval_rt_async_json(
        &mut rt,
        "return { sw: typeof ServiceWorker, swc: typeof ServiceWorkerContainer, swr: typeof ServiceWorkerRegistration };",
    )
    .await;
    assert_eq!(after_insec["sw"], "undefined", "{after_insec:#}");
    assert_eq!(after_insec["swc"], "undefined", "{after_insec:#}");
    assert_eq!(after_insec["swr"], "undefined", "{after_insec:#}");

    // 3. Warm reuse -> secure (https://): all 3 globals restored AND fresh singleton (zero leaked handlers/ready).
    {
        let inner = rt.inner();
        inner
            .op_state()
            .borrow_mut()
            .borrow_mut::<StealthState>()
            .is_secure_context = true;
        let ctx = inner.main_context();
        v8::scope_with_context!(scope, inner.v8_isolate(), &ctx);
        webidl::workers::reset_for_reuse(scope);
    }
    let after_sec = eval_rt_async_json(
        &mut rt,
        r#"
        const swc = navigator.serviceWorker;
        return {
            sw: typeof ServiceWorker,
            swc: typeof ServiceWorkerContainer,
            swr: typeof ServiceWorkerRegistration,
            freshSingleton: swc !== globalThis.__prevSwc,
            isSwc: swc instanceof ServiceWorkerContainer && swc instanceof EventTarget,
            noOnMsg: swc.onmessage === null,
            noOnCtrl: swc.oncontrollerchange === null,
            noOnMsgErr: swc.onmessageerror === null,
            freshReady: swc.ready !== globalThis.__prevReady,
        };
        "#,
    )
    .await;
    assert_eq!(after_sec["sw"], "function", "{after_sec:#}");
    assert_eq!(after_sec["swc"], "function", "{after_sec:#}");
    assert_eq!(after_sec["swr"], "function", "{after_sec:#}");
    for k in [
        "freshSingleton",
        "isSwc",
        "noOnMsg",
        "noOnCtrl",
        "noOnMsgErr",
        "freshReady",
    ] {
        assert_eq!(after_sec[k], true, "restored.{k}: {after_sec:#}");
    }
}

#[tokio::test]
async fn wave9_worker_location_empty_query_and_hash() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind worker fixture server");
    let addr = listener.local_addr().expect("local addr");
    let js_body =
        "self.postMessage({ href: location.href, search: location.search, hash: location.hash });";
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten().take(4) {
            std::thread::spawn(move || {
                let mut s = stream;
                let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{js_body}",
                    js_body.len()
                );
                let _ = s.write_all(resp.as_bytes());
                let _ = s.flush();
            });
        }
    });

    let probe = format!(
        r#"
        const run = (u) => new Promise((resolve, reject) => {{
            const w = new Worker(u);
            w.onmessage = (e) => {{ w.terminate(); resolve(e.data); }};
            w.onerror = (e) => {{ w.terminate(); reject(new Error(e.message || 'w err')); }};
        }});
        const empty = await run('http://{addr}/w.js?#');
        const full = await run('http://{addr}/w.js?a=1#frag');
        return {{ empty, full }};
        "#
    );
    let res = eval_async_json_at_url(&format!("http://{addr}/index.html"), &probe).await;
    assert_eq!(res["empty"]["search"], "", "{res:#}");
    assert_eq!(res["empty"]["hash"], "", "{res:#}");
    assert_eq!(res["full"]["search"], "?a=1", "{res:#}");
    assert_eq!(res["full"]["hash"], "#frag", "{res:#}");
}
