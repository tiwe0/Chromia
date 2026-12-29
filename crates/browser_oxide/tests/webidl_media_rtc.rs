//! Integration tests for Wave 7 native V8 Fonts, Media & WebRTC interfaces
//! (`webidl::media_rtc`, `InterfaceId 200..=236` + legacy Window aliases
//! `webkitMediaStream` and `webkitRTCPeerConnection`):
//! - All 37 interfaces, `[NoInterfaceObject]` on `FontFaceSet`, Chrome 148
//!   prototype chains (`RTCError -> DOMException -> Error`, `InputDeviceInfo ->
//!   MediaDeviceInfo`), `[native code]`, constructor `.length`, brand checks.
//! - CSS Font Loading (`FontFace`, `FontFaceSet` OS-coherent system fonts across
//!   Windows/macOS/Linux, CSS font shorthand parsing, `FontFaceSetLoadEvent`).
//! - Media Source Extensions, `MediaCapabilities` (+ Gecko UA gating),
//!   `MediaStream`/`MediaRecorder`/`BlobEvent`/`MediaSession`/`MediaMetadata`/
//!   `TimeRanges`/`MediaError`, `MediaDevices` pre-permission blanking +
//!   `[SecureContext]` gating (keeping `InputDeviceInfo` exposed per Chrome 148).
//! - WebRTC (`RTCPeerConnection` mDNS `<uuid>.local` ICE gathering via
//!   microtasks, `RTCDataChannel`, `RTCSessionDescription`, RFC 5245
//!   `RTCIceCandidate`, `RTCRtpSender`/`Receiver`/`Transceiver`,
//!   `RTCStatsReport`, `RTCError`/`RTCErrorEvent`, `RTCCertificate`).
//! - DedicatedWorker exposure matrix, child iframe realm isolation,
//!   `reset_for_reuse`, and 100-graph cyclic GC reclamation (`live_count`).

use browser_oxide::js_runtime::extensions::stealth_ext::{stealth_extension, StealthState};
use browser_oxide::js_runtime::native_fns::create_child_realm;
use browser_oxide::js_runtime::webidl;
use browser_oxide::js_runtime::webidl::store::WebIdlStore;
use browser_oxide::stealth::presets::{
    chrome_148_linux, chrome_148_macos, chrome_148_windows, firefox_135_windows,
};
use browser_oxide::stealth::StealthProfile;
use deno_core::{v8, JsRuntime, PollEventLoopOptions, RuntimeOptions};

fn eval_str(rt: &mut JsRuntime, code: &str) -> String {
    let val = rt.execute_script("<test>", code.to_string()).unwrap();
    deno_core::scope!(scope, rt);
    let local = v8::Local::new(scope, val);
    local.to_rust_string_lossy(scope)
}

async fn eval_async_str(rt: &mut JsRuntime, code: &str) -> String {
    let wrapped = format!(
        "(async () => {{ try {{ globalThis.__res = String(await ({code})); }} catch (e) {{ globalThis.__res = 'ERR:' + (e && e.stack ? e.stack : String(e)); }} }})()"
    );
    rt.execute_script("<test>", wrapped).unwrap();
    rt.run_event_loop(PollEventLoopOptions::default())
        .await
        .unwrap();
    eval_str(rt, "globalThis.__res ?? 'UNSET'")
}

fn fresh_media_rtc_runtime(
    is_worker: bool,
    profile: Option<StealthProfile>,
    is_secure: bool,
) -> JsRuntime {
    let mut rt = JsRuntime::new(RuntimeOptions {
        extensions: vec![stealth_extension::init()],
        ..Default::default()
    });
    {
        let op_state = rt.op_state();
        let mut st = op_state.borrow_mut();
        st.put(StealthState::new_with_flags(profile, false, is_secure));
    }
    {
        deno_core::scope!(scope, &mut rt);
        webidl::install_wave1(scope);
        if !is_worker {
            webidl::install_wave3b(scope, false);
        }
        webidl::media_rtc::install(scope, is_worker);
    }
    // Create lightweight Navigator / WorkerNavigator + document stubs mimicking bootstrap.
    let nav_setup = if is_worker {
        "globalThis.self = globalThis; function WorkerNavigator() {} globalThis.WorkerNavigator = WorkerNavigator; globalThis.navigator = Object.create(WorkerNavigator.prototype);"
    } else {
        "function Navigator() {} globalThis.Navigator = Navigator; globalThis.navigator = Object.create(Navigator.prototype); globalThis.document = Object.create(Document.prototype);"
    };
    rt.execute_script("<nav>", nav_setup.to_string()).unwrap();
    {
        deno_core::scope!(scope, &mut rt);
        webidl::media_rtc::install_post_bootstrap(scope);
        webidl::media_rtc::apply_secure_context(scope, is_secure);
    }
    rt
}

#[tokio::test]
async fn surface_hierarchy_aliases_and_brand_checks() {
    let mut rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), true);
    let res = eval_str(
        &mut rt,
        r#"(() => {
            const expectedCtors = [
                ['FontFace', 2], ['FontFaceSetLoadEvent', 1],
                ['MediaSource', 0], ['MediaSourceHandle', 0],
                ['SourceBuffer', 0], ['SourceBufferList', 0], ['MediaCapabilities', 0],
                ['MediaStream', 0], ['MediaStreamTrack', 0], ['MediaStreamEvent', 1],
                ['MediaRecorder', 1], ['BlobEvent', 2], ['MediaSession', 0],
                ['MediaMetadata', 0], ['MediaDevices', 0], ['MediaDeviceInfo', 0],
                ['InputDeviceInfo', 0], ['TimeRanges', 0], ['MediaError', 0],
                ['RTCDataChannel', 0], ['RTCPeerConnection', 0], ['RTCSessionDescription', 0],
                ['RTCIceCandidate', 0], ['RTCPeerConnectionIceEvent', 1],
                ['RTCDataChannelEvent', 2], ['RTCTrackEvent', 2], ['RTCRtpSender', 0],
                ['RTCRtpReceiver', 0], ['RTCRtpTransceiver', 0], ['RTCStatsReport', 0],
                ['RTCError', 1], ['RTCErrorEvent', 2], ['RTCSctpTransport', 0],
                ['RTCDtlsTransport', 0], ['RTCIceTransport', 0], ['RTCCertificate', 0],
            ];
            for (const [name, len] of expectedCtors) {
                const fn = globalThis[name];
                if (typeof fn !== 'function') return 'missing:' + name;
                if (fn.length !== len) return 'len:' + name + '=' + fn.length;
                if (!Function.prototype.toString.call(fn).includes('[native code]'))
                    return 'not_native:' + name;
                const tag = fn.prototype[Symbol.toStringTag];
                if (tag !== name) return 'tag:' + name + '=' + tag;
            }
            if (typeof globalThis.FontFaceSet !== 'undefined') return 'ffs_leaked';
            if ('FontFaceSet' in globalThis) return 'ffs_in_global';
            if (webkitMediaStream !== MediaStream) return 'webkit_ms_alias';
            if (webkitRTCPeerConnection !== RTCPeerConnection) return 'webkit_rtc_alias';
            if (Object.getPrototypeOf(InputDeviceInfo.prototype) !== MediaDeviceInfo.prototype)
                return 'idi_parent';
            if (Object.getPrototypeOf(RTCError.prototype) !== DOMException.prototype)
                return 'rtcerr_parent';
            if (!(new RTCError({ errorDetail: 'dtls-failure' }) instanceof Error))
                return 'rtcerr_error';
            for (const et of [
                MediaSource, SourceBuffer, SourceBufferList, MediaStream, MediaStreamTrack,
                MediaRecorder, MediaDevices, RTCDataChannel, RTCPeerConnection,
                RTCSctpTransport, RTCDtlsTransport, RTCIceTransport
            ]) {
                if (Object.getPrototypeOf(et.prototype) !== EventTarget.prototype)
                    return 'et_parent:' + et.name;
            }
            if (!(document.fonts instanceof EventTarget)) return 'fonts_et';
            if (document.fonts[Symbol.toStringTag] !== 'FontFaceSet') return 'fonts_tag';
            // Illegal constructors must throw TypeError.
            for (const name of ['MediaDevices', 'MediaSession', 'MediaCapabilities',
                                'RTCDataChannel', 'RTCRtpSender', 'RTCStatsReport', 'MediaError']) {
                try { new globalThis[name](); return 'illegal_ok:' + name; }
                catch (e) { if (!(e instanceof TypeError)) return 'illegal_err:' + name; }
            }
            // Brand check on getter throws TypeError on plain object.
            try {
                Object.getOwnPropertyDescriptor(MediaStream.prototype, 'id').get.call({});
                return 'brand_ok';
            } catch (e) {
                if (!(e instanceof TypeError)) return 'brand_err';
            }
            // Transient hooks must be cleaned up after post-bootstrap.
            for (const h of ['__bo_get_media_devices', '__bo_bind_media_devices',
                             '__bo_get_media_session', '__bo_get_media_capabilities']) {
                if (h in globalThis) return 'hook_leaked:' + h;
            }
            return 'ok';
        })()"#,
    );
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn fonts_os_coherence_css_check_load_and_events() {
    for (profile, expected_present, expected_absent) in [
        (chrome_148_windows(), "12px 'Segoe UI'", "12px 'SF Pro'"),
        (
            chrome_148_macos(),
            "bold 16px/1.4 'SF Pro'",
            "12px 'Segoe UI'",
        ),
        (chrome_148_linux(), "14px 'DejaVu Sans'", "12px 'Segoe UI'"),
    ] {
        let mut rt = fresh_media_rtc_runtime(false, Some(profile), true);
        let script = format!(
            r#"(async () => {{
                if (!document.fonts.check({expected_present:?})) return 'missing_os_font';
                if (document.fonts.check({expected_absent:?})) return 'wrong_os_font';
                if (!document.fonts.check('12px Arial')) return 'missing_arial';
                if (document.fonts.status !== 'loaded') return 'status';
                const readyRes = await document.fonts.ready;
                if (readyRes !== document.fonts) return 'ready_res';
                const before = document.fonts.size;
                const ff = new FontFace('TestCustom', 'url(test.woff2)', {{ weight: '700', display: 'swap' }});
                if (ff.family !== 'TestCustom' || ff.weight !== '700' || ff.display !== 'swap')
                    return 'ff_desc';
                if (ff.status !== 'unloaded') return 'ff_unloaded';
                const loadedFace = await ff.load();
                if (loadedFace !== ff || ff.status !== 'loaded') return 'ff_loaded';
                document.fonts.add(ff);
                if (!document.fonts.has(ff) || document.fonts.size !== before + 1) return 'ffs_add';
                if (!document.fonts.check('bold 18px "TestCustom"')) return 'ffs_check_custom';
                const loadedList = await document.fonts.load('16px TestCustom');
                if (loadedList.length !== 1 || loadedList[0] !== ff) return 'ffs_load';
                const spread = [...document.fonts];
                if (spread.length !== before + 1) return 'spread';
                const ev = new FontFaceSetLoadEvent('loadingdone', {{ fontfaces: [ff] }});
                if (!(ev instanceof Event) || ev.fontfaces.length !== 1 || ev.fontfaces[0] !== ff)
                    return 'ffsle';
                if (!document.fonts.delete(ff) || document.fonts.has(ff)) return 'ffs_del';
                return 'ok';
            }})()"#
        );
        assert_eq!(eval_async_str(&mut rt, &script).await, "ok");
    }
}

#[tokio::test]
async fn media_source_capabilities_stream_recorder_session_and_devices() {
    let mut rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), true);
    let res = eval_async_str(
        &mut rt,
        r#"(async () => {
            // MediaSource + SourceBuffer + TimeRanges
            if (MediaSource.canConstructInDedicatedWorker !== true) return 'ms_worker_flag';
            const canDesc = Object.getOwnPropertyDescriptor(MediaSource, 'canConstructInDedicatedWorker');
            if (!canDesc || typeof canDesc.get !== 'function') return 'ms_getter_desc';
            if (!MediaSource.isTypeSupported('video/mp4; codecs="avc1.42E01E"')) return 'ms_mp4';
            if (MediaSource.isTypeSupported('video/x-bogus')) return 'ms_bogus';
            const ms = new MediaSource();
            if (ms.readyState !== 'closed' || !Number.isNaN(ms.duration)) return 'ms_init';
            if (!(ms.sourceBuffers instanceof SourceBufferList) || ms.sourceBuffers.length !== 0) return 'sbl_init';
            if (!(ms.activeSourceBuffers instanceof SourceBufferList) || [...ms.sourceBuffers].length !== 0) return 'sbl_iter';
            try { ms.addSourceBuffer('video/webm; codecs="vp9"'); return 'sb_closed_ok'; }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'InvalidStateError') return 'sb_closed_err'; }

            // MediaCapabilities
            const mc = navigator.mediaCapabilities;
            if (!(mc instanceof MediaCapabilities)) return 'mc_inst';
            const dec = await mc.decodingInfo({
                type: 'file',
                video: { contentType: 'video/mp4; codecs="avc1.42E01E"', width: 1920, height: 1080, bitrate: 1000000, framerate: 30 }
            });
            if (!dec.supported || !dec.smooth || !dec.powerEfficient) return 'mc_dec';
            try {
                await mc.decodingInfo({ type: 'invalid-enum' });
                return 'mc_enum_ok';
            } catch (e) {
                if (!(e instanceof TypeError)) return 'mc_enum_err';
            }

            // MediaStream + MediaRecorder + BlobEvent + MediaError
            const stream = new MediaStream();
            if (typeof stream.id !== 'string' || stream.id.length < 32 || stream.active !== false)
                return 'stream_init';
            const rec = new MediaRecorder(stream, { mimeType: 'video/webm' });
            if (rec.state !== 'inactive' || rec.mimeType !== 'video/webm') return 'rec_init';
            rec.start();
            if (rec.state !== 'recording') return 'rec_start';
            rec.pause();
            if (rec.state !== 'paused') return 'rec_pause';
            rec.resume();
            if (rec.state !== 'recording') return 'rec_resume';
            rec.stop();
            if (rec.state !== 'inactive') return 'rec_stop';
            const bev = new BlobEvent('dataavailable', { data: new Blob(['hi']), timecode: 42.5 });
            if (!(bev instanceof Event) || bev.data.size !== 2 || bev.timecode !== 42.5) return 'bev';
            if (MediaError.MEDIA_ERR_ABORTED !== 1 || MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED !== 4)
                return 'me_consts';

            // MediaSession + MediaMetadata
            const meta = new MediaMetadata({ title: 'Track', artist: 'Band', album: 'LP' });
            navigator.mediaSession.metadata = meta;
            navigator.mediaSession.playbackState = 'playing';
            navigator.mediaSession.setActionHandler('play', () => {});
            if (navigator.mediaSession.metadata !== meta || navigator.mediaSession.playbackState !== 'playing')
                return 'mses';

            // MediaDevices pre-permission blanking & camelCase keys
            const md = navigator.mediaDevices;
            if (!(md instanceof MediaDevices)) return 'md_inst';
            const devs = await md.enumerateDevices();
            if (devs.length < 1) return 'md_empty';
            const keys = Object.keys(devs[0]).sort().join(',');
            if (keys !== 'deviceId,groupId,kind,label') return 'md_keys:' + keys;
            if (devs[0].deviceId !== '' || devs[0].label !== '' || devs[0].groupId !== '')
                return 'md_not_blanked';
            if (!(devs[0] instanceof MediaDeviceInfo)) return 'md_proto';
            const json = devs[0].toJSON();
            if (json.kind !== devs[0].kind) return 'md_json';
            if (!md.getSupportedConstraints().echoCancellation) return 'md_constraints';
            try { await md.getUserMedia({ audio: true }); return 'gum_ok'; }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'NotAllowedError') return 'gum_err'; }
            return 'ok';
        })()"#,
    )
    .await;
    assert_eq!(res, "ok");

    // Insecure origin hides MediaDevices, MediaDeviceInfo, navigator.mediaDevices,
    // while keeping InputDeviceInfo exposed (matching Chrome 148).
    let mut insecure_rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), false);
    assert_eq!(
        eval_str(
            &mut insecure_rt,
            "('MediaDevices' in globalThis) + ':' + ('MediaDeviceInfo' in globalThis) + ':' + ('InputDeviceInfo' in globalThis) + ':' + ('mediaDevices' in navigator)"
        ),
        "false:false:true:false"
    );

    // Gecko/Firefox UA gates navigator.mediaCapabilities off Navigator.prototype.
    let mut ff_rt = fresh_media_rtc_runtime(false, Some(firefox_135_windows()), true);
    assert_eq!(
        eval_str(&mut ff_rt, "String('mediaCapabilities' in navigator)"),
        "false"
    );
}

#[tokio::test]
async fn webrtc_mdns_ice_data_channel_rtp_stats_and_errors() {
    let mut rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), true);
    let res = eval_async_str(
        &mut rt,
        r#"(async () => {
            const pc = new RTCPeerConnection({ iceServers: [] });
            const dc = pc.createDataChannel('chat', { ordered: false, maxRetransmits: 2, protocol: 'json' });
            if (!(dc instanceof RTCDataChannel) || dc.label !== 'chat' || dc.ordered !== false
                || dc.maxRetransmits !== 2 || dc.reliable !== false || dc.protocol !== 'json')
                return 'dc_props';
            try { dc.send('hi'); return 'dc_send_ok'; }
            catch (e) { if (!(e instanceof DOMException) || e.name !== 'InvalidStateError') return 'dc_send_err'; }
            const dcEv = new RTCDataChannelEvent('datachannel', { channel: dc });
            if (!(dcEv instanceof Event) || dcEv.channel !== dc) return 'dc_ev';

            const cands = [];
            let gathChanged = false;
            pc.onicecandidate = (e) => { cands.push(e); };
            pc.addEventListener('icegatheringstatechange', () => { gathChanged = true; });
            const offer = await pc.createOffer();
            if (offer.type !== 'offer' || !offer.sdp.includes('v=0')) return 'offer';
            await pc.setLocalDescription(offer);
            if (!(pc.localDescription instanceof RTCSessionDescription)) return 'local_desc';
            // Drain microtasks for mDNS ICE gathering.
            await Promise.resolve();
            await Promise.resolve();
            if (cands.length !== 2) return 'cand_count:' + cands.length;
            if (!(cands[0] instanceof RTCPeerConnectionIceEvent)) return 'ice_ev';
            const c0 = cands[0].candidate;
            if (!(c0 instanceof RTCIceCandidate)) return 'cand_inst';
            if (!c0.address || !c0.address.endsWith('.local')) return 'not_mdns:' + c0.address;
            if (c0.type !== 'host' || c0.protocol !== 'udp' || c0.component !== 'rtp' || c0.port !== 54321)
                return 'cand_parse';
            if (cands[1].candidate !== null || pc.iceGatheringState !== 'complete' || !gathChanged)
                return 'ice_complete';

            // Transceiver / Sender / Receiver / RTCTrackEvent / getCapabilities
            const tx = pc.addTransceiver('video');
            if (!(tx instanceof RTCRtpTransceiver) || !(tx.sender instanceof RTCRtpSender)
                || !(tx.receiver instanceof RTCRtpReceiver)
                || !(tx.receiver.track instanceof MediaStreamTrack))
                return 'txcvr';
            const trkEv = new RTCTrackEvent('track', {
                receiver: tx.receiver, track: tx.receiver.track, transceiver: tx, streams: []
            });
            if (!(trkEv instanceof Event) || trkEv.transceiver !== tx) return 'trk_ev';
            const aCaps = RTCRtpSender.getCapabilities('audio');
            const vCaps = RTCRtpReceiver.getCapabilities('video');
            if (!aCaps.codecs.some(c => c.mimeType === 'audio/opus')) return 'audio_caps';
            if (!vCaps.codecs.some(c => c.mimeType === 'video/VP8')) return 'video_caps';
            if (RTCRtpSender.getCapabilities('application') !== null) return 'other_caps';

            // RTCStatsReport + RTCCertificate
            const stats = await pc.getStats();
            if (!(stats instanceof RTCStatsReport) || stats.size !== 0 || [...stats].length !== 0)
                return 'stats';
            const cert = await RTCPeerConnection.generateCertificate({ name: 'ECDSA' });
            if (!(cert instanceof RTCCertificate) || cert.expires <= Date.now()) return 'cert_exp';
            const fps = cert.getFingerprints();
            if (fps.length !== 1 || fps[0].algorithm !== 'sha-256' || fps[0].value.length < 90)
                return 'cert_fp';

            // RTCIceCandidate W3C §4.8.1 guard + RFC 5245 parser
            try { new RTCIceCandidate(); return 'ic_null_ok'; }
            catch (e) { if (!(e instanceof TypeError)) return 'ic_null_err'; }
            const parsedCand = new RTCIceCandidate({
                candidate: 'candidate:1 1 udp 2122260223 example.local 54321 typ host ufrag abcd',
                sdpMid: '0',
                sdpMLineIndex: 0
            });
            if (parsedCand.foundation !== '1' || parsedCand.usernameFragment !== 'abcd'
                || parsedCand.toJSON().sdpMid !== '0')
                return 'ic_manual_parse';

            // RTCError + RTCErrorEvent
            const err = new RTCError({ errorDetail: 'sdp-syntax-error', sdpLineNumber: 12 }, 'bad sdp');
            if (!(err instanceof DOMException) || !(err instanceof Error)) return 'rtcerr_proto';
            if (err.name !== 'OperationError' || err.message !== 'bad sdp'
                || err.errorDetail !== 'sdp-syntax-error' || err.sdpLineNumber !== 12
                || err.httpRequestStatusCode !== null)
                return 'rtcerr_fields';
            const errEv = new RTCErrorEvent('error', { error: err });
            if (!(errEv instanceof Event) || errEv.error !== err) return 'rtcerr_ev';

            dc.close();
            pc.close();
            if (dc.readyState !== 'closed' || pc.signalingState !== 'closed') return 'close';
            return 'ok';
        })()"#,
    )
    .await;
    assert_eq!(res, "ok");
}

#[tokio::test]
async fn worker_exposure_child_realm_reuse_and_cyclic_gc() {
    // 1. DedicatedWorker exposure matrix (8 exposed, 29+2 hidden).
    let mut worker_rt = fresh_media_rtc_runtime(true, Some(chrome_148_macos()), true);
    let w_res = eval_str(
        &mut worker_rt,
        r#"(() => {
            for (const n of ['FontFace', 'MediaSource', 'MediaSourceHandle', 'SourceBuffer',
                             'SourceBufferList', 'MediaCapabilities', 'RTCDataChannel']) {
                if (typeof globalThis[n] !== 'function') return 'w_missing:' + n;
            }
            if (typeof globalThis.FontFaceSet !== 'undefined') return 'w_ffs_leaked';
            if (!self.fonts || self.fonts[Symbol.toStringTag] !== 'FontFaceSet') return 'w_self_fonts';
            if (!(navigator.mediaCapabilities instanceof MediaCapabilities)) return 'w_nav_mc';
            for (const n of ['FontFaceSetLoadEvent', 'MediaStream', 'webkitMediaStream',
                             'MediaStreamTrack', 'MediaStreamEvent', 'MediaRecorder', 'BlobEvent',
                             'MediaSession', 'MediaMetadata', 'MediaDevices', 'MediaDeviceInfo',
                             'InputDeviceInfo', 'TimeRanges', 'MediaError', 'RTCPeerConnection',
                             'webkitRTCPeerConnection', 'RTCSessionDescription', 'RTCIceCandidate',
                             'RTCPeerConnectionIceEvent', 'RTCDataChannelEvent', 'RTCTrackEvent',
                             'RTCRtpSender', 'RTCRtpReceiver', 'RTCRtpTransceiver',
                             'RTCStatsReport', 'RTCError', 'RTCErrorEvent', 'RTCSctpTransport',
                             'RTCDtlsTransport', 'RTCIceTransport', 'RTCCertificate']) {
                if (n in globalThis) return 'w_leaked:' + n;
            }
            return 'ok';
        })()"#,
    );
    assert_eq!(w_res, "ok");

    // 2. Child iframe realm isolation + aliases + reset_for_reuse.
    let mut rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), true);
    let child_ok = {
        deno_core::scope!(scope, &mut rt);
        let (_child_ctx, child_global_g) = create_child_realm(scope).expect("child realm");
        let child_global = v8::Local::new(scope, child_global_g);
        let main_global = scope.get_current_context().global(scope);
        let k_child = v8::String::new(scope, "__child").unwrap();
        main_global.set(scope, k_child.into(), child_global.into());
        true
    };
    assert!(child_ok);
    assert_eq!(
        eval_str(
            &mut rt,
            r#"(() => {
                if (__child.RTCPeerConnection === RTCPeerConnection) return 'same_pc';
                if (__child.webkitRTCPeerConnection !== __child.RTCPeerConnection) return 'child_alias_pc';
                if (__child.webkitMediaStream !== __child.MediaStream) return 'child_alias_ms';
                if ('FontFaceSet' in __child) return 'child_ffs_leaked';
                delete globalThis.__child;
                globalThis.__f1 = document.fonts;
                globalThis.__md1 = navigator.mediaDevices;
                return 'ok';
            })()"#
        ),
        "ok"
    );
    {
        deno_core::scope!(scope, &mut rt);
        webidl::media_rtc::reset_for_reuse(scope);
    }
    assert_eq!(
        eval_str(
            &mut rt,
            "(document.fonts !== __f1 && navigator.mediaDevices !== __md1) ? 'ok' : 'not_reset'"
        ),
        "ok"
    );

    // 3. 100-graph cyclic GC reclamation (`WebIdlStore::live_count`).
    let mut gc_rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), true);
    let baseline = {
        deno_core::scope!(scope, &mut gc_rt);
        WebIdlStore::live_count(scope)
    };
    eval_str(
        &mut gc_rt,
        r#"(() => {
            for (let i = 0; i < 100; i++) {
                const pc = new RTCPeerConnection();
                const dc = pc.createDataChannel('c' + i);
                const ms = new MediaStream();
                const ff = new FontFace('F' + i, 'url(f.woff2)');
                const err = new RTCError({ errorDetail: 'dtls-failure' });
                // Cyclic closure references through v8::Private event handlers.
                pc.onicecandidate = () => pc;
                dc.onmessage = () => [dc, pc];
                ms.onaddtrack = () => [ms, ff, err];
            }
        })()"#,
    );
    let after_gc = {
        deno_core::scope!(scope, &mut gc_rt);
        scope.low_memory_notification();
        scope.low_memory_notification();
        WebIdlStore::live_count(scope)
    };
    assert!(
        after_gc <= baseline,
        "cyclic WebRTC/Media/Fonts graphs leaked native states: baseline={baseline}, after_gc={after_gc}"
    );
}

#[tokio::test]
async fn round1_review_regressions_exception_propagation_and_brands() {
    let mut rt = fresh_media_rtc_runtime(false, Some(chrome_148_windows()), true);
    let res = eval_async_str(
        &mut rt,
        r#"(async () => {
            const boom = new Error('boom-getter');
            const pc = new RTCPeerConnection();

            // #9: setLocalDescription / setRemoteDescription reject on throwing getters (no swallowed pending exception)
            const throwType = { get type() { throw boom; } };
            const pLocal = pc.setLocalDescription(throwType);
            if (!(pLocal instanceof Promise)) return 'local_not_promise';
            try { await pLocal; return 'local_resolved'; }
            catch (e) { if (e !== boom) return 'local_wrong_err:' + e; }

            const pRemote = pc.setRemoteDescription({ type: 'answer', get sdp() { throw boom; } });
            if (!(pRemote instanceof Promise)) return 'remote_not_promise';
            try { await pRemote; return 'remote_resolved'; }
            catch (e) { if (e !== boom) return 'remote_wrong_err:' + e; }

            // #9: createDataChannel propagates throwing option getters & numeric coercion errors immediately
            let secondRead = false;
            try {
                pc.createDataChannel('x', {
                    get ordered() { throw boom; },
                    get protocol() { secondRead = true; return 'p'; }
                });
                return 'dc_getter_ok';
            } catch (e) {
                if (e !== boom || secondRead) return 'dc_getter_err';
            }
            try {
                pc.createDataChannel('x', { maxRetransmits: { valueOf() { throw boom; } } });
                return 'dc_num_ok';
            } catch (e) {
                if (e !== boom) return 'dc_num_err';
            }

            // #10: MediaCapabilities.decodingInfo & FontFaceSet.load reject Promises instead of throwing sync
            const pMcAudio = navigator.mediaCapabilities.decodingInfo({
                type: 'file',
                get video() { throw boom; }
            });
            if (!(pMcAudio instanceof Promise)) return 'mc_video_sync';
            try { await pMcAudio; return 'mc_video_ok'; }
            catch (e) { if (e !== boom) return 'mc_video_err'; }

            const pMcCt = navigator.mediaCapabilities.decodingInfo({
                type: 'file',
                video: { get contentType() { throw boom; } }
            });
            if (!(pMcCt instanceof Promise)) return 'mc_ct_sync';
            try { await pMcCt; return 'mc_ct_ok'; }
            catch (e) { if (e !== boom) return 'mc_ct_err'; }

            const pFonts = document.fonts.load(Symbol('x'));
            if (!(pFonts instanceof Promise)) return 'ffs_load_sync';
            try { await pFonts; return 'ffs_load_ok'; }
            catch (e) { if (!(e instanceof TypeError)) return 'ffs_load_err'; }

            // #11: Numeric coercion errors in RTCError, RTCIceCandidate, RTCRtpReceiver, RTCDataChannel
            try {
                new RTCError({ errorDetail: 'dtls-failure', sdpLineNumber: { valueOf() { throw boom; } } });
                return 'rtcerr_num_ok';
            } catch (e) {
                if (e !== boom) return 'rtcerr_num_err';
            }
            try {
                new RTCIceCandidate({ sdpMLineIndex: { valueOf() { throw boom; } } });
                return 'ic_mli_ok';
            } catch (e) {
                if (e !== boom) return 'ic_mli_err';
            }
            const vTx = pc.addTransceiver('video');
            vTx.receiver.playoutDelayHint = 0.25;
            try {
                vTx.receiver.playoutDelayHint = { valueOf() { throw boom; } };
                return 'playout_ok';
            } catch (e) {
                if (e !== boom || vTx.receiver.playoutDelayHint !== 0.25) return 'playout_err';
            }
            vTx.receiver.jitterBufferTarget = 10;
            try {
                vTx.receiver.jitterBufferTarget = Symbol('j');
                return 'jitter_ok';
            } catch (e) {
                if (!(e instanceof TypeError) || vTx.receiver.jitterBufferTarget !== 10) return 'jitter_err';
            }
            const dc = pc.createDataChannel('buf');
            dc.bufferedAmountLowThreshold = 128;
            try {
                dc.bufferedAmountLowThreshold = { valueOf() { throw boom; } };
                return 'buflow_ok';
            } catch (e) {
                if (e !== boom || dc.bufferedAmountLowThreshold !== 128) return 'buflow_err';
            }

            // #12: addTransceiver(videoTrack) preserves 'video' kind; MediaSession brand check rejects
            const txFromVideo = pc.addTransceiver(vTx.receiver.track);
            if (txFromVideo.receiver.track.kind !== 'video') return 'tx_kind:' + txFromVideo.receiver.track.kind;

            for (const m of ['setCameraActive', 'setMicrophoneActive']) {
                const p = MediaSession.prototype[m].call({}, true);
                if (!(p instanceof Promise)) return 'mses_sync:' + m;
                try { await p; return 'mses_brand_ok:' + m; }
                catch (e) { if (!(e instanceof TypeError)) return 'mses_brand_err:' + m; }
            }
            return 'ok';
        })()"#,
    )
    .await;
    assert_eq!(res, "ok");
}
