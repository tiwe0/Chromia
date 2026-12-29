//! Native WebIDL Wave 8 parity: all 153 Window-only DOM/HTML/Forms/SVG/MathML/
//! XML/CustomElements interfaces (`InterfaceId 272..=424`), named constructors
//! (`Image`, `Audio`, `Option`), `window.customElements`, Worker isolation (0
//! leaks), native child iframe `v8::Context` realms, native SPA loader,
//! V8 snapshot restore, 100-iframe cyclic GC reclamation, and Chrome 148
//! differential parity.

mod chrome_diff;
mod iframe_spa_tests;

use chromia::Page;
use chromia::html_parser::parse_html;
use chromia::js_runtime::BrowserJsRuntime;
use chromia::js_runtime::runtime::BrowserRuntimeOptions;
use chromia::js_runtime::snapshot::get_snapshot;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::v8;
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE8_ALL_153_INTERFACES_JS: &str = r#"[
    'HTMLHtmlElement', 'HTMLHeadElement', 'HTMLTitleElement', 'HTMLBaseElement',
    'HTMLBodyElement', 'HTMLDivElement', 'HTMLSpanElement', 'HTMLParagraphElement',
    'HTMLHeadingElement', 'HTMLBRElement', 'HTMLHRElement', 'HTMLPreElement',
    'HTMLQuoteElement', 'HTMLOListElement', 'HTMLUListElement', 'HTMLDListElement',
    'HTMLLIElement', 'HTMLMenuElement', 'HTMLDirectoryElement', 'HTMLDataElement',
    'HTMLTimeElement', 'HTMLModElement', 'HTMLPictureElement', 'HTMLSourceElement',
    'HTMLTrackElement', 'HTMLMapElement', 'HTMLAreaElement', 'HTMLEmbedElement',
    'HTMLObjectElement', 'HTMLParamElement', 'HTMLFontElement', 'HTMLMarqueeElement',
    'HTMLFrameElement', 'HTMLFrameSetElement', 'HTMLFencedFrameElement',
    'HTMLGeolocationElement', 'HTMLSelectedContentElement', 'HTMLUnknownElement',
    'HTMLMetaElement', 'HTMLLinkElement', 'HTMLStyleElement', 'HTMLScriptElement',
    'HTMLDetailsElement', 'HTMLDialogElement', 'HTMLAnchorElement', 'HTMLImageElement',
    'HTMLCanvasElement', 'HTMLMediaElement', 'HTMLVideoElement', 'HTMLAudioElement',
    'HTMLSlotElement', 'HTMLFormElement', 'HTMLInputElement', 'HTMLButtonElement',
    'HTMLSelectElement', 'HTMLOptionElement', 'HTMLOptGroupElement',
    'HTMLTextAreaElement', 'HTMLLabelElement', 'HTMLFieldSetElement',
    'HTMLLegendElement', 'HTMLDataListElement', 'HTMLMeterElement',
    'HTMLProgressElement', 'HTMLOutputElement', 'HTMLTableElement',
    'HTMLTableCaptionElement', 'HTMLTableColElement', 'HTMLTableSectionElement',
    'HTMLTableRowElement', 'HTMLTableCellElement',
    'MathMLElement', 'ValidityState',
    'HTMLFormControlsCollection', 'HTMLOptionsCollection', 'RadioNodeList',
    'CustomElementRegistry',
    'DOMParser', 'XMLSerializer', 'XMLDocument', 'CDATASection', 'ProcessingInstruction',
    'SVGAnimatedString', 'SVGGraphicsElement', 'SVGGeometryElement',
    'SVGCircleElement', 'SVGEllipseElement', 'SVGLineElement', 'SVGPathElement',
    'SVGPolygonElement', 'SVGPolylineElement', 'SVGRectElement', 'SVGAElement',
    'SVGDefsElement', 'SVGForeignObjectElement', 'SVGGElement', 'SVGImageElement',
    'SVGSVGElement', 'SVGSwitchElement', 'SVGSymbolElement', 'SVGUseElement',
    'SVGTextContentElement', 'SVGTextPathElement', 'SVGTextPositioningElement',
    'SVGTextElement', 'SVGTSpanElement', 'SVGGradientElement',
    'SVGLinearGradientElement', 'SVGRadialGradientElement', 'SVGAnimationElement',
    'SVGAnimateElement', 'SVGAnimateMotionElement', 'SVGAnimateTransformElement',
    'SVGSetElement', 'SVGComponentTransferFunctionElement',
    'SVGFEFuncAElement', 'SVGFEFuncBElement', 'SVGFEFuncGElement', 'SVGFEFuncRElement',
    'SVGClipPathElement', 'SVGDescElement', 'SVGFilterElement', 'SVGMPathElement',
    'SVGMarkerElement', 'SVGMaskElement', 'SVGMetadataElement', 'SVGPatternElement',
    'SVGScriptElement', 'SVGStopElement', 'SVGStyleElement', 'SVGTitleElement',
    'SVGViewElement', 'SVGFEBlendElement', 'SVGFEColorMatrixElement',
    'SVGFEComponentTransferElement', 'SVGFECompositeElement',
    'SVGFEConvolveMatrixElement', 'SVGFEDiffuseLightingElement',
    'SVGFEDisplacementMapElement', 'SVGFEDistantLightElement',
    'SVGFEDropShadowElement', 'SVGFEFloodElement', 'SVGFEGaussianBlurElement',
    'SVGFEImageElement', 'SVGFEMergeElement', 'SVGFEMergeNodeElement',
    'SVGFEMorphologyElement', 'SVGFEOffsetElement', 'SVGFEPointLightElement',
    'SVGFESpecularLightingElement', 'SVGFESpotLightElement', 'SVGFETileElement',
    'SVGFETurbulenceElement'
]"#;

pub(crate) async fn eval_json_at_url(url: &str, script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><head></head><body></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_json(script_body: &str) -> Value {
    eval_json_at_url("https://example.com/app", script_body).await
}

pub(crate) async fn eval_async_json_at_url(url: &str, async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><head></head><body></body></html>",
        url,
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let script = format!(
        r#"(async () => {{
            try {{
                const res = await (async () => {{ {async_body} }})();
                globalThis.__probeOut = JSON.stringify({{ ok: true, value: res }});
            }} catch (e) {{
                globalThis.__probeOut = JSON.stringify({{
                    ok: false,
                    err: String(e && e.stack ? e.stack : e),
                }});
            }}
        }})()"#
    );
    page.evaluate(&script).expect("kick async probe");
    for _ in 0..50 {
        page.evaluate_async("void 0", Duration::from_millis(40))
            .await
            .ok();
        if page
            .evaluate("typeof globalThis.__probeOut === 'string'")
            .unwrap_or_default()
            == "true"
        {
            break;
        }
    }
    let raw = page
        .evaluate("globalThis.__probeOut || 'null'")
        .expect("read probe result");
    let envelope: Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"));
    assert_eq!(
        envelope["ok"],
        Value::Bool(true),
        "async probe threw: {envelope}"
    );
    envelope["value"].clone()
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    eval_async_json_at_url("https://example.com/app", async_body).await
}

#[tokio::test]
async fn wave8_all_153_interfaces_and_named_ctors_are_native_code() {
    let script = format!(
        r#"
        const all153 = {WAVE8_ALL_153_INTERFACES_JS};
        const problems = [];
        for (const n of all153) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ problems.push(n + ':not-function'); continue; }}
            const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable) {{
                problems.push(n + ':bad-global-desc');
            }}
            const ctorStr = Function.prototype.toString.call(C);
            if (ctorStr !== `function ${{n}}() {{ [native code] }}`) {{
                problems.push(n + ':ctor-toString:' + ctorStr);
            }}
            const p = C.prototype;
            if (!p) {{ problems.push(n + ':missing-prototype'); continue; }}
            const tagDesc = Object.getOwnPropertyDescriptor(p, Symbol.toStringTag);
            if (!tagDesc || tagDesc.value !== n || tagDesc.writable !== false
                || tagDesc.enumerable !== false || tagDesc.configurable !== true) {{
                problems.push(n + ':bad-toStringTag');
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    const ms = Function.prototype.toString.call(d.value);
                    if (ms !== `function ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:method-toString:${{ms}}`);
                    }}
                }}
                if (typeof d.get === 'function') {{
                    const gs = Function.prototype.toString.call(d.get);
                    if (gs !== `function get ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:get-toString:${{gs}}`);
                    }}
                }}
                if (typeof d.set === 'function') {{
                    const ss = Function.prototype.toString.call(d.set);
                    if (ss !== `function set ${{k}}() {{ [native code] }}`) {{
                        problems.push(`${{n}}.prototype.${{k}}:set-toString:${{ss}}`);
                    }}
                }}
            }}
        }}

        // Named constructors: Image, Audio, Option
        for (const nm of ['Image', 'Audio', 'Option']) {{
            const C = globalThis[nm];
            if (typeof C !== 'function') {{ problems.push(nm + ':not-function'); continue; }}
            const ts = Function.prototype.toString.call(C);
            if (!ts.includes('[native code]')) problems.push(nm + ':not-native:' + ts);
        }}
        const img = new Image(120, 80);
        if (!(img instanceof HTMLImageElement) || img.width !== 120 || img.height !== 80) {{
            problems.push('new Image:bad-instance');
        }}
        const aud = new Audio('https://example.com/beep.mp3');
        if (!(aud instanceof HTMLAudioElement) || aud.src !== 'https://example.com/beep.mp3') {{
            problems.push('new Audio:bad-instance');
        }}
        const opt = new Option('Label', 'val', true, true);
        if (!(opt instanceof HTMLOptionElement) || opt.text !== 'Label' || opt.value !== 'val') {{
            problems.push('new Option:bad-instance');
        }}

        // window.customElements
        if (!(window.customElements instanceof CustomElementRegistry)) {{
            problems.push('customElements:not-CustomElementRegistry');
        }}

        // Zero retired JS hooks remain on globalThis
        for (const dead of [
            '__bo_bind_dom_hooks', '__bo_bind_dom_hooks_deferred',
            '__bo_cssom_factories', '__bo_bind_cssom_factories',
            '__onNodeInserted', '_customElementsRegistry',
        ]) {{
            if (dead in globalThis) problems.push('leaked-global:' + dead);
        }}

        return {{ count: all153.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 153);
    assert_eq!(
        res["problems"],
        serde_json::json!([]),
        "Wave 8 native audit failures: {res:#}"
    );
}

#[tokio::test]
async fn wave8_worker_exclusion_leaks_zero_window_only_interfaces() {
    let script = format!(
        r#"
        const workerSrc = `
            const expectedAbsent = {WAVE8_ALL_153_INTERFACES_JS}.concat([
                'Image', 'Audio', 'Option', 'customElements', 'document'
            ]);
            const leaked = expectedAbsent.filter(n => typeof self[n] !== 'undefined');
            postMessage(JSON.stringify({{ checked: expectedAbsent.length, leaked }}));
        `;
        const url = URL.createObjectURL(new Blob([workerSrc], {{ type: 'text/javascript' }}));
        return await new Promise((resolve, reject) => {{
            const w = new Worker(url);
            w.onmessage = (e) => {{
                w.terminate();
                URL.revokeObjectURL(url);
                resolve(JSON.parse(e.data));
            }};
            w.onerror = (e) => reject(e);
        }});
        "#
    );
    let res = eval_async_json(&script).await;
    assert_eq!(res["checked"], 158);
    assert_eq!(
        res["leaked"],
        serde_json::json!([]),
        "worker leaked Window-only Wave 8 interfaces: {res:#}"
    );
}

#[tokio::test]
async fn wave8_snapshot_restore_exposes_all_153_native_interfaces_and_realms() {
    let snapshot = get_snapshot();
    let mut rt = BrowserJsRuntime::with_options(
        parse_html("<!doctype html><html><head></head><body></body></html>"),
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_windows()),
            startup_snapshot: Some(snapshot),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let probe = format!(
        r#"JSON.stringify((() => {{
            const all153 = {WAVE8_ALL_153_INTERFACES_JS};
            const missing = all153.filter(n => typeof globalThis[n] !== 'function');
            const f = document.createElement('iframe');
            document.body.appendChild(f);
            const cw = f.contentWindow;
            const d = f.contentDocument;
            const img = new Image(10, 20);
            const ceOk = window.customElements instanceof CustomElementRegistry;
            const realmOk = cw.Navigator !== Navigator
                && cw.HTMLDivElement !== HTMLDivElement
                && cw.SVGSVGElement !== SVGSVGElement
                && (d instanceof cw.HTMLDocument)
                && !(d instanceof HTMLDocument);
            return {{
                count: all153.length,
                missing,
                imgOk: img instanceof HTMLImageElement && img.width === 10,
                ceOk,
                realmOk,
            }};
        }})())"#
    );
    let raw = rt
        .execute_script(&probe, Some("<wave8-snapshot>"))
        .expect("snapshot probe");
    let res: Value = serde_json::from_str(&raw).expect("parse JSON");
    assert_eq!(res["count"], 153);
    assert_eq!(res["missing"], serde_json::json!([]));
    assert_eq!(res["imgOk"], true);
    assert_eq!(res["ceOk"], true);
    assert_eq!(res["realmOk"], true);
}

#[tokio::test]
async fn wave8_100_cyclic_iframe_realms_reclaim_on_gc() {
    let mut rt = BrowserJsRuntime::with_options(
        parse_html("<!doctype html><html><head></head><body></body></html>"),
        BrowserRuntimeOptions {
            stealth_profile: Some(chrome_160_windows()),
            is_secure_context: true,
            ..Default::default()
        },
    );
    let baseline = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };

    rt.execute_script(
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const f = document.createElement('iframe');
                f.setAttribute('srcdoc', '<div class="box"><svg><rect width="10" height="10"/></svg></div><script>window.__selfRef = window; window.addEventListener("message", () => window.__selfRef);</script>');
                document.body.appendChild(f);
                const cw = f.contentWindow;
                const cd = f.contentDocument;
                cw.__cyc = [f, cd, cd.body];
                cd.__cyc = [f, cw];
                f.__cyc = [cw, cd];
                f.remove();
            }
        })()"#,
        Some("<wave8-100-iframe-gc>"),
    )
    .expect("100 iframe cyclic script");

    rt.execute_script(
        "if (typeof __resetDomRegistries === 'function') __resetDomRegistries();",
        Some("<wave8-reset>"),
    )
    .expect("reset dom registries");
    rt.reset_webidl_for_reuse();
    for _ in 0..6 {
        rt.collect_garbage();
    }

    let after_gc = {
        let ctx = rt.inner().main_context();
        v8::scope_with_context!(scope, rt.inner().v8_isolate(), &ctx);
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline + 8,
        "100 cyclic iframe realms leaked native handles (baseline={baseline}, after_gc={after_gc})"
    );
}
