//! Deep functional, fingerprint calibration, warm-reuse, and cyclic-GC
//! tests for Wave 3A native Web Audio (15 interfaces + 2 aliases) and Web
//! Speech Synthesis (4 interfaces + `window.speechSynthesis`).

use super::{eval_async_json, eval_json};
use chromia::Page;
use chromia::js_runtime::webidl;
use chromia::js_runtime::webidl::store::WebIdlStore;
use chromia::stealth::presets::{chrome_148_macos, chrome_160_windows};
use deno_core::{JsRuntime, RuntimeOptions, v8};
use serde_json::Value;
use std::time::Duration;

const AUDIO_FP_DEFAULT_PROBE_JS: &str = r#"
    const ctx = new OfflineAudioContext(1, 5000, 44100);
    const osc = ctx.createOscillator();
    osc.type = 'triangle';
    osc.frequency.value = 10000;
    const comp = ctx.createDynamicsCompressor();
    osc.connect(comp);
    comp.connect(ctx.destination);
    osc.start(0);
    const buf = await ctx.startRendering();
    const data = buf.getChannelData(0);
    let sum = 0;
    for (let i = 4500; i < 5000; i++) sum += Math.abs(data[i]);
    return sum;
"#;

async fn run_audio_fp_sum(profile: Option<chromia::stealth::StealthProfile>) -> f64 {
    let mut page = Page::from_html("<!doctype html><html><body></body></html>", profile)
        .await
        .expect("build page");
    let script = format!(
        r#"(async () => {{
            const s = await (async () => {{ {AUDIO_FP_DEFAULT_PROBE_JS} }})();
            globalThis.__fpSum = String(s);
        }})()"#
    );
    page.evaluate(&script).expect("kick probe");
    for _ in 0..20 {
        page.evaluate_async("void 0", Duration::from_millis(40))
            .await
            .ok();
        if page
            .evaluate("typeof globalThis.__fpSum === 'string'")
            .unwrap_or_default()
            == "true"
        {
            break;
        }
    }
    page.evaluate("globalThis.__fpSum || 'NaN'")
        .unwrap()
        .parse::<f64>()
        .unwrap_or(f64::NAN)
}

#[tokio::test]
async fn audio_offline_seed0_baseline_and_per_seed_variance() {
    let seed0_sum = run_audio_fp_sum(None).await;
    // Allow 80 ppm (1e-2) headroom for 1-ULP f32 transcendental / LLVM drift in
    // DynamicsCompressorKernel::k_at_slope's 15-step binary search across rustc versions.
    assert!(
        (seed0_sum - 124.04347527516074).abs() < 1e-2,
        "seed=0 Chrome baseline drifted: got {seed0_sum}, expected ~124.04347527516074"
    );

    let win_sum_1 = run_audio_fp_sum(Some(chrome_160_windows())).await;
    let win_sum_2 = run_audio_fp_sum(Some(chrome_160_windows())).await;
    let mac_sum = run_audio_fp_sum(Some(chrome_148_macos())).await;

    assert!(win_sum_1.is_finite() && win_sum_1 > 120.0 && win_sum_1 < 128.0);
    assert!(mac_sum.is_finite() && mac_sum > 120.0 && mac_sum < 128.0);
    assert_eq!(
        win_sum_1, win_sum_2,
        "same profile must be bit-deterministic"
    );
    assert_ne!(
        win_sum_1, mac_sum,
        "different audio_seed profiles must produce distinct hashes"
    );

    // Profile-calibrated AudioContext metrics
    let metrics = eval_json(
        r#"
        const ac = new AudioContext();
        return {
            sr: ac.sampleRate,
            base: ac.baseLatency,
            out: ac.outputLatency,
            state: ac.state,
            sinkId: ac.sinkId,
            destCh: ac.destination.maxChannelCount,
            destCtx: ac.destination.context === ac,
        };
        "#,
    )
    .await;
    assert!(metrics["sr"].as_f64().unwrap() >= 44100.0);
    assert!(metrics["base"].as_f64().unwrap() >= 0.005);
    assert!(metrics["out"].as_f64().unwrap() > metrics["base"].as_f64().unwrap());
    assert_eq!(metrics["state"], "running");
    assert_eq!(metrics["sinkId"], "");
    assert_eq!(metrics["destCh"], 2);
    assert_eq!(metrics["destCtx"], true);
}

#[tokio::test]
async fn audio_buffer_param_dsp_nodes_and_offline_lifecycle() {
    let res = eval_async_json(
        r#"
        // 1. AudioBuffer validation + copy round-trip
        const ab = new AudioBuffer({ numberOfChannels: 2, length: 64, sampleRate: 48000 });
        const src = new Float32Array([0.5, -0.25, 0.75, 1.0]);
        ab.copyToChannel(src, 1, 8);
        const dst = new Float32Array(4);
        ab.copyFromChannel(dst, 1, 8);
        let badLenName = null;
        try { new AudioBuffer({ length: 0, sampleRate: 44100 }); }
        catch (e) { badLenName = e.name; }
        let badChIdxName = null;
        try { ab.getChannelData(5); }
        catch (e) { badChIdxName = e.name; }

        // 2. AudioContext + AudioParam + BiquadFilterNode + AnalyserNode + AudioBufferSourceNode
        const ac = new AudioContext({ sampleRate: 48000 });
        const gain = ac.createGain();
        const chained = gain.gain.setValueAtTime(0.5, 0);
        const osc = ac.createOscillator();
        const connRet = osc.connect(gain);
        const connParamRet = osc.connect(gain.gain);

        const bq = new BiquadFilterNode(ac, { type: 'lowpass', frequency: 1000, Q: 0.7071 });
        const freqs = new Float32Array([0, 1000]);
        const mag = new Float32Array(2);
        const phase = new Float32Array(2);
        bq.getFrequencyResponse(freqs, mag, phase);

        const an = new AnalyserNode(ac, { fftSize: 1024, minDecibels: -90, maxDecibels: -20 });
        const ff = new Float32Array(an.frequencyBinCount);
        an.getFloatFrequencyData(ff);
        const bt = new Uint8Array(16);
        an.getByteTimeDomainData(bt);
        let badFftName = null;
        try { an.fftSize = 100; }
        catch (e) { badFftName = e.name; }

        const abs = new AudioBufferSourceNode(ac, { buffer: ab, loop: true, loopStart: 0.1, loopEnd: 0.5 });
        let decodeCbSr = 0;
        const decoded = await ac.decodeAudioData(new ArrayBuffer(16), (b) => { decodeCbSr = b.sampleRate; });
        await ac.suspend();
        const stateSuspended = ac.state;
        await ac.resume();
        const stateRunning = ac.state;
        await ac.close();
        const stateClosed = ac.state;

        // 3. OfflineAudioContext dict overload + complete event + second-render rejection
        const oac = new OfflineAudioContext({ numberOfChannels: 2, length: 128, sampleRate: 44100 });
        const stateBefore = oac.state;
        let evCheck = null;
        oac.oncomplete = (ev) => {
            evCheck = {
                isOace: ev instanceof OfflineAudioCompletionEvent,
                isEv: ev instanceof Event,
                type: ev.type,
                sr: ev.renderedBuffer.sampleRate,
                len: ev.renderedBuffer.length,
            };
        };
        let addListenerFired = 0;
        oac.addEventListener('complete', () => { addListenerFired++; });
        const rendered = await oac.startRendering();
        const stateAfter = oac.state;
        let secondRenderErr = null;
        try { await oac.startRendering(); }
        catch (e) { secondRenderErr = e.name; }

        return {
            copyOk: dst[0] === 0.5 && dst[1] === -0.25 && dst[3] === 1.0,
            badLenName,
            badChIdxName,
            paramChained: chained === gain.gain && gain.gain.value === 0.5,
            connOk: connRet === gain && connParamRet === undefined,
            bqLowpassDcUnity: Math.abs(mag[0] - 1.0) < 0.01 && Number.isFinite(phase[1]),
            anOk: an.frequencyBinCount === 512 && ff.every(v => v === -90) && bt.every(v => v === 128),
            badFftName,
            absOk: abs.buffer === ab && abs.loop === true && abs.loopStart === 0.1 && abs.loopEnd === 0.5,
            decodedOk: decoded instanceof AudioBuffer && decoded.sampleRate === 48000 && decodeCbSr === 48000,
            acStates: [stateSuspended, stateRunning, stateClosed],
            oacStates: [stateBefore, stateAfter],
            evCheck,
            addListenerFired,
            renderedIsAb: rendered instanceof AudioBuffer && rendered.numberOfChannels === 2,
            secondRenderErr,
        };
        "#,
    )
    .await;

    assert_eq!(res["copyOk"], true);
    assert_eq!(res["badLenName"], "NotSupportedError");
    assert_eq!(res["badChIdxName"], "IndexSizeError");
    assert_eq!(res["paramChained"], true);
    assert_eq!(res["connOk"], true);
    assert_eq!(res["bqLowpassDcUnity"], true);
    assert_eq!(res["anOk"], true);
    assert_eq!(res["badFftName"], "IndexSizeError");
    assert_eq!(res["absOk"], true);
    assert_eq!(res["decodedOk"], true);
    assert_eq!(
        res["acStates"],
        serde_json::json!(["suspended", "running", "closed"])
    );
    assert_eq!(res["oacStates"], serde_json::json!(["suspended", "closed"]));
    assert_eq!(res["evCheck"]["isOace"], true);
    assert_eq!(res["evCheck"]["isEv"], true);
    assert_eq!(res["evCheck"]["type"], "complete");
    assert_eq!(res["evCheck"]["sr"], 44100);
    assert_eq!(res["evCheck"]["len"], 128);
    assert_eq!(res["addListenerFired"], 1);
    assert_eq!(res["renderedIsAb"], true);
    assert_eq!(res["secondRenderErr"], "InvalidStateError");
}

#[tokio::test]
async fn speech_synthesis_voices_utterance_events_and_warm_reuse() {
    let mut page = Page::with_profile(
        "<!doctype html><html><body></body></html>",
        "https://example.com/",
        chrome_160_windows(),
    )
    .await
    .expect("build page");

    let raw = page
        .evaluate(
            r#"JSON.stringify((() => {
                const ss = window.speechSynthesis;
                const voices = ss.getVoices();
                let fired = 0;
                const fn = () => { fired++; };
                ss.onvoiceschanged = fn;
                ss.dispatchEvent(new Event('voiceschanged'));
                ss.pause();

                const utt = new SpeechSynthesisUtterance('hello world');
                utt.lang = 'en-US';
                utt.voice = voices[0];
                utt.volume = 5.0; // clamps to 1
                utt.rate = 20.0;  // clamps to 10
                utt.pitch = -2.0; // clamps to 0
                const onStart = () => {};
                utt.onstart = onStart;

                const sse = new SpeechSynthesisEvent('boundary', {
                    utterance: utt,
                    charIndex: 6,
                    charLength: 5,
                    elapsedTime: 1.5,
                    name: 'word',
                });

                const out = {
                    sameRef: window.speechSynthesis === ss,
                    isSs: ss instanceof SpeechSynthesis,
                    isEt: ss instanceof EventTarget,
                    ownKeys: Object.getOwnPropertyNames(ss).length,
                    voiceCount: voices.length,
                    v0IsVoice: voices[0] instanceof SpeechSynthesisVoice,
                    v0Name: voices[0].name,
                    v0Default: voices[0].default,
                    fired,
                    paused: ss.paused,
                    uttText: utt.text,
                    uttLang: utt.lang,
                    uttVoiceSame: utt.voice === voices[0],
                    uttClamped: [utt.volume, utt.rate, utt.pitch],
                    uttOnStartSame: utt.onstart === onStart,
                    sseIsEv: sse instanceof Event,
                    sseUttSame: sse.utterance === utt,
                    sseMeta: [sse.charIndex, sse.charLength, sse.elapsedTime, sse.name],
                };

                // Shadow window.speechSynthesis to verify warm-reuse restoration
                Object.defineProperty(window, 'speechSynthesis', {
                    value: { fake: true },
                    configurable: true,
                    writable: true,
                });
                return out;
            })())"#,
        )
        .expect("eval speech probe");
    let res: Value = serde_json::from_str(&raw).expect("parse JSON");
    assert_eq!(res["sameRef"], true);
    assert_eq!(res["isSs"], true);
    assert_eq!(res["isEt"], true);
    assert_eq!(res["ownKeys"], 0);
    assert_eq!(res["voiceCount"], 5);
    assert_eq!(res["v0IsVoice"], true);
    assert_eq!(res["v0Name"], "Microsoft David");
    assert_eq!(res["v0Default"], true);
    assert_eq!(res["fired"], 1);
    assert_eq!(res["paused"], true);
    assert_eq!(res["uttText"], "hello world");
    assert_eq!(res["uttLang"], "en-US");
    assert_eq!(res["uttVoiceSame"], true);
    assert_eq!(res["uttClamped"], serde_json::json!([1, 10, 0]));
    assert_eq!(res["uttOnStartSame"], true);
    assert_eq!(res["sseIsEv"], true);
    assert_eq!(res["sseUttSame"], true);
    assert_eq!(res["sseMeta"], serde_json::json!([6, 5, 1.5, "word"]));

    // Warm-reuse reset must restore the canonical SpeechSynthesis singleton & clear state
    page.reset_for_reuse();
    let after_raw = page
        .evaluate(
            r#"JSON.stringify({
                isSs: window.speechSynthesis instanceof SpeechSynthesis,
                paused: window.speechSynthesis.paused,
                handlerNull: window.speechSynthesis.onvoiceschanged === null,
                voicesOk: window.speechSynthesis.getVoices().length === 5,
            })"#,
        )
        .expect("eval post-reset speech");
    let after: Value = serde_json::from_str(&after_raw).expect("parse JSON");
    assert_eq!(after["isSs"], true);
    assert_eq!(after["paused"], false);
    assert_eq!(after["handlerNull"], true);
    assert_eq!(after["voicesOk"], true);
}

#[tokio::test]
async fn audio_and_speech_cyclic_gc_reclamation() {
    let mut rt = JsRuntime::new(RuntimeOptions::default());
    let main_ctx = rt.main_context();
    v8::scope_with_context!(scope, rt.v8_isolate(), &main_ctx);
    webidl::install_wave1(scope);
    webidl::install_wave2(scope, false);
    webidl::install_wave3a(scope, false);

    let baseline = WebIdlStore::live_count(scope);

    let alloc = v8::String::new(
        scope,
        r#"(() => {
            for (let i = 0; i < 60; i++) {
                const ac = new AudioContext();
                const osc = ac.createOscillator();
                const comp = ac.createDynamicsCompressor();
                const bq = ac.createBiquadFilter();
                const an = ac.createAnalyser();
                const gain = ac.createGain();
                osc.connect(comp).connect(bq).connect(an).connect(gain).connect(ac.destination);
                ac.onstatechange = () => osc.frequency.value + gain.gain.value;
                osc.onended = () => ac.state;
                const ab = new AudioBuffer({ length: 16, sampleRate: 44100 });
                const ev = new OfflineAudioCompletionEvent('complete', { renderedBuffer: ab });
                ev._cycle = ac;

                const utt = new SpeechSynthesisUtterance('gc-' + i);
                const sse = new SpeechSynthesisEvent('end', { utterance: utt });
                utt.onend = () => sse.name + utt.text;
            }
        })()"#,
    )
    .unwrap();
    let script = v8::Script::compile(scope, alloc, None).unwrap();
    script.run(scope).expect("alloc cyclic Wave 3A graphs");

    let peak = WebIdlStore::live_count(scope);
    assert!(
        peak >= baseline + 300,
        "expected substantial live Audio/Speech wrappers (baseline={baseline}, peak={peak})"
    );

    for _ in 0..8 {
        scope.low_memory_notification();
    }
    let after = WebIdlStore::live_count(scope);
    assert!(
        after <= baseline + 30,
        "Audio/Speech cyclic wrappers leaked after GC (baseline={baseline}, peak={peak}, after={after})"
    );
}

#[tokio::test]
async fn audio_validation_clamped_hook_and_biquad_length_guards() {
    let res = eval_async_json(
        r#"
        const ac = new AudioContext();
        const throwsType = (fn) => {
            try { fn(); return false; } catch (e) { return e instanceof TypeError; }
        };
        const throwsDom = (fn, name) => {
            try { fn(); return false; } catch (e) { return e instanceof DOMException && e.name === name; }
        };
        const throwsRange = (fn) => {
            try { fn(); return false; } catch (e) { return e instanceof RangeError; }
        };

        // 1. Non-finite constructor dictionary options throw TypeError across all AudioNodes
        const nonFiniteCtors = {
            gainNaN: throwsType(() => new GainNode(ac, { gain: NaN })),
            gainInf: throwsType(() => new GainNode(ac, { gain: Infinity })),
            oscFreqInf: throwsType(() => new OscillatorNode(ac, { type: 'square', frequency: Infinity })),
            oscDetuneNaN: throwsType(() => new OscillatorNode(ac, { detune: NaN })),
            compThreshNaN: throwsType(() => new DynamicsCompressorNode(ac, { threshold: NaN })),
            compRatioInf: throwsType(() => new DynamicsCompressorNode(ac, { ratio: -Infinity })),
            biquadQNaN: throwsType(() => new BiquadFilterNode(ac, { Q: NaN })),
            absLoopInf: throwsType(() => new AudioBufferSourceNode(ac, { loopStart: Infinity })),
            absRateNaN: throwsType(() => new AudioBufferSourceNode(ac, { playbackRate: NaN })),
            analyserMinNaN: throwsType(() => new AnalyserNode(ac, { minDecibels: NaN })),
            analyserSmoothInf: throwsType(() => new AnalyserNode(ac, { smoothingTimeConstant: Infinity })),
        };

        // 2. AudioParam.setTargetAtTime validates all 3 arguments
        const g = ac.createGain();
        const setTarget = {
            nanStart: throwsType(() => g.gain.setTargetAtTime(0.5, NaN, 0.1)),
            infTc: throwsType(() => g.gain.setTargetAtTime(0.5, 0, Infinity)),
            negStart: throwsRange(() => g.gain.setTargetAtTime(0.5, -1, 0.1)),
            negTc: throwsRange(() => g.gain.setTargetAtTime(0.5, 0, -0.5)),
            valid: g.gain.setTargetAtTime(0.5, 0, 0.1) === g.gain && g.gain.value === 0.5,
        };

        // 3. Clamped AudioParam value syncs the clamped value (not out-of-range raw value)
        const oacClamped = new OfflineAudioContext(1, 256, 44100);
        const c1 = oacClamped.createDynamicsCompressor();
        c1.threshold.value = -500; // clamps to -100
        const b1 = (await oacClamped.startRendering()).getChannelData(0);

        const oacExact = new OfflineAudioContext(1, 256, 44100);
        const c2 = oacExact.createDynamicsCompressor();
        c2.threshold.value = -100;
        const b2 = (await oacExact.startRendering()).getChannelData(0);

        let clampedMatch = c1.threshold.value === -100 && b1.length === b2.length;
        for (let i = 0; i < b1.length; i++) {
            if (b1[i] !== b2[i]) { clampedMatch = false; break; }
        }

        // 4. BiquadFilterNode.getFrequencyResponse throws InvalidAccessError on short outputs
        const bq = ac.createBiquadFilter();
        const shortMag = throwsDom(
            () => bq.getFrequencyResponse(new Float32Array(4), new Float32Array(2), new Float32Array(4)),
            'InvalidAccessError',
        );
        const shortPhase = throwsDom(
            () => bq.getFrequencyResponse(new Float32Array(4), new Float32Array(4), new Float32Array(1)),
            'InvalidAccessError',
        );

        await ac.close();
        return { nonFiniteCtors, setTarget, clampedMatch, shortMag, shortPhase };
        "#,
    )
    .await;

    for (k, v) in res["nonFiniteCtors"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "nonFiniteCtors.{k} failed: {res:#}");
    }
    for (k, v) in res["setTarget"].as_object().unwrap() {
        assert_eq!(v, &Value::Bool(true), "setTarget.{k} failed: {res:#}");
    }
    assert_eq!(res["clampedMatch"], true, "clampedMatch failed: {res:#}");
    assert_eq!(res["shortMag"], true, "shortMag failed: {res:#}");
    assert_eq!(res["shortPhase"], true, "shortPhase failed: {res:#}");
}
