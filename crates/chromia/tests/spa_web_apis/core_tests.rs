//! Core Phase 5 SPA Web API tests + local headless Chrome 148 differential parity test.

use crate::{assert_eval_json, nav_spa, page_json, spawn_fixture_server};
use chromia::{Page, SpaWaitOptions};
use serde_json::{Value, json};
use std::time::Duration;

#[tokio::test]
async fn dynamic_module_script_and_nomodule_skip() {
    let html = r#"<!DOCTYPE html><html><body><script>
        window.__log = { onload: 0, addLoad: 0, onerr: 0, addErr: 0, errOnload: 0, nomod: 0 };
        const s = document.createElement('script');
        s.type = 'module'; s.src = '/entry.mjs';
        s.onload = () => { window.__log.onload++; };
        s.addEventListener('load', () => { window.__log.addLoad++; });
        document.head.appendChild(s);

        const inl = document.createElement('script');
        inl.type = 'module';
        inl.setAttribute('nomodule', '');
        inl.textContent = "import { tag } from './dep.mjs'; window.__inlineMod = tag('inline');";
        document.head.appendChild(inl);

        for (const cfg of [{ text: "window.__log.nomod += 10;" }, { src: '/nomod.js' }]) {
            const nm = document.createElement('script');
            nm.setAttribute('nomodule', '');
            if (cfg.text) nm.textContent = cfg.text; else nm.src = cfg.src;
            document.head.appendChild(nm);
        }

        const bad = document.createElement('script');
        bad.type = 'module'; bad.src = '/missing.mjs';
        bad.onload = () => { window.__log.errOnload++; };
        bad.onerror = () => { window.__log.onerr++; };
        bad.addEventListener('error', () => { window.__log.addErr++; });
        document.head.appendChild(bad);
    </script></body></html>"#;

    let base = spawn_fixture_server(&[
        ("/", html),
        (
            "/entry.mjs",
            "import { tag } from './dep.mjs'; window.__mod = { val: tag('entry'), metaUrl: import.meta.url, csIsNull: document.currentScript === null };",
        ),
        ("/dep.mjs", "export const tag = (s) => `esm:${s}`;"),
        ("/nomod.js", "window.__log.nomod += 100;"),
    ]);

    let mut page = nav_spa(
        &format!("{base}/"),
        Some(&SpaWaitOptions {
            wait_for_function: Some(
                "Boolean(window.__mod && window.__inlineMod && window.__log.onerr === 1)".into(),
            ),
            wait_for_network_idle_ms: Some(80),
            ..Default::default()
        }),
    )
    .await;
    let mut got = page_json(
        &mut page,
        "JSON.stringify({ log: window.__log, mod: window.__mod, inl: window.__inlineMod, pending: (window._chromia && window._chromia.__pendingScripts) || 0, errs: window.__scriptErrors || [] })",
    );
    let errs = got.as_object_mut().unwrap().remove("errs").unwrap();
    let has_mod_err = errs.as_array().unwrap().iter().any(|e| {
        e.as_str()
            .is_some_and(|s| s.contains("/missing.mjs") && !s.contains("[object Object]"))
    });
    assert!(has_mod_err, "expected readable error string: {errs:?}");
    assert_eq!(
        got,
        json!({
            "log": { "onload": 1, "addLoad": 1, "onerr": 1, "addErr": 1, "errOnload": 0, "nomod": 0 },
            "mod": { "val": "esm:entry", "metaUrl": format!("{base}/entry.mjs"), "csIsNull": true },
            "inl": "esm:inline",
            "pending": 0,
        })
    );
}

#[tokio::test]
async fn dynamic_classic_script_events_and_current_script() {
    let html = r#"<!DOCTYPE html><html><body>
        <script id="boot" data-env="prod">
            const cs = document.currentScript;
            window.__bootCs = cs ? { id: cs.id, env: cs.dataset.env, parentTag: cs.parentElement && cs.parentElement.tagName } : null;
        </script>
        <script>
            window.__ev = { onload: 0, addLoad: 0, onerr: 0, addErr: 0, badLoad: 0 };
            const s = document.createElement('script');
            s.id = 'dyn-classic'; s.src = '/classic.js';
            s.onload = () => { window.__ev.onload++; };
            s.addEventListener('load', () => { window.__ev.addLoad++; });
            document.body.appendChild(s);

            const bad = document.createElement('script');
            bad.src = '/missing.js';
            bad.onload = () => { window.__ev.badLoad++; };
            bad.onerror = () => { window.__ev.onerr++; };
            bad.addEventListener('error', () => { window.__ev.addErr++; });
            document.body.appendChild(bad);
        </script>
    </body></html>"#;

    let base = spawn_fixture_server(&[
        ("/", html),
        (
            "/classic.js",
            "const c = document.currentScript; window.__dynCs = c ? { id: c.id, src: c.src } : null;",
        ),
    ]);

    let mut page = nav_spa(&format!("{base}/"), None).await;
    let got = page_json(
        &mut page,
        "JSON.stringify({ boot: window.__bootCs, dyn: window.__dynCs, ev: window.__ev, afterNull: document.currentScript === null })",
    );
    assert_eq!(
        got,
        json!({
            "boot": { "id": "boot", "env": "prod", "parentTag": "BODY" },
            "dyn": { "id": "dyn-classic", "src": format!("{base}/classic.js") },
            "ev": { "onload": 1, "addLoad": 1, "onerr": 1, "addErr": 1, "badLoad": 0 },
            "afterNull": true,
        })
    );
}

#[tokio::test]
async fn htmlelement_inner_text_visibility_blocks_and_setter() {
    let html = r#"<!DOCTYPE html><html><head><style>.css-hide { display: none; }</style></head><body>
        <div id="box">
            <style>.ignored { color: red; }</style>
            <script>window.__ignored = 1;</script>
            <template><span>inert template</span></template>
            <div hidden>attr hidden</div>
            <div style="display:none">inline none</div>
            <div class="css-hide">stylesheet none</div>
            <div style="visibility:hidden">vis hidden<span style="visibility:visible">vis shown</span></div>
            <p>First   paragraph</p><p>Second<br>line</p>
            <div>Alpha</div><div>Beta</div>
            <pre>  keep
  indent</pre>
        </div>
        <div id="set-target">old</div>
    </body></html>"#;

    assert_eval_json(
        html,
        r#"(() => {
            const got = document.getElementById('box').innerText;
            const t = document.getElementById('set-target');
            t.innerText = 'one\ntwo';
            const brCount = t.querySelectorAll('br').length;
            const roundTrip = t.innerText;
            t.innerText = null;
            const d = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'innerText');
            return JSON.stringify({
                got, brCount, roundTrip, afterNull: t.innerText,
                getterNative: Boolean(d && d.get.toString().includes('[native code]')),
                setterNative: Boolean(d && d.set.toString().includes('[native code]')),
            });
        })()"#,
        json!({
            "got": "vis shown\n\nFirst paragraph\n\nSecond\nline\n\nAlpha\nBeta\n  keep\n  indent",
            "brCount": 1, "roundTrip": "one\ntwo", "afterNull": "",
            "getterNative": true, "setterNative": true,
        }),
    )
    .await;
}

#[tokio::test]
async fn webkit_mutation_observer_and_speech_synthesis() {
    assert_eval_json(
        "<!DOCTYPE html><html><body><div id='m'></div></body></html>",
        r#"(() => {
            const obs = new WebKitMutationObserver(() => {});
            const el = document.getElementById('m');
            obs.observe(el, { childList: true });
            el.appendChild(document.createElement('span'));
            const observed = obs.takeRecords().length >= 1;
            obs.disconnect();

            let voicesFired = 0;
            const fn = () => { voicesFired++; };
            const initialNull = speechSynthesis.onvoiceschanged === null;
            speechSynthesis.onvoiceschanged = fn;
            const storedMatches = speechSynthesis.onvoiceschanged === fn;
            speechSynthesis.dispatchEvent(new Event('voiceschanged'));
            speechSynthesis.onvoiceschanged = 'not-a-fn';
            const d = Object.getOwnPropertyDescriptor(SpeechSynthesis.prototype, 'onvoiceschanged');

            return JSON.stringify({
                sameCtor: WebKitMutationObserver === MutationObserver,
                nonEnum: !Object.keys(window).includes('WebKitMutationObserver'),
                observed, ssIsET: speechSynthesis instanceof EventTarget,
                initialNull, storedMatches, voicesFired,
                resetNull: speechSynthesis.onvoiceschanged === null,
                ssNative: Boolean(d && d.get.toString().includes('[native code]') && d.set.toString().includes('[native code]')),
            });
        })()"#,
        json!({
            "sameCtor": true, "nonEnum": true, "observed": true, "ssIsET": true,
            "initialNull": true, "storedMatches": true, "voicesFired": 1,
            "resetNull": true, "ssNative": true,
        }),
    )
    .await;
}

#[tokio::test]
async fn template_content_clone_and_document_fragment_parent_node() {
    let html = r#"<!DOCTYPE html><html><body>
        <template id="tpl"><div class="card"><span id="inner">Hi</span></div><p class="tail">Tail</p></template>
        <div id="mount"></div>
    </body></html>"#;

    assert_eval_json(
        html,
        r#"(() => {
            const tpl = document.getElementById('tpl');
            const c = tpl.content;
            const clone = c.cloneNode(true);
            const mount = document.getElementById('mount');
            mount.appendChild(clone);
            const tplClone = tpl.cloneNode(true);
            const dynTpl = document.createElement('template');
            dynTpl.innerHTML = '<b class="b">ok</b>';
            return JSON.stringify({
                isFrag: c instanceof DocumentFragment, sameRef: tpl.content === c,
                qCard: c.querySelector('.card')?.className || null,
                qAllLen: c.querySelectorAll('.card, .tail').length,
                byId: c.getElementById('inner')?.textContent || null,
                cloneEmptied: clone.childNodes.length === 0,
                mountChildren: mount.children.length, mountText: mount.innerText,
                tplCloneText: tplClone.content.querySelector('#inner')?.textContent || null,
                dynHtml: dynTpl.innerHTML,
                dynQuery: dynTpl.content.querySelector('.b')?.textContent || null,
            });
        })()"#,
        json!({
            "isFrag": true, "sameRef": true, "qCard": "card", "qAllLen": 2, "byId": "Hi",
            "cloneEmptied": true, "mountChildren": 2, "mountText": "Hi\n\nTail",
            "tplCloneText": "Hi", "dynHtml": "<b class=\"b\">ok</b>", "dynQuery": "ok",
        }),
    )
    .await;
}

#[tokio::test]
async fn iframe_content_window_document_direct_and_nested() {
    assert_eval_json(
        "<!DOCTYPE html><html><body></body></html>",
        r#"(() => {
            const f1 = document.createElement('iframe');
            f1.setAttribute('sandbox', 'allow-same-origin');
            document.body.appendChild(f1);

            const wrap = document.createElement('div');
            wrap.innerHTML = '<iframe id="nested"></iframe>';
            document.body.appendChild(wrap);

            const host = document.createElement('div');
            document.body.appendChild(host);
            host.innerHTML = '<iframe id="via-inner"></iframe>';

            const ok = (w) => Boolean(
                w && w.document && w.document.documentElement &&
                w.document.head && w.document.body &&
                w.document.body.cloneNode(true).tagName === 'BODY'
            );
            return JSON.stringify({
                len: window.length, w0: ok(window[0]), w1: ok(window[1]),
                w2: ok(window[2]), directDoc: ok(f1.contentWindow),
            });
        })()"#,
        json!({ "len": 3, "w0": true, "w1": true, "w2": true, "directDoc": true }),
    )
    .await;
}

#[tokio::test]
async fn offline_audio_context_options_buffer_and_complete_event() {
    let mut page = Page::from_html(
        "<!DOCTYPE html><html><body></body></html>",
        None::<chromia::stealth::StealthProfile>,
    )
    .await
    .unwrap();
    page.evaluate(
        r#"(() => {
            const ctx = new OfflineAudioContext({ numberOfChannels: 2, length: 512, sampleRate: 48000 });
            const osc = ctx.createOscillator();
            osc.type = 'triangle'; osc.frequency.value = 10000;
            osc.connect(ctx.destination); osc.start(0);
            window.__audioOut = { oncomplete: 0, addComplete: 0 };
            ctx.oncomplete = (ev) => { window.__audioOut.oncomplete++; window.__audioOut.evSr = ev.renderedBuffer?.sampleRate; };
            ctx.addEventListener('complete', (ev) => { window.__audioOut.addComplete++; window.__audioOut.evLen = ev.renderedBuffer?.length; });
            ctx.startRendering().then((buf) => {
                const copy = new Float32Array(16);
                buf.copyFromChannel(copy, 0, 0);
                Object.assign(window.__audioOut, {
                    done: true, isAudioBuf: buf instanceof AudioBuffer,
                    sr: buf.sampleRate, ch: buf.numberOfChannels, ctxLen: ctx.length,
                    ch1Len: buf.getChannelData(1).length, copyMatch: copy[0] === buf.getChannelData(0)[0],
                    protoChainOk: Object.getPrototypeOf(OfflineAudioContext.prototype) === BaseAudioContext.prototype,
                    ctorNative: Function.prototype.toString.call(OfflineAudioContext).includes('[native code]'),
                    startNative: Function.prototype.toString.call(OfflineAudioContext.prototype.startRendering).includes('[native code]'),
                });
            });
        })()"#,
    )
    .unwrap();
    page.evaluate_async("void 0", Duration::from_millis(400))
        .await
        .ok();
    assert_eq!(
        page_json(&mut page, "JSON.stringify(window.__audioOut)"),
        json!({
            "oncomplete": 1, "addComplete": 1, "evSr": 48000, "evLen": 512, "done": true,
            "isAudioBuf": true, "sr": 48000, "ch": 2, "ctxLen": 512, "ch1Len": 512,
            "copyMatch": true, "protoChainOk": true, "ctorNative": true, "startNative": true,
        })
    );
}

#[tokio::test]
#[ignore = "requires local /usr/bin/google-chrome binary for differential parity"]
async fn chrome_spa_core_parity() {
    let chrome = std::env::var("CHROME_BIN").unwrap_or_else(|_| "/usr/bin/google-chrome".into());
    assert!(
        std::path::Path::new(&chrome).exists(),
        "local Chrome binary not found at {chrome}"
    );

    let html = r#"<!DOCTYPE html><html><head><meta charset="utf-8"><style>.hide{display:none}</style></head><body>
    <template id="row-tpl"><div class="row"><span>Hello</span> <b>SPA</b></div></template>
    <template id="svelte-tpl"><!><h1> </h1><!></template>
    <div id="vis"><div hidden>skip1</div><div class="hide">skip2</div><p>Line One</p><p>Line<br>Two</p></div>
    <svg width="120" height="40"><g id="svg-box"><text id="svg-txt" x="2" y="20">Parity</text></g></svg>
    <div id="app"></div><pre id="parity-report"></pre>
    <script id="cfg" data-app="oxide">
        window.__state = {
            csId: document.currentScript ? document.currentScript.id : null,
            csApp: document.currentScript ? document.currentScript.dataset.app : null,
            nomod: false, modEvents: { load: 0, addLoad: 0 }, mutations: 0,
        };
        const obs = new WebKitMutationObserver((recs) => { window.__state.mutations += recs.length; });
        obs.observe(document.getElementById('app'), { childList: true });
    </script>
    <script nomodule>window.__state.nomod = true;</script>
    <script type="module">import { fmt } from './dep.mjs'; window.__state.inlineMod = fmt('static');</script>
    <script type="module" src="/boot.mjs"></script>
    </body></html>"#;

    let boot_mjs = r#"
        import { fmt } from './dep.mjs';
        window.__state.bootMod = fmt('boot');
        window.__state.modCsNull = document.currentScript === null;
        const s = document.createElement('script');
        s.type = 'module'; s.src = '/dyn.mjs';
        s.onload = () => { window.__state.modEvents.load++; setTimeout(finalize, 30); };
        s.addEventListener('load', () => { window.__state.modEvents.addLoad++; });
        document.head.appendChild(s);

        let finalized = false;
        async function finalize() {
            if (finalized) return;
            finalized = true;
            history.scrollRestoration = 'manual';
            history.scrollRestoration = 'invalid-value';
            const app = document.getElementById('app');
            app.appendChild(document.getElementById('row-tpl').content.cloneNode(true));
            const anchor = document.createComment('s5');
            app.appendChild(anchor);
            anchor.before(document.importNode(document.getElementById('svelte-tpl').content, true));
            const h1 = app.querySelector('h1');
            h1.firstChild.nodeValue = 'tokio';
            const rng = document.createRange();
            rng.selectNode(h1);
            const svgBox = document.getElementById('svg-box');
            const svgTxt = document.getElementById('svg-txt');
            const fr = document.createElement('iframe');
            document.body.appendChild(fr);
            const oac = new OfflineAudioContext({ numberOfChannels: 1, length: 256, sampleRate: 44100 });
            const buf = await oac.startRendering();
            const directBuf = new AudioBuffer({ length: 64, sampleRate: 44100 });
            speechSynthesis.onvoiceschanged = () => {};
            const report = {
                csId: window.__state.csId, csApp: window.__state.csApp, nomod: window.__state.nomod,
                bootMod: window.__state.bootMod, inlineMod: window.__state.inlineMod,
                dynMod: window.__state.dynMod, dynMetaPath: new URL(window.__state.dynMeta).pathname,
                modCsNull: window.__state.modCsNull, modEvents: window.__state.modEvents,
                appText: app.innerText, visText: document.getElementById('vis').innerText,
                mutated: window.__state.mutations >= 1,
                scrollRest: history.scrollRestoration,
                rangeText: rng.toString(),
                rangeHasRects: rng.getClientRects().length >= 1,
                svgBBoxPos: svgBox.getBBox().width > 0 && svgTxt.getComputedTextLength() > 0,
                commentAnchorOk: anchor.nodeType === 8 && anchor.data === 's5' && h1.textContent === 'tokio',
                iframeHasBody: Boolean(fr.contentWindow && fr.contentWindow.document && fr.contentWindow.document.body),
                audioSr: buf.sampleRate, directAudioSr: directBuf.sampleRate,
                ssHandlerSet: typeof speechSynthesis.onvoiceschanged === 'function',
            };
            const pre = document.getElementById('parity-report');
            pre.textContent = JSON.stringify(report);
            pre.setAttribute('data-ready', '1');
        }
    "#;

    let base = spawn_fixture_server(&[
        ("/", html),
        ("/boot.mjs", boot_mjs),
        ("/dep.mjs", "export const fmt = (k) => `mod:${k}`;"),
        (
            "/dyn.mjs",
            "import { fmt } from './dep.mjs'; window.__state.dynMod = fmt('dynamic'); window.__state.dynMeta = import.meta.url;",
        ),
    ]);
    let url = format!("{base}/");

    // 1. Run in Chromia
    let wait = SpaWaitOptions {
        wait_for_selector: Some("#parity-report[data-ready='1']".into()),
        wait_for_network_idle_ms: Some(100),
        ..Default::default()
    };
    let mut page = nav_spa(&url, Some(&wait)).await;
    assert_eq!(
        page.evaluate("JSON.stringify(window.__scriptErrors || [])")
            .unwrap(),
        "[]"
    );
    let oxide_json = page_json(
        &mut page,
        "document.getElementById('parity-report').textContent",
    );

    // 2. Run in local headless Chrome with an isolated temp user-data-dir
    let profile_dir = std::env::temp_dir().join(format!("bo_chrome_parity_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&profile_dir);
    let user_data_arg = format!("--user-data-dir={}", profile_dir.display());
    let args = [
        "--headless=new",
        "--no-sandbox",
        "--disable-gpu",
        "--disable-dev-shm-usage",
        "--no-proxy-server",
        "--mute-audio",
        "--no-first-run",
        &user_data_arg,
        "--virtual-time-budget=5000",
        "--dump-dom",
        &url,
    ];
    let out = tokio::time::timeout(
        Duration::from_secs(30),
        tokio::process::Command::new(&chrome)
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("DBUS_SYSTEM_BUS_ADDRESS")
            .args(args)
            .output(),
    )
    .await;
    let _ = std::fs::remove_dir_all(&profile_dir);
    let out = out
        .expect("local google-chrome timed out")
        .expect("launch chrome");
    assert!(
        out.status.success(),
        "Chrome failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dom = String::from_utf8_lossy(&out.stdout);
    let marker = r#"<pre id="parity-report" data-ready="1">"#;
    let pos = dom
        .find(marker)
        .unwrap_or_else(|| panic!("missing report:\n{dom}"));
    let rest = &dom[pos + marker.len()..];
    let chrome_json: Value = serde_json::from_str(&rest[..rest.find("</pre>").unwrap()]).unwrap();
    assert_eq!(oxide_json, chrome_json, "Chromia diverged from Chrome!");
}
