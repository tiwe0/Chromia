//! Offline regression tests for Chrome 160 & Anti-Bot Parity (Slice 1):
//! 1. Pristine V8 `Function.prototype.toString` stack frames (eliminating
//!    CreepJS `extension: puppeteer-extra` / `55e9b959` false positives).
//! 2. Full `Intl` (`DisplayNames`, `ListFormat`, `Segmenter`, `DurationFormat`)
//!    and prototype `toLocaleString` / `localeCompare` host-ICU isolation across
//!    Window and Worker realms (immune to host `LANG=zh_CN.UTF-8`).
//! 3. `FontFace.prototype.load()` OS allowlist validation + Chrome-exact
//!    `document.fonts.size === 0` on blank pages.
//! 4. Zero-V8 Rust DOM arena serialization in `Page::content()` (eliminating
//!    Rebrowser `mainWorldExecution` detector trigger).
//! 5. AV1 `video.canPlayType` parity & deduplicated macOS `speechSynthesis` URIs.

use chromia::Page;
use chromia::stealth::presets::{chrome_160_macos, chrome_160_windows};
use std::time::Duration;

#[tokio::test]
async fn pristine_fp_tostring_matches_v8_native_stack_on_object_create() {
    let mut page = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(chrome_160_macos()),
    )
    .await
    .expect("page");

    let json = page
        .evaluate(
            r#"(() => {
                function checkObjCreate(fn) {
                    try {
                        Object.create(fn).toString();
                        return { threw: false };
                    } catch (err) {
                        const stack = String(err.stack || '');
                        const lines = stack.split('\n').map(s => s.trim());
                        return {
                            threw: true,
                            name: err.name,
                            msg: err.message,
                            topFrame: lines[1] || '',
                            hasWrapperLineZero: stack.includes(':0:0'),
                            hasDuplicateToString: (stack.match(/\btoString\b/g) || []).length > 2,
                        };
                    }
                }
                function checkCall(fn) {
                    try {
                        Function.prototype.toString.call(Object.create(fn));
                        return { threw: false };
                    } catch (err) {
                        const stack = String(err.stack || '');
                        const lines = stack.split('\n').map(s => s.trim());
                        return {
                            threw: true,
                            msg: err.message,
                            topFrame: lines[1] || '',
                            hasWrapperLineZero: stack.includes(':0:0'),
                        };
                    }
                }
                const hwGetter = Object.getOwnPropertyDescriptor(
                    Navigator.prototype,
                    'hardwareConcurrency'
                ).get;
                let nonCallableProxyThrew = false;
                try {
                    Function.prototype.toString.call(new Proxy({}, {}));
                } catch (e) {
                    nonCallableProxyThrew = e instanceof TypeError;
                }
                return JSON.stringify({
                    mathSin: checkObjCreate(Math.sin),
                    toDataURL: checkObjCreate(HTMLCanvasElement.prototype.toDataURL),
                    hwGetter: checkObjCreate(hwGetter),
                    callMathSin: checkCall(Math.sin),
                    canvasNative: Function.prototype.toString.call(HTMLCanvasElement.prototype.toDataURL),
                    callableProxy: Function.prototype.toString.call(new Proxy(function f() {}, {})),
                    nonCallableProxyThrew,
                });
            })()"#,
        )
        .expect("eval");

    let v: serde_json::Value = serde_json::from_str(&json).expect("json");
    for key in ["mathSin", "toDataURL", "hwGetter"] {
        assert_eq!(v[key]["threw"], true, "{key}: {v}");
        assert_eq!(v[key]["name"], "TypeError", "{key}: {v}");
        assert_eq!(
            v[key]["msg"], "Function.prototype.toString requires that 'this' be a Function",
            "{key}: {v}"
        );
        assert_eq!(v[key]["hasWrapperLineZero"], false, "{key}: {v}");
        assert_eq!(v[key]["hasDuplicateToString"], false, "{key}: {v}");
        let top = v[key]["topFrame"].as_str().unwrap_or("");
        assert!(
            top == "at Object.toString (<anonymous>)"
                || top == "at Function.toString (<anonymous>)",
            "unexpected stack top frame for {key}: {top:?}"
        );
    }
    assert_eq!(v["callMathSin"]["threw"], true);
    assert_eq!(v["callMathSin"]["hasWrapperLineZero"], false);
    assert_eq!(
        v["callMathSin"]["topFrame"],
        "at Function.toString (<anonymous>)"
    );
    assert_eq!(v["canvasNative"], "function toDataURL() { [native code] }");
    assert_eq!(v["callableProxy"], "function () { [native code] }");
    assert_eq!(v["nonCallableProxyThrew"], true);
}

#[tokio::test]
async fn intl_and_locale_protos_isolate_profile_locale_in_window_and_worker() {
    let mut page = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(chrome_160_macos()),
    )
    .await
    .expect("page");

    let win_json = page
        .evaluate(
            r#"(() => {
                const dn = new Intl.DisplayNames(undefined, { type: 'language' });
                const lf = new Intl.ListFormat(undefined, { type: 'disjunction' });
                const seg = new Intl.Segmenter(undefined, { granularity: 'word' });
                const dur = new Intl.DurationFormat(undefined, { style: 'long' });
                const currency = (1).toLocaleString(undefined, {
                    style: 'currency',
                    currency: 'USD',
                    currencyDisplay: 'name',
                    maximumFractionDigits: 0,
                });
                let badNumRecvThrew = false;
                try {
                    Number.prototype.toLocaleString.call({});
                } catch (e) {
                    badNumRecvThrew = e instanceof TypeError;
                }
                return JSON.stringify({
                    dnOf: dn.of('en-US'),
                    dnLoc: dn.resolvedOptions().locale,
                    dnLen: Intl.DisplayNames.length,
                    lfFmt: lf.format(['0', '1']),
                    lfLoc: lf.resolvedOptions().locale,
                    segLoc: seg.resolvedOptions().locale,
                    durFmt: dur.format({ hours: 1, minutes: 30 }),
                    durLoc: dur.resolvedOptions().locale,
                    currency,
                    bigIntLoc: (1000000n).toLocaleString(),
                    arrLoc: [1000, 2000].toLocaleString(),
                    taLoc: new Float64Array([1000.5]).toLocaleString(),
                    cmp: 'a'.localeCompare('b'),
                    badNumRecvThrew,
                    toStrOk: Function.prototype.toString.call(Number.prototype.toLocaleString)
                        === 'function toLocaleString() { [native code] }',
                });
            })()"#,
        )
        .expect("eval");

    let w: serde_json::Value = serde_json::from_str(&win_json).expect("json");
    assert_eq!(w["dnOf"], "American English", "leaked host ICU: {w}");
    assert_eq!(w["dnLoc"], "en-US");
    assert_eq!(w["dnLen"], 2);
    assert_eq!(w["lfFmt"], "0 or 1", "leaked host ICU: {w}");
    assert_eq!(w["lfLoc"], "en-US");
    assert_eq!(w["segLoc"], "en-US");
    assert_eq!(w["durLoc"], "en-US");
    assert!(
        w["durFmt"].as_str().unwrap_or("").contains("hour"),
        "expected English duration format, got: {w}"
    );
    assert_eq!(w["currency"], "1 US dollar", "leaked host ICU: {w}");
    assert_eq!(w["bigIntLoc"], "1,000,000");
    assert_eq!(w["arrLoc"], "1,000,2,000");
    assert_eq!(w["taLoc"], "1,000.5");
    assert!(w["cmp"].as_i64().unwrap_or(0) < 0);
    assert_eq!(w["badNumRecvThrew"], true);
    assert_eq!(w["toStrOk"], true);

    // Non-en-US profile (de-DE) confirms formatting tracks profile, not hardcoded en-US.
    let mut de_profile = chrome_160_macos();
    de_profile.language = "de-DE".to_string();
    de_profile.languages = vec!["de-DE".to_string(), "de".to_string()];
    let mut de_page = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(de_profile),
    )
    .await
    .expect("de page");
    assert_eq!(
        de_page
            .evaluate("(1000000n).toLocaleString()")
            .expect("de bigint"),
        "1.000.000"
    );
    assert_eq!(
        de_page
            .evaluate("new Intl.ListFormat(undefined, { type: 'disjunction' }).format(['0', '1'])")
            .expect("de list"),
        "0 oder 1"
    );

    // Dedicated Worker also isolates Intl & Number.prototype.toLocaleString.
    page.evaluate_async(
        r#"
        const code = `
            const out = {
                dn: new Intl.DisplayNames(undefined, { type: 'language' }).of('en-US'),
                lf: new Intl.ListFormat(undefined, { type: 'disjunction' }).format(['0', '1']),
                seg: new Intl.Segmenter(undefined).resolvedOptions().locale,
                dur: new Intl.DurationFormat(undefined).resolvedOptions().locale,
                cur: (1).toLocaleString(undefined, {
                    style: 'currency', currency: 'USD', currencyDisplay: 'name', maximumFractionDigits: 0
                }),
            };
            postMessage(JSON.stringify(out));
        `;
        const w = new Worker(URL.createObjectURL(new Blob([code], { type: 'text/javascript' })));
        w.onmessage = (e) => { globalThis.__workerLocale = e.data; };
        "#,
        Duration::from_secs(3),
    )
    .await
    .expect("worker eval");
    let worker_raw = page
        .evaluate("globalThis.__workerLocale || ''")
        .expect("worker res");
    assert!(!worker_raw.is_empty(), "worker message missing");
    let wk: serde_json::Value = serde_json::from_str(&worker_raw).expect("worker json");
    assert_eq!(wk["dn"], "American English", "worker leaked ICU: {wk}");
    assert_eq!(wk["lf"], "0 or 1", "worker leaked ICU: {wk}");
    assert_eq!(wk["seg"], "en-US");
    assert_eq!(wk["dur"], "en-US");
    assert_eq!(wk["cur"], "1 US dollar", "worker leaked ICU: {wk}");
}

#[tokio::test]
async fn font_face_load_validates_os_fonts_and_blank_fonts_size_is_zero() {
    let mut mac_page = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(chrome_160_macos()),
    )
    .await
    .expect("mac page");

    mac_page
        .evaluate_async(
            r#"
            (async () => {
                const probe = async (name, src) => {
                    const ff = new FontFace(name, src);
                    try {
                        await ff.load();
                        return { ok: true, status: ff.status };
                    } catch (e) {
                        return {
                            ok: false,
                            status: ff.status,
                            isDomEx: e instanceof DOMException,
                            errName: e && e.name,
                        };
                    }
                };
                const blankSize = document.fonts.size;
                const checkMac = document.fonts.check("14px 'Helvetica Neue'");
                const checkWin = document.fonts.check("14px 'Aldhabi'");
                const aldhabi = await probe('Aldhabi', 'local("Aldhabi")');
                const bahn = await probe('Bahnschrift', 'local("Bahnschrift")');
                const bogus = await probe('Fake', 'local("NotARealFontXYZ")');
                const helv = await probe('HN', 'local("Helvetica Neue")');
                const cjkComment = await probe('CJK', '/* 中文 */ local("Helvetica Neue")');
                const cjkInvalid = await probe('CJK2', 'a中文');
                const commentUrlFake = await probe('CJK3', '/* url(fake.woff2) */ local("Aldhabi")');
                const webUrl = await probe('Web', 'url(https://example.test/font.woff2)');
                const binFace = new FontFace('Bin', new Uint8Array([0, 1, 2, 3]));
                const okFace = new FontFace('Custom', 'local("Helvetica Neue")');
                await okFace.load();
                document.fonts.add(okFace);
                globalThis.__fontRes = JSON.stringify({
                    blankSize,
                    afterAddSize: document.fonts.size,
                    checkMac,
                    checkWin,
                    aldhabi,
                    bahn,
                    bogus,
                    helv,
                    cjkComment,
                    cjkInvalid,
                    commentUrlFake,
                    webUrl,
                    binStatus: binFace.status,
                });
            })();
            "#,
            Duration::from_secs(3),
        )
        .await
        .expect("mac font eval");

    let mf: serde_json::Value =
        serde_json::from_str(&mac_page.evaluate("globalThis.__fontRes").unwrap()).unwrap();
    assert_eq!(
        mf["blankSize"], 0,
        "blank page must have document.fonts.size === 0"
    );
    assert_eq!(mf["afterAddSize"], 1);
    assert_eq!(mf["checkMac"], true);
    assert_eq!(mf["checkWin"], false);
    for absent in ["aldhabi", "bahn", "bogus"] {
        assert_eq!(
            mf[absent]["ok"], false,
            "{absent} must reject on macOS: {mf}"
        );
        assert_eq!(mf[absent]["status"], "error", "{absent}: {mf}");
        assert_eq!(mf[absent]["isDomEx"], true, "{absent}: {mf}");
        assert_eq!(mf[absent]["errName"], "NetworkError", "{absent}: {mf}");
    }
    assert_eq!(mf["helv"]["ok"], true);
    assert_eq!(mf["helv"]["status"], "loaded");
    assert_eq!(mf["cjkComment"]["ok"], true);
    assert_eq!(mf["cjkComment"]["status"], "loaded");
    assert_eq!(mf["cjkInvalid"]["ok"], false);
    assert_eq!(mf["cjkInvalid"]["errName"], "NetworkError");
    assert_eq!(mf["commentUrlFake"]["ok"], false);
    assert_eq!(mf["commentUrlFake"]["errName"], "NetworkError");
    assert_eq!(mf["webUrl"]["ok"], true);
    assert_eq!(mf["webUrl"]["status"], "loaded");
    assert_eq!(mf["binStatus"], "loaded");

    // Windows profile accepts Aldhabi & rejects macOS-only SF Pro.
    let mut win_page = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(chrome_160_windows()),
    )
    .await
    .expect("win page");
    win_page
        .evaluate_async(
            r#"
            (async () => {
                const ok = await new FontFace('Aldhabi', 'local("Aldhabi")').load().then(() => true, () => false);
                const sfErr = await new FontFace('SF', 'local("SF Pro")').load().then(() => '', e => e.name);
                globalThis.__winFontRes = JSON.stringify({ ok, sfErr, blankSize: document.fonts.size });
            })();
            "#,
            Duration::from_secs(3),
        )
        .await
        .expect("win font eval");
    let wf: serde_json::Value =
        serde_json::from_str(&win_page.evaluate("globalThis.__winFontRes").unwrap()).unwrap();
    assert_eq!(wf["blankSize"], 0);
    assert_eq!(wf["ok"], true);
    assert_eq!(wf["sfErr"], "NetworkError");
}

#[tokio::test]
async fn page_content_serializes_from_rust_arena_with_zero_v8_eval() {
    let mut page = Page::from_html(
        "<!doctype html><html><head><title>Rebrowser</title></head><body><div id=\"root\">init</div></body></html>",
        Some(chrome_160_macos()),
    )
    .await
    .expect("page");

    // Mutate DOM and install a Rebrowser-style main-world getter trap on outerHTML.
    page.evaluate(
        r#"(() => {
            const p = document.createElement('p');
            p.id = 'live';
            p.textContent = 'dynamic-node';
            document.getElementById('root').appendChild(p);
            Object.defineProperty(Element.prototype, 'outerHTML', {
                get() {
                    globalThis.__mainWorldTrap = true;
                    return '<trapped/>';
                },
                configurable: true,
            });
        })()"#,
    )
    .expect("setup trap");

    let html = page.content();
    assert!(
        html.contains("<html"),
        "expected full html document, got: {html}"
    );
    assert!(
        html.contains("dynamic-node"),
        "expected live JS-mutated DOM in Page::content(), got: {html}"
    );
    assert!(
        !html.contains("<trapped/>"),
        "Page::content() must NOT invoke JS Element.prototype.outerHTML"
    );
    assert_eq!(
        page.evaluate("typeof globalThis.__mainWorldTrap")
            .expect("check trap"),
        "undefined",
        "Page::content() must trigger zero V8 main-world execution"
    );
}

#[tokio::test]
async fn av1_can_play_type_and_unique_macos_speech_voices() {
    let mut page = Page::from_html(
        "<!doctype html><html><body></body></html>",
        Some(chrome_160_macos()),
    )
    .await
    .expect("page");

    let json = page
        .evaluate(
            r#"(() => {
                const v = document.createElement('video');
                const voices = speechSynthesis.getVoices();
                const uris = voices.map(x => x.voiceURI);
                return JSON.stringify({
                    av1: v.canPlayType('video/mp4; codecs="av01.0.04M.08"'),
                    avc: v.canPlayType('video/mp4; codecs="avc1.42E01E"'),
                    mp4Maybe: v.canPlayType('video/mp4'),
                    bogusCodec: v.canPlayType('video/mp4; codecs="bogus99"'),
                    mseAv1: MediaSource.isTypeSupported('video/mp4; codecs="av01.0.04M.08"'),
                    voiceCount: voices.length,
                    uniqueUriCount: new Set(uris).size,
                    uris,
                });
            })()"#,
        )
        .expect("eval");

    let v: serde_json::Value = serde_json::from_str(&json).expect("json");
    assert_eq!(v["av1"], "probably");
    assert_eq!(v["avc"], "probably");
    assert_eq!(v["mp4Maybe"], "maybe");
    assert_eq!(v["bogusCodec"], "");
    assert_eq!(v["mseAv1"], true);
    assert!(v["voiceCount"].as_u64().unwrap_or(0) >= 3);
    assert_eq!(
        v["voiceCount"], v["uniqueUriCount"],
        "duplicate voiceURI detected: {v}"
    );
}
