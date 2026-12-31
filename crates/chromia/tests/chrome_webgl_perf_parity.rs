//! Offline Chrome 160 & Anti-Bot Parity regression suite (Slice 2):
//! - WebGL 1.0 & WebGL 2.0 `getParameter()` enum accuracy (`MAX_VARYING_VECTORS`,
//!   `MAX_FRAGMENT_UNIFORM_VECTORS`, `MAX_VERTEX_TEXTURE_IMAGE_UNITS`,
//!   `MAX_COMBINED_TEXTURE_IMAGE_UNITS`, dynamic `DEPTH_BITS`/`STENCIL_BITS`,
//!   complete WebGL 2.0 limits, and desktop macOS PVRTC removal).
//! - Removal of deprecated `webkitAudioContext` / `webkitOfflineAudioContext`.
//! - `performance.{memory, timing, navigation}` `[SameObject]`, `Symbol.toStringTag`,
//!   integer `navigationStart`, dynamic non-hardcoded navigation timings, real
//!   `http/1.1` vs `h2` `nextHopProtocol`, and `0.1 ms` `performance.now()` coarsening.
//! - macOS (`chrome_160_macos`) & Linux (`chrome_160_linux` / `chrome_148_linux`)
//!   viewport/outerHeight coherence (`innerHeight < outerHeight <= availHeight <
//!   screen.height` and `innerWidth <= outerWidth <= availWidth`).

use chromia::Page;
use chromia::stealth::presets::{
    chrome_148_linux, chrome_148_macos, chrome_160_linux, chrome_160_macos,
    chrome_160_macos_sampled, chrome_160_windows, firefox_135_macos,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn eval_page_json(
    html: &str,
    url: Option<&str>,
    profile: Option<chromia::stealth::StealthProfile>,
    js: &str,
) -> Value {
    let mut page = match url {
        Some(u) => Page::from_html_with_url(html, u, profile).await.unwrap(),
        None => Page::from_html(html, profile).await.unwrap(),
    };
    let wrapped = format!("JSON.stringify((() => {{ {js} }})())");
    let raw = page
        .evaluate(&wrapped)
        .unwrap_or_else(|e| panic!("evaluate failed: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad json `{raw}`: {e}"))
}

async fn spawn_http11_server(body: &'static str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    format!("http://{addr}/index.html")
}

#[tokio::test]
async fn webgl1_and_webgl2_enum_accuracy_and_context_attrs() {
    let js = r#"
        const c1 = document.createElement('canvas');
        const gl1 = c1.getContext('webgl');
        const c2 = document.createElement('canvas');
        const gl2 = c2.getContext('webgl2');
        const cCustom1 = document.createElement('canvas');
        const glCustom1 = cCustom1.getContext('webgl', {
            depth: false,
            stencil: true,
            alpha: false,
            antialias: false,
        });
        const cCustom2 = document.createElement('canvas');
        const glCustom2 = cCustom2.getContext('webgl2', { depth: true, stencil: true });

        return {
            varying1: gl1.getParameter(gl1.MAX_VARYING_VECTORS),
            fragUniform1: gl1.getParameter(gl1.MAX_FRAGMENT_UNIFORM_VECTORS),
            vertTex1: gl1.getParameter(gl1.MAX_VERTEX_TEXTURE_IMAGE_UNITS),
            combTex1: gl1.getParameter(gl1.MAX_COMBINED_TEXTURE_IMAGE_UNITS),
            defaultAttrs: gl1.getContextAttributes(),
            depthDefault: gl1.getParameter(gl1.DEPTH_BITS),
            stencilDefault: gl1.getParameter(gl1.STENCIL_BITS),
            alphaDefault: gl1.getParameter(gl1.ALPHA_BITS),
            sampleBufsDefault: gl1.getParameter(gl1.SAMPLE_BUFFERS),
            samplesDefault: gl1.getParameter(gl1.SAMPLES),
            depthDefault2: gl2.getParameter(gl2.DEPTH_BITS),
            stencilDefault2: gl2.getParameter(gl2.STENCIL_BITS),
            depthOff: glCustom1.getParameter(glCustom1.DEPTH_BITS),
            stencilOn: glCustom1.getParameter(glCustom1.STENCIL_BITS),
            alphaOff: glCustom1.getParameter(glCustom1.ALPHA_BITS),
            sampleBufsOff: glCustom1.getParameter(glCustom1.SAMPLE_BUFFERS),
            samplesOff: glCustom1.getParameter(glCustom1.SAMPLES),
            depthAndStencil2: [
                glCustom2.getParameter(glCustom2.DEPTH_BITS),
                glCustom2.getParameter(glCustom2.STENCIL_BITS),
            ],
        };
    "#;

    let mac = eval_page_json(
        "<!doctype html><html><body></body></html>",
        Some("https://example.com/"),
        Some(chrome_160_macos()),
        js,
    )
    .await;
    assert_eq!(mac["varying1"], 31);
    assert_eq!(mac["fragUniform1"], 1024);
    assert_eq!(mac["vertTex1"], 16);
    assert_eq!(mac["combTex1"], 32);
    assert_eq!(mac["defaultAttrs"]["depth"], true);
    assert_eq!(mac["defaultAttrs"]["stencil"], false);
    assert_eq!(mac["depthDefault"], 24);
    assert_eq!(mac["stencilDefault"], 0);
    assert_eq!(mac["alphaDefault"], 8);
    assert_eq!(mac["sampleBufsDefault"], 1);
    assert_eq!(mac["samplesDefault"], 4);
    assert_eq!(mac["depthDefault2"], 24);
    assert_eq!(mac["stencilDefault2"], 0);
    assert_eq!(mac["depthOff"], 0);
    assert_eq!(mac["stencilOn"], 8);
    assert_eq!(mac["alphaOff"], 0);
    assert_eq!(mac["sampleBufsOff"], 0);
    assert_eq!(mac["samplesOff"], 0);
    assert_eq!(mac["depthAndStencil2"], serde_json::json!([24, 8]));

    let win = eval_page_json(
        "<!doctype html><html><body></body></html>",
        Some("https://example.com/"),
        Some(chrome_160_windows()),
        js,
    )
    .await;
    assert_eq!(win["varying1"], 30);
    assert_eq!(win["fragUniform1"], 1024);
    assert_eq!(win["vertTex1"], 16);
    assert_eq!(win["combTex1"], 32);
    assert_eq!(win["depthDefault"], 24);
    assert_eq!(win["stencilDefault"], 0);
}

#[tokio::test]
async fn webgl2_get_parameter_completeness_and_desktop_macos_no_pvrtc() {
    let js = r#"
        const gl1 = document.createElement('canvas').getContext('webgl');
        const gl2 = document.createElement('canvas').getContext('webgl2');

        const webgl2ParamNames = [
            'MAX_3D_TEXTURE_SIZE',
            'MAX_ARRAY_TEXTURE_LAYERS',
            'MAX_CLIENT_WAIT_TIMEOUT_WEBGL',
            'MAX_COLOR_ATTACHMENTS',
            'MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS',
            'MAX_COMBINED_UNIFORM_BLOCKS',
            'MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS',
            'MAX_DRAW_BUFFERS',
            'MAX_ELEMENT_INDEX',
            'MAX_ELEMENTS_INDICES',
            'MAX_ELEMENTS_VERTICES',
            'MAX_FRAGMENT_INPUT_COMPONENTS',
            'MAX_FRAGMENT_UNIFORM_BLOCKS',
            'MAX_FRAGMENT_UNIFORM_COMPONENTS',
            'MAX_PROGRAM_TEXEL_OFFSET',
            'MIN_PROGRAM_TEXEL_OFFSET',
            'MAX_SAMPLES',
            'MAX_SERVER_WAIT_TIMEOUT',
            'MAX_TEXTURE_LOD_BIAS',
            'MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS',
            'MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS',
            'MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS',
            'MAX_UNIFORM_BLOCK_SIZE',
            'MAX_UNIFORM_BUFFER_BINDINGS',
            'MAX_VARYING_COMPONENTS',
            'MAX_VERTEX_OUTPUT_COMPONENTS',
            'MAX_VERTEX_UNIFORM_BLOCKS',
            'MAX_VERTEX_UNIFORM_COMPONENTS',
            'UNIFORM_BUFFER_OFFSET_ALIGNMENT',
        ];

        const missing = [];
        const values = {};
        for (const name of webgl2ParamNames) {
            const code = gl2[name];
            const val = gl2.getParameter(code);
            if (typeof val !== 'number' || !Number.isFinite(val)) {
                missing.push({ name, code, val });
            }
            values[name] = val;
        }

        const ext1 = gl1.getSupportedExtensions();
        const ext2 = gl2.getSupportedExtensions();
        const drawBufs1 = gl1.getExtension('WEBGL_draw_buffers');
        const drawBufs2 = gl2.getExtension('WEBGL_draw_buffers');
        return {
            checked: webgl2ParamNames.length,
            missing,
            values,
            maxVaryingVecs: gl2.getParameter(gl2.MAX_VARYING_VECTORS),
            maxVertUniformVecs: gl2.getParameter(gl2.MAX_VERTEX_UNIFORM_VECTORS),
            maxFragUniformVecs: gl2.getParameter(gl2.MAX_FRAGMENT_UNIFORM_VECTORS),
            gl1Webgl2OnlyNull: gl1.getParameter(0x8073) === null && gl1.getParameter(0x8A30) === null,
            pvrtcInWebgl1: ext1.includes('WEBGL_compressed_texture_pvrtc'),
            pvrtcInWebgl2: ext2.includes('WEBGL_compressed_texture_pvrtc'),
            pvrtcGetExt1: gl1.getExtension('WEBGL_compressed_texture_pvrtc') === null,
            pvrtcGetExt2: gl2.getExtension('WEBGL_compressed_texture_pvrtc') === null,
            drawBufs1Present: drawBufs1 !== null,
            drawBufs2Null: drawBufs2 === null && !ext2.includes('WEBGL_draw_buffers'),
            drawBufs1MaxDraw: drawBufs1 ? gl1.getParameter(drawBufs1.MAX_DRAW_BUFFERS_WEBGL) : null,
            drawBufs1MaxColor: drawBufs1 ? gl1.getParameter(drawBufs1.MAX_COLOR_ATTACHMENTS_WEBGL) : null,
            drawBufs1Draw0: drawBufs1 ? gl1.getParameter(drawBufs1.DRAW_BUFFER0_WEBGL) : null,
            drawBufs1Draw1: drawBufs1 ? gl1.getParameter(drawBufs1.DRAW_BUFFER1_WEBGL) : null,
            drawBufs1Has15: drawBufs1
                ? drawBufs1.COLOR_ATTACHMENT15_WEBGL === 0x8CEF
                    && drawBufs1.DRAW_BUFFER15_WEBGL === 0x8834
                : false,
            drawBufs1FnOk: drawBufs1
                ? typeof drawBufs1.drawBuffersWEBGL === 'function'
                    && drawBufs1.drawBuffersWEBGL.length === 1
                : false,
        };
    "#;

    for (label, profile) in [
        ("chrome_160_macos", Some(chrome_160_macos())),
        ("chrome_160_linux", Some(chrome_160_linux())),
        ("chrome_160_windows", Some(chrome_160_windows())),
        ("default_fallback", None),
    ] {
        let r = eval_page_json(
            "<!doctype html><html><body></body></html>",
            Some("https://example.com/"),
            profile,
            js,
        )
        .await;
        assert_eq!(r["checked"], 29, "{label}");
        assert_eq!(r["missing"], serde_json::json!([]), "{label}: {r:#}");
        let v = &r["values"];
        let mv = r["maxVaryingVecs"].as_i64().unwrap();
        assert_eq!(v["MAX_VARYING_COMPONENTS"], mv * 4, "{label}");
        assert_eq!(v["MAX_VERTEX_OUTPUT_COMPONENTS"], mv * 4, "{label}");
        assert_eq!(v["MAX_FRAGMENT_INPUT_COMPONENTS"], mv * 4, "{label}");
        assert_eq!(
            v["MAX_VERTEX_UNIFORM_COMPONENTS"],
            r["maxVertUniformVecs"].as_i64().unwrap() * 4,
            "{label}"
        );
        assert_eq!(
            v["MAX_FRAGMENT_UNIFORM_COMPONENTS"],
            r["maxFragUniformVecs"].as_i64().unwrap() * 4,
            "{label}"
        );
        assert_eq!(v["MIN_PROGRAM_TEXEL_OFFSET"], -8, "{label}");
        assert_eq!(v["MAX_PROGRAM_TEXEL_OFFSET"], 7, "{label}");
        assert_eq!(v["UNIFORM_BUFFER_OFFSET_ALIGNMENT"], 256, "{label}");
        assert_eq!(v["MAX_ELEMENT_INDEX"], 4_294_967_294_u64, "{label}");
        assert_eq!(r["gl1Webgl2OnlyNull"], true, "{label}");
        assert_eq!(r["pvrtcInWebgl1"], false, "{label}");
        assert_eq!(r["pvrtcInWebgl2"], false, "{label}");
        assert_eq!(r["pvrtcGetExt1"], true, "{label}");
        assert_eq!(r["pvrtcGetExt2"], true, "{label}");
        assert_eq!(r["drawBufs1Present"], true, "{label}");
        assert_eq!(r["drawBufs2Null"], true, "{label}");
        assert_eq!(r["drawBufs1MaxDraw"], 8, "{label}");
        assert_eq!(r["drawBufs1MaxColor"], 8, "{label}");
        assert_eq!(r["drawBufs1Draw0"], 0x0405, "{label}");
        assert_eq!(r["drawBufs1Draw1"], 0, "{label}");
        assert_eq!(r["drawBufs1Has15"], true, "{label}");
        assert_eq!(r["drawBufs1FnOk"], true, "{label}");
    }
}

#[tokio::test]
async fn deprecated_webkit_audio_aliases_removed() {
    let r = eval_page_json(
        "<!doctype html><html><body><iframe id='f'></iframe></body></html>",
        Some("https://example.com/"),
        Some(chrome_160_macos()),
        r#"
        const cw = document.getElementById('f').contentWindow;
        const ac = new AudioContext();
        const oac = new OfflineAudioContext(1, 128, 44100);
        return {
            hasWkAc: 'webkitAudioContext' in window,
            typeofWkAc: typeof window.webkitAudioContext,
            hasWkOac: 'webkitOfflineAudioContext' in window,
            typeofWkOac: typeof window.webkitOfflineAudioContext,
            iframeHasWkAc: 'webkitAudioContext' in cw,
            iframeHasWkOac: 'webkitOfflineAudioContext' in cw,
            acOk: ac instanceof AudioContext && ac instanceof BaseAudioContext,
            oacOk: oac instanceof OfflineAudioContext && oac instanceof BaseAudioContext,
        };
        "#,
    )
    .await;

    assert_eq!(r["hasWkAc"], false);
    assert_eq!(r["typeofWkAc"], "undefined");
    assert_eq!(r["hasWkOac"], false);
    assert_eq!(r["typeofWkOac"], "undefined");
    assert_eq!(r["iframeHasWkAc"], false);
    assert_eq!(r["iframeHasWkOac"], false);
    assert_eq!(r["acOk"], true);
    assert_eq!(r["oacOk"], true);
}

#[tokio::test]
async fn performance_same_object_tags_dynamic_timings_and_now_coarsening() {
    let http_url = spawn_http11_server(
        "<!doctype html><html><head><title>Perf</title></head><body><h1>Hello</h1><p>One</p><p>Two</p></body></html>",
    )
    .await;
    let mut http_page = Page::navigate(&http_url, chrome_160_macos(), 2)
        .await
        .unwrap();

    let probe = r#"JSON.stringify((() => {
        const preAccessTimingGetter = typeof Object.getOwnPropertyDescriptor(
            PerformanceTiming.prototype,
            'navigationStart'
        )?.get === 'function';
        const preAccessTimingToJson = typeof PerformanceTiming.prototype.toJSON === 'function';
        const preAccessNavConsts = PerformanceNavigation.TYPE_NAVIGATE === 0
            && PerformanceNavigation.TYPE_RELOAD === 1
            && PerformanceNavigation.TYPE_BACK_FORWARD === 2
            && PerformanceNavigation.TYPE_RESERVED === 255
            && PerformanceNavigation.prototype.TYPE_NAVIGATE === 0;
        const preAccessNavGetter = typeof Object.getOwnPropertyDescriptor(
            PerformanceNavigation.prototype,
            'type'
        )?.get === 'function';
        let ctorIllegal = true;
        try { new PerformanceTiming(); ctorIllegal = false; } catch (e) { ctorIllegal &&= e instanceof TypeError; }
        try { new PerformanceNavigation(); ctorIllegal = false; } catch (e) { ctorIllegal &&= e instanceof TypeError; }

        const mem1 = performance.memory;
        const mem2 = performance.memory;
        const tim1 = performance.timing;
        const tim2 = performance.timing;
        const nav1 = performance.navigation;
        const nav2 = performance.navigation;
        const navEntry = performance.getEntriesByType('navigation')[0];
        const monotonicNavEntry = navEntry.fetchStart <= navEntry.domainLookupStart
            && navEntry.domainLookupStart <= navEntry.domainLookupEnd
            && navEntry.domainLookupEnd <= navEntry.connectStart
            && navEntry.connectStart <= navEntry.connectEnd
            && navEntry.connectEnd <= navEntry.requestStart
            && navEntry.requestStart <= navEntry.responseStart
            && navEntry.responseStart <= navEntry.responseEnd
            && navEntry.responseEnd <= navEntry.domInteractive
            && navEntry.domInteractive <= navEntry.domContentLoadedEventStart
            && navEntry.domContentLoadedEventStart <= navEntry.domContentLoadedEventEnd
            && navEntry.domContentLoadedEventEnd <= navEntry.domComplete
            && navEntry.domComplete <= navEntry.loadEventStart
            && navEntry.loadEventStart <= navEntry.loadEventEnd;

        const timingFields = [
            'navigationStart', 'unloadEventStart', 'unloadEventEnd',
            'redirectStart', 'redirectEnd', 'fetchStart',
            'domainLookupStart', 'domainLookupEnd', 'connectStart',
            'connectEnd', 'secureConnectionStart', 'requestStart',
            'responseStart', 'responseEnd', 'domLoading',
            'domInteractive', 'domContentLoadedEventStart',
            'domContentLoadedEventEnd', 'domComplete',
            'loadEventStart', 'loadEventEnd',
        ];
        const nonIntFields = timingFields.filter(k => !Number.isInteger(tim1[k]));
        const monotonicTiming = tim1.navigationStart <= tim1.fetchStart
            && tim1.fetchStart <= tim1.domainLookupStart
            && tim1.domainLookupStart <= tim1.domainLookupEnd
            && tim1.domainLookupEnd <= tim1.connectStart
            && tim1.connectStart <= tim1.connectEnd
            && tim1.connectEnd <= tim1.requestStart
            && tim1.requestStart <= tim1.responseStart
            && tim1.responseStart <= tim1.responseEnd
            && tim1.responseStart <= tim1.domLoading
            && tim1.domLoading <= tim1.domInteractive
            && tim1.domInteractive <= tim1.domContentLoadedEventStart
            && tim1.domContentLoadedEventStart <= tim1.domContentLoadedEventEnd
            && tim1.domContentLoadedEventEnd <= tim1.domComplete
            && tim1.domComplete <= tim1.loadEventStart
            && tim1.loadEventStart <= tim1.loadEventEnd;

        const m = performance.measure('to_interactive', 'navigationStart', 'domInteractive');

        let memBrandThrew = false;
        try { Object.getOwnPropertyDescriptor(Object.getPrototypeOf(mem1), 'jsHeapSizeLimit').get.call({}); }
        catch (e) { memBrandThrew = e instanceof TypeError; }
        let timBrandThrew = false;
        try { Object.getOwnPropertyDescriptor(PerformanceTiming.prototype, 'navigationStart').get.call({}); }
        catch (e) { timBrandThrew = e instanceof TypeError; }

        const nows = [];
        for (let i = 0; i < 400; i++) nows.push(performance.now());
        const nowCoarsened = nows.every(t => Math.abs(t * 10 - Math.round(t * 10)) < 1e-9);
        const nowMonotonic = nows.every((t, i) => i === 0 || t >= nows[i - 1]);

        return {
            preAccessTimingGetter,
            preAccessTimingToJson,
            preAccessNavConsts,
            preAccessNavGetter,
            ctorIllegal,
            monotonicNavEntry,
            sameMemory: mem1 === mem2,
            sameTiming: tim1 === tim2,
            sameNav: nav1 === nav2,
            memTag: Object.prototype.toString.call(mem1),
            noWindowMemoryInfo: typeof window.MemoryInfo === 'undefined',
            timTag: Object.prototype.toString.call(tim1),
            timInstanceof: tim1 instanceof PerformanceTiming,
            navTag: Object.prototype.toString.call(nav1),
            navInstanceof: nav1 instanceof PerformanceNavigation,
            memBrandThrew,
            timBrandThrew,
            nonIntFields,
            monotonicTiming,
            navStartMatchesOrigin: Math.abs(tim1.navigationStart - Math.floor(performance.timeOrigin)) <= 1,
            domInteractiveDelta: tim1.domInteractive - tim1.navigationStart,
            navDomInteractive: navEntry.domInteractive,
            measureDurMatchesNav: Math.abs(m.duration - navEntry.domInteractive) < 1e-6,
            navTransferSize: navEntry.transferSize,
            navNextHop: navEntry.nextHopProtocol,
            navSecureStart: navEntry.secureConnectionStart,
            timSecureStart: tim1.secureConnectionStart,
            timJsonKeys: Object.keys(tim1.toJSON()).length,
            navJsonType: nav1.toJSON().type,
            nowCoarsened,
            nowMonotonic,
            driftAbs: Math.abs(performance.timeOrigin + performance.now() - Date.now()),
        };
    })())"#;

    let http_res: Value = serde_json::from_str(&http_page.evaluate(probe).unwrap()).unwrap();
    assert_eq!(http_res["preAccessTimingGetter"], true);
    assert_eq!(http_res["preAccessTimingToJson"], true);
    assert_eq!(http_res["preAccessNavConsts"], true);
    assert_eq!(http_res["preAccessNavGetter"], true);
    assert_eq!(http_res["ctorIllegal"], true);
    assert_eq!(http_res["monotonicNavEntry"], true);
    assert_eq!(http_res["sameMemory"], true);
    assert_eq!(http_res["sameTiming"], true);
    assert_eq!(http_res["sameNav"], true);
    assert_eq!(http_res["memTag"], "[object MemoryInfo]");
    assert_eq!(http_res["noWindowMemoryInfo"], true);
    assert_eq!(http_res["timTag"], "[object PerformanceTiming]");
    assert_eq!(http_res["timInstanceof"], true);
    assert_eq!(http_res["navTag"], "[object PerformanceNavigation]");
    assert_eq!(http_res["navInstanceof"], true);
    assert_eq!(http_res["memBrandThrew"], true);
    assert_eq!(http_res["timBrandThrew"], true);
    assert_eq!(http_res["nonIntFields"], serde_json::json!([]));
    assert_eq!(http_res["monotonicTiming"], true);
    assert_eq!(http_res["navStartMatchesOrigin"], true);
    assert_eq!(http_res["measureDurMatchesNav"], true);
    assert_ne!(http_res["domInteractiveDelta"], 321);
    assert_ne!(http_res["navDomInteractive"], 320.5);
    assert!(http_res["navTransferSize"].as_u64().unwrap() > 0);
    assert_ne!(http_res["navTransferSize"], 45_678);
    assert_eq!(http_res["navNextHop"], "http/1.1");
    assert_eq!(http_res["navSecureStart"], 0.0);
    assert_eq!(http_res["timSecureStart"], 0);
    assert_eq!(http_res["timJsonKeys"], 21);
    assert_eq!(http_res["navJsonType"], 0);
    assert_eq!(http_res["nowCoarsened"], true);
    assert_eq!(http_res["nowMonotonic"], true);
    assert!(
        http_res["driftAbs"].as_f64().unwrap() < 15.0,
        "drift too large: {http_res:#}"
    );

    // HTTPS page must report `h2` and non-zero TLS handshake timing
    let https_res = eval_page_json(
        "<!doctype html><html><body><div>HTTPS content</div></body></html>",
        Some("https://example.com/app"),
        Some(chrome_160_macos()),
        r#"
        const nav = performance.getEntriesByType('navigation')[0];
        const t = performance.timing;
        return {
            proto: nav.nextHopProtocol,
            tlsNav: nav.secureConnectionStart,
            connStart: nav.connectStart,
            connEnd: nav.connectEnd,
            tlsTim: t.secureConnectionStart,
            transfer: nav.transferSize,
            domInteractive: nav.domInteractive,
        };
        "#,
    )
    .await;
    assert_eq!(https_res["proto"], "h2");
    assert!(https_res["tlsNav"].as_f64().unwrap() >= https_res["connStart"].as_f64().unwrap());
    assert!(https_res["tlsNav"].as_f64().unwrap() <= https_res["connEnd"].as_f64().unwrap());
    assert!(https_res["tlsTim"].as_u64().unwrap() > 0);
    assert!(https_res["transfer"].as_u64().unwrap() > 0);
    assert_ne!(https_res["transfer"], 45_678);
    assert_ne!(https_res["domInteractive"], 320.5);

    // Non-ASCII URLs straddling byte offsets 7/8 must never panic protocol_for_url
    for url in ["file://中文.html", "about:中"] {
        let non_ascii = eval_page_json(
            "<!doctype html><html><body><img src='data:a中文'></body></html>",
            Some(url),
            Some(chrome_160_macos()),
            r#"
            const nav = performance.getEntriesByType('navigation')[0];
            const res = performance.getEntriesByType('resource');
            return {
                navProto: nav.nextHopProtocol,
                imgProto: res.find(r => r.initiatorType === 'img')?.nextHopProtocol ?? '',
                fetchLeDns: nav.fetchStart <= nav.domainLookupStart,
            };
            "#,
        )
        .await;
        assert_eq!(non_ascii["navProto"], "", "url={url}");
        assert_eq!(non_ascii["imgProto"], "", "url={url}");
        assert_eq!(non_ascii["fetchLeDns"], true, "url={url}");
    }
}

#[tokio::test]
async fn macos_chrome_160_viewport_and_outer_height_coherence() {
    for p in [
        chrome_160_macos(),
        chrome_148_macos(),
        firefox_135_macos(),
        chrome_160_linux(),
        chrome_148_linux(),
    ] {
        p.validate().unwrap();
        assert!(p.screen_avail_height < p.screen_height);
        assert!(p.outer_height <= p.screen_avail_height);
        assert!(p.outer_height < p.screen_height);
        assert!(p.inner_height < p.outer_height);
        assert!(p.inner_width <= p.outer_width);
        assert!(p.outer_width <= p.screen_avail_width);
    }
    for _ in 0..30 {
        let p = chrome_160_macos_sampled();
        p.validate().unwrap();
        assert!(p.screen_avail_height < p.screen_height);
        assert!(p.outer_height <= p.screen_avail_height);
        assert!(p.inner_height < p.outer_height);
        assert!(p.inner_width <= p.outer_width);
    }

    let r = eval_page_json(
        "<!doctype html><html><body></body></html>",
        Some("https://example.com/"),
        Some(chrome_160_macos()),
        r#"
        return {
            ua: navigator.userAgent,
            screenH: screen.height,
            availH: screen.availHeight,
            outerH: window.outerHeight,
            innerH: window.innerHeight,
            outerW: window.outerWidth,
            innerW: window.innerWidth,
        };
        "#,
    )
    .await;

    assert!(r["ua"].as_str().unwrap().contains("Chrome/160.0.0.0"));
    let screen_h = r["screenH"].as_u64().unwrap();
    let avail_h = r["availH"].as_u64().unwrap();
    let outer_h = r["outerH"].as_u64().unwrap();
    let inner_h = r["innerH"].as_u64().unwrap();
    let outer_w = r["outerW"].as_u64().unwrap();
    let inner_w = r["innerW"].as_u64().unwrap();

    assert_eq!(screen_h, 982);
    assert!(avail_h < screen_h, "availH={avail_h} screenH={screen_h}");
    assert!(outer_h <= avail_h, "outerH={outer_h} availH={avail_h}");
    assert!(outer_h < screen_h, "outerH={outer_h} screenH={screen_h}");
    assert!(inner_h < outer_h, "innerH={inner_h} outerH={outer_h}");
    assert!(inner_w <= outer_w, "innerW={inner_w} outerW={outer_w}");

    // Verify Linux Chrome 160 & 148 presets in-page (`innerHeight < outerHeight <= availHeight < screen.height`).
    for (label, profile) in [
        ("chrome_160_linux", chrome_160_linux()),
        ("chrome_148_linux", chrome_148_linux()),
    ] {
        let lr = eval_page_json(
            "<!doctype html><html><body></body></html>",
            Some("https://example.com/"),
            Some(profile),
            r#"
            return {
                screenH: screen.height,
                availH: screen.availHeight,
                availW: screen.availWidth,
                outerH: window.outerHeight,
                innerH: window.innerHeight,
                outerW: window.outerWidth,
                innerW: window.innerWidth,
            };
            "#,
        )
        .await;
        let l_screen_h = lr["screenH"].as_u64().unwrap();
        let l_avail_h = lr["availH"].as_u64().unwrap();
        let l_avail_w = lr["availW"].as_u64().unwrap();
        let l_outer_h = lr["outerH"].as_u64().unwrap();
        let l_inner_h = lr["innerH"].as_u64().unwrap();
        let l_outer_w = lr["outerW"].as_u64().unwrap();
        let l_inner_w = lr["innerW"].as_u64().unwrap();
        assert_eq!(l_screen_h, 1080, "{label}");
        assert!(l_avail_h < l_screen_h, "{label}: {lr}");
        assert!(l_outer_h <= l_avail_h, "{label}: {lr}");
        assert!(l_inner_h < l_outer_h, "{label}: {lr}");
        assert!(l_inner_w <= l_outer_w, "{label}: {lr}");
        assert!(l_outer_w <= l_avail_w, "{label}: {lr}");
    }
}
