//! Native WebIDL Wave 3A parity, Window/Worker exposure, child-realm identity,
//! and Web Audio / Speech functional & GC test suite (all 36 standard
//! interfaces + 2 webkit Audio aliases).

mod audio_speech_tests;
mod chrome_diff;

use chromia::Page;
use chromia::js_runtime::native_fns::create_child_realm;
use chromia::js_runtime::webidl;
use chromia::stealth::presets::chrome_160_windows;
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

pub(crate) const WAVE3A_STANDARD_INTERFACES_JS: &str = r#"[
    'DOMTokenList', 'NodeList', 'HTMLCollection',
    'AbstractRange', 'StaticRange', 'Range', 'DOMRectList', 'Selection',
    'CSSStyleDeclaration', 'StyleSheet', 'CSSStyleSheet', 'StyleSheetList',
    'CSSRule', 'CSSStyleRule', 'CSSRuleList',
    'MediaQueryList', 'MediaQueryListEvent',
    'AudioBuffer', 'AudioParam', 'AudioNode', 'AudioDestinationNode',
    'GainNode', 'DynamicsCompressorNode', 'BiquadFilterNode', 'AnalyserNode',
    'AudioScheduledSourceNode', 'OscillatorNode', 'AudioBufferSourceNode',
    'BaseAudioContext', 'AudioContext', 'OfflineAudioContext',
    'OfflineAudioCompletionEvent',
    'SpeechSynthesis', 'SpeechSynthesisUtterance',
    'SpeechSynthesisVoice', 'SpeechSynthesisEvent'
]"#;

pub(crate) async fn eval_json(script_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><head><style>.box{color:rgb(1,2,3)}</style></head>\
         <body><div id='box' class='a b' style='width:120px;height:40px'>hello</div></body></html>",
        "https://example.com/app?q=1#top",
        chrome_160_windows(),
    )
    .await
    .expect("build page");
    let wrapped = format!("JSON.stringify((() => {{ {script_body} }})())");
    let raw = page.evaluate(&wrapped).expect("eval script");
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid JSON ({e}): {raw}"))
}

pub(crate) async fn eval_async_json(async_body: &str) -> Value {
    let mut page = Page::with_profile(
        "<!doctype html><html><body><div id='box'>hello</div></body></html>",
        "https://example.com/app?q=1#top",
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
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let _ = page
            .evaluate_async("void 0", Duration::from_millis(100))
            .await;
        if page
            .evaluate("typeof globalThis.__probeOut === 'string'")
            .unwrap_or_default()
            == "true"
            || std::time::Instant::now() >= deadline
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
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

// ============================================================================
// Offline Wave 3A Native Surface Audit (all 36 interfaces + 2 webkit aliases)
// ============================================================================

#[tokio::test]
async fn wave3a_all_36_constructors_and_methods_are_native_code() {
    let script = format!(
        r#"
        const names = {WAVE3A_STANDARD_INTERFACES_JS};
        const problems = [];
        for (const n of names) {{
            const C = globalThis[n];
            if (typeof C !== 'function') {{ problems.push(n + ':not-function'); continue; }}
            const gDesc = Object.getOwnPropertyDescriptor(globalThis, n);
            if (!gDesc || gDesc.enumerable !== false || !gDesc.writable || !gDesc.configurable) {{
                problems.push(n + ':bad-global-desc:' + JSON.stringify(gDesc));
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
                problems.push(n + ':bad-toStringTag:' + JSON.stringify(tagDesc));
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
        // Verify webkit Audio aliases on secure Window contexts
        if (globalThis.webkitAudioContext !== globalThis.AudioContext) {{
            problems.push('webkitAudioContext!==AudioContext');
        }}
        if (globalThis.webkitOfflineAudioContext !== globalThis.OfflineAudioContext) {{
            problems.push('webkitOfflineAudioContext!==OfflineAudioContext');
        }}
        // Verify native Window methods / accessors
        for (const fnName of ['getSelection', 'getComputedStyle', 'matchMedia']) {{
            const fn = globalThis[fnName];
            const s = typeof fn === 'function' ? Function.prototype.toString.call(fn) : String(fn);
            if (s !== `function ${{fnName}}() {{ [native code] }}`) {{
                problems.push(`window.${{fnName}}:not-native:${{s}}`);
            }}
        }}
        const ssDesc = Object.getOwnPropertyDescriptor(globalThis, 'speechSynthesis');
        if (!ssDesc || typeof ssDesc.get !== 'function' || !ssDesc.enumerable || !ssDesc.configurable) {{
            problems.push('window.speechSynthesis:bad-desc');
        }} else {{
            const gs = Function.prototype.toString.call(ssDesc.get);
            if (gs !== 'function get speechSynthesis() {{ [native code] }}') {{
                problems.push('window.speechSynthesis:getter-toString:' + gs);
            }}
        }}
        // Zero transient bootstrap hook leaks on globalThis
        for (const leak of [
            '__bo_make_dom_token_list', '__bo_bind_make_dom_token_list',
            '__bo_make_node_list', '__bo_bind_make_node_list',
            '__bo_make_html_collection', '__bo_bind_make_html_collection',
            '__bo_cssom_factories', '__bo_bind_cssom_factories',
        ]) {{
            if (leak in globalThis) problems.push('leaked-hook:' + leak);
        }}
        return {{ count: names.length, problems }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["count"], 36);
    assert_eq!(res["problems"], serde_json::json!([]), "problems: {res:#}");
}

#[tokio::test]
async fn wave3a_zero_js_source_leak_via_class_extends() {
    let script = format!(
        r#"
        const names = {WAVE3A_STANDARD_INTERFACES_JS};
        const leaks = [];
        const checkNonCtor = (label, fn) => {{
            try {{
                globalThis.__extTarget = fn;
                eval('class __Sub extends globalThis.__extTarget {{}}');
                leaks.push(label + ':unexpectedly-constructable');
            }} catch (e) {{
                const msg = String(e && e.message || '');
                if (!msg.includes('[native code]') || msg.includes('=>')
                    || msg.includes('_chromia') || msg.includes('WeakMap')
                    || msg.includes('ops.')) {{
                    leaks.push(label + ':source-leak:' + msg);
                }}
            }} finally {{
                delete globalThis.__extTarget;
            }}
        }};
        for (const n of names) {{
            const p = globalThis[n].prototype;
            for (const k of Object.getOwnPropertyNames(p)) {{
                if (k === 'constructor') continue;
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.value === 'function') {{
                    checkNonCtor(`${{n}}.prototype.${{k}}`, d.value);
                    break;
                }}
            }}
            for (const k of Object.getOwnPropertyNames(p)) {{
                const d = Object.getOwnPropertyDescriptor(p, k);
                if (typeof d.get === 'function') {{
                    checkNonCtor(`${{n}}.prototype.get_${{k}}`, d.get);
                    break;
                }}
            }}
        }}
        // Constructable interfaces must support genuine `class extends` subclassing.
        class MyRange extends Range {{}}
        class MySheet extends CSSStyleSheet {{}}
        class MyMqlEv extends MediaQueryListEvent {{}}
        class MyAB extends AudioBuffer {{}}
        class MyAC extends AudioContext {{}}
        class MyOAC extends OfflineAudioContext {{}}
        class MyGain extends GainNode {{}}
        class MyOsc extends OscillatorNode {{}}
        class MyComp extends DynamicsCompressorNode {{}}
        class MyBiquad extends BiquadFilterNode {{}}
        class MyAnalyser extends AnalyserNode {{}}
        class MyABS extends AudioBufferSourceNode {{}}
        class MyOace extends OfflineAudioCompletionEvent {{}}
        class MyUtt extends SpeechSynthesisUtterance {{}}
        class MySse extends SpeechSynthesisEvent {{}}

        const ac = new MyAC();
        const ab = new MyAB({{ length: 16, sampleRate: 44100 }});
        const utt = new MyUtt('hi');
        return {{
            leaks,
            subRange: new MyRange() instanceof AbstractRange,
            subSheet: new MySheet() instanceof StyleSheet,
            subMqlEv: new MyMqlEv('change', {{ media: 'screen', matches: true }}) instanceof Event,
            subAB: ab.length === 16,
            subAC: ac instanceof BaseAudioContext,
            subOAC: new MyOAC(1, 32, 44100).length === 32,
            subGain: new MyGain(ac).gain instanceof AudioParam,
            subOsc: new MyOsc(ac) instanceof AudioScheduledSourceNode,
            subComp: new MyComp(ac).ratio instanceof AudioParam,
            subBiquad: new MyBiquad(ac).type === 'lowpass',
            subAnalyser: new MyAnalyser(ac).fftSize === 2048,
            subABS: new MyABS(ac) instanceof AudioScheduledSourceNode,
            subOace: new MyOace('complete', {{ renderedBuffer: ab }}).renderedBuffer === ab,
            subUtt: utt instanceof EventTarget && utt.text === 'hi',
            subSse: new MySse('start', {{ utterance: utt }}).utterance === utt,
        }};
        "#
    );
    let res = eval_json(&script).await;
    assert_eq!(res["leaks"], serde_json::json!([]), "source leaks: {res:#}");
    for key in [
        "subRange",
        "subSheet",
        "subMqlEv",
        "subAB",
        "subAC",
        "subOAC",
        "subGain",
        "subOsc",
        "subComp",
        "subBiquad",
        "subAnalyser",
        "subABS",
        "subOace",
        "subUtt",
        "subSse",
    ] {
        assert_eq!(res[key], true, "subclassing failed for {key}: {res:#}");
    }
}

#[tokio::test]
async fn wave3a_prototype_chains_and_brand_checks() {
    let script = r#"
        const edge = (Sub, Sup) =>
            Object.getPrototypeOf(Sub.prototype) === Sup.prototype
            && Object.getPrototypeOf(Sub) === Sup;
        const chains = {
            staticRange: edge(StaticRange, AbstractRange),
            range: edge(Range, AbstractRange),
            cssSheet: edge(CSSStyleSheet, StyleSheet),
            cssRule: edge(CSSStyleRule, CSSRule),
            mql: edge(MediaQueryList, EventTarget),
            mqlEv: edge(MediaQueryListEvent, Event),
            audioNode: edge(AudioNode, EventTarget),
            audioDest: edge(AudioDestinationNode, AudioNode),
            gainNode: edge(GainNode, AudioNode),
            compNode: edge(DynamicsCompressorNode, AudioNode),
            biquadNode: edge(BiquadFilterNode, AudioNode),
            analyserNode: edge(AnalyserNode, AudioNode),
            assn: edge(AudioScheduledSourceNode, AudioNode),
            osc: edge(OscillatorNode, AudioScheduledSourceNode),
            abs: edge(AudioBufferSourceNode, AudioScheduledSourceNode),
            bac: edge(BaseAudioContext, EventTarget),
            ac: edge(AudioContext, BaseAudioContext),
            oac: edge(OfflineAudioContext, BaseAudioContext),
            oace: edge(OfflineAudioCompletionEvent, Event),
            ss: edge(SpeechSynthesis, EventTarget),
            utt: edge(SpeechSynthesisUtterance, EventTarget),
            sse: edge(SpeechSynthesisEvent, Event),
        };
        const nonConstructables = [
            'DOMTokenList', 'NodeList', 'HTMLCollection',
            'AbstractRange', 'DOMRectList', 'Selection',
            'CSSStyleDeclaration', 'StyleSheet', 'StyleSheetList',
            'CSSRule', 'CSSStyleRule', 'CSSRuleList', 'MediaQueryList',
            'AudioParam', 'AudioNode', 'AudioDestinationNode',
            'AudioScheduledSourceNode', 'BaseAudioContext',
            'SpeechSynthesis', 'SpeechSynthesisVoice',
        ];
        const illegalCtorOk = {};
        for (const n of nonConstructables) {
            try { new globalThis[n](); illegalCtorOk[n] = false; }
            catch (e) { illegalCtorOk[n] = e instanceof TypeError; }
        }
        const brandChecks = {};
        const checkBrand = (label, fn) => {
            try { fn(); brandChecks[label] = false; }
            catch (e) { brandChecks[label] = e instanceof TypeError; }
        };
        checkBrand('DOMTokenList.length', () => Object.getOwnPropertyDescriptor(DOMTokenList.prototype, 'length').get.call({}));
        checkBrand('NodeList.item', () => NodeList.prototype.item.call({}, 0));
        checkBrand('HTMLCollection.namedItem', () => HTMLCollection.prototype.namedItem.call({}, 'x'));
        checkBrand('Range.collapse', () => Range.prototype.collapse.call({}));
        checkBrand('Selection.removeAllRanges', () => Selection.prototype.removeAllRanges.call({}));
        checkBrand('CSSStyleDeclaration.cssText', () => Object.getOwnPropertyDescriptor(CSSStyleDeclaration.prototype, 'cssText').get.call({}));
        checkBrand('MediaQueryList.matches', () => Object.getOwnPropertyDescriptor(MediaQueryList.prototype, 'matches').get.call({}));
        checkBrand('AudioBuffer.length', () => Object.getOwnPropertyDescriptor(AudioBuffer.prototype, 'length').get.call({}));
        checkBrand('AudioParam.value', () => Object.getOwnPropertyDescriptor(AudioParam.prototype, 'value').get.call({}));
        checkBrand('AudioNode.connect', () => AudioNode.prototype.connect.call({}, {}));
        checkBrand('BaseAudioContext.createGain', () => BaseAudioContext.prototype.createGain.call({}));
        checkBrand('OfflineAudioContext.startRendering', () => OfflineAudioContext.prototype.startRendering.call({}));
        checkBrand('SpeechSynthesis.getVoices', () => SpeechSynthesis.prototype.getVoices.call({}));
        checkBrand('SpeechSynthesisUtterance.text', () => Object.getOwnPropertyDescriptor(SpeechSynthesisUtterance.prototype, 'text').get.call({}));
        checkBrand('SpeechSynthesisVoice.name', () => Object.getOwnPropertyDescriptor(SpeechSynthesisVoice.prototype, 'name').get.call({}));
        return { chains, illegalCtorOk, brandChecks };
    "#;
    let res = eval_json(script).await;
    for (k, v) in res["chains"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "chain failed for {k}: {res:#}");
    }
    for (k, v) in res["illegalCtorOk"].as_object().unwrap() {
        assert_eq!(
            v,
            &Value::Bool(true),
            "illegal ctor check failed for {k}: {res:#}"
        );
    }
    for (k, v) in res["brandChecks"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "brand check failed for {k}: {res:#}");
    }
}

#[tokio::test]
async fn wave3a_child_realms_expose_all_36_distinct_native_constructors() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);
    webidl::install_wave3a(scope, false);

    let parent_global = v8::Local::new(scope, &main_ctx).global(scope);
    let (child_ctx_g, child_global_g) = create_child_realm(scope).expect("create_child_realm");
    let child_ctx = v8::Local::new(scope, &child_ctx_g);
    let child_global = v8::Local::new(scope, &child_global_g);

    const ALL_38: &[&str] = &[
        "DOMTokenList",
        "NodeList",
        "HTMLCollection",
        "AbstractRange",
        "StaticRange",
        "Range",
        "DOMRectList",
        "Selection",
        "CSSStyleDeclaration",
        "StyleSheet",
        "CSSStyleSheet",
        "StyleSheetList",
        "CSSRule",
        "CSSStyleRule",
        "CSSRuleList",
        "MediaQueryList",
        "MediaQueryListEvent",
        "AudioBuffer",
        "AudioParam",
        "AudioNode",
        "AudioDestinationNode",
        "GainNode",
        "DynamicsCompressorNode",
        "BiquadFilterNode",
        "AnalyserNode",
        "AudioScheduledSourceNode",
        "OscillatorNode",
        "AudioBufferSourceNode",
        "BaseAudioContext",
        "AudioContext",
        "OfflineAudioContext",
        "OfflineAudioCompletionEvent",
        "webkitAudioContext",
        "webkitOfflineAudioContext",
        "SpeechSynthesis",
        "SpeechSynthesisUtterance",
        "SpeechSynthesisVoice",
        "SpeechSynthesisEvent",
    ];
    for &name in ALL_38 {
        let k = v8::String::new(scope, name).unwrap();
        let p_ctor = parent_global.get(scope, k.into()).unwrap();
        let c_ctor = child_global.get(scope, k.into()).unwrap();
        assert!(c_ctor.is_function(), "child realm missing {name}");
        assert_ne!(p_ctor, c_ctor, "child realm {name} must be realm-distinct");
    }

    let cs = &mut v8::ContextScope::new(scope, child_ctx);
    let probe = v8::String::new(
        cs,
        r#"(() => {
            const ac = new AudioContext({ sampleRate: 48000 });
            const ab = new AudioBuffer({ length: 32, sampleRate: 48000 });
            const g = ac.createGain();
            const utt = new SpeechSynthesisUtterance('child');
            const mql = matchMedia('(min-width: 1px)');
            const sel = getSelection();
            return (webkitAudioContext === AudioContext)
                && (webkitOfflineAudioContext === OfflineAudioContext)
                && (ac instanceof BaseAudioContext)
                && (ab instanceof AudioBuffer)
                && (g instanceof GainNode)
                && (speechSynthesis instanceof SpeechSynthesis)
                && speechSynthesis.getVoices().length === 3
                && (utt instanceof SpeechSynthesisUtterance)
                && (mql instanceof MediaQueryList)
                && (sel instanceof Selection);
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(cs, probe, None).unwrap();
    let res = script.run(cs).unwrap();
    assert!(
        res.boolean_value(cs),
        "child realm Wave 3A native operations failed"
    );
}

#[tokio::test]
async fn wave3a_worker_isolation_excludes_all_38_window_only_interfaces() {
    let script = format!(
        r#"
        const workerSrc = `
            const expectedAbsent = {WAVE3A_STANDARD_INTERFACES_JS}.concat([
                'webkitAudioContext', 'webkitOfflineAudioContext',
                'speechSynthesis', 'getSelection', 'getComputedStyle', 'matchMedia',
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
    assert_eq!(res["checked"], 42);
    assert_eq!(
        res["leaked"],
        serde_json::json!([]),
        "worker leaked Window-only Wave 3A interfaces: {res:#}"
    );
}
